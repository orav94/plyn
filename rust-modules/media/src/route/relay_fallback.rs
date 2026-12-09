//! **When a relayed play fails** (`docs/pc-shader-relay.md`): the play request's memory of the PC
//! shader relay between its attempts. A relayed play that fails goes to the next player through the
//! same released-attempt retry an Experimental (URI) failure takes ([`super::retry_failed_relay_after_release`]);
//! what that retry needs and what the viewer is told is held here, on the session, per play request.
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
    /// The frame tick a relayed play's Buffering hold began at, while it lasts ([`Self::starved`]).
    held_since: Option<u32>,
}

/// How long a relayed play may sit Buffering after its first picture before that is the relay's
/// failure: the same bound as its reader's silence (`plx_play_feed::SourceBudget::RELAYED`).
pub const RELAY_STARVED_MS: u32 = 8_000;

impl RelayRequestState {
    /// A request that has not met the relay (the session's idle value).
    pub(crate) const NONE: Self = Self { fallback: None, owed: None, noticed: false, held_since: None };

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

    /// One frame of the starved-relay watch: `holding` says a relayed play is held Buffering after
    /// its first picture at frame tick `now_ms`. `true` once the hold has lasted
    /// [`RELAY_STARVED_MS`]; the watch then starts over, so the failure is raised once per hold.
    pub(crate) fn starved(&mut self, now_ms: u32, holding: bool) -> bool {
        if !holding {
            self.held_since = None;
            return false;
        }
        let since = *self.held_since.get_or_insert(now_ms);
        if now_ms.wrapping_sub(since) >= RELAY_STARVED_MS {
            self.held_since = None;
            return true;
        }
        false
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
    fn only_the_standard_fallback_skips_experimental() {
        let mut s = RelayRequestState::default();
        assert!(!s.skip_experimental(), "relay off");
        s.capture(Some(RelayFallback::Next));
        assert!(!s.skip_experimental());
        s.capture(Some(RelayFallback::Standard));
        assert!(s.skip_experimental());
    }
}
