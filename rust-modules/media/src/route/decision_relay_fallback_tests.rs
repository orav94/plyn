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
