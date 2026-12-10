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
use std::sync::{Arc, Mutex};
use crate::route::{RelayAccepted, RelayAnswer, RelayOpenRequest, RelayOpener, RelayPort};
use plx_plex::plex::session::{self as session, RelayChoiceEntry, RelayEngine, RelayPreset};
use crate::player::{begin_resume, start_playback_tracked, BufferfeedStartOutcome, ResumeOutcome, ResumeStart, RATE_NORMAL};

/// Where the viewer is: not the request's resume (0), and not the rig's own sample.
const PLAYHEAD_NS: i64 = 754_000_000_000;
const DURATION_NS: i64 = 7_200_000_000_000;

/// The relay the re-plan asks: it records each `open` and answers it accepted, at a stream the
/// rig's loopback server serves.
struct FixedRelay {
    answer: RelayAnswer,
    asked: Mutex<Vec<RelayOpenRequest>>,
}

impl RelayOpener for FixedRelay {
    fn open(&self, request: &RelayOpenRequest) -> RelayAnswer {
        self.asked.lock().unwrap().push(request.clone());
        self.answer.clone()
    }
}

/// **The relay switched On for the seated profile**, the way the re-plan's snapshot
/// (`ResolveEnv::snapshot`) reads it: the live switch, the stored address, the seated profile's
/// (seeded, empty) remembered choices, and the composition's port. No library is selected, so the
/// relay takes the title only where the Relay row's flip chose it for the show. Put back on drop.
struct RelayOn {
    _session: session::TempSession,
    relay: Arc<FixedRelay>,
}

impl RelayOn {
    /// `chosen`: the show is already remembered as relayed (a relayed play the viewer turned On).
    fn install(rig: &mut Rig, chosen: bool) -> RelayOn {
        let stored = session::TempSession::new("relay-reload");
        let _ = stored.seated("", "acct");
        let items = if chosen {
            vec![RelayChoiceEntry { machine_id: "flight-rig".into(), rating_key: "960001".into(),
                relay: Some(session::RelayChoice::Relay), extensions: Default::default() }]
        } else {
            Vec::new()
        };
        let list = session::prefs::ProfileList {
            user: String::new(), account: plx_plex::plex::grant::account_key("acct"), items, ..Default::default()
        };
        crate::route::seed_memory_for_test::<RelayChoiceEntry>(&session::Session {
            client_id: "cid-rr".into(), account_token: "acct".into(),
            prefs: session::Preferences { relay_choices: vec![list], ..Default::default() },
            ..Default::default()
        });
        assert!(session::set_relay_address("192.168.1.20"), "premise: an address");
        crate::route::restore_relay_engine(RelayEngine::On);
        crate::route::restore_relay_preset(RelayPreset::Auto);
        let relay = Arc::new(FixedRelay {
            answer: RelayAnswer::Accepted(RelayAccepted {
                url: format!("http://127.0.0.1:{}/v1/stream/rig-relay-2.mkv", rig.flight.port()),
                session: "rig-relay-2".into(), width: 3840, height: 2160, preset: "A+A".into(),
            }),
            asked: Mutex::new(Vec::new()),
        });
        rig.ps.install_relay_port(RelayPort::new(relay.clone()));
        RelayOn { _session: stored, relay }
    }

    /// The `start_ms` of every `open` the relay was sent.
    fn opened_at_ms(&self) -> Vec<u64> {
        self.relay.asked.lock().unwrap().iter().map(|r| r.start_ms).collect()
    }
}

impl Drop for RelayOn {
    fn drop(&mut self) {
        crate::route::restore_relay_engine(RelayEngine::Off);
        crate::route::restore_relay_preset(RelayPreset::Auto);
        crate::route::unseed_memory_for_test::<RelayChoiceEntry>();
    }
}

/// A play that has shown its picture, at [`PLAYHEAD_NS`], paused or not, relayed or not, with the
/// Relay row offered and the relay On.
fn pictured(relayed: bool, paused: bool, chosen: bool) -> (Rig, RelayOn) {
    let mut rig = if relayed { Rig::relayed(RelayFallback::Next) } else { Rig::direct(0) };
    if !relayed {
        rig.flight.request_the_part(&mut rig.ps);
        rig.pa.bind_feed_attempt(crate::route::RouteStartAttempt::fixture(), 0);
    }
    assert_eq!(crate::route::is_relayed(&rig.ps), relayed, "premise: relayed or not");
    let relay = RelayOn::install(&mut rig, chosen);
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
    (rig, relay)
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

/// **Turning the relay Off on a relayed play** reloads it, not relayed, at the playhead; the relay
/// is not asked, and the row stays, reading Off.
fn turning_the_relay_off(paused: bool) {
    let (mut rig, relay) = pictured(true, paused, false);
    let mut meta = plx_data::stores::metadata::MetadataStore::default();
    assert!(crate::route::request_viewer_reconfigure(&mut rig.ps, &mut meta,
        crate::route::ViewerReconfigure::Relay(false), Some(PLAYHEAD_NS), Some(paused)), "premise: the flip re-plans");
    let landing = land(&mut rig);
    the_new_player_replaced_the_old_one(&mut rig, &landing, paused, "the switch Off");
    assert!(crate::route::relayed_play(&rig.ps).is_none(), "the new play is not relayed");
    assert_eq!(crate::route::relay_toggle(&rig.ps), Some(false), "the row is offered and reads Off");
    assert!(relay.opened_at_ms().is_empty(), "the relay is not asked");
}

#[test]
fn turning_the_relay_off_while_playing_replaces_the_player_at_the_playhead() {
    turning_the_relay_off(false);
}

#[test]
fn turning_the_relay_off_while_paused_replaces_the_player_at_the_playhead() {
    turning_the_relay_off(true);
}

/// **Turning the relay On on a play that is not relayed**, the relay accepting, reloads it relayed
/// at the playhead, and the `open` tells the relay where the viewer is.
fn turning_the_relay_on(paused: bool) {
    let (mut rig, relay) = pictured(false, paused, false);
    let mut meta = plx_data::stores::metadata::MetadataStore::default();
    assert!(crate::route::request_viewer_reconfigure(&mut rig.ps, &mut meta,
        crate::route::ViewerReconfigure::Relay(true), Some(PLAYHEAD_NS), Some(paused)), "premise: the flip re-plans");
    let landing = land(&mut rig);
    the_new_player_replaced_the_old_one(&mut rig, &landing, paused, "the switch On");
    assert!(crate::route::url(&rig.ps).ends_with("/v1/stream/rig-relay-2.mkv"), "the new Load plays the relay's stream");
    assert_eq!(crate::route::relayed_play(&rig.ps).map(|p| p.preset.as_str()), Some("A+A"), "the new play is relayed");
    assert_eq!(crate::route::relay_toggle(&rig.ps), Some(true), "the row is offered and reads On");
    assert_eq!(relay.opened_at_ms(), vec![(PLAYHEAD_NS / 1_000_000) as u64], "one open, at the playhead");
}

#[test]
fn turning_the_relay_on_while_playing_replaces_the_player_at_the_playhead() {
    turning_the_relay_on(false);
}

#[test]
fn turning_the_relay_on_while_paused_replaces_the_player_at_the_playhead() {
    turning_the_relay_on(true);
}

/// **A Relay preset pick on a relayed play**, its old source cut while the re-plan flies (the relay
/// ends the old session when it answers the new `open`), replaces the player at the playhead, still
/// relayed, and the `open` carries the playhead and the preset.
fn picking_a_preset(paused: bool) {
    let (mut rig, relay) = pictured(true, paused, true);
    let mut meta = plx_data::stores::metadata::MetadataStore::default();
    rig.flight.hold_answers();
    assert!(crate::route::set_relay_preset(&mut rig.ps, &mut meta, RelayPreset::BB,
        Some(PLAYHEAD_NS), Some(paused)), "premise: the pick re-plans");
    FEED_SHARED.demux_io_failed.store(true, Release);
    rig.frame();
    assert!(rig.pa.is_live(), "premise: the old Engine stays owned while the re-plan flies");
    rig.flight.release_answers();
    let landing = land(&mut rig);
    the_new_player_replaced_the_old_one(&mut rig, &landing, paused, "a preset pick");
    assert!(crate::route::relayed_play(&rig.ps).is_some(), "the new play is relayed");
    assert_eq!(crate::route::relay_toggle(&rig.ps), Some(true), "the row is offered and reads On");
    assert_eq!(relay.opened_at_ms(), vec![(PLAYHEAD_NS / 1_000_000) as u64], "one open, at the playhead");
}

#[test]
fn a_preset_pick_while_playing_replaces_the_player_at_the_playhead() {
    picking_a_preset(false);
}

#[test]
fn a_preset_pick_while_paused_replaces_the_player_at_the_playhead() {
    picking_a_preset(true);
}
