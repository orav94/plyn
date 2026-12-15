//! **A relayed play that fails goes to the next player**, driven through the real `pump()` over the
//! host sink on a relayed flight rig (`FlightRig::start_relayed`): the source's failure reaches the
//! recovery ladder, whose `NextPlayer` answer the pump finishes (`finish_open_recovery`) by
//! releasing the Engine and leaving the released-attempt notice the app's drain re-resolves
//! (`release_failed_relay`, the one release that serves both a 410 reopen and the fallback to the
//! next player). What the notice carries is what the retry resumes from.

use super::flight_tests::Rig;
use super::*;
use plx_plex::plex::session::RelayFallback;
use std::sync::atomic::Ordering::Relaxed;

const PLAYHEAD_NS: i64 = 60_000_000_000;
const SEEK_NS: i64 = 905_000_000_000;

/// The relayed play shows its first picture.
fn pictured(fallback: RelayFallback) -> Rig {
    let mut rig = Rig::relayed(fallback);
    assert!(crate::route::is_relayed(&rig.ps), "premise: a relayed play");
    FEED_SHARED.frames.store(10, Relaxed);
    FEED_SHARED.seen_frame.store(true, Release);
    rig.pa.publish_feed_attempt_view(&mut rig.ps);
    rig.frame();
    rig
}

/// The source's transfer dies, and the pump's next frame answers it.
fn fail_the_source(rig: &mut Rig) {
    FEED_SHARED.demux_io_failed.store(true, Release);
    rig.frame();
}

/// **After its picture, the failure is handed to the next player at the playhead**: the Engine is
/// released, no failure is read out, and the notice names the relay's offer, the runtime phase and
/// the position the retry resumes at.
#[test]
fn a_relayed_play_failing_after_its_picture_is_handed_to_the_next_player_at_the_playhead() {
    let mut rig = pictured(RelayFallback::Next);
    fail_the_source(&mut rig);
    let notice = rig.pa.take_released_uri_recovery().expect("the handoff to the next player");
    assert_eq!(notice.offer_id, crate::route::backend_policy::OfferId::FEED_RELAY);
    assert_eq!(notice.phase, crate::route::UriFailurePhase::Runtime);
    assert_eq!(notice.known_position_ns, Some(PLAYHEAD_NS));
    assert!(!notice.viewer_paused);
    assert!(!rig.pa.is_live(), "the failed relayed Engine is released");
    assert_ne!(crate::player::state(&rig.ps), crate::player::PlaybackState::Error, "no failure is read out");
}

/// A failed Range on a gone relay is still the one reopen of that relay. The
/// transcode cleanup and remux burn must leave its released-attempt notice intact.
#[test]
fn a_relay_410_after_a_failed_range_reopen_releases_at_the_playhead_for_a_new_relay() {
    let mut rig = pictured(RelayFallback::Next);
    FEED_SHARED.dg_http_status.store(410, Relaxed);
    FEED_SHARED.dg_transport_reopen_failed.store(true, Release);
    fail_the_source(&mut rig);
    assert!(rig.ps.open_recovery().reopening_relay());
    let notice = rig.pa.take_released_uri_recovery().expect("reopen the relay");
    assert_eq!(notice.offer_id, crate::route::backend_policy::OfferId::FEED_RELAY);
    assert_eq!(notice.phase, crate::route::UriFailurePhase::Runtime);
    assert_eq!(notice.known_position_ns, Some(PLAYHEAD_NS));
    assert!(!rig.pa.is_live());
    assert!(!crate::route::flight_outstanding());
    assert_ne!(crate::player::state(&rig.ps), crate::player::PlaybackState::Error);
}

/// **A seek in flight is where the viewer is** (review R1-1): the pump zeroed the Engine's frames for
/// the seek, yet the play had shown a picture, so the handoff is a runtime one at the seek's target,
/// not a start at the request's resume.
#[test]
fn a_relayed_play_failing_during_a_seek_is_handed_over_at_the_seek_target() {
    let mut rig = pictured(RelayFallback::Next);
    crate::player::request_seek(&mut rig.ps, &mut rig.pa, SEEK_NS);
    rig.frame();
    // An in-place seek counts only its own frames (`frames` is seek-scoped): none yet.
    FEED_SHARED.frames.store(0, Relaxed);
    fail_the_source(&mut rig);
    let notice = rig.pa.take_released_uri_recovery().expect("the handoff to the next player");
    assert_eq!(notice.phase, crate::route::UriFailurePhase::Runtime, "the play had shown a picture");
    assert_eq!(notice.known_position_ns, Some(SEEK_NS), "the retry resumes at the seek's target");
}

/// **A failure the request cannot carry on fails the Engine as any other does**: an Engine of an
/// attempt the session has moved past (its view names a successor) leaves no notice.
#[test]
fn a_relayed_failure_of_a_superseded_attempt_fails_as_any_other() {
    let mut rig = pictured(RelayFallback::Next);
    rig.ps.begin_attempt_view(crate::route::RouteStartAttempt::fixture_n(2), super::super::attempt_view::Backend::Feed);
    fail_the_source(&mut rig);
    assert!(rig.pa.take_released_uri_recovery().is_none(), "nothing to continue");
    assert!(rig.pa.is_live(), "no handoff released the Engine");
    assert_eq!(crate::route::take_relay_notice(&mut rig.ps), None, "nothing was spent");
}

/// **A Relay preset pick replaces the relayed play, and the old play's cut source is not a
/// fallback** (`docs/pc-shader-relay.md`, "The forced preset"). The re-plan's `open` makes the relay
/// end the old session at once (its stream answers `410`, its connections end) while the old
/// Engine is still owned. While that re-plan is in flight, the old play's failure is not handed to
/// the next player, raises no notice and does not mark the relay refused: the re-plan's own outcome
/// decides what plays.
fn pick_a_preset(rig: &mut Rig) {
    let mut meta = plx_data::stores::metadata::MetadataStore::default();
    rig.flight.hold_answers();
    assert!(crate::route::set_relay_preset(&mut rig.ps, &mut meta, plx_plex::plex::session::RelayPreset::BB,
        Some(PLAYHEAD_NS), Some(false)), "premise: the pick re-plans");
}

fn the_failure_was_not_a_fallback(rig: &mut Rig, how: &str) {
    assert!(rig.pa.take_released_uri_recovery().is_none(), "{how}: not handed to the next player");
    assert_eq!(crate::route::take_relay_notice(&mut rig.ps), None, "{how}: no notice");
    assert!(rig.pa.is_live(), "{how}: the old Engine stays owned until the re-plan's player replaces it");
    assert_ne!(crate::player::state(&rig.ps), crate::player::PlaybackState::Error, "{how}: no failure is read out");
    // The pick's re-plan is withdrawn and its worker joined, so no later test starts with a play pending.
    rig.flight.release_answers();
    crate::route::cancel_play(&mut rig.ps);
    assert!(crate::route::wait_resolve_workers_for_test(std::time::Duration::from_secs(15)), "the resolve worker ended");
}

#[test]
fn a_preset_pick_in_flight_is_not_a_fallback_when_the_old_source_is_cut() {
    let mut rig = pictured(RelayFallback::Next);
    pick_a_preset(&mut rig);
    fail_the_source(&mut rig);
    // The re-plan then lands: what it planned is what plays, with no failure left over from the
    // play it replaces.
    rig.flight.release_answers();
    assert!(land(&mut rig), "the re-plan lands");
    assert!(crate::route::engine_failure(&rig.ps).is_none(), "no failure is carried into the re-plan's play");
    the_failure_was_not_a_fallback(&mut rig, "a closed connection");
}

/// The pick's re-plan lands (its start staged, the new player not yet loaded).
fn land(rig: &mut Rig) -> bool {
    let mut meta = plx_data::stores::metadata::MetadataStore::default();
    let since = std::time::Instant::now();
    while since.elapsed() < std::time::Duration::from_secs(15) {
        if crate::route::pump_play(&mut rig.ps, &mut meta).is_some() { return true; }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    false
}

/// The pick's re-plan has landed (its start is staged, the new player not yet loaded) when the old
/// source is cut: the old Engine's failure belongs to an attempt the session has moved past.
#[test]
fn a_preset_pick_landed_before_its_picture_is_not_a_fallback_when_the_old_source_is_cut() {
    let mut rig = pictured(RelayFallback::Next);
    pick_a_preset(&mut rig);
    rig.flight.release_answers();
    assert!(land(&mut rig), "premise: the re-plan landed");
    fail_the_source(&mut rig);
    the_failure_was_not_a_fallback(&mut rig, "a closed connection after the landing");
}

/// The readout reads a held Buffering after the play's picture: the relay's starvation, once
/// [`crate::route::relay_starved`]'s bound (8 s) has passed.
fn hold_buffering(rig: &mut Rig) {
    use crate::player::readout::ReadoutEvent;
    rig.ps.step_readout(ReadoutEvent::ReleaseQueue { queued: false });
    rig.ps.step_readout(ReadoutEvent::FactsIngested(plx_playback_contract::feed::FeedRaw {
        frames: 10, ..Default::default()
    }));
    rig.ps.step_readout(ReadoutEvent::StateDerived(crate::player::PlaybackState::Buffering));
}

/// Eight seconds of silence while the pick's re-plan is in flight: the play reads Resolving (the
/// resolve is pending), so the old play's hold is not the relay's starvation.
#[test]
fn a_preset_pick_in_flight_is_not_a_fallback_when_the_old_source_starves() {
    let mut rig = pictured(RelayFallback::Next);
    pick_a_preset(&mut rig);
    hold_buffering(&mut rig);
    assert_eq!(crate::player::state(&rig.ps), crate::player::PlaybackState::Resolving, "the re-plan is pending");
    assert!(!crate::route::relay_starved(&mut rig.ps, 1_000));
    assert!(!crate::route::relay_starved(&mut rig.ps, 10_000), "past the bound: still not starved");
    rig.frame();
    the_failure_was_not_a_fallback(&mut rig, "eight seconds of silence");
}

/// The control: without a pick, the same hold IS the relay's starvation.
#[test]
fn without_a_pick_the_same_silence_is_the_relays_starvation() {
    let mut rig = pictured(RelayFallback::Next);
    hold_buffering(&mut rig);
    assert_eq!(crate::player::state(&rig.ps), crate::player::PlaybackState::Buffering, "premise");
    assert!(!crate::route::relay_starved(&mut rig.ps, 1_000));
    assert!(crate::route::relay_starved(&mut rig.ps, 10_000), "held past the bound");
}
