//! **When a relayed play fails** (`route::relay_fallback`, the brief's items 1, 6 and 7): the
//! session's side of the handoff. A relayed plan stages the relay's own Feed offer; a failure spends
//! it for the request (and Experimental with the "Standard" fallback), owes one notice, and the
//! request's next resolve does not ask the relay again; a start refusal owes the notice its reason
//! names, a by-design decline none. With the relay off, nothing here moves.

use super::super::backend_policy::{OfferId, Selection};
use super::super::RelayNotice;
use super::test_support::apply_plan;
use super::test_support::*;
use super::*;
use plx_playback_contract::BackendKind;
use plx_plex::plex::session::RelayFallback;

const URL: &str = "http://192.168.1.20:8787/v1/stream/s1";

fn relayed_plan() -> Plan {
    Plan {
        url: URL.into(),
        relay: Some(super::super::RelayOutcome::Relayed(super::super::RelayedPlay {
            sparse: None,
            session: "s1".into(), preset: "a".into(), width: 3840, height: 2160,
        })),
        ..Default::default()
    }
}

fn refused_plan(reason: super::super::RelayReason) -> Plan {
    Plan {
        url: "http://fixture.invalid/ep.mkv".into(),
        relay: Some(super::super::RelayOutcome::Refused(super::super::RelayRefusal { reason })),
        ..Default::default()
    }
}

fn relayed_session(fallback: Option<RelayFallback>) -> (PlaybackSession, plx_base::testlock::Serial) {
    let mut ps = PlaybackSession::IDLE;
    let g = fresh_registry(&mut ps);
    ps.relay_request.capture(fallback);
    apply_plan(&mut ps, relayed_plan(), "rk-ep");
    (ps, g)
}

fn relay_open(ps: &PlaybackSession) -> bool {
    matches!(ps.backend_offer(), Selection::Open(offer)
        if offer.backend == BackendKind::Feed && offer.id == OfferId::FEED_RELAY)
}

/// A relayed plan stages the relay's offer, which is the request's first choice; the play is
/// relayed and its installed recipe (what a reload reopens) is the relay's, not an Original.
#[test]
fn a_relayed_plan_stages_the_relay_offer() {
    let (mut ps, _g) = relayed_session(Some(RelayFallback::Next));
    assert!(is_relayed(&ps));
    assert_eq!(ps.planned_feed_offer(), Some(OfferId::FEED_RELAY));
    assert_eq!(ps.installed_feed_recipe(), OfferId::FEED_RELAY);
    assert!(relay_open(&ps));
    assert_eq!(take_relay_notice(&mut ps), None, "a relay that plays owes no notice");
}

/// **A relayed play that moved to a server transcode in place is classified as the server's
/// recipe** (wave-1 review, relay-fallback x relay-route). A Quality pick the source does not
/// satisfy refreshes the route without a fresh plan: the session gains a transcode session and
/// keeps the relay's facts installed. `relayed_play` already reads that as not relayed; the
/// installed recipe read the raw field, so the transcode was recorded as the relay's offer,
/// which the request had already tried, and could not be admitted.
#[test]
fn an_in_place_retranscode_of_a_relayed_play_is_the_servers_recipe() {
    let (mut ps, _g) = relayed_session(Some(RelayFallback::Next));
    assert_eq!(ps.installed_feed_recipe(), OfferId::FEED_RELAY);
    ps.tsession = "encode-1".into();
    assert!(!is_relayed(&ps), "a play with a transcode session is not relayed");
    assert_eq!(ps.installed_feed_recipe(), OfferId::FEED_PMS_ENCODE);
    ps.cur_contract.remux = true;
    assert_eq!(ps.installed_feed_recipe(), OfferId::FEED_PMS_REMUX);
    ps.cur_contract.remux = false;
    ps.tsession.clear();
    assert_eq!(ps.installed_feed_recipe(), OfferId::FEED_RELAY, "back on the relay's bytes");
}

/// The failure with the "next" fallback: the relay is spent, Experimental (URI Original) may
/// still be offered, one Failed notice is owed, and a second failure in the request owes none.
#[test]
fn a_relay_failure_spends_the_relay_and_owes_one_notice() {
    let (mut ps, _g) = relayed_session(Some(RelayFallback::Next));
    ps.note_relay_failure();
    let policy = ps.backend_policy.as_ref().expect("catalog");
    assert!(policy.relay_spent(), "the request's next resolve does not ask the relay (env.relay_refused)");
    assert!(policy.may_qualify(BackendKind::Uri, OfferId::URI_ORIGINAL), "Experimental is next");
    assert!(policy.may_qualify(BackendKind::Feed, OfferId::FEED_ORIGINAL), "and Standard after it");
    assert_eq!(take_relay_notice(&mut ps), Some(RelayNotice::Failed));
    ps.note_relay_failure();
    assert_eq!(take_relay_notice(&mut ps), None, "one notice per request, never per retry");
}

/// With the "Standard" fallback the failure skips Experimental: no URI offer remains.
#[test]
fn the_standard_fallback_skips_experimental_after_a_failure() {
    let (mut ps, _g) = relayed_session(Some(RelayFallback::Standard));
    ps.note_relay_failure();
    let policy = ps.backend_policy.as_ref().expect("catalog");
    assert!(!policy.may_qualify(BackendKind::Uri, OfferId::URI_ORIGINAL));
    assert!(!policy.has_remaining_backend(BackendKind::Uri));
    assert!(policy.may_qualify(BackendKind::Feed, OfferId::FEED_ORIGINAL), "Standard plays");
}

/// The retry's plan (no longer relayed) keeps the relay spent, even when its new selection begins
/// the catalog afresh; a NEW play request (begin_attempt) asks the relay again.
#[test]
fn the_relay_is_not_asked_again_within_the_request_and_is_asked_by_the_next() {
    let (mut ps, _g) = relayed_session(Some(RelayFallback::Next));
    ps.note_relay_failure();
    apply_plan(&mut ps, Plan { url: "http://fixture.invalid/ep.mkv".into(), sub_sid: 7, ..Default::default() }, "rk-ep");
    assert!(!is_relayed(&ps));
    assert!(ps.backend_policy.as_ref().expect("catalog").relay_spent(), "still spent in the request");
    ps.begin_attempt(plx_os::devcaps::assumed_shared());
    assert!(ps.backend_policy.is_none(), "a new request begins a new catalog");
    assert_eq!(ps.relay_request, super::super::relay_fallback::RelayRequestState::default());
}

/// The "Standard" skip survives a retry plan that begins the catalog afresh (a new selection).
#[test]
fn the_standard_skip_survives_a_fresh_catalog_within_the_request() {
    let (mut ps, _g) = relayed_session(Some(RelayFallback::Standard));
    ps.note_relay_failure();
    apply_plan(&mut ps, Plan { url: "http://fixture.invalid/ep.mkv".into(), sub_sid: 7, ..Default::default() }, "rk-ep");
    let policy = ps.backend_policy.as_ref().expect("catalog");
    assert!(policy.relay_spent());
    assert!(!policy.may_qualify(BackendKind::Uri, OfferId::URI_ORIGINAL), "Experimental stays skipped");
}

/// A start refusal owes the notice its reason names (busy, or unavailable), once; a decline by
/// design owes none. Either way the relay is not asked again in the request.
#[test]
fn a_start_refusal_owes_its_notice_and_a_design_decline_none() {
    use super::super::RelayReason as R;
    for (reason, notice) in [(R::Busy, Some(RelayNotice::Busy)),
        (R::SourceUnreachable, Some(RelayNotice::Unavailable)), (R::Unhealthy, Some(RelayNotice::Unavailable)),
        (R::Unreachable, Some(RelayNotice::Unavailable)), (R::Hdr, None), (R::TooLarge, None),
        (R::Unsupported, None)] {
        let mut ps = PlaybackSession::IDLE;
        let _g = fresh_registry(&mut ps);
        apply_plan(&mut ps, refused_plan(reason.clone()), "rk-ep");
        assert!(!is_relayed(&ps));
        assert_eq!(take_relay_notice(&mut ps), notice, "{reason:?}");
        assert_eq!(take_relay_notice(&mut ps), None, "{reason:?}: once");
        assert!(ps.backend_policy.as_ref().expect("catalog").relay_spent(), "{reason:?}");
        assert_eq!(ps.planned_feed_offer(), Some(OfferId::FEED_ORIGINAL), "{reason:?}: Standard as today");
    }
}

/// The relay off (the plan carries no relay outcome): no notice, the relay offer stays refused and
/// the request's offers are exactly today's.
#[test]
fn with_the_relay_off_nothing_moves() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    apply_plan(&mut ps, Plan { url: "http://fixture.invalid/ep.mkv".into(), ..Default::default() }, "rk-ep");
    assert_eq!(take_relay_notice(&mut ps), None);
    let policy = ps.backend_policy.as_ref().expect("catalog");
    assert!(!policy.relay_spent());
    assert!(!policy.may_qualify(BackendKind::Feed, OfferId::FEED_RELAY));
    assert_eq!(ps.planned_feed_offer(), Some(OfferId::FEED_ORIGINAL));
}

/// The pump's prospect: a relayed play may go on to the next player before its first picture (at
/// the request's resume) and after it (at a known playhead), never at an unknown runtime position,
/// for a preview, or once the request has no player left.
#[test]
fn the_prospect_of_a_next_player() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    ps.relay_request.capture(Some(RelayFallback::Next));
    let _ = super::apply_plan(&mut ps, &mut plx_data::stores::metadata::MetadataStore::default(),
        relayed_plan(), "rk-ep", CandidatePurpose::NewCandidate);
    ps.request = Some(PlaybackRequest {
        sid: unregistered_sid(), rk: "rk-ep".into(), part: "/library/parts/1/1/file.mkv".into(),
        vcodec: "h264".into(), acodec: "aac".into(), title: "Episode".into(), ctx: String::new(),
        preview: false, live: None, version: None, show_rk: String::new(), adopted_play_queue: None,
    });
    let attempt = settle_pending_native_start(&mut ps, RouteStartResult::Started);
    assert!(ps.backend_offer_admitted(BackendKind::Feed, OfferId::FEED_RELAY));
    assert!(ps.can_retry_relay_after_release(attempt, UriFailurePhase::Startup, None));
    assert!(ps.can_retry_relay_after_release(attempt, UriFailurePhase::Runtime, Some(42_000_000_000)));
    assert!(!ps.can_retry_relay_after_release(attempt, UriFailurePhase::Runtime, None),
        "an unknown runtime playhead cannot become zero");
    if let Some(request) = ps.request.as_mut() { request.preview = true; }
    assert!(!ps.can_retry_relay_after_release(attempt, UriFailurePhase::Startup, None), "a preview");
    ps.request.as_mut().expect("request").preview = false;
    ps.note_relay_failure();
    assert!(ps.can_retry_relay_after_release(attempt, UriFailurePhase::Startup, None),
        "the failure itself leaves Experimental and Standard");
    ps.backend_policy = Some(super::super::backend_policy::BackendPolicy::new(Vec::new(), false));
    assert!(!ps.can_retry_relay_after_release(attempt, UriFailurePhase::Startup, None), "no player left");
}

/// A relayed play of `fallback`, admitted (its route start settled) and then released, with a
/// request a retry repeats, the viewer's subtitle pick and speed: the session the pump hands
/// [`retry_failed_uri_after_release`] when the relay fails.
fn admitted_relayed_play(fallback: RelayFallback) -> (PlaybackSession, RouteStartAttempt, plx_base::testlock::Serial) {
    let mut ps = PlaybackSession::IDLE;
    let g = fresh_registry(&mut ps);
    ps.relay_request.capture(Some(fallback));
    let _ = super::apply_plan(&mut ps, &mut plx_data::stores::metadata::MetadataStore::default(),
        Plan { sub_sid: 7, ..relayed_plan() }, "rk-ep", CandidatePurpose::NewCandidate);
    ps.request = Some(PlaybackRequest {
        sid: unregistered_sid(), rk: "rk-ep".into(), part: "/library/parts/1/1/file.mkv".into(),
        vcodec: "h264".into(), acodec: "aac".into(), title: "Episode".into(), ctx: String::new(),
        preview: false, live: None, version: None, show_rk: String::new(), adopted_play_queue: None,
    });
    let attempt = settle_pending_native_start(&mut ps, RouteStartResult::Started);
    // The adapter admits the offer its Engine accepted.
    assert!(ps.backend_offer_admitted(BackendKind::Feed, OfferId::FEED_RELAY));
    ps.requested_rate_permille = 1500;
    // The pump released the relayed Engine (`player::stop_for_replacement`) before it asks.
    begin_engine_teardown(false);
    finish_engine_teardown();
    (ps, attempt, g)
}

/// The retry's resolve worker (it finds no server) is joined and its play withdrawn, so the next
/// test starts with no play pending.
fn finish_the_retry(ps: &mut PlaybackSession) {
    assert!(wait_resolve_workers_for_test(std::time::Duration::from_secs(15)));
    cancel_play(ps);
    reset_player_control_for_test(idle_session_for_test());
}

/// **A relayed play that fails mid-play goes on to the next player where it was** (the brief's
/// item 1): the retry re-resolves the same request as its recovery at the playhead the pump knew,
/// with the viewer's pause goal, subtitle pick and speed kept; the relay is spent for that resolve
/// (`env.relay_refused`), with "Next" Experimental is offered first, and one Failed notice is owed.
#[test]
fn a_relayed_play_failing_mid_play_retries_at_the_playhead_with_the_viewers_state() {
    let (mut ps, attempt, _g) = admitted_relayed_play(RelayFallback::Next);
    assert_eq!(cur_sub_sid(&ps), 7, "premise: the viewer's subtitle pick");
    let mut meta = plx_data::stores::metadata::MetadataStore::default();
    assert!(retry_failed_uri_after_release(&mut ps, &mut meta, attempt, OfferId::FEED_RELAY,
        UriFailurePhase::Runtime, Some(42_000_000_000), true), "the relay's failure is retried");
    assert_eq!(ps.requested_resume_ns, 42_000_000_000, "at the playhead, not at zero");
    assert_eq!(ps.reconfigure_pause_goal(), Some(true), "a paused viewer stays paused");
    assert_eq!(ps.requested_rate_permille, 1500, "the same item keeps its speed");
    assert_eq!(ps.carried_selection.map(|pick| pick.sub_sid), Some(7),
        "the subtitle pick rides the retry into its resolve");
    let policy = ps.backend_policy.as_ref().expect("the request's catalog");
    assert!(policy.relay_spent(), "the retry's resolve does not ask the relay (env.relay_refused)");
    assert!(policy.may_qualify(BackendKind::Uri, OfferId::URI_ORIGINAL), "Experimental is next");
    assert_eq!(take_relay_notice(&mut ps), Some(RelayNotice::Failed));
    finish_the_retry(&mut ps);
}

/// The same failure with the "Standard" fallback, before the first picture: the retry resumes at
/// the request's own resume and offers no Experimental (URI) player at all.
#[test]
fn a_relayed_start_failing_under_standard_retries_without_experimental() {
    let (mut ps, attempt, _g) = admitted_relayed_play(RelayFallback::Standard);
    ps.requested_resume_ns = 9_000_000_000;
    let mut meta = plx_data::stores::metadata::MetadataStore::default();
    assert!(retry_failed_uri_after_release(&mut ps, &mut meta, attempt, OfferId::FEED_RELAY,
        UriFailurePhase::Startup, None, false));
    assert_eq!(ps.requested_resume_ns, 9_000_000_000, "at the request's resume");
    assert_eq!(ps.reconfigure_pause_goal(), Some(false));
    let policy = ps.backend_policy.as_ref().expect("the request's catalog");
    assert!(policy.relay_spent());
    assert!(!policy.has_remaining_backend(BackendKind::Uri), "no Experimental under Standard");
    assert!(policy.may_qualify(BackendKind::Feed, OfferId::FEED_ORIGINAL), "Standard plays");
    assert_eq!(take_relay_notice(&mut ps), Some(RelayNotice::Failed));
    finish_the_retry(&mut ps);
}

/// A failure the retry cannot carry (an unknown runtime playhead) retries nothing and spends
/// nothing: the relay stays unspent and no notice is owed.
#[test]
fn a_relayed_failure_at_an_unknown_playhead_retries_nothing() {
    let (mut ps, attempt, _g) = admitted_relayed_play(RelayFallback::Next);
    let mut meta = plx_data::stores::metadata::MetadataStore::default();
    assert!(!retry_failed_uri_after_release(&mut ps, &mut meta, attempt, OfferId::FEED_RELAY,
        UriFailurePhase::Runtime, None, false));
    assert!(!ps.backend_policy.as_ref().expect("catalog").relay_spent());
    assert_eq!(take_relay_notice(&mut ps), None);
}

/// The readout of a play that has shown `frames` and reads `state`.
fn observe(ps: &mut PlaybackSession, frames: u64, state: crate::player::PlaybackState) {
    use crate::player::readout::ReadoutEvent;
    ps.step_readout(ReadoutEvent::FactsIngested(plx_playback_contract::feed::FeedRaw {
        frames: frames as _, ..Default::default()
    }));
    ps.step_readout(ReadoutEvent::StateDerived(state));
}

/// **A relayed play held Buffering after its picture is starved after the bound**
/// ([`super::super::relay_fallback::RELAY_STARVED_MS`]), once per hold. A hold before the first
/// picture is not this clause's: the first-picture bound answers it, at 20 s, not at these 8 s
/// (and the open's own bounds when they are passed first). A play that is not relayed and a
/// relayed play that plays are never starved.
#[test]
fn a_relayed_play_held_buffering_after_its_picture_is_starved_after_the_bound() {
    use super::super::relay_fallback::RELAY_STARVED_MS;
    use crate::player::PlaybackState::{Buffering, Playing};
    let (mut ps, _attempt, _g) = admitted_relayed_play(RelayFallback::Next);
    // The Engine started: the queued start is spent.
    ps.step_readout(crate::player::readout::ReadoutEvent::ReleaseQueue { queued: false });
    observe(&mut ps, 0, Buffering);
    assert_eq!(crate::player::state(&ps), Buffering, "premise: the readout reads Buffering");
    assert!(!relay_starved(&mut ps, 1_000));
    assert!(!relay_starved(&mut ps, 1_000 + RELAY_STARVED_MS), "no picture yet: not the relay's starvation");
    observe(&mut ps, 10, Playing);
    assert!(!relay_starved(&mut ps, 20_000));
    observe(&mut ps, 10, Buffering);
    assert!(!relay_starved(&mut ps, 30_000));
    assert!(!relay_starved(&mut ps, 30_000 + RELAY_STARVED_MS - 1));
    assert!(relay_starved(&mut ps, 30_000 + RELAY_STARVED_MS), "held past the bound");
    assert!(!relay_starved(&mut ps, 30_001 + RELAY_STARVED_MS), "once per hold");
    set_relayed_for_test(&mut ps, None);
    assert!(!relay_starved(&mut ps, 60_000));
    assert!(!relay_starved(&mut ps, 60_000 + RELAY_STARVED_MS), "a play that is not relayed");
}
