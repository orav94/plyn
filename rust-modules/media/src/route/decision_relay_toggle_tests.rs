//! **The player menu's Relay row** (`route::relay_toggle`, `ViewerReconfigure::Relay`): the flip is
//! the menu's one reload door, so it re-plans the same title at the viewer's position with the
//! viewer's pause goal, speed and track picks; it is refused where the resolve offered no row and
//! where it would change nothing; it is remembered for the show in the SEATED profile's
//! `relay_choices`, and the snapshot reads only that profile's choices on the play's server.
use super::test_support::*;
use super::*;
use plx_plex::plex::session::prefs::ProfileList;
use plx_plex::plex::session::{self as session, Preferences, RelayChoice, RelayChoiceEntry, Session};

const MACHINE: &str = "machine-rt";
const SHOW: &str = "show-1";

fn record_with(lists: Vec<ProfileList<RelayChoiceEntry>>) -> Session {
    Session {
        client_id: "cid-1".into(),
        account_token: "acct".into(),
        prefs: Preferences { relay_choices: lists, ..Default::default() },
        ..Default::default()
    }
}

fn list(user: &str, items: Vec<RelayChoiceEntry>) -> ProfileList<RelayChoiceEntry> {
    let account = plx_plex::plex::grant::account_key("acct");
    ProfileList { user: user.into(), account, items, ..Default::default() }
}

/// A seated owner, a registered server and an empty (but seeded) mirror. The guard serialises the
/// process-global registry and mirror.
fn seated() -> (plx_base::testlock::Serial, session::TempSession, ServerId) {
    let mut ps = PlaybackSession::IDLE;
    let guard = fresh_registry(&mut ps);
    let session = session::TempSession::new("relay-toggle");
    assert_eq!(session.seated("", "acct"), plx_plex::plex::grant::account_key("acct"));
    let sid = plx_plex::plex::register_for_test(MACHINE, "127.0.0.1", 32411, "tok", "cid-rt");
    seed_memory_for_test::<RelayChoiceEntry>(&record_with(Vec::new()));
    (guard, session, sid)
}

fn tidy() {
    plx_plex::plex::reset_servers_for_test();
    unseed_memory_for_test::<RelayChoiceEntry>();
}

fn choice_of(sid: ServerId, rating_key: &str) -> Option<RelayChoice> {
    recalled_relay_choices(sid).into_iter().find(|e| e.rating_key == rating_key).and_then(|e| e.relay)
}

/// A playing episode of [`SHOW`] on `sid`, relayed or not, with the Relay row offered, the viewer's
/// subtitle pick (7) and speed (1.5x).
fn playing(sid: ServerId, relayed: bool) -> PlaybackSession {
    let mut ps = PlaybackSession::IDLE;
    let relay = relayed.then(|| super::super::RelayOutcome::Relayed(super::super::RelayedPlay {
        sparse: None,
        session: "s1".into(), preset: "a".into(), width: 3840, height: 2160,
    }));
    let plan = Plan { url: "http://192.168.1.20:8787/v1/stream/s1".into(), sub_sid: 7, relay, ..Default::default() };
    let _ = super::apply_plan(&mut ps, &mut plx_data::stores::metadata::MetadataStore::default(), plan, "rk-ep",
        CandidatePurpose::NewCandidate);
    ps.request = Some(PlaybackRequest {
        sid, rk: "rk-ep".into(), part: "/library/parts/1/1/file.mkv".into(),
        vcodec: "h264".into(), acodec: "aac".into(), title: "Episode".into(), ctx: String::new(),
        preview: false, live: None, version: None, show_rk: SHOW.into(), adopted_play_queue: None,
    });
    // The route start the plan staged has settled: the title is playing.
    let _ = settle_pending_native_start(&mut ps, RouteStartResult::Started);
    ps.requested_rate_permille = 1500;
    set_relay_toggle_for_test(&mut ps, Some(SHOW));
    assert_eq!(is_relayed(&ps), relayed, "premise");
    ps
}

/// The flip's resolve worker (nothing answers at the registered address) is joined and its play
/// withdrawn, so the next test starts with no play pending.
fn finish(ps: &mut PlaybackSession) {
    cancel_play(ps);
    assert!(wait_resolve_workers_for_test(std::time::Duration::from_secs(15)), "the resolve worker ended");
}

/// Supply the worker's outcome and then the engine's, with a drain on both sides
/// of confirmation. A plan by itself has not played anything yet.
fn land_flip(ps: &mut PlaybackSession, meta: &mut plx_data::stores::metadata::MetadataStore,
    sid: ServerId, relayed: bool, result: RouteStartResult) {
    let relay = relayed.then(|| super::super::RelayOutcome::Relayed(super::super::RelayedPlay {
        sparse: None,
        session: "s2".into(), preset: "A".into(), width: 3840, height: 2160,
    }));
    let (playing, _) = plx_data::metadata::playing_version_from(sid, "rk-ep", None, None);
    let plan = Plan { sid, url: "http://fixture.invalid/ep.mkv".into(), relay,
        playing: Some(playing), ..Default::default() };
    super::apply_plan(ps, meta, plan, "rk-ep", CandidatePurpose::NewCandidate).unwrap();
    spend_confirmed_picks(ps, meta);
    assert_eq!(choice_of(sid, SHOW), None, "the engine has not confirmed the start");
    settle_pending_native_start(ps, result);
    spend_confirmed_picks(ps, meta);
}

#[test]
fn a_flip_that_is_cancelled_declined_or_fails_to_start_remembers_nothing() {
    let (_g, _session, sid) = seated();
    let mut meta = plx_data::stores::metadata::MetadataStore::default();
    for landing in [None, Some((false, RouteStartResult::Started)), Some((true, RouteStartResult::StartFailed))] {
        let mut ps = playing(sid, false);
        assert!(request_viewer_reconfigure(&mut ps, &mut meta, ViewerReconfigure::Relay(true), Some(0), Some(false)));
        if let Some((relayed, result)) = landing { land_flip(&mut ps, &mut meta, sid, relayed, result); }
        finish(&mut ps);
        assert_eq!(choice_of(sid, SHOW), None, "{landing:?}");
    }
    tidy();
}

#[test]
fn a_pending_flip_refuses_only_another_flip() {
    let (_g, _session, sid) = seated();
    let mut ps = playing(sid, true);
    let mut meta = plx_data::stores::metadata::MetadataStore::default();
    let ask = |ps: &mut PlaybackSession, meta: &mut _, edit| {
        request_viewer_reconfigure(ps, meta, edit, Some(1), Some(false))
    };
    assert!(ask(&mut ps, &mut meta, ViewerReconfigure::Relay(false)));
    let gen = resolve_gen();
    assert!(relay_toggle_pending(&ps));
    assert!(relay_toggle_pending(&ps.publication()));
    assert_eq!(relay_toggle(&ps), Some(true));
    assert!(!ask(&mut ps, &mut meta, ViewerReconfigure::Relay(false)));
    assert_eq!(resolve_gen(), gen);
    assert!(ask(&mut ps, &mut meta, ViewerReconfigure::Speed(1000)));
    assert!(!relay_toggle_pending(&ps));
    assert_ne!(resolve_gen(), gen);
    finish(&mut ps);
    assert_eq!(choice_of(sid, SHOW), None);
    tidy();
}

/// **Turning the relay off on a relayed play** re-plans the same title at the viewer's position,
/// paused if they were, at their speed, with their subtitle pick; it remembers "never" for the
/// show, and the new request's catalog asks the relay afresh (nothing is spent by the flip).
#[test]
fn turning_the_relay_off_reloads_where_the_viewer_was_and_remembers_never() {
    let (_g, _session, sid) = seated();
    let mut ps = playing(sid, true);
    assert_eq!(relay_toggle(&ps), Some(true), "the row reads On");
    let mut meta = plx_data::stores::metadata::MetadataStore::default();
    assert!(request_viewer_reconfigure(&mut ps, &mut meta, ViewerReconfigure::Relay(false), Some(42_000_000_000), Some(true)));
    assert_eq!(ps.request.as_ref().map(|r| r.rk.as_str()), Some("rk-ep"), "the same title");
    assert_eq!(ps.requested_resume_ns, 42_000_000_000, "at the viewer's position");
    assert_eq!(ps.reconfigure_pause_goal(), Some(true), "a paused viewer stays paused");
    assert_eq!(ps.requested_rate_permille, 1500, "the speed is kept");
    assert_eq!(ps.carried_selection.map(|pick| pick.sub_sid), Some(7), "the subtitle pick rides the re-plan");
    assert!(!ps.backend_policy.as_ref().is_some_and(|p| p.relay_spent()), "the flip spends no relay offer");
    assert_eq!(choice_of(sid, SHOW), None, "the press only changes the resolve snapshot");
    land_flip(&mut ps, &mut meta, sid, false, RouteStartResult::Started);
    assert_eq!(choice_of(sid, SHOW), Some(RelayChoice::Never), "remembered for the show");
    finish(&mut ps);
    tidy();
}

/// **Turning the relay on after it failed earlier in this play asks it afresh** (review R1-1). The
/// failure spent the relay for the play request (`BackendPolicy::relay_failed`), and that request's
/// own retries do not ask it again; the viewer's flip is a NEW request (`begin_attempt` drops the
/// spent catalog and the owed notice), so the re-plan's snapshot is captured with
/// `env.relay_refused` false (it is read from `ps.backend_policy`, which is empty here).
#[test]
fn turning_the_relay_on_after_it_failed_in_this_play_asks_it_afresh() {
    let (_g, _session, sid) = seated();
    let mut ps = playing(sid, true);
    // The relayed play failed; its retry landed on Standard with the same selection, so the
    // request's catalog, with the relay spent, is the one the session holds.
    ps.note_relay_failure();
    assert!(ps.backend_policy.as_ref().is_some_and(|p| p.relay_spent()), "premise: the relay is spent");
    let _ = super::apply_plan(&mut ps, &mut plx_data::stores::metadata::MetadataStore::default(),
        Plan { url: "http://fixture.invalid/ep.mkv".into(), sub_sid: 7, ..Default::default() }, "rk-ep",
        CandidatePurpose::ReopenCurrent);
    let _ = settle_pending_native_start(&mut ps, RouteStartResult::Started);
    set_relay_toggle_for_test(&mut ps, Some(SHOW));
    assert!(!is_relayed(&ps), "premise: the play went on without the relay");
    assert!(ps.backend_policy.as_ref().is_some_and(|p| p.relay_spent()), "premise: still spent after the landing");
    assert_eq!(relay_toggle(&ps), Some(false), "the row is offered and reads Off");
    let mut meta = plx_data::stores::metadata::MetadataStore::default();
    assert!(request_viewer_reconfigure(&mut ps, &mut meta, ViewerReconfigure::Relay(true), Some(9_000_000_000), Some(false)));
    assert!(!ps.backend_policy.as_ref().is_some_and(|p| p.relay_spent()),
        "the flip's resolve was captured with the relay unspent: env.relay_refused is false, the relay is asked");
    assert_eq!(take_relay_notice(&mut ps), None, "the failed play's notice is not owed again by the flip");
    assert_eq!(choice_of(sid, SHOW), None, "the press only changes the resolve snapshot");
    land_flip(&mut ps, &mut meta, sid, true, RouteStartResult::Started);
    assert_eq!(choice_of(sid, SHOW), Some(RelayChoice::Relay));
    finish(&mut ps);
    tidy();
}

/// **Turning the relay on for a play that is not relayed** re-plans the same way and remembers
/// "relay" for the show.
#[test]
fn turning_the_relay_on_reloads_where_the_viewer_was_and_remembers_relay() {
    let (_g, _session, sid) = seated();
    let mut ps = playing(sid, false);
    assert_eq!(relay_toggle(&ps), Some(false), "the row reads Off");
    let mut meta = plx_data::stores::metadata::MetadataStore::default();
    assert!(request_viewer_reconfigure(&mut ps, &mut meta, ViewerReconfigure::Relay(true), Some(9_000_000_000), Some(false)));
    assert_eq!(ps.requested_resume_ns, 9_000_000_000);
    assert_eq!(ps.reconfigure_pause_goal(), Some(false));
    assert_eq!(ps.requested_rate_permille, 1500);
    assert_eq!(ps.carried_selection.map(|pick| pick.sub_sid), Some(7));
    assert_eq!(choice_of(sid, SHOW), None, "the press only changes the resolve snapshot");
    land_flip(&mut ps, &mut meta, sid, true, RouteStartResult::Started);
    assert_eq!(choice_of(sid, SHOW), Some(RelayChoice::Relay));
    finish(&mut ps);
    tidy();
}

/// A flip is refused, before anything is retired or remembered, where the resolve offered no row
/// and where it asks for what is already playing; a preview and an unknown position are refused too.
#[test]
fn a_flip_without_a_row_or_to_the_same_state_is_refused_and_remembers_nothing() {
    let (_g, _session, sid) = seated();
    let mut meta = plx_data::stores::metadata::MetadataStore::default();
    let refused = |ps: &mut PlaybackSession, meta: &mut plx_data::stores::metadata::MetadataStore, on, pos| {
        let before = ps.request.clone();
        let metric = ps.metric_request();
        assert!(!request_viewer_reconfigure(ps, meta, ViewerReconfigure::Relay(on), pos, Some(false)), "{on} {pos:?}");
        assert_eq!(ps.request, before, "the playing title's request is untouched");
        assert_eq!(ps.metric_request(), metric, "no new request was begun");
    };
    let mut relayed = playing(sid, true);
    refused(&mut relayed, &mut meta, true, Some(1));
    let mut direct = playing(sid, false);
    refused(&mut direct, &mut meta, false, Some(1));
    refused(&mut direct, &mut meta, true, None);
    set_relay_toggle_for_test(&mut direct, None);
    assert_eq!(relay_toggle(&direct), None, "no row");
    refused(&mut direct, &mut meta, true, Some(1));
    let mut preview = playing(sid, false);
    preview.preview = true;
    refused(&mut preview, &mut meta, true, Some(1));
    assert_eq!(choice_of(sid, SHOW), None, "nothing was remembered");
    tidy();
}

/// **The snapshot reads the seated profile's choices on the play's server, and only those**: a
/// profile switch does not carry another profile's choice, another server's entries are not
/// listed, and an unseated boot reads none; a flip is written to the seated profile's list.
#[test]
fn the_snapshot_reads_only_the_seated_profiles_choices() {
    let (_g, session, sid) = seated();
    let stamp = plx_plex::plex::grant::account_key("acct");
    let file = record_with(vec![
        list("", vec![
            RelayChoiceEntry::new(MACHINE, SHOW, Some(RelayChoice::Relay)),
            RelayChoiceEntry::new("machine-other", "show-2", Some(RelayChoice::Never)),
        ]),
        list("kid", vec![RelayChoiceEntry::new(MACHINE, SHOW, Some(RelayChoice::Never))]),
    ]);
    seed_memory_for_test::<RelayChoiceEntry>(&file);
    assert_eq!(recalled_relay_choices(sid), vec![RelayChoiceEntry::new(MACHINE, SHOW, Some(RelayChoice::Relay))],
        "the owner's choice on this server, not another server's");
    assert_eq!(session.seated("kid", "acct"), stamp);
    assert_eq!(choice_of(sid, SHOW), Some(RelayChoice::Never), "the kid reads their own");
    assert!(memory::remember_relay_choice(sid, "show-3", RelayChoice::Relay));
    assert_eq!(choice_of(sid, "show-3"), Some(RelayChoice::Relay));
    assert_eq!(session.seated("", "acct"), stamp);
    assert_eq!(choice_of(sid, SHOW), Some(RelayChoice::Relay), "the switch back reads the owner's again");
    assert_eq!(choice_of(sid, "show-3"), None, "the kid's flip is not the owner's");
    session.watching("");
    assert!(recalled_relay_choices(sid).is_empty(), "an unseated publication reads nobody's");
    assert!(!memory::remember_relay_choice(sid, SHOW, RelayChoice::Never), "and writes nothing");
    assert!(!memory::remember_relay_choice(ServerId::UNSET, SHOW, RelayChoice::Never), "no server, no machine id");
    tidy();
}
