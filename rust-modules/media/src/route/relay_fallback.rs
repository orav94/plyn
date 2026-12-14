//! **When a relayed play fails** (`docs/pc-shader-relay.md`): the play request's memory of the PC
//! shader relay between its attempts. A lost session (HTTP 410) gets one silent reopen per
//! request. A second 410 or any other stream failure goes to the next player. Both use the
//! same released-attempt retry as an Experimental (URI) failure ([`super::retry_failed_relay_after_release`]).
//! This module holds the fallback policy and viewer notice for that request.
//!
//! Pure data and pure rules: nothing here reads a clock, a cell or a worker. The fallback setting is
//! the one the request's own resolve captured at the press ([`super::RelayOn::fallback`]); the notice
//! is raised by the app, which takes it once ([`super::take_relay_notice`]).

use plx_plex::plex::session::RelayFallback;

/// The one notice a play request may owe the viewer about the relay. Each is its own sentence
/// (`player.relay.unavailable`, `player.relay.busy`, `player.relay.failed`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RelayNotice {
    /// At the start, the relay could not be reached, was unhealthy, or could not get the title
    /// from the server.
    Unavailable,
    /// At the start, the relay was busy.
    Busy,
    /// The relayed play failed (before its first picture or during it) and went to the next player.
    Failed,
}

impl RelayNotice {
    /// The notice for a refusal at the start, `None` for a refusal the relay made by design (a title
    /// it does not take), which the viewer is not told about.
    pub fn of_refusal(refusal: &super::RelayRefusal) -> Option<RelayNotice> {
        if !refusal.notice() {
            None
        } else if refusal.reason == super::RelayReason::Busy {
            Some(RelayNotice::Busy)
        } else {
            Some(RelayNotice::Unavailable)
        }
    }

    /// The localisation key of the notice's sentence.
    pub fn key(self) -> &'static str {
        match self {
            RelayNotice::Unavailable => "player.relay.unavailable",
            RelayNotice::Busy => "player.relay.busy",
            RelayNotice::Failed => "player.relay.failed",
        }
    }
}

/// The relay's part of one play request. Reset with the request's other per-request state
/// (`PlaybackSession::begin_attempt`); a retry within the request keeps it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct RelayRequestState {
    /// The fallback setting the request's resolve captured, `None` while the relay is off.
    fallback: Option<RelayFallback>,
    /// A notice owed and not yet taken by the app.
    owed: Option<RelayNotice>,
    /// A notice was already owed in this request: no second one, whatever happens next.
    noticed: bool,
    /// Only the relayed Engine of this request has a watch. Ordinary plays pay no
    /// allocation and a replacement never inherits its predecessor's wait.
    watch: Option<Box<RelayWatch>>,
    /// The physical attempt the watch is measuring ([`Self::watch_attempt`]).
    watched: Option<super::RouteStartAttempt>,
}

/// A relayed picture may be held Buffering without a byte or a longer playable
/// queue for the same time as the reader's silence budget.
pub const RELAY_STARVED_MS: u32 = 8_000;
/// No first picture this long after the Engine's first pumped frame is the relay's failure,
/// whatever arrived meanwhile. A viewer's pause is not counted.
const FIRST_PICTURE_MS: u32 = 20_000;
/// More Buffering than this in total inside any [`WINDOW_MS`] is the relay's failure. A hold
/// whose queue grew on every frame is filling and is not counted.
const BUFFERING_MS: u32 = 20_000;
const WINDOW_MS: u32 = 60_000;

/// The facts sampled by the pump, independent of the reader's own timeouts.
pub(super) enum RelayFrame {
    Inactive,
    Opening { paused: bool },
    Playing,
    Buffering { received: i64, queued_ms: i64 },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct RelayWatch {
    /// Last frame and active time waiting for a picture. An idle viewer pause
    /// suspends the wait without giving back time already spent.
    opening: Option<(u32, u32, bool)>,
    hold: Option<Hold>,
    /// Completed holds intersecting the last minute, oldest first. One entry
    /// per hold, never per frame. The left edge can cut through the first hold.
    holds: std::collections::VecDeque<(u32, u32)>,
    held_ms: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Hold {
    since: u32,
    progress_at: u32,
    received: i64,
    queued_ms: i64,
    growing: bool,
}

impl RelayWatch {
    fn trim(&mut self, now: u32) {
        while let Some((end, duration)) = self.holds.front_mut() {
            let keep = WINDOW_MS.saturating_sub(now.wrapping_sub(*end));
            if keep >= *duration { break; }
            self.held_ms -= *duration - keep;
            if keep > 0 {
                *duration = keep;
                break;
            }
            self.holds.pop_front();
        }
    }

    fn due(&mut self, now: u32, frame: RelayFrame) -> bool {
        if let RelayFrame::Opening { paused } = frame {
            let (last, elapsed, was_paused) = self.opening.unwrap_or((now, 0, paused));
            let waited = if was_paused { elapsed } else { elapsed.saturating_add(now.wrapping_sub(last)) };
            self.opening = Some((now, waited, paused));
            return !paused && waited >= FIRST_PICTURE_MS;
        }
        self.opening = None;
        self.trim(now);
        let RelayFrame::Buffering { received, queued_ms } = frame else {
            if let Some(hold) = self.hold.take() {
                let duration = now.wrapping_sub(hold.since).min(WINDOW_MS);
                // A one-sample hold has no evidence of growth.
                if duration > 0 && (!hold.growing || hold.progress_at == hold.since) {
                    self.holds.push_back((now, duration));
                    self.held_ms += duration;
                }
            }
            return self.held_ms > BUFFERING_MS;
        };
        if let Some(hold) = &mut self.hold {
            let grew = queued_ms > hold.queued_ms;
            if grew || received > hold.received {
                hold.progress_at = now;
            }
            hold.growing &= grew;
            hold.queued_ms = queued_ms;
            hold.received = received;
            // A continuously filling queue is healthy however long the fill
            // takes. A trickle alone can defer silence, never the minute limit.
            now.wrapping_sub(hold.progress_at) >= RELAY_STARVED_MS
                || (!hold.growing && now.wrapping_sub(hold.since) > BUFFERING_MS - self.held_ms)
        } else {
            self.hold = Some(Hold { since: now, progress_at: now, received, queued_ms, growing: true });
            false
        }
    }
}

impl RelayRequestState {
    /// A request that has not met the relay (the session's idle value).
    pub(crate) const NONE: Self = Self { fallback: None, owed: None, noticed: false, watch: None, watched: None };

    /// A resolve of this request captured the relay's settings (`None`: the relay is off).
    pub(crate) fn capture(&mut self, fallback: Option<RelayFallback>) {
        self.fallback = fallback;
    }

    /// Whether a failed relay skips the Experimental player: the viewer's fallback says "Standard".
    pub(crate) fn skip_experimental(&self) -> bool {
        self.fallback == Some(RelayFallback::Standard)
    }

    /// Owe `notice`, unless this request already owed one.
    pub(crate) fn owe(&mut self, notice: RelayNotice) {
        if !self.noticed {
            self.noticed = true;
            self.owed = Some(notice);
        }
    }

    /// A dropped edit was a separate request. Forward its notice once at
    /// landing, leaving the restored play's notice budget unchanged.
    pub(super) fn forward_dropped_edit(&mut self, notice: RelayNotice) {
        self.owed.get_or_insert(notice);
    }

    /// **The watch is one Engine's.** Its bounds are measured from frame to frame, so the time
    /// between two physical attempts is nobody's: a reload opens a new Engine with its own
    /// first-picture wait, and an app switch stops the pump for as long as the viewer is away
    /// (the Engine is released on the way out and a new attempt starts on the way back). A
    /// different attempt starts the watch over and drops the holds of the one before it.
    pub(super) fn watch_attempt(&mut self, attempt: Option<super::RouteStartAttempt>) {
        if self.watched != attempt {
            self.watched = attempt;
            self.watch = None;
        }
    }

    /// Drive the request's one watch with the pump's wrapping millisecond tick.
    /// The same recovery handoff consumes any of its three bounds.
    pub(super) fn starved(&mut self, now_ms: u32, frame: impl Into<RelayFrame>) -> bool {
        let frame = frame.into();
        if matches!(frame, RelayFrame::Inactive) {
            self.watch = None;
            return false;
        }
        let due = self.watch.get_or_insert_with(Default::default).due(now_ms, frame);
        if due { self.watch = None; }
        due
    }

    /// The owed notice, once.
    pub(crate) fn take(&mut self) -> Option<RelayNotice> {
        self.owed.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::route::{RelayReason, RelayRefusal};

    // The original single-hold cases use just a hold and its end.
    impl From<bool> for RelayFrame {
        fn from(holding: bool) -> Self {
            if holding { Self::Buffering { received: 0, queued_ms: 0 } } else { Self::Inactive }
        }
    }

    fn refused(reason: RelayReason) -> RelayRefusal {
        RelayRefusal { reason }
    }

    /// The three notices and the by-design declines that owe none (CONTRACT's reason table).
    #[test]
    fn a_start_refusal_owes_the_notice_its_reason_names() {
        assert_eq!(RelayNotice::of_refusal(&refused(RelayReason::Busy)), Some(RelayNotice::Busy));
        for reason in [RelayReason::SourceUnreachable, RelayReason::Unhealthy, RelayReason::Unreachable] {
            assert_eq!(RelayNotice::of_refusal(&refused(reason)), Some(RelayNotice::Unavailable));
        }
        for reason in [RelayReason::Hdr, RelayReason::TooLarge, RelayReason::Unsupported,
            RelayReason::UnknownServer, RelayReason::BadRequest, RelayReason::Other("x".into())] {
            assert_eq!(RelayNotice::of_refusal(&refused(reason.clone())), None, "{reason:?} is by design");
        }
    }

    /// One notice per request: the first owed is the one taken, once; a later one is dropped.
    #[test]
    fn one_notice_per_request() {
        let mut s = RelayRequestState::default();
        s.owe(RelayNotice::Busy);
        s.owe(RelayNotice::Failed);
        assert_eq!(s.take(), Some(RelayNotice::Busy));
        assert_eq!(s.take(), None);
        s.owe(RelayNotice::Failed);
        assert_eq!(s.take(), None, "still the same request");
        let mut fresh = RelayRequestState::default();
        fresh.owe(RelayNotice::Failed);
        assert_eq!(fresh.take(), Some(RelayNotice::Failed));
    }

    #[test]
    fn a_dropped_edit_leaves_the_restored_plays_notice_budget_alone() {
        let mut s = RelayRequestState::default();
        s.forward_dropped_edit(RelayNotice::Unavailable);
        assert_eq!(s.take(), Some(RelayNotice::Unavailable));
        assert_eq!(s.take(), None);
        s.owe(RelayNotice::Busy);
        assert_eq!(s.take(), Some(RelayNotice::Busy), "the play still has its own notice");
        s.forward_dropped_edit(RelayNotice::Unavailable);
        assert_eq!(s.take(), Some(RelayNotice::Unavailable), "another edit has its own notice");
        s.owe(RelayNotice::Failed);
        assert_eq!(s.take(), None, "the play already spent its notice");
    }

    /// A hold shorter than the bound is left to the hold; a longer one fires once; a hold that
    /// ends restarts the watch.
    #[test]
    fn a_starved_relay_fires_once_after_the_bound() {
        let mut s = RelayRequestState::default();
        assert!(!s.starved(1_000, true));
        assert!(!s.starved(1_000 + RELAY_STARVED_MS - 1, true));
        assert!(!s.starved(2_000 + RELAY_STARVED_MS, false), "the hold ended");
        assert!(!s.starved(20_000, true));
        assert!(s.starved(20_000 + RELAY_STARVED_MS, true));
        assert!(!s.starved(20_001 + RELAY_STARVED_MS, true), "once per hold");
        assert!(!s.starved(50_000, false) && !s.starved(u32::MAX - 10, true));
        assert!(s.starved((u32::MAX - 10).wrapping_add(RELAY_STARVED_MS), true), "the tick wraps");
    }

    #[test]
    fn first_picture_counts_active_time_across_pause_and_tick_wrap() {
        let mut s = RelayRequestState::default();
        let mut frame = |t: u32, paused| s.starved(t.wrapping_sub(5_000), RelayFrame::Opening { paused });
        assert!(!frame(0, false));
        assert!(!frame(12_000, true));
        assert!(!frame(82_000, true));
        assert!(!frame(83_000, false));
        assert!(!frame(90_999, false));
        assert!(frame(91_000, false));
    }

    fn buffering(received: i64, queued_ms: i64) -> RelayFrame {
        RelayFrame::Buffering { received, queued_ms }
    }

    #[test]
    fn either_progress_signal_restarts_silence_but_a_trickle_cannot_defeat_the_total() {
        let mut s = RelayRequestState::default();
        assert!(!s.starved(1, buffering(0, 0)));
        assert!(!s.starved(7_001, buffering(1, 0)));
        assert!(!s.starved(14_001, buffering(1, 1)));
        assert!(!s.starved(20_001, buffering(2, 1)));
        assert!(s.starved(20_002, buffering(3, 1)));
        assert!(!s.starved(30_000, buffering(4, 1)));
        assert!(!s.starved(35_000, buffering(4, 2)));
        assert!(!s.starved(42_999, buffering(4, 2)));
        assert!(s.starved(43_000, buffering(4, 2)));
    }

    #[test]
    fn a_continuously_filling_hold_is_free_even_after_a_minute() {
        let mut s = RelayRequestState::default();
        for t in 0..=70 {
            assert!(!s.starved(t * 1_000, buffering(0, t.into())));
        }
        assert!(!s.starved(71_000, RelayFrame::Playing));
        assert!(!s.starved(72_000, buffering(0, 0)));
    }

    #[test]
    fn the_minute_clips_a_hold_at_its_left_edge_across_wrap() {
        let mut s = RelayRequestState::default();
        let mut frame = |t: u32, sample| s.starved(t.wrapping_sub(30_000), sample);
        for start in [0, 20_000, 40_000] {
            assert!(!frame(start, buffering(0, 0)));
            assert!(!frame(start + 5_000, buffering(0, 0)));
            assert!(!frame(start + 6_000, RelayFrame::Playing));
        }
        assert!(!frame(58_000, buffering(0, 0)));
        // From 60 to 66 s the new hold replaces exactly as much of the first.
        assert!(!frame(60_000, buffering(0, 0)));
        assert!(!frame(66_000, buffering(1, 0)));
        assert!(frame(66_001, buffering(1, 0)));
    }

    /// The wait for a settled seek's first frame is sampled as the ordinary hold it is
    /// (STATUS decision 33): the readout gives the bytes received and the playable queue, and the
    /// same clauses judge them. Eight quiet seconds are the relay's silence, a trickle of bytes
    /// without a picture is the 20 s total's, and a queue that fills on every sample is filling.
    #[test]
    fn a_wait_for_a_seeks_first_frame_is_an_ordinary_hold() {
        let mut quiet = RelayRequestState::default();
        assert!(!quiet.starved(0, buffering(900, 40)));
        assert!(!quiet.starved(RELAY_STARVED_MS - 1, buffering(900, 40)));
        assert!(quiet.starved(RELAY_STARVED_MS, buffering(900, 40)), "eight silent seconds");

        let mut trickle = RelayRequestState::default();
        for t in 0..=20 {
            assert!(!trickle.starved(t * 1_000, buffering(900 + i64::from(t), 40)), "{t} s");
        }
        assert!(trickle.starved(20_001, buffering(921, 40)), "a trickle is not progress for the total");

        let mut filling = RelayRequestState::default();
        for t in 0..=70 {
            assert!(!filling.starved(t * 1_000, buffering(900, 40 + i64::from(t))), "{t} s");
        }
    }

    /// An app switch five seconds into a relayed opening: nothing is pumped while the viewer is
    /// away, and the Engine that opens on the way back is a new attempt with its own wait. The
    /// same for a reload during a hold: the new Engine's opening is not that hold's silence.
    #[test]
    fn a_new_physical_attempt_starts_the_watch_over() {
        let attempt = |attempt| Some(crate::route::RouteStartAttempt { serial: 1, attempt });
        let opening = || RelayFrame::Opening { paused: false };
        let mut s = RelayRequestState::default();
        s.watch_attempt(attempt(1));
        assert!(!s.starved(0, opening()));
        assert!(!s.starved(5_000, opening()));
        s.watch_attempt(attempt(1));
        assert!(!s.starved(6_000, opening()), "the same attempt goes on");
        s.watch_attempt(attempt(2));
        assert!(!s.starved(66_000, opening()), "the minute away is not the new Engine's wait");
        assert!(!s.starved(85_999, opening()));
        assert!(s.starved(86_000, opening()), "its own twenty seconds");

        s.watch_attempt(attempt(3));
        assert!(!s.starved(100_000, buffering(0, 0)));
        assert!(!s.starved(105_000, buffering(0, 0)));
        s.watch_attempt(attempt(4));
        assert!(!s.starved(106_000, opening()));
        assert!(!s.starved(115_000, RelayFrame::Playing));
        assert!(!s.starved(115_016, buffering(0, 0)), "a new hold, not fifteen seconds of the old one");
        assert!(!s.starved(123_015, buffering(0, 0)));
        assert!(s.starved(123_016, buffering(0, 0)));
    }

    #[test]
    fn only_the_standard_fallback_skips_experimental() {
        let mut s = RelayRequestState::default();
        assert!(!s.skip_experimental(), "relay off");
        s.capture(Some(RelayFallback::Next));
        assert!(!s.skip_experimental());
        s.capture(Some(RelayFallback::Standard));
        assert!(s.skip_experimental());
    }
}
