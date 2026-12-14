//! **The player menu's reload door over a Standard play** (`docs/pc-shader-relay.md`, "The player
//! menu's toggle", "The forced preset"): the Relay switch and the Relay preset pick re-plan a play
//! whose Engine is a live Feed one. These tests call `pump()` directly over the host sink
//! and drive the landing, resume and start doors on the relayed flight rig. The app's
//! `run_reload_door_tests` also exercises the loop's `is_started` gate.
//! The re-plan replaces the live player the way it replaces a live
//! Experimental one: the outgoing Engine is released, one new Load opens at the viewer's position,
//! and the old demuxer never reads that position. The carried-track cases supply the
//! Part's audio and subtitle streams through the metadata cache.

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
                sparse: None,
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
        plx_play_feed::ffi_host::delay_unload_for_test(0);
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

/// How long the host sink's `Unload` takes during a landing: long enough that an `Unload` on the
/// frame would show in the start's own duration, and that the release is still parked when it returns.
const UNLOAD_MS: u64 = 300;

/// One app frame: the loop's release poll (`app::run`'s `poll_player_release`: a parked Load's
/// reap, then the release machine, whose queued start launches once the off-frame `Unload` has
/// returned), then the rig's pump frame.
fn app_frame(rig: &mut Rig) {
    let _ = crate::player::reap_abandoned_load(&mut rig.pa);
    let _ = crate::player::poll_release_frame(&mut rig.ps, &mut rig.pa);
    rig.frame();
}

/// [`app_frame`]s until `done`, bounded: the `Unload` returns on its own thread.
fn app_frames_until(rig: &mut Rig, what: &str, done: impl Fn(&Rig) -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !done(rig) {
        assert!(std::time::Instant::now() < deadline, "timed out waiting for {what}");
        app_frame(rig);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

/// What the app's loop does when the re-plan lands (`app::run`, the `pump_play` arm and
/// `finish_landed_play`): the landed resume is prepared, then the start door is asked.
struct Landing {
    resume_ns: i64,
    /// `FEED_SHARED.seek_to_ns` straight after `begin_resume` (a transcode's: `disp_base` on any
    /// frame of the rebuild's flight, up to the start): what the live demuxer could read.
    target_seen_by_old_engine: i64,
    outcome: BufferfeedStartOutcome,
    /// The host sink's `Unload` count before the landing.
    unloads_before: usize,
    /// Whether the release machine held a parked release straight after the start returned, and the
    /// start returned before the host `Unload`'s [`UNLOAD_MS`] had passed: the outgoing object's
    /// `Unload` was handed off the frame (a synchronous one parks nothing and blocks the start).
    released_off_frame: bool,
    /// How long the start door's call took on the frame.
    start_took: std::time::Duration,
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
    let unloads_before = plx_play_feed::ffi_host::unload_calls_for_test();
    let resumed = if landed.resume_ns <= 0 {
        ResumeStart::Settled(ResumeOutcome::Prepared)
    } else {
        begin_resume(&mut rig.ps, &mut rig.pa, landed.resume_ns)
    };
    assert_eq!(resumed, ResumeStart::Settled(ResumeOutcome::Prepared), "a direct play's resume settles at once");
    let target_seen_by_old_engine = FEED_SHARED.seek_to_ns.load(Relaxed);
    plx_play_feed::ffi_host::delay_unload_for_test(UNLOAD_MS);
    let started = std::time::Instant::now();
    let outcome = start_playback_tracked(&mut rig.ps, &mut rig.pa);
    let start_took = started.elapsed();
    let released_off_frame = rig.pa.release_busy()
        && start_took < std::time::Duration::from_millis(UNLOAD_MS);
    Landing { resume_ns: landed.resume_ns, target_seen_by_old_engine, outcome, unloads_before, released_off_frame, start_took }
}

/// The outgoing play's server identities (the rig's route: the Part under `rig-logical`, which is
/// also its resource owner) and the position it had reached.
const OUTGOING_SESSION: &str = "rig-logical";

/// **The outgoing play is retired as every replacement retires its predecessor**: one `stopped`
/// timeline under its own session at the position it reached, its resource closed once, nothing
/// marked watched; the landed play's session is neither stopped nor closed.
fn the_outgoing_play_was_retired(rig: &Rig, how: &str) {
    crate::route::drain_scrobble();
    let landed = crate::route::sess(&rig.ps);
    assert!(!landed.is_empty() && landed != OUTGOING_SESSION, "{how}: premise: the landing has its own session, got {landed:?}");
    let requests = rig.flight.requests();
    let stopped = |session: &str| requests.iter()
        .filter(|r| r.contains("/:/timeline?") && r.contains("state=stopped")
            && r.contains(&format!("X-Plex-Session-Identifier={session}&")))
        .cloned().collect::<Vec<_>>();
    let outgoing = stopped(OUTGOING_SESSION);
    assert_eq!(outgoing.len(), 1, "{how}: one `stopped` for the outgoing play, got {outgoing:?}");
    assert!(outgoing[0].contains(&format!("time={}&", PLAYHEAD_NS / 1_000_000)),
        "{how}: at the position it reached: {}", outgoing[0]);
    assert!(stopped(&landed).is_empty(), "{how}: the landed play is not stopped");
    let closed = rig.flight.stopped();
    assert_eq!(closed.iter().filter(|s| *s == OUTGOING_SESSION).count(), 1,
        "{how}: the outgoing resource is closed once, got {closed:?}");
    // The landed play's resource is its CURRENT encoder's: a transcode's resume rebuild runs under a
    // new physical key and retires the offset-0 encoder it replaced (`install_rebase`), whose key is
    // the logical session's, exactly as every cold resume of a transcode does.
    let current = crate::route::transcode_session(&rig.ps);
    let current = if current.is_empty() { landed.clone() } else { current.to_string() };
    assert!(!closed.contains(&current), "{how}: the landed play's resource stays, got {closed:?}");
    assert!(!requests.iter().any(|r| r.contains("/:/scrobble")), "{how}: nothing is marked watched");
}

/// The checks every case makes after the landing.
fn the_new_player_replaced_the_old_one(rig: &mut Rig, landing: &Landing, paused: bool, how: &str) {
    the_new_player_replaced_the_old_one_at(rig, landing, paused, Armed::Seek, how);
}

/// How the new open reaches the playhead: a direct play's first open seeks the file there
/// (`seek_to_ns`); a transcode's encode restarts there and the feed is rebased (`disp_base`).
#[derive(Clone, Copy, PartialEq)]
enum Armed { Seek, Rebase }

fn the_new_player_replaced_the_old_one_at(rig: &mut Rig, landing: &Landing, paused: bool, armed: Armed, how: &str) {
    let old = crate::route::RouteStartAttempt::fixture();
    assert_eq!(landing.resume_ns, PLAYHEAD_NS, "{how}: the re-plan resumes at the playhead");
    assert_eq!(landing.outcome, BufferfeedStartOutcome::Deferred,
        "{how}: the start queued behind the outgoing release");
    assert!(landing.released_off_frame, "{how}: the outgoing object's `Unload` runs off the frame");
    app_frames_until(rig, "the new Load", |rig| rig.pa.active_feed_attempt().is_some_and(|a| a != old));
    let new = rig.pa.active_feed_attempt().expect("a live Engine");
    assert_ne!(new, old, "{how}: the outgoing Engine was released");
    for _ in 0..3 { app_frame(rig); }
    assert_eq!(rig.pa.active_feed_attempt(), Some(new), "{how}: exactly one new Load: no second start followed");
    assert_eq!(plx_play_feed::ffi_host::unload_calls_for_test() - landing.unloads_before, 1,
        "{how}: the outgoing object was unloaded once");
    assert_eq!(crate::route::engine_failure(&rig.ps), None, "{how}: no failure");
    assert_ne!(crate::player::state(&rig.ps), crate::player::PlaybackState::Error, "{how}: no Error");
    assert_eq!(crate::player::intended_pos_ns(&rig.ps), PLAYHEAD_NS, "{how}: the position reads the playhead, not 0");
    assert!(crate::player::duration_ns(&rig.ps).is_some_and(|d| d > 0), "{how}: a duration");
    let armed_at = match armed {
        Armed::Seek => FEED_SHARED.seek_to_ns.load(Relaxed),
        Armed::Rebase => FEED_SHARED.disp_base.load(Relaxed),
    };
    assert_eq!(armed_at, PLAYHEAD_NS, "{how}: the new open is armed at the playhead");
    assert_eq!(rig.ps.readout().paused(), paused, "{how}: the pause goal reached the new start");
    assert_eq!(rig.ps.requested_rate_permille(), RATE_NORMAL, "{how}: the speed is the play's");
    assert!(rig.pa.take_released_uri_recovery().is_none(), "{how}: no fallback");
    assert_eq!(crate::route::take_relay_notice(&mut rig.ps), None, "{how}: no relay notice");
    assert!(!crate::route::relay_spent_for_test(&rig.ps), "{how}: nothing spent from the request's catalog");
    assert_ne!(landing.target_seen_by_old_engine, PLAYHEAD_NS,
        "{how}: the old Engine's demuxer was never given the new open's target");
    the_outgoing_play_was_retired(rig, how);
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

/// What the app's loop does, frame after frame, while a re-plan whose landed resume is a
/// transcode rebuild flies (`app::run`): the frame's player pump over the still-live Engine
/// ([`app_frame`]), then the landing closure, which first drains a resume flight's landing
/// (`land_resume`, the start door on `Prepared`) and then takes the re-plan's own landing
/// (`pump_play`, then `begin_resume` at the landed resume, which answers `Pending`).
fn land_through_the_flight(rig: &mut Rig) -> Landing {
    let mut meta = plx_data::stores::metadata::MetadataStore::default();
    let since = std::time::Instant::now();
    let mut resume_ns = None;
    let mut target_seen_by_old_engine = FEED_SHARED.disp_base.load(Relaxed);
    loop {
        assert!(since.elapsed() < std::time::Duration::from_secs(15),
            "the re-plan's resume never landed through `land_resume` (resume {resume_ns:?}, phase {})",
            crate::route::control_phase_label());
        app_frame(rig);
        // What the live demuxer was given on any frame of the flight (the playhead, if ever).
        let base = FEED_SHARED.disp_base.load(Relaxed);
        if target_seen_by_old_engine != PLAYHEAD_NS { target_seen_by_old_engine = base; }
        if resume_ns.is_some() {
            if let Some(outcome) = crate::player::land_resume(&mut rig.ps, &mut rig.pa) {
                assert_eq!(outcome, ResumeOutcome::Prepared, "the rebuild at the playhead is installed");
                break;
            }
        }
        if let Some(landed) = crate::route::pump_play(&mut rig.ps, &mut meta) {
            assert!(landed.uri_offer.is_none(), "premise: a Standard (Feed) re-plan");
            assert!(crate::route::is_transcoding(&rig.ps), "premise: the Standard re-plan transcodes");
            assert_eq!(begin_resume(&mut rig.ps, &mut rig.pa, landed.resume_ns), ResumeStart::Pending,
                "a transcode's resume is a rebuild flight");
            resume_ns = Some(landed.resume_ns);
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    if target_seen_by_old_engine != PLAYHEAD_NS { target_seen_by_old_engine = FEED_SHARED.disp_base.load(Relaxed); }
    let unloads_before = plx_play_feed::ffi_host::unload_calls_for_test();
    plx_play_feed::ffi_host::delay_unload_for_test(UNLOAD_MS);
    let started = std::time::Instant::now();
    let outcome = start_playback_tracked(&mut rig.ps, &mut rig.pa);
    let start_took = started.elapsed();
    let released_off_frame = rig.pa.release_busy()
        && start_took < std::time::Duration::from_millis(UNLOAD_MS);
    Landing { resume_ns: resume_ns.expect("landed"), target_seen_by_old_engine, outcome, unloads_before, released_off_frame, start_took }
}

/// **Turning the relay Off where the Standard plan is a transcode**: the landed resume is a
/// rebuild at the playhead that flies while the relayed Engine still plays. Its landing is the
/// start's (`land_resume`), never the live Engine's pump's, and the player is replaced at the
/// playhead exactly as for a direct plan, the new open rebased there instead of seeking.
fn turning_the_relay_off_onto_a_transcode(paused: bool) {
    let (mut rig, relay) = pictured(true, paused, false);
    // A source video Standard cannot play on the set (the relay re-encodes it, so its row does not
    // ask Standard's video verdict): the Standard re-plan has the server convert it.
    rig.flight.request_the_part_of_video(&mut rig.ps, "vc1");
    let mut meta = plx_data::stores::metadata::MetadataStore::default();
    assert!(crate::route::request_viewer_reconfigure(&mut rig.ps, &mut meta,
        crate::route::ViewerReconfigure::Relay(false), Some(PLAYHEAD_NS), Some(paused)), "premise: the flip re-plans");
    let landing = land_through_the_flight(&mut rig);
    the_new_player_replaced_the_old_one_at(&mut rig, &landing, paused, Armed::Rebase, "the switch Off, transcoded");
    assert!(crate::route::is_transcoding(&rig.ps), "the new play is the transcode");
    assert!(crate::route::relayed_play(&rig.ps).is_none(), "the new play is not relayed");
    assert_eq!(crate::route::relay_toggle(&rig.ps), Some(false), "the row is offered and reads Off");
    assert!(relay.opened_at_ms().is_empty(), "the relay is not asked");
}

#[test]
fn turning_the_relay_off_onto_a_transcode_while_playing_replaces_the_player_at_the_playhead() {
    turning_the_relay_off_onto_a_transcode(false);
}

#[test]
fn turning_the_relay_off_onto_a_transcode_while_paused_replaces_the_player_at_the_playhead() {
    turning_the_relay_off_onto_a_transcode(true);
}

/// **A re-plan that lands and is not started leaves the play as it was** (brief Part B, "a re-plan
/// that lands with nothing to play"). The app's loop takes a landing whose resume is not `Prepared`
/// through `finish_landed_play(app, false)`: it rejects the pending start and never asks the start
/// door, for an Experimental play and a Standard one alike. Here the resume was prepared over the
/// live Engine (its open held) and the start is then rejected the same way: the old Engine plays
/// on, owned, and nothing the resume prepared reached its demuxer.
#[test]
fn a_landing_that_is_not_started_leaves_the_live_play_as_it_was() {
    let (mut rig, relay) = pictured(true, false, false);
    let mut meta = plx_data::stores::metadata::MetadataStore::default();
    assert!(crate::route::request_viewer_reconfigure(&mut rig.ps, &mut meta,
        crate::route::ViewerReconfigure::Relay(false), Some(PLAYHEAD_NS), Some(false)), "premise: the flip re-plans");
    let since = std::time::Instant::now();
    let landed = loop {
        assert!(since.elapsed() < std::time::Duration::from_secs(15), "the re-plan never landed");
        if let Some(r) = crate::route::pump_play(&mut rig.ps, &mut meta) { break r; }
        std::thread::sleep(std::time::Duration::from_millis(5));
    };
    let target_before = FEED_SHARED.seek_to_ns.load(Relaxed);
    assert_eq!(begin_resume(&mut rig.ps, &mut rig.pa, landed.resume_ns), ResumeStart::Settled(ResumeOutcome::Prepared));
    // `finish_landed_play(app, false)`: the start is rejected and never asked.
    let ticket = crate::route::pending_route_start().expect("the landing's start transaction");
    let _ = crate::route::reject_route_start_preparation(ticket);
    for _ in 0..3 { rig.frame(); }
    assert_eq!(rig.pa.active_feed_attempt(), Some(crate::route::RouteStartAttempt::fixture()), "the old Engine stays owned");
    assert_eq!(FEED_SHARED.seek_to_ns.load(Relaxed), target_before, "no open target reached its demuxer");
    assert_ne!(crate::player::state(&rig.ps), crate::player::PlaybackState::Error, "no Error");
    // The held target is dropped by the next start (which takes it first) or by a stop.
    let landed = crate::route::sess(&rig.ps);
    crate::player::stop_bufferfeed(&mut rig.ps, &mut rig.pa);
    assert!(rig.pa.take_owed_open().is_none(), "a stop drops the held open");
    assert!(relay.opened_at_ms().is_empty());
    // The Engine that stopped played the outgoing play: its `stopped` goes out under its own session,
    // at its position, and the landing that never started has its resource closed with it.
    crate::route::drain_scrobble();
    let requests = rig.flight.requests();
    let stopped_under = |session: &str| requests.iter().filter(|r| r.contains("/:/timeline?")
        && r.contains("state=stopped") && r.contains(&format!("X-Plex-Session-Identifier={session}&"))).count();
    assert_eq!(stopped_under(OUTGOING_SESSION), 1, "the playing Engine's play gets its `stopped`");
    assert_eq!(stopped_under(&landed), 0, "the landing that never played gets none");
    let closed = rig.flight.stopped();
    assert_eq!(closed.iter().filter(|s| *s == OUTGOING_SESSION).count(), 1, "the outgoing resource closed once, got {closed:?}");
    assert_eq!(closed.iter().filter(|s| **s == landed).count(), 1, "the unstarted landing's resource closed once, got {closed:?}");
}

/// **A transcode resume's Rebase over a live Engine is held, and sent once, after the replacement's
/// teardown** (`rebase_resumed_transcode`, `send_held_open`): nothing reaches the live feed or the
/// readout while the Engine lives; sending it moves both exactly as `rebase_transcode` would.
#[test]
fn a_transcode_resume_over_a_live_engine_is_held_for_its_successor() {
    const OFFSET_NS: i64 = 600_000_000_000;
    let (mut rig, _relay) = pictured(true, false, false);
    let base_before = FEED_SHARED.disp_base.load(Relaxed);
    let readout_before = rig.ps.readout().open_disp_base_ns();
    crate::player::rebase_resumed_transcode(&mut rig.ps, &mut rig.pa, OFFSET_NS);
    assert_eq!(FEED_SHARED.disp_base.load(Relaxed), base_before, "the live feed is not rebased");
    assert_eq!(rig.ps.readout().open_disp_base_ns(), readout_before, "the readout is not stepped");
    let held = rig.pa.take_owed_open().expect("held for the successor");
    assert!(matches!(held, plx_playback_contract::feed::FeedCommand::Rebase { playpos_ns: OFFSET_NS, disp_base: OFFSET_NS }));
    crate::player::send_held_open(&mut rig.ps, &mut rig.pa, held);
    assert_eq!(FEED_SHARED.disp_base.load(Relaxed), OFFSET_NS, "sent, the feed is rebased");
    assert_eq!(rig.ps.readout().open_disp_base_ns(), OFFSET_NS, "and the readout stepped once");
}

// ---- Integration (fix round 1): the lanes together ---------------------------------------------

/// The play on screen has shown a picture at `playhead_ns` (a new Load starts a new session, so
/// the facts the lanes' `pictured` publishes are published again).
fn show_a_picture_at(rig: &mut Rig, playhead_ns: i64) {
    FEED_SHARED.frames.store(10, Relaxed);
    FEED_SHARED.seen_frame.store(true, Release);
    FEED_SHARED.playpos_ns.store(playhead_ns, Relaxed);
    FEED_SHARED.duration_ns.store(DURATION_NS, Relaxed);
    rig.pa.publish_feed_attempt_view(&mut rig.ps);
    app_frame(rig);
    // The start's own transaction settles when its Load returns (the Load thread's time, not the
    // frame's). Until then the request door refuses a second press, as it does on the television.
    app_frames_until(rig, "the start's transaction settles", |_| crate::route::control_phase_label() == "Stable");
    assert_ne!(crate::player::state(&rig.ps), crate::player::PlaybackState::Error, "premise: the play shows a picture");
}

/// The `stopped` timelines the server has seen under `session`.
fn stopped_under(rig: &Rig, session: &str) -> Vec<String> {
    crate::route::drain_scrobble();
    rig.flight.requests().into_iter()
        .filter(|r| r.contains("/:/timeline?") && r.contains("state=stopped")
            && r.contains(&format!("X-Plex-Session-Identifier={session}&")))
        .collect()
}

/// One reload of the chain replaced the player `old`, whose play ran under the server session
/// `outgoing`, at `playhead_ns`, and left nothing behind: the old object's `Unload` ran off the
/// frame with the new start queued behind it, and the outgoing play got its one `stopped` there.
fn one_reload_replaced(rig: &mut Rig, landing: &Landing, old: crate::route::RouteStartAttempt,
    outgoing: &str, playhead_ns: i64, paused: bool, how: &str) -> crate::route::RouteStartAttempt {
    assert_eq!(landing.resume_ns, playhead_ns, "{how}: the re-plan resumes at the playhead");
    assert_eq!(landing.outcome, BufferfeedStartOutcome::Deferred,
        "{how}: the start queued behind the outgoing release");
    assert!(landing.released_off_frame, "{how}: the outgoing object's `Unload` runs off the frame");
    app_frames_until(rig, "the new Load", |rig| rig.pa.active_feed_attempt().is_some_and(|a| a != old));
    let new = rig.pa.active_feed_attempt().expect("a live Engine");
    for _ in 0..3 { app_frame(rig); }
    assert_eq!(rig.pa.active_feed_attempt(), Some(new), "{how}: exactly one new Load");
    let landed = crate::route::sess(&rig.ps);
    assert!(!landed.is_empty() && landed != outgoing, "{how}: premise: the landing has its own session, got {landed:?}");
    let stopped = stopped_under(rig, outgoing);
    assert_eq!(stopped.len(), 1, "{how}: one `stopped` for the outgoing play, got {stopped:?}");
    assert!(stopped[0].contains(&format!("time={}&", playhead_ns / 1_000_000)),
        "{how}: at the position it reached: {}", stopped[0]);
    assert!(stopped_under(rig, &landed).is_empty(), "{how}: the landed play is not stopped");
    assert_eq!(plx_play_feed::ffi_host::unload_calls_for_test() - landing.unloads_before, 1,
        "{how}: the outgoing object was unloaded once");
    assert_eq!(FEED_SHARED.seek_to_ns.load(Relaxed), playhead_ns, "{how}: the new open is armed at the playhead");
    assert_ne!(landing.target_seen_by_old_engine, playhead_ns, "{how}: the old demuxer never saw the new target");
    assert!(rig.pa.take_owed_open().is_none(), "{how}: no held open is left over");
    assert_eq!(crate::player::intended_pos_ns(&rig.ps), playhead_ns, "{how}: the position reads the playhead");
    assert_eq!(rig.ps.readout().paused(), paused, "{how}: the pause goal reached the new start");
    assert_eq!(crate::route::engine_failure(&rig.ps), None, "{how}: no failure");
    assert_ne!(crate::player::state(&rig.ps), crate::player::PlaybackState::Error, "{how}: no Error");
    assert!(rig.pa.take_released_uri_recovery().is_none(), "{how}: no fallback");
    assert_eq!(crate::route::take_relay_notice(&mut rig.ps), None, "{how}: no relay notice");
    assert!(!crate::route::relay_spent_for_test(&rig.ps), "{how}: nothing spent from the request's catalog");
    new
}

/// **The switch, the preset pick and the fallback, in one play** (integration, fix round 1; lanes
/// `relay-reload`, `relay-toggle`, `relay-preset`, `relay-fallback`). A relayed play is turned Off,
/// turned On again, paused, given another preset (its old source cut while the re-plan flies), and
/// then its source fails. Each reload replaces exactly one player at the viewer's position of that
/// moment, its `Unload` off the frame and its play retired with one `stopped` there; the preset
/// pick made while paused lands paused; the failure then goes to the next
/// player once, at the playhead, still paused, with the one notice a request owes, the relay
/// spent and not asked again, and nothing held over from the three reloads before it.
#[test]
fn off_then_on_then_a_preset_pick_then_a_failing_source_ends_on_the_next_player_with_one_notice() {
    const AT_OFF: i64 = PLAYHEAD_NS;
    const AT_ON: i64 = PLAYHEAD_NS + 61_000_000_000;
    const AT_PICK: i64 = PLAYHEAD_NS + 125_000_000_000;
    const AT_FAILURE: i64 = PLAYHEAD_NS + 190_000_000_000;
    let (mut rig, relay) = pictured(true, false, false);
    let mut meta = plx_data::stores::metadata::MetadataStore::default();
    let unloads_at_start = plx_play_feed::ffi_host::unload_calls_for_test();
    let first = crate::route::RouteStartAttempt::fixture();

    // 1. Off.
    assert!(crate::route::request_viewer_reconfigure(&mut rig.ps, &mut meta,
        crate::route::ViewerReconfigure::Relay(false), Some(AT_OFF), Some(false)), "the flip Off re-plans");
    let landing = land(&mut rig);
    let second = one_reload_replaced(&mut rig, &landing, first, OUTGOING_SESSION, AT_OFF, false, "Off");
    let second_session = crate::route::sess(&rig.ps);
    assert!(crate::route::relayed_play(&rig.ps).is_none(), "Off: not relayed");
    assert_eq!(crate::route::relay_toggle(&rig.ps), Some(false), "Off: the row is offered and reads Off");
    assert!(relay.opened_at_ms().is_empty(), "Off: the relay is not asked");

    // 2. On again, a minute later.
    show_a_picture_at(&mut rig, AT_ON);
    assert!(crate::route::request_viewer_reconfigure(&mut rig.ps, &mut meta,
        crate::route::ViewerReconfigure::Relay(true), Some(AT_ON), Some(false)), "the flip On re-plans");
    let landing = land(&mut rig);
    let third = one_reload_replaced(&mut rig, &landing, second, &second_session, AT_ON, false, "On");
    let third_session = crate::route::sess(&rig.ps);
    assert!(crate::route::relayed_play(&rig.ps).is_some(), "On: relayed");
    assert_eq!(crate::route::relay_toggle(&rig.ps), Some(true), "On: the row reads On");
    assert_eq!(relay.opened_at_ms(), vec![(AT_ON / 1_000_000) as u64], "On: one open, at the playhead");

    // 3. Paused, then a preset pick; the relay cuts the old source while the re-plan flies.
    show_a_picture_at(&mut rig, AT_PICK);
    crate::player::commit_paused(&mut rig.ps, &mut rig.pa, true);
    app_frame(&mut rig);
    assert!(rig.ps.readout().paused(), "premise: paused before the pick");
    rig.flight.hold_answers();
    assert!(crate::route::set_relay_preset(&mut rig.ps, &mut meta, RelayPreset::BB,
        Some(AT_PICK), Some(true)), "the pick re-plans");
    FEED_SHARED.demux_io_failed.store(true, Release);
    rig.frame();
    assert!(rig.pa.is_live(), "the pick: the old Engine stays owned while the re-plan flies");
    rig.flight.release_answers();
    let landing = land(&mut rig);
    let fourth = one_reload_replaced(&mut rig, &landing, third, &third_session, AT_PICK, true, "the preset pick while paused");
    let fourth_session = crate::route::sess(&rig.ps);
    assert!(crate::route::relayed_play(&rig.ps).is_some(), "the pick: still relayed");
    assert_eq!(relay.opened_at_ms(), vec![(AT_ON / 1_000_000) as u64, (AT_PICK / 1_000_000) as u64],
        "the pick: a second open, at its own playhead");

    // 4. The relayed source fails: the next player, once.
    show_a_picture_at(&mut rig, AT_FAILURE);
    assert!(rig.ps.readout().paused(), "premise: still paused");
    FEED_SHARED.demux_io_failed.store(true, Release);
    rig.frame();
    let notice = rig.pa.take_released_uri_recovery().expect("the failure is handed to the next player");
    assert_eq!(notice.attempt, fourth, "the failure is the fourth player's, not an earlier one's");
    assert_eq!(notice.offer_id, crate::route::backend_policy::OfferId::FEED_RELAY);
    assert_eq!(notice.phase, crate::route::UriFailurePhase::Runtime);
    assert_eq!(notice.known_position_ns, Some(AT_FAILURE));
    assert!(notice.viewer_paused, "the handoff keeps the viewer's pause");
    assert!(!rig.pa.is_live(), "the failed relayed Engine is released");
    assert!(rig.pa.take_released_uri_recovery().is_none(), "one handoff");
    assert!(crate::route::retry_failed_uri_after_release(&mut rig.ps, &mut meta, notice.attempt,
        notice.offer_id, notice.phase, notice.known_position_ns, notice.viewer_paused), "the same request goes on");
    let landing = land(&mut rig);
    assert_eq!(landing.resume_ns, AT_FAILURE, "the next player resumes at the playhead");
    assert!(matches!(landing.outcome, BufferfeedStartOutcome::Launched(_) | BufferfeedStartOutcome::Deferred),
        "the next player starts, got {:?}", landing.outcome);
    app_frames_until(&mut rig, "the next player's Load", |rig| rig.pa.active_feed_attempt().is_some_and(|a| a != fourth));
    for _ in 0..3 { app_frame(&mut rig); }
    assert!(crate::route::relayed_play(&rig.ps).is_none(), "the next player is not the relay");
    assert!(crate::route::relay_spent_for_test(&rig.ps), "the relay is spent for the request");
    assert_eq!(crate::route::take_relay_notice(&mut rig.ps), Some(crate::route::RelayNotice::Failed), "the one notice");
    assert_eq!(crate::route::take_relay_notice(&mut rig.ps), None, "and only one");
    assert_eq!(relay.opened_at_ms().len(), 2, "the spent relay is not asked again");
    assert_eq!(FEED_SHARED.seek_to_ns.load(Relaxed), AT_FAILURE, "the next player's open is armed at the playhead");
    assert!(rig.pa.take_owed_open().is_none(), "nothing held over from the reloads");
    assert!(rig.ps.readout().paused(), "the next player starts paused");
    assert_eq!(rig.ps.requested_rate_permille(), RATE_NORMAL, "the speed is the play's");
    assert_ne!(crate::player::state(&rig.ps), crate::player::PlaybackState::Error, "no Error");
    assert_eq!(plx_play_feed::ffi_host::unload_calls_for_test() - unloads_at_start, 4,
        "four players were released, each once: three reloads and the failed relayed one");
    // Every play a reload replaced was retired once, and none of them twice by a later reload.
    for (session, how) in [(OUTGOING_SESSION, "the first play"), (second_session.as_str(), "the play Off started"),
        (third_session.as_str(), "the play On started")] {
        assert_eq!(stopped_under(&rig, session).len(), 1, "{how}: one `stopped` in the whole chain");
    }
    // The failed relayed play ended as a play that fails ends: its own `stopped`, where it failed.
    let failed = stopped_under(&rig, &fourth_session);
    assert_eq!(failed.len(), 1, "the failed relayed play gets its one `stopped`, got {failed:?}");
    assert!(failed[0].contains(&format!("time={}&", AT_FAILURE / 1_000_000)), "at the playhead: {}", failed[0]);
    let last = crate::route::sess(&rig.ps);
    assert!(!last.is_empty() && last != fourth_session, "the next player has its own session, got {last:?}");
    assert!(stopped_under(&rig, &last).is_empty(), "the next player's play is not stopped");
    assert!(!rig.flight.requests().iter().any(|r| r.contains("/:/scrobble")), "nothing is marked watched");
}

// ---- Integration (fix round 1, review r8b): the held replaced play ------------------------------

/// The Off flip onto a transcode has landed and its resume flight is in the air: the landed
/// session, with the relayed Engine still playing the outgoing play.
fn an_off_flip_onto_a_transcode_has_landed(rig: &mut Rig, meta: &mut plx_data::stores::metadata::MetadataStore) -> String {
    rig.flight.request_the_part_of_video(&mut rig.ps, "vc1");
    assert!(crate::route::request_viewer_reconfigure(&mut rig.ps, meta,
        crate::route::ViewerReconfigure::Relay(false), Some(PLAYHEAD_NS), Some(false)), "premise: the flip re-plans");
    let since = std::time::Instant::now();
    loop {
        assert!(since.elapsed() < std::time::Duration::from_secs(15), "the re-plan never landed");
        app_frame(rig);
        if let Some(landed) = crate::route::pump_play(&mut rig.ps, meta) {
            assert!(landed.uri_offer.is_none() && crate::route::is_transcoding(&rig.ps), "premise: a transcode");
            assert_eq!(begin_resume(&mut rig.ps, &mut rig.pa, landed.resume_ns), ResumeStart::Pending,
                "premise: the resume is a rebuild flight");
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert_eq!(rig.pa.active_feed_attempt(), Some(crate::route::RouteStartAttempt::fixture()), "premise: the old Engine is live");
    let landed = crate::route::sess(&rig.ps);
    assert!(!landed.is_empty() && landed != OUTGOING_SESSION, "premise: the landing has its own session");
    landed
}

/// **An app switch while the re-plan's resume flies ends the outgoing play there** (review r8b,
/// finding 1). The suspend tears the relayed Engine down as a reload, and that Engine was the
/// last thing playing the outgoing play: the play gets its one `stopped` at the position it
/// reached and its resource closes. The landed play, restored and later stopped, then reports its
/// own `stopped` under its own session; the outgoing play is not reported a second time.
#[test]
fn an_app_switch_during_the_re_plans_resume_flight_retires_the_outgoing_play() {
    const AT_STOP: i64 = PLAYHEAD_NS + 30_000_000_000;
    let (mut rig, _relay) = pictured(true, false, false);
    let mut meta = plx_data::stores::metadata::MetadataStore::default();
    let landed = an_off_flip_onto_a_transcode_has_landed(&mut rig, &mut meta);
    crate::player::suspend_playback(&mut rig.ps, &mut rig.pa);
    assert!(!rig.pa.is_live(), "premise: the suspend released the Engine");
    let outgoing = stopped_under(&rig, OUTGOING_SESSION);
    assert_eq!(outgoing.len(), 1, "the suspend ends the outgoing play: one `stopped`, got {outgoing:?}");
    assert!(outgoing[0].contains(&format!("time={}&", PLAYHEAD_NS / 1_000_000)), "at the position it reached: {}", outgoing[0]);
    assert!(stopped_under(&rig, &landed).is_empty(), "the landed play is not stopped by a suspend");
    assert_eq!(rig.flight.stopped().iter().filter(|s| *s == OUTGOING_SESSION).count(), 1, "the outgoing resource closed once");
    assert!(!crate::route::replaced_play_held(&rig.ps), "nothing is held for a later stop to mistake for the playing play");

    // The foreground restore: the same item again at the playhead, with no Engine to replace.
    assert_eq!(begin_resume(&mut rig.ps, &mut rig.pa, PLAYHEAD_NS), ResumeStart::Pending, "the restore rebuilds the transcode");
    let since = std::time::Instant::now();
    loop {
        assert!(since.elapsed() < std::time::Duration::from_secs(15), "the restore's rebuild never landed");
        app_frame(&mut rig);
        if let Some(outcome) = crate::player::land_resume(&mut rig.ps, &mut rig.pa) {
            assert_eq!(outcome, ResumeOutcome::Prepared);
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let outcome = start_playback_tracked(&mut rig.ps, &mut rig.pa);
    assert!(matches!(outcome, BufferfeedStartOutcome::Launched(_) | BufferfeedStartOutcome::Deferred), "the restore starts, got {outcome:?}");
    app_frames_until(&mut rig, "the restored Load", |rig| rig.pa.active_feed_attempt().is_some());
    show_a_picture_at(&mut rig, AT_STOP);
    assert_eq!(crate::route::sess(&rig.ps), landed, "premise: the restored play is the landed one");
    // A transcode reports under its current encoder's id, which the resume's rebuild made from
    // the landed session's.
    let reporting = crate::route::transcode_session(&rig.ps).to_string();
    assert!(reporting.starts_with(&landed), "premise: the landed play's encoder, got {reporting:?}");
    crate::player::stop_playback(&mut rig.ps, &mut rig.pa);
    let own = stopped_under(&rig, &reporting);
    assert_eq!(own.len(), 1, "the landed play's stop reports the landed play, got {own:?}");
    assert!(own[0].contains(&format!("time={}&", AT_STOP / 1_000_000)), "at its own position: {}", own[0]);
    assert_eq!(stopped_under(&rig, OUTGOING_SESSION).len(), 1, "the outgoing play is not reported again");
    assert_eq!(rig.flight.stopped().iter().filter(|s| *s == OUTGOING_SESSION).count(), 1, "nor closed again");
}

/// **A second flip over a landing that never started closes that landing** (review r8b, finding
/// 1): the Off flip's transcode landing reserved a session and an encoder, the viewer flips On
/// again before its resume lands, and the second landing replaces the still-playing relayed
/// Engine. The outgoing play is retired once, at its position; the first landing's resources
/// close once and it gets no `stopped`, because it never played.
#[test]
fn a_second_flip_over_an_unstarted_landing_closes_that_landing() {
    let (mut rig, _relay) = pictured(true, false, false);
    let mut meta = plx_data::stores::metadata::MetadataStore::default();
    let first = an_off_flip_onto_a_transcode_has_landed(&mut rig, &mut meta);
    let first_encoder = crate::route::transcode_session(&rig.ps).to_string();
    rig.flight.request_the_part(&mut rig.ps);
    assert!(crate::route::request_viewer_reconfigure(&mut rig.ps, &mut meta,
        crate::route::ViewerReconfigure::Relay(true), Some(PLAYHEAD_NS), Some(false)), "the second flip re-plans");
    let landing = land(&mut rig);
    the_new_player_replaced_the_old_one(&mut rig, &landing, false, "the second flip");
    // The closes run off the frame, on the abandoned-plan worker: wait for the server to see them.
    rig.flight.wait_for("the unstarted landing's closes", |flight| {
        let closed = flight.stopped();
        [first.as_str(), first_encoder.as_str()].into_iter().filter(|id| !id.is_empty()).all(|id| closed.iter().any(|s| s == id))
    });
    let closed = rig.flight.stopped();
    for id in [first.as_str(), first_encoder.as_str()].into_iter().filter(|id| !id.is_empty()) {
        assert!(closed.iter().filter(|s| *s == id).count() >= 1, "the unstarted landing's {id} is closed, got {closed:?}");
    }
    assert!(stopped_under(&rig, &first).is_empty(), "the landing that never played gets no `stopped`");
}

/// **The second flip's start never waits for the unstarted landing's closes** (review r8c, finding
/// 2). Closing the landing that never started is two server round trips (its encoder's stop and its
/// resource's close) that post no timeline, so nothing has to order them behind the stop worker,
/// and the replacement start can enqueue its own retirement independently. With a server that
/// takes its time over a stop, the start still returns at once: the closes ran off the frame, on
/// the abandoned-plan worker.
#[test]
fn a_second_flip_s_start_does_not_wait_for_the_unstarted_landing_s_closes() {
    const SLOW_STOP: std::time::Duration = std::time::Duration::from_millis(700);
    let (mut rig, _relay) = pictured(true, false, false);
    let mut meta = plx_data::stores::metadata::MetadataStore::default();
    let first = an_off_flip_onto_a_transcode_has_landed(&mut rig, &mut meta);
    let first_encoder = crate::route::transcode_session(&rig.ps).to_string();
    assert!(!first_encoder.is_empty(), "premise: the unstarted landing holds an encoder to stop");
    rig.flight.request_the_part(&mut rig.ps);
    rig.flight.slow_stops(SLOW_STOP);
    assert!(crate::route::request_viewer_reconfigure(&mut rig.ps, &mut meta,
        crate::route::ViewerReconfigure::Relay(true), Some(PLAYHEAD_NS), Some(false)), "the second flip re-plans");
    let landing = land(&mut rig);
    rig.flight.slow_stops(std::time::Duration::ZERO);
    assert!(landing.start_took < SLOW_STOP / 2,
        "the start waited for the unstarted landing's server closes: it took {:?} against a {SLOW_STOP:?} stop", landing.start_took);
    the_new_player_replaced_the_old_one(&mut rig, &landing, false, "the second flip, slow stops");
    rig.flight.wait_for("the unstarted landing's encoder stop", |flight| flight.stopped().contains(&first_encoder));
    assert!(stopped_under(&rig, &first).is_empty() && stopped_under(&rig, &first_encoder).is_empty(),
        "the landing that never played gets no `stopped`");
}

/// **The re-plan's start replaces the live Engine whatever the landing's origin became** (review
/// r8b, finding 2). When the IO composition declines the URI offer a re-plan landed, the app's
/// loop hands the same request on (`route::retry_declined_uri_source`), and that retry's landing
/// is a recovery's, not the viewer's. Its start still stands over the relayed Engine the viewer's
/// flip set out to replace, and replaces it. The rig composes no URI driver, so the decline is
/// made on the Feed landing's own start transaction, through the same door.
#[test]
fn a_declined_landing_s_retry_still_replaces_the_live_player() {
    let (mut rig, _relay) = pictured(true, false, false);
    let mut meta = plx_data::stores::metadata::MetadataStore::default();
    assert!(crate::route::request_viewer_reconfigure(&mut rig.ps, &mut meta,
        crate::route::ViewerReconfigure::Relay(false), Some(PLAYHEAD_NS), Some(false)), "premise: the flip re-plans");
    let since = std::time::Instant::now();
    let landed = loop {
        assert!(since.elapsed() < std::time::Duration::from_secs(15), "the re-plan never landed");
        if let Some(r) = crate::route::pump_play(&mut rig.ps, &mut meta) { break r; }
        std::thread::sleep(std::time::Duration::from_millis(5));
    };
    assert!(crate::route::retry_declined_uri_source(&mut rig.ps, &mut meta,
        landed.route_start.expect("the landing's start transaction"),
        crate::route::backend_policy::OfferId::URI_ORIGINAL), "the declined landing's request goes on");
    let landing = land(&mut rig);
    assert_ne!(rig.ps.attempt_origin(), crate::player::attempt_metrics::Origin::ViewerReconfigure,
        "premise: the retry's landing is not the viewer's");
    the_new_player_replaced_the_old_one(&mut rig, &landing, false, "the declined landing's retry");
}

/// The flight server has no metadata. Give the resolve a cached detail for its Part,
/// with the viewer on the second audio and an embedded ASS subtitle.
fn reload_with_tracks(relayed: bool, on: bool) {
    use crate::route;
    use plx_data::metadata::{Detail, Stream};
    let (mut rig, relay) = pictured(relayed, false, relayed);
    let mut meta = plx_data::stores::metadata::MetadataStore::default();
    let audio = |id| Stream { id, index: id, codec: "ac3".into(), channels: 2, ..Default::default() };
    let detail = Detail {
        sid: route::cur_sid(&rig.ps), rk: "960001".into(),
        audio: vec![audio(1), audio(2)],
        subs: vec![Stream { id: 3, index: 3, codec: "ass".into(), ..Default::default() }],
        ..Default::default()
    };
    route::set_carried_audio_for_test(&mut rig.ps, route::CarriedAudio::from_stream(&detail.audio[1], 1));
    route::commit_subtitle_selection(&mut rig.ps, 0, 3, true);
    plx_data::metadata::install_for_test(meta.state_mut(), Some(detail));
    assert_eq!((route::cur_audio_sid(&rig.ps), route::cur_sub_sid(&rig.ps)), (2, 3));
    if relayed && on {
        assert!(route::set_relay_preset(&mut rig.ps, &mut meta, RelayPreset::BB, Some(PLAYHEAD_NS), Some(false)));
    } else {
        assert!(route::request_viewer_reconfigure(&mut rig.ps, &mut meta,
            route::ViewerReconfigure::Relay(on), Some(PLAYHEAD_NS), Some(false)));
    }
    let landing = land(&mut rig);
    the_new_player_replaced_the_old_one(&mut rig, &landing, false, "with tracks");
    assert_eq!(route::relay_toggle(&rig.ps), Some(on));
    assert_eq!(route::relayed_play(&rig.ps).is_some(), on);
    assert_eq!(relay.opened_at_ms(), if on { vec![(PLAYHEAD_NS / 1_000_000) as u64] } else { vec![] });
    assert_eq!((route::cur_audio_sid(&rig.ps), route::cur_sub_sid(&rig.ps)), (2, 3));
}

#[test]
fn relay_carried_switch_off() { reload_with_tracks(true, false); }

#[test]
fn relay_carried_switch_on() { reload_with_tracks(false, true); }

#[test]
fn relay_carried_preset() { reload_with_tracks(true, true); }

#[test]
fn reload_door_quality_change_before_landing_still_defers_the_replacement() {
    use crate::route::{self, Quality, ViewerReconfigure};
    let (mut rig, _relay) = pictured(true, false, false);
    let mut meta = plx_data::stores::metadata::MetadataStore::default();
    assert!(route::request_viewer_reconfigure(&mut rig.ps, &mut meta,
        ViewerReconfigure::Relay(false), Some(PLAYHEAD_NS), Some(false)));
    let before = route::quality();
    let change = if before == Quality::Original { Quality::Auto } else { Quality::Original };
    assert!(route::set_quality(&mut rig.ps, change));
    let landing = land(&mut rig);
    route::restore_quality(before);
    assert_eq!(landing.outcome, BufferfeedStartOutcome::Deferred);
    app_frames_until(&mut rig, "the replacement", |rig| !rig.pa.release_busy());
}

/// Unlike an unstarted landing, the first replacement here really played. Its
/// predecessor is still closing the old resource when the next start arrives.
#[test]
fn stop_chain_second_flip_starts_while_the_first_retirement_is_closing() {
    use crate::route::{self, ViewerReconfigure};
    const SLOW_STOP: std::time::Duration = std::time::Duration::from_secs(3);
    let (mut rig, _relay) = pictured(true, false, false);
    let mut meta = plx_data::stores::metadata::MetadataStore::default();
    let old = rig.pa.active_feed_attempt().unwrap();
    rig.flight.serve_during_slow_stops();
    rig.flight.slow_stops(SLOW_STOP);
    assert!(route::request_viewer_reconfigure(&mut rig.ps, &mut meta,
        ViewerReconfigure::Relay(false), Some(PLAYHEAD_NS), Some(false)));
    let off = land(&mut rig);
    assert_eq!(off.outcome, BufferfeedStartOutcome::Deferred);
    app_frames_until(&mut rig, "the Off start", |rig| {
        rig.pa.active_feed_attempt().is_some_and(|a| a != old)
    });
    let second = rig.pa.active_feed_attempt().unwrap();
    let outgoing = route::sess(&rig.ps);
    let at = PLAYHEAD_NS + 61_000_000_000;
    show_a_picture_at(&mut rig, at);
    rig.flight.wait_for("the old resource close", |f| f.stopped().iter().any(|s| s == OUTGOING_SESSION));
    assert!(!route::scrobble_settled());
    assert!(route::request_viewer_reconfigure(&mut rig.ps, &mut meta,
        ViewerReconfigure::Relay(true), Some(at), Some(false)));
    let on = land(&mut rig);
    rig.flight.slow_stops(std::time::Duration::ZERO);
    assert!(on.start_took < SLOW_STOP / 2,
        "the second start waited for the previous stop: {:?} against {SLOW_STOP:?}", on.start_took);
    one_reload_replaced(&mut rig, &on, second, &outgoing, at, false, "On");
    assert_eq!(stopped_under(&rig, OUTGOING_SESSION).len(), 1);
}
