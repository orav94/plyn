//! **The player menu's Relay preset pick** (`route::set_relay_preset`,
//! `ViewerReconfigure::RelayPreset`): a pick equal to the stored value does nothing unless it is a fixed preset the relay is not
//! playing, which re-asks; any other is
//! stored first, and then, only while the play on screen is relayed and the pick does not name the
//! preset already playing (whole names), the same title is re-planned through the menu's one
//! reload door at the viewer's position with the viewer's pause goal, speed and track picks. A
//! refused door keeps the stored value; the next resolve's snapshot hands it to the relay.
use super::test_support::*;
use super::*;
use plx_plex::plex::session::{self as session, RelayEngine, RelayPreset};

const MACHINE: &str = "machine-rp";

/// A seated owner and a registered server, with the stored preset back at Automatic. The guard
/// serialises the process-global registry and the live preference cells.
fn seated() -> (plx_base::testlock::Serial, session::TempSession, ServerId) {
    let mut ps = PlaybackSession::IDLE;
    let guard = fresh_registry(&mut ps);
    let session = session::TempSession::new("relay-preset");
    assert_eq!(session.seated("", "acct"), plx_plex::plex::grant::account_key("acct"));
    let sid = plx_plex::plex::register_for_test(MACHINE, "127.0.0.1", 32412, "tok", "cid-rp");
    restore_relay_preset(RelayPreset::Auto);
    (guard, session, sid)
}

fn tidy() {
    restore_relay_preset(RelayPreset::Auto);
    restore_relay_engine(RelayEngine::Off);
    plx_plex::plex::reset_servers_for_test();
}

/// A playing episode on `sid`, relayed with the relay's answer `playing_preset` (or not relayed
/// when `None`), with the viewer's subtitle pick (7) and speed (1.5x).
fn playing(sid: ServerId, playing_preset: Option<&str>) -> PlaybackSession {
    let mut ps = PlaybackSession::IDLE;
    let relay = playing_preset.map(|preset| super::super::RelayOutcome::Relayed(super::super::RelayedPlay {
        sparse: None,
        session: "s1".into(), preset: preset.into(), width: 3840, height: 2160,
    }));
    let plan = Plan { url: "http://192.168.1.20:8787/v1/stream/s1".into(), sub_sid: 7, relay, ..Default::default() };
    let _ = super::apply_plan(&mut ps, &mut plx_data::stores::metadata::MetadataStore::default(), plan, "rk-ep",
        CandidatePurpose::NewCandidate);
    ps.request = Some(PlaybackRequest {
        sid, rk: "rk-ep".into(), part: "/library/parts/1/1/file.mkv".into(),
        vcodec: "h264".into(), acodec: "aac".into(), title: "Episode".into(), ctx: String::new(),
        preview: false, live: None, version: None, show_rk: "show-1".into(), adopted_play_queue: None,
    });
    let _ = settle_pending_native_start(&mut ps, RouteStartResult::Started);
    ps.requested_rate_permille = 1500;
    assert_eq!(relayed_play(&ps).map(|r| r.preset.as_str()), playing_preset, "premise");
    ps
}

/// The re-plan's resolve worker (nothing answers at the registered address) is joined and its play
/// withdrawn, so the next test starts with no play pending.
fn finish(ps: &mut PlaybackSession) {
    cancel_play(ps);
    assert!(wait_resolve_workers_for_test(std::time::Duration::from_secs(15)), "the resolve worker ended");
}

/// Asserts that `pick` was refused as a re-plan: the playing title's request is untouched and no
/// new request was begun.
fn no_replan(ps: &mut PlaybackSession, pick: RelayPreset) {
    let mut meta = plx_data::stores::metadata::MetadataStore::default();
    let before = ps.request.clone();
    let metric = ps.metric_request();
    assert!(!set_relay_preset(ps, &mut meta, pick, Some(42_000_000_000), Some(false)), "{pick:?}");
    assert_eq!(ps.request, before, "{pick:?}: the playing title's request is untouched");
    assert_eq!(ps.metric_request(), metric, "{pick:?}: no new request was begun");
}

/// **A new preset on a relayed play** is stored and re-plans the same title at the viewer's
/// position, paused if they were, at their speed, with their subtitle pick; the snapshot the
/// re-plan reads hands the new preset to the relay.
#[test]
fn a_new_preset_on_a_relayed_play_is_stored_and_reloads_where_the_viewer_was() {
    let (_g, _session, sid) = seated();
    let mut ps = playing(sid, Some("A+A"));
    let mut meta = plx_data::stores::metadata::MetadataStore::default();
    assert!(set_relay_preset(&mut ps, &mut meta, RelayPreset::BB, Some(42_000_000_000), Some(true)));
    assert_eq!(relay_preset(), RelayPreset::BB, "stored");
    assert_eq!(ps.request.as_ref().map(|r| r.rk.as_str()), Some("rk-ep"), "the same title");
    assert_eq!(ps.requested_resume_ns, 42_000_000_000, "at the viewer's position");
    assert_eq!(ps.reconfigure_pause_goal(), Some(true), "a paused viewer stays paused");
    assert_eq!(ps.requested_rate_permille, 1500, "the speed is kept");
    assert_eq!(ps.carried_selection.map(|pick| pick.sub_sid), Some(7), "the subtitle pick rides the re-plan");
    restore_relay_engine(RelayEngine::On);
    let env = ResolveEnv::snapshot(&ps, meta.view(), sid, "rk-ep");
    assert_eq!(env.relay.on().map(|on| on.preset), Some(RelayPreset::BB), "the re-plan asks the relay for B+B");
    finish(&mut ps);
    tidy();
}

/// **A pick equal to the stored value** does nothing where it would change nothing: Automatic on
/// Automatic, a fixed preset the relay is already playing, and any pick on a play that is not
/// relayed.
#[test]
fn a_pick_equal_to_the_stored_value_does_nothing() {
    let (_g, _session, sid) = seated();
    let mut ps = playing(sid, Some("A+A"));
    no_replan(&mut ps, RelayPreset::Auto);
    let mut ps = playing(sid, Some("C+A"));
    restore_relay_preset(RelayPreset::CA);
    no_replan(&mut ps, RelayPreset::CA);
    let mut ps = playing(sid, None);
    no_replan(&mut ps, RelayPreset::CA);
    assert_eq!(relay_preset(), RelayPreset::CA);
    tidy();
}

/// **A fixed pick equal to the stored value while another preset plays** re-asks the relay. The two
/// differ after a pick the busy door stored without a reload (or a relay that ignored the word):
/// the row reads `C+A · A+A`, and picking C+A again must not be a dead press (integration review,
/// round final).
#[test]
fn a_stored_pick_the_relay_is_not_playing_reloads_when_picked_again() {
    let (_g, _session, sid) = seated();
    let mut ps = playing(sid, Some("A+A"));
    restore_relay_preset(RelayPreset::CA);
    let mut meta = plx_data::stores::metadata::MetadataStore::default();
    assert!(set_relay_preset(&mut ps, &mut meta, RelayPreset::CA, Some(42_000_000_000), Some(false)),
        "stored C+A, playing A+A: the pick reloads");
    assert_eq!(relay_preset(), RelayPreset::CA, "still stored");
    assert_eq!(ps.requested_resume_ns, 42_000_000_000, "at the viewer's position");
    finish(&mut ps);
    tidy();
}

/// **A fixed pick naming the preset already playing** is stored but asks the relay for nothing;
/// the names compare whole, so `A` on a play of `A+A` re-plans.
#[test]
fn a_pick_naming_the_playing_preset_is_stored_without_a_reload_and_names_compare_whole() {
    let (_g, _session, sid) = seated();
    let mut ps = playing(sid, Some("A+A"));
    no_replan(&mut ps, RelayPreset::AA);
    assert_eq!(relay_preset(), RelayPreset::AA, "stored");
    let mut meta = plx_data::stores::metadata::MetadataStore::default();
    assert!(set_relay_preset(&mut ps, &mut meta, RelayPreset::A, Some(1_000_000_000), Some(false)), "A is not A+A");
    assert_eq!(relay_preset(), RelayPreset::A);
    finish(&mut ps);
    tidy();
}

/// **Back to Automatic always re-asks** the relay, even when its own choice would be the preset
/// playing: the choice rule is the relay's.
#[test]
fn a_fixed_preset_back_to_automatic_reloads() {
    let (_g, _session, sid) = seated();
    restore_relay_preset(RelayPreset::AA);
    let mut ps = playing(sid, Some("A+A"));
    let mut meta = plx_data::stores::metadata::MetadataStore::default();
    assert!(set_relay_preset(&mut ps, &mut meta, RelayPreset::Auto, Some(5_000_000_000), Some(false)));
    assert_eq!(relay_preset(), RelayPreset::Auto);
    assert_eq!(ps.requested_resume_ns, 5_000_000_000);
    finish(&mut ps);
    tidy();
}

/// **A play that is not relayed** stores the pick for the next play and reloads nothing; the
/// reconfigure door refuses the change by itself too.
#[test]
fn a_pick_on_a_play_that_is_not_relayed_is_stored_without_a_reload() {
    let (_g, _session, sid) = seated();
    let mut ps = playing(sid, None);
    no_replan(&mut ps, RelayPreset::BB);
    assert_eq!(relay_preset(), RelayPreset::BB, "stored for the next play");
    let mut meta = plx_data::stores::metadata::MetadataStore::default();
    assert!(!request_viewer_reconfigure(&mut ps, &mut meta, ViewerReconfigure::RelayPreset(RelayPreset::C),
        Some(1), Some(false)), "the door refuses a play with no preset");
    tidy();
}

/// **A busy door** (a route transition still owns the player) refuses the re-plan; the pick stays
/// stored and the play on screen is left as it is.
#[test]
fn a_pick_while_the_door_is_busy_is_stored_and_the_play_left_alone() {
    let (_g, _session, sid) = seated();
    let mut ps = playing(sid, Some("A+A"));
    PLAYER_CONTROL.lock().unwrap_or_else(|e| e.into_inner()).phase = ControlPhase::Applying(1);
    no_replan(&mut ps, RelayPreset::CA);
    assert_eq!(relay_preset(), RelayPreset::CA, "stored all the same");
    PLAYER_CONTROL.lock().unwrap_or_else(|e| e.into_inner()).phase = ControlPhase::Stable;
    tidy();
}
