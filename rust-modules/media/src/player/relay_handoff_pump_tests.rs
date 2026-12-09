//! **A relayed play that fails goes to the next player**, driven through the real `pump()` over the
//! host sink on a relayed flight rig (`FlightRig::start_relayed`): the source's failure reaches the
//! recovery ladder, whose `NextPlayer` answer the pump finishes (`finish_open_recovery`) by
//! releasing the Engine and leaving the released-attempt notice the app's drain re-resolves
//! (`hand_failed_relay_to_next_player`). What the notice carries is what the retry resumes from.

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
