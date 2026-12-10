//! **The player menu's reload door over a Standard play** (`docs/pc-shader-relay.md`, "The player
//! menu's toggle", "The forced preset"): the Relay switch and the Relay preset pick re-plan a play
//! whose Engine is a live Feed one. Driven the way the app's loop takes a landing (`app::run`'s
//! `pump_play`, then `begin_resume` at the landed resume, then `start_playback_tracked`, then
//! frames until the release machine has run), through the real `pump()` over the host sink on the
//! relayed flight rig. The re-plan replaces the live player the way it replaces a live
//! Experimental one: the outgoing Engine is released, one new Load opens at the viewer's position,
//! and the old demuxer never reads that position.

use super::flight_tests::Rig;
use super::*;
use plx_plex::plex::session::RelayFallback;
use std::sync::atomic::Ordering::Relaxed;
use crate::player::{begin_resume, start_playback_tracked, BufferfeedStartOutcome, ResumeOutcome, ResumeStart, RATE_NORMAL};

/// Where the viewer is: not the request's resume (0), and not the rig's own sample.
const PLAYHEAD_NS: i64 = 754_000_000_000;
const DURATION_NS: i64 = 7_200_000_000_000;

/// A relayed play that has shown its picture, at [`PLAYHEAD_NS`], paused or not, at 1.5x.
fn pictured(paused: bool) -> Rig {
    let mut rig = Rig::relayed(RelayFallback::Next);
    assert!(crate::route::is_relayed(&rig.ps), "premise: a relayed play");
    crate::route::set_relay_toggle_for_test(&mut rig.ps, Some("960001"));
    FEED_SHARED.frames.store(10, Relaxed);
    FEED_SHARED.seen_frame.store(true, Release);
    FEED_SHARED.playpos_ns.store(PLAYHEAD_NS, Relaxed);
    FEED_SHARED.duration_ns.store(DURATION_NS, Relaxed);
    rig.pa.publish_feed_attempt_view(&mut rig.ps);
    if paused {
        crate::player::commit_paused(&mut rig.ps, &mut rig.pa, true);
    }
    rig.frame();
    assert_eq!(rig.ps.readout().paused(), paused, "premise: the pause");
    rig
}

/// What the app's loop does when the re-plan lands (`app::run`, the `pump_play` arm and
/// `finish_landed_play`): the landed resume is prepared, then the start door is asked.
struct Landing {
    resume_ns: i64,
    /// `FEED_SHARED.seek_to_ns` straight after `begin_resume`: what the live demuxer could read.
    target_seen_by_old_engine: i64,
    outcome: BufferfeedStartOutcome,
}

fn land(rig: &mut Rig) -> Landing {
    let mut meta = plx_data::stores::metadata::MetadataStore::default();
    let since = std::time::Instant::now();
    let landed = loop {
        assert!(since.elapsed() < std::time::Duration::from_secs(15), "the re-plan never landed");
        if let Some(r) = crate::route::pump_play(&mut rig.ps, &mut meta) { break r; }
        std::thread::sleep(std::time::Duration::from_millis(5));
    };
    assert!(landed.uri_offer.is_none(), "premise: a Standard (Feed) re-plan");
    let before = FEED_SHARED.seek_to_ns.load(Relaxed);
    let resumed = if landed.resume_ns <= 0 {
        ResumeStart::Settled(ResumeOutcome::Prepared)
    } else {
        begin_resume(&mut rig.ps, &mut rig.pa, landed.resume_ns)
    };
    assert_eq!(resumed, ResumeStart::Settled(ResumeOutcome::Prepared), "a direct play's resume settles at once");
    let target_seen_by_old_engine = FEED_SHARED.seek_to_ns.load(Relaxed);
    let _ = before;
    let outcome = start_playback_tracked(&mut rig.ps, &mut rig.pa);
    Landing { resume_ns: landed.resume_ns, target_seen_by_old_engine, outcome }
}

/// The checks every case makes after the landing.
fn the_new_player_replaced_the_old_one(rig: &mut Rig, landing: &Landing, paused: bool, how: &str) {
    let old = crate::route::RouteStartAttempt::fixture();
    assert_eq!(landing.resume_ns, PLAYHEAD_NS, "{how}: the re-plan resumes at the playhead");
    assert!(matches!(landing.outcome, BufferfeedStartOutcome::Launched(_) | BufferfeedStartOutcome::Deferred),
        "{how}: the start replaced the live Engine, got {:?}", landing.outcome);
    rig.frames_until("the new Load", |rig| rig.pa.active_feed_attempt().is_some_and(|a| a != old));
    let new = rig.pa.active_feed_attempt().expect("a live Engine");
    assert_ne!(new, old, "{how}: the outgoing Engine was released");
    assert_eq!(crate::route::engine_failure(&rig.ps), None, "{how}: no failure");
    assert_ne!(crate::player::state(&rig.ps), crate::player::PlaybackState::Error, "{how}: no Error");
    assert_eq!(crate::player::intended_pos_ns(&rig.ps), PLAYHEAD_NS, "{how}: the position reads the playhead, not 0");
    assert!(crate::player::duration_ns(&rig.ps).is_some_and(|d| d > 0), "{how}: a duration");
    assert_eq!(FEED_SHARED.seek_to_ns.load(Relaxed), PLAYHEAD_NS, "{how}: the new open is armed at the playhead");
    assert_eq!(rig.ps.readout().paused(), paused, "{how}: the pause goal reached the new start");
    assert_eq!(rig.ps.requested_rate_permille(), RATE_NORMAL, "{how}: the speed is the play's");
    assert!(rig.pa.take_released_uri_recovery().is_none(), "{how}: no fallback");
    assert_eq!(crate::route::take_relay_notice(&mut rig.ps), None, "{how}: no relay notice");
    assert!(!crate::route::relay_spent_for_test(&rig.ps), "{how}: nothing spent from the request's catalog");
    assert_ne!(landing.target_seen_by_old_engine, PLAYHEAD_NS,
        "{how}: the old Engine's demuxer was never given the new open's target");
}

/// **Turning the relay Off on a relayed play** reloads it, not relayed, at the playhead.
fn turning_the_relay_off(paused: bool) {
    let mut rig = pictured(paused);
    let mut meta = plx_data::stores::metadata::MetadataStore::default();
    assert!(crate::route::request_viewer_reconfigure(&mut rig.ps, &mut meta,
        crate::route::ViewerReconfigure::Relay(false), Some(PLAYHEAD_NS), Some(paused)), "premise: the flip re-plans");
    let landing = land(&mut rig);
    the_new_player_replaced_the_old_one(&mut rig, &landing, paused, "the switch Off");
    assert!(crate::route::relayed_play(&rig.ps).is_none(), "the new play is not relayed");
    assert_eq!(crate::route::relay_toggle(&rig.ps), Some(false), "the row is offered and reads Off");
}

#[test]
fn turning_the_relay_off_while_playing_replaces_the_player_at_the_playhead() {
    turning_the_relay_off(false);
}

#[test]
fn turning_the_relay_off_while_paused_replaces_the_player_at_the_playhead() {
    turning_the_relay_off(true);
}
