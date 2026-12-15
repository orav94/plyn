//! **The relayed route** (`plan_relay`, `docs/pc-shader-relay.md`): a title that qualifies is opened
//! on the relay once per resolve and, when the relay accepts, planned as a direct play of the
//! relay's stream; every other outcome leaves the plan exactly as today's, the Experimental offer
//! included, except an unavailable relay under the `standard` fallback, which skips that offer.
//!
//! The relay is a fixed answer behind the port; the Plex server is the shared mock that answers a
//! direct play at `/decision`.

use super::*;
use super::test_support::*;
use crate::route::{
    RelayAccepted, RelayAnswer, RelayEnv, RelayNotOffered, RelayOn, RelayOpenRequest, RelayOpener, RelayOutcome,
    RelayPort, RelayReason, RelayedPlay,
};
use plx_plex::plex::session::{RelayCache, RelayFallback, RelayLibrary, RelayPreset, RelayWindow};
use std::sync::{Arc, Mutex};

fn trk(id: i64, codec: &str, lang: &str, default: bool) -> plx_data::metadata::Stream {
    plx_data::metadata::Stream {
        id,
        index: id,
        lang_code: lang.into(),
        codec: codec.into(),
        channels: 2,
        default,
        ..Default::default()
    }
}

fn sub(id: i64, index: i64, lang: &str, external: bool) -> plx_data::metadata::Stream {
    plx_data::metadata::Stream { index, external, ..trk(id, "srt", lang, false) }
}

const MACHINE: &str = "m-relay";
const SECTION: i64 = 7;
/// The show the relay toggle remembers the reference title under.
const SHOW: &str = "4242";
const MKV: &str = "/library/parts/970001/1/file.mkv";
const STREAM: &str = "http://192.168.1.20:8787/v1/s/5f2c9a7e41d03b68/stream.mkv";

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

fn relay(answer: RelayAnswer) -> (RelayPort, Arc<FixedRelay>) {
    let opener = Arc::new(FixedRelay { answer, asked: Mutex::new(Vec::new()) });
    (RelayPort::new(opener.clone()), opener)
}

fn accepted() -> RelayAnswer {
    RelayAnswer::Accepted(RelayAccepted {
        sparse: None,
        url: STREAM.into(),
        session: "5f2c9a7e41d03b68".into(),
        width: 3840,
        height: 2160,
        preset: "A+A".into(),
    })
}

fn relay_on(fallback: RelayFallback, key: i64) -> RelayEnv {
    RelayEnv::On(RelayOn {
        address: plx_plex::plex::relay_address::parse("192.168.1.20").ok(),
        fallback,
        cache: RelayCache::Window,
        window: RelayWindow::DEFAULT,
        preset: RelayPreset::Auto,
        libraries: vec![RelayLibrary { machine_id: MACHINE.into(), key }],
        choices: Vec::new(),
    })
}

/// A 1080p SDR episode with an AC3 track the set plays and an embedded SRT the app draws.
fn hd_item(sid: ServerId) -> plx_data::metadata::PlayingItem {
    let mut item = fourk_item_with_subs(
        sid,
        vec![trk(11, "ac3", "eng", true), trk(12, "ac3", "jpn", false)],
        vec![sub(21, 3, "eng", false)],
    );
    item.width = 1920;
    item.height = 1080;
    item.library_section_id = SECTION;
    item
}

struct Resolved {
    plan: Plan,
    requests: Vec<String>,
}

fn resolve(
    ps: &mut PlaybackSession,
    item: impl FnOnce(ServerId) -> plx_data::metadata::PlayingItem,
    setup: impl FnOnce(&mut ResolveEnv),
) -> Resolved {
    assert!(plx_net::net::global_init() && crate::curlio::available());
    let (port, done, server) = enhancement_pms_parts(MDE_DIRECTPLAY, EnhMode::Ignore, 0, PartAnswer::Serve);
    let sid = plx_plex::plex::register_for_test("relay-pms", "127.0.0.1", port, "token", "relay-client");
    plx_plex::plex::client_for(sid).unwrap().set_link(plx_plex::plex::probe::Location::Local);
    let mut env = ResolveEnv::snapshot(ps, plx_data::stores::metadata::MetadataStore::default().view(), sid, "rk-relay");
    env.quality = Quality::Original;
    env.machine_id = MACHINE.into();
    env.resume_ns = 61_000_000_000;
    env.cached_item = Some(item(sid));
    setup(&mut env);
    let plan = build_stream(&plx_base::task::OffFrame::for_test(), "rk-relay", MKV, "h264", "ac3", &env);
    done.send(()).unwrap();
    let requests = server.join().unwrap();
    plx_plex::plex::reset_servers_for_test();
    Resolved { plan, requests }
}

/// Every field a viewer's play is made of, with the resolve's random session id taken out.
fn fingerprint(plan: &Plan) -> String {
    let url = if plan.sess.is_empty() { plan.url.clone() } else { plan.url.replace(&plan.sess, "SESS") };
    // Each resolve has its own loopback server; its port is not part of the play.
    let url = match url.strip_prefix("http://127.0.0.1:") {
        Some(rest) => format!("http://127.0.0.1:PORT{}", &rest[rest.find('/').unwrap_or(rest.len())..]),
        None => url,
    };
    format!(
        "url={url} vcodec={} acodec={} fps={} tsession={} audio={:?} feed_audio={:?} sub={} ord={:?} \
         dovi={:?} immersive={} write_back={} uri_decline={:?} pms_decline={:?} verdict={} decodable={} \
         auto_watched={} auto_original={}",
        plan.vcodec, plan.acodec, plan.fps, plan.tsession, plan.audio.as_ref().map(|a| a.sid), plan.feed_audio_ordinal,
        plan.sub_sid, plan.sub_render_ordinal, plan.dovi.present, plan.immersive, plan.write_back.is_some(),
        plan.uri_decline, plan.pms_decline, plan.verdict.is_some(), plan.source_decodable,
        plan.auto_original_watched, plan.auto_original.is_some(),
    )
}

fn today(item: fn(ServerId) -> plx_data::metadata::PlayingItem) -> String {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let r = resolve(&mut ps, item, |env| env.relay = RelayEnv::Off);
    fingerprint(&r.plan)
}

fn hdr_item(sid: ServerId) -> plx_data::metadata::PlayingItem {
    plx_data::metadata::PlayingItem { hdr: true, ..hd_item(sid) }
}

fn uhd_item(sid: ServerId) -> plx_data::metadata::PlayingItem {
    plx_data::metadata::PlayingItem { width: 3840, height: 2160, ..hd_item(sid) }
}

/// Characterisation: with the relay off, and on but with the title's library not selected, the plan
/// is today's for each representative title, and the relay is never contacted.
#[test]
#[cfg(feature = "devtriggers")]
fn relay_off_or_library_not_selected_plans_exactly_today() {
    for item in [hd_item as fn(ServerId) -> _, hdr_item, uhd_item] {
        let base = today(item);
        let mut ps = PlaybackSession::IDLE;
        let _g = fresh_registry(&mut ps);
        let (port, opener) = relay(accepted());
        let off = resolve(&mut ps, item, |env| {
            env.relay = RelayEnv::Off;
            env.relay_port = Some(port.clone());
        });
        assert_eq!(fingerprint(&off.plan), base);
        assert_eq!(off.plan.relay, None, "the relay off leaves no outcome");
        let unselected = resolve(&mut ps, item, |env| {
            env.relay = relay_on(RelayFallback::Standard, SECTION + 1);
            env.relay_port = Some(port.clone());
        });
        assert_eq!(fingerprint(&unselected.plan), base);
        assert_eq!(unselected.plan.relay, Some(RelayOutcome::NotOffered(RelayNotOffered::LibraryNotSelected)));
        assert!(opener.asked.lock().unwrap().is_empty(), "never contacted");
    }
}

/// Accepted: the relay's URL, HEVC declared, the relayed fact, the direct play's audio and subtitle
/// picks unchanged, nothing asked of the server's decision engine, and one open with the snapshot's
/// values.
#[test]
#[cfg(feature = "devtriggers")]
fn an_accepted_open_plans_a_direct_play_of_the_relays_stream() {
    let direct = {
        let mut ps = PlaybackSession::IDLE;
        let _g = fresh_registry(&mut ps);
        resolve(&mut ps, hd_item, |_| {}).plan
    };
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let (port, opener) = relay(accepted());
    let r = resolve(&mut ps, hd_item, |env| {
        env.relay = relay_on(RelayFallback::Next, SECTION);
        env.relay_port = Some(port);
    });
    let plan = &r.plan;
    assert_eq!(plan.url, STREAM);
    assert_eq!(plan.vcodec, "hevc");
    assert!(plan.tsession.is_empty(), "reports to Plex as a direct play");
    assert!(!plan.dovi.present);
    assert_eq!(plan.fps, direct.fps, "the source's frame rate");
    assert_eq!(plan.acodec, direct.acodec);
    assert_eq!(plan.audio.as_ref().map(|a| a.sid), direct.audio.as_ref().map(|a| a.sid));
    assert_eq!(plan.feed_audio_ordinal, direct.feed_audio_ordinal);
    assert_eq!((plan.sub_sid, plan.sub_render_ordinal), (direct.sub_sid, direct.sub_render_ordinal));
    assert!(!plan.auto_original_watched && plan.auto_original.is_none(), "no Auto supervisor");
    assert_eq!((plan.src_measure, plan.transport_kbps), (direct.src_measure, direct.transport_kbps),
        "a Quality pick judges the source, as on a direct play");
    match &plan.relay {
        Some(RelayOutcome::Relayed(play)) => {
            assert_eq!((play.preset.as_str(), play.height), ("A+A", 2160));
        }
        other => panic!("{other:?}"),
    }
    assert!(!r.requests.iter().any(|line| line.contains("/decision?")), "nothing is asked of the server: {:?}", r.requests);
    let asked = opener.asked.lock().unwrap();
    assert_eq!(asked.len(), 1, "one open per resolve");
    let open = &asked[0];
    assert_eq!(open.base_url, "http://192.168.1.20:8787");
    assert_eq!((open.server.as_str(), open.part.as_str()), (MACHINE, MKV));
    assert_eq!((open.start_ms, open.cache, open.ahead_s), (61_000, RelayCache::Window, 600));
    assert_eq!(open.preset, RelayPreset::Auto, "the gate passes the snapshot's preset through");
    assert_eq!(open.psid, plan.sess);
    assert_eq!(open.client, "relay-client");
}

/// Declined by design, and not qualifying: today's plan, whichever fallback is set.
#[test]
#[cfg(feature = "devtriggers")]
fn a_decline_by_design_plans_today_with_either_fallback() {
    let base = today(hd_item);
    for fallback in [RelayFallback::Next, RelayFallback::Standard] {
        let mut ps = PlaybackSession::IDLE;
        let _g = fresh_registry(&mut ps);
        let (port, opener) = relay(RelayAnswer::Refused(RelayReason::Hdr));
        let r = resolve(&mut ps, hd_item, |env| {
            env.relay = relay_on(fallback, SECTION);
            env.relay_port = Some(port);
        });
        assert_eq!(fingerprint(&r.plan), base, "{fallback:?}");
        let refusal = r.plan.relay.as_ref().and_then(RelayOutcome::refusal).expect("the open's outcome");
        assert!(!refusal.notice());
        assert_eq!(opener.asked.lock().unwrap().len(), 1);
    }
}

/// Unavailable: today's plan under `next`.
#[test]
#[cfg(feature = "devtriggers")]
fn an_unavailable_relay_under_next_plans_today() {
    let base = today(hd_item);
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let (port, _) = relay(RelayAnswer::Refused(RelayReason::Unreachable));
    let r = resolve(&mut ps, hd_item, |env| {
        env.relay = relay_on(RelayFallback::Next, SECTION);
        env.relay_port = Some(port);
    });
    assert_eq!(fingerprint(&r.plan), base);
    assert!(r.plan.relay.as_ref().and_then(RelayOutcome::refusal).is_some_and(|r| r.notice()));
}

/// A retry the fallback lane marks as refused for this play is not offered again.
#[test]
#[cfg(feature = "devtriggers")]
fn a_play_already_refused_is_not_offered_again() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let (port, opener) = relay(accepted());
    let r = resolve(&mut ps, hd_item, |env| {
        env.relay = relay_on(RelayFallback::Next, SECTION);
        env.relay_port = Some(port);
        env.relay_refused = true;
    });
    assert_eq!(r.plan.relay, Some(RelayOutcome::NotOffered(RelayNotOffered::RefusedForThisPlay)));
    assert!(opener.asked.lock().unwrap().is_empty());
}

/// The Experimental engine's qualifier, counting the offers it is made; it certifies nothing, so the
/// resolve goes on to today's plan.
struct CountingQualifier(Arc<Mutex<usize>>);

impl crate::route::uri_preflight::OriginalQualifier for CountingQualifier {
    fn qualify(&self, _: &plx_base::task::OffFrame,
        _: crate::route::uri_preflight::OriginalRequest) -> crate::route::uri_preflight::Verdict {
        *self.0.lock().unwrap() += 1;
        crate::route::uri_preflight::Verdict::Unknown(crate::route::uri_preflight::UriDecline::NotCertified)
    }
}

/// The order is Relay, Experimental, Standard, through the whole resolve: a title that does not
/// qualify and one the relay declines by design still get the Experimental offer under either
/// fallback; an unavailable relay gets it under `next` and not under `standard`; an accepted open
/// makes none.
#[test]
#[cfg(feature = "devtriggers")]
fn the_experimental_offer_follows_the_relays_outcome() {
    let capabilities = plx_playback_contract::Capabilities { progressive_uri: true, hls_uri: false,
        packet_feed: false, pause: true, seek: true, audio_track: true, subtitle_track: true,
        audio_off: true, subtitle_off: true };
    let cases = [
        ("not qualifying", SECTION + 1, accepted(), RelayFallback::Next, 1),
        ("not qualifying", SECTION + 1, accepted(), RelayFallback::Standard, 1),
        ("declined by design", SECTION, RelayAnswer::Refused(RelayReason::Hdr), RelayFallback::Next, 1),
        ("declined by design", SECTION, RelayAnswer::Refused(RelayReason::Hdr), RelayFallback::Standard, 1),
        ("unavailable", SECTION, RelayAnswer::Refused(RelayReason::Busy), RelayFallback::Next, 1),
        ("unavailable", SECTION, RelayAnswer::Refused(RelayReason::Unreachable), RelayFallback::Standard, 0),
        ("accepted", SECTION, accepted(), RelayFallback::Next, 0),
    ];
    for (what, section, answer, fallback, offers) in cases {
        let mut ps = PlaybackSession::IDLE;
        let _g = fresh_registry(&mut ps);
        let asked = Arc::new(Mutex::new(0));
        ps.install_uri_preflight_port(crate::route::uri_preflight::ResolvePort::new(
            crate::route::uri_preflight::ProductEvidence {
                display: plx_playback_contract::uri::DisplayEvidence::ready("test"),
                callable: capabilities, certified: capabilities },
            Arc::new(CountingQualifier(asked.clone()))));
        let (port, _) = relay(answer);
        // The Experimental engine is offered only a title with a duration.
        let item = |sid| plx_data::metadata::PlayingItem { duration_ms: Some(1_430_000), ..hd_item(sid) };
        let r = resolve(&mut ps, item, |env| {
            env.uri_offers.original = true;
            env.relay = relay_on(fallback, section);
            env.relay_port = Some(port);
        });
        assert_eq!(*asked.lock().unwrap(), offers, "{what} under {fallback:?}: {:?}", r.plan.uri_decline);
    }
}

/// Under Quality "Auto" a relayed play is not the Auto supervisor's: it is held as an Original is
/// under Quality "Original" (`is_progressive_original`), never handed to HLS.
#[test]
#[cfg(feature = "devtriggers")]
fn auto_leaves_a_relayed_play_to_the_original_hold() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let (port, _) = relay(accepted());
    let r = resolve(&mut ps, hd_item, |env| {
        env.quality = Quality::Auto;
        env.relay = relay_on(RelayFallback::Next, SECTION);
        env.relay_port = Some(port);
    });
    assert_eq!(r.plan.url, STREAM);
    assert!(!r.plan.auto_original_watched, "the Auto supervisor does not watch a relayed play");
    assert!(r.plan.auto_original.is_none());
}

/// The Load's raster ceiling is what is fed (issue #665): a relayed play is fed the relay's output,
/// not the source the relay read, so a 1080p title relayed at 2160p declares 2160p.
#[test]
fn a_relayed_play_declares_the_relays_output_raster() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    ps.cur_src = (8_000, 1920, 1080);
    assert_eq!(sink_max_raster(&ps), (1920, 1080), "a direct play declares its source");
    ps.cur_relay = Some(RelayedPlay { sparse: None, session: "5f2c".into(), preset: "A+A".into(), width: 3840, height: 2160 });
    assert_eq!(sink_max_raster(&ps), (3840, 2160));
    // A play that has since gained a server transcode is not relayed any more.
    ps.tsession = "tsess".into();
    assert!(!is_relayed(&ps) && relayed_play(&ps).is_none());
    assert_eq!(sink_max_raster(&ps), (1920, 1080));
    ps.tsession = String::new();
    // An answer that named no size declares nothing rather than the source's smaller picture.
    ps.cur_relay = Some(RelayedPlay { sparse: None, session: "5f2c".into(), preset: "A+A".into(), width: 0, height: 0 });
    assert_eq!(sink_max_raster(&ps), (0, 0));
}

/// A preview resolve turns the relay off, as it turns the audio enhancements off.
#[test]
fn a_preview_resolve_turns_the_relay_off() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let mut env = ResolveEnv::snapshot(&ps, plx_data::stores::metadata::MetadataStore::default().view(),
        ServerId::from_raw(0), "rk");
    env.relay = relay_on(RelayFallback::Next, SECTION);
    env.set_preview(false);
    assert!(env.relay.is_on(), "a film keeps the profile's relay");
    env.set_preview(true);
    assert_eq!(env.relay, RelayEnv::Off);
}

mod gates {
    use crate::route::plan::relay::{decide_relay, relay_gate, RelayFacts};
    use super::*;

    fn facts() -> RelayFacts<'static> {
        RelayFacts {
            part: MKV,
            machine_id: MACHINE,
            section: SECTION,
            choice_key: SHOW,
            hdr: false,
            dolby_vision: false,
            width: 1920,
            height: 1088,
            audio_plays: true,
            container_plays: true,
            quality_allows_original: true,
            link_allows_original: true,
            subtitle_burn: false,
            session: "sess-1",
            client_id: "client-1",
        }
    }

    fn env(fallback: RelayFallback, port: Option<RelayPort>) -> ResolveEnv {
        let mut ps = PlaybackSession::IDLE;
        let _g = fresh_registry(&mut ps);
        let mut env = ResolveEnv::snapshot(&ps, plx_data::stores::metadata::MetadataStore::default().view(),
            ServerId::from_raw(0), "rk");
        env.relay = relay_on(fallback, SECTION);
        env.relay_port = port;
        env.backends.feed = true;
        env
    }

    #[test]
    fn relay_absent_preserves_fallback_without_a_second_open_or_notice() {
        let mut ps = PlaybackSession::IDLE;
        let _g = fresh_registry(&mut ps);
        let (port, opener) = relay(RelayAnswer::Refused(RelayReason::Unreachable));
        let first = resolve(&mut ps, hd_item, |env| {
            env.relay = relay_on(RelayFallback::Standard, SECTION);
            env.relay_port = Some(port.clone());
        });
        super::super::test_support::apply_plan(&mut ps, first.plan, "rk-relay");
        assert_eq!(take_relay_notice(&mut ps), Some(crate::route::RelayNotice::Unavailable));
        for fallback in [RelayFallback::Standard, RelayFallback::Next] {
            let mut e = ResolveEnv::snapshot(&ps, plx_data::stores::metadata::MetadataStore::default().view(),
                ServerId::from_raw(0), "next");
            e.relay = relay_on(fallback, SECTION);
            e.relay_port = Some(port.clone());
            e.backends.feed = true;
            let result = decide_relay(&e, &facts(), None);
            let refusal = result.outcome.as_ref().unwrap().refusal().unwrap();
            assert_eq!(result.skip_experimental, fallback == RelayFallback::Standard);
            assert_eq!((opener.asked.lock().unwrap().len(), refusal.notice()), (1, false));
        }
    }

    #[test]
    fn relay_revision_only_invalidates_absence_evidence() {
        use crate::route::{RelayNotice, RelayRefusal};
        for (reason, expected) in [
            (RelayReason::Busy, Some(RelayNotice::Busy)),
            (RelayReason::Unhealthy, Some(RelayNotice::Unavailable)),
            (RelayReason::SourceUnreachable, Some(RelayNotice::Unavailable)),
            (RelayReason::Unreachable, None),
        ] {
            let mut ps = PlaybackSession::IDLE;
            let _g = fresh_registry(&mut ps);
            let plan = Plan {
                url: "http://fixture.invalid/ep.mkv".into(),
                relay: Some(RelayOutcome::Refused(RelayRefusal { reason })),
                ..Default::default()
            };
            ps.clear_relay_absence();
            super::super::test_support::apply_plan(&mut ps, plan, "rk-relay");
            assert_eq!(take_relay_notice(&mut ps), expected);
            assert!(!ps.relay_absence.recent(ps.now_ms));
        }
    }

    /// Each qualification gate declines with its own reason.
    #[test]
    fn each_gate_declines_with_its_reason() {
        let (port, _) = relay(accepted());
        let base = env(RelayFallback::Next, Some(port));
        let refused = |env: &ResolveEnv, facts: RelayFacts<'_>| relay_gate(env, &facts).unwrap().unwrap_err();
        assert!(relay_gate(&base, &facts()).unwrap().is_ok(), "the reference title qualifies");
        let cases: Vec<(RelayNotOffered, Box<dyn Fn(&mut ResolveEnv, &mut RelayFacts<'static>)>)> = vec![
            (RelayNotOffered::RefusedForThisPlay, Box::new(|e, _| e.relay_refused = true)),
            (RelayNotOffered::NoAddress, Box::new(|e, _| {
                if let RelayEnv::On(on) = &mut e.relay { on.address = None }
            })),
            (RelayNotOffered::NoPort, Box::new(|e, _| e.relay_port = None)),
            (RelayNotOffered::NoFeed, Box::new(|e, _| e.backends.feed = false)),
            (RelayNotOffered::Preview, Box::new(|e, _| e.preview = true)),
            (RelayNotOffered::NoSource, Box::new(|_, f| f.machine_id = "")),
            (RelayNotOffered::LibraryNotSelected, Box::new(|_, f| f.section = SECTION + 1)),
            (RelayNotOffered::DolbyVision, Box::new(|_, f| f.dolby_vision = true)),
            (RelayNotOffered::Hdr, Box::new(|_, f| f.hdr = true)),
            (RelayNotOffered::TooLarge, Box::new(|_, f| f.width = 1921)),
            (RelayNotOffered::TooLarge, Box::new(|_, f| f.height = 1089)),
            (RelayNotOffered::Audio, Box::new(|_, f| f.audio_plays = false)),
            (RelayNotOffered::Container, Box::new(|_, f| f.container_plays = false)),
            (RelayNotOffered::Quality, Box::new(|_, f| f.quality_allows_original = false)),
            (RelayNotOffered::Link, Box::new(|_, f| f.link_allows_original = false)),
            (RelayNotOffered::SubtitleBurn, Box::new(|_, f| f.subtitle_burn = true)),
        ];
        for (want, change) in cases {
            let mut e = base.clone();
            let mut f = facts();
            change(&mut e, &mut f);
            assert_eq!(refused(&e, f), want);
        }
        let mut off = base.clone();
        off.relay = RelayEnv::Off;
        assert!(relay_gate(&off, &facts()).is_none(), "the relay off decides nothing");
    }

    /// **The player menu's remembered choice outranks the library selection, both ways.** "Never"
    /// declines a title from a selected library; "relay" offers one from a library that is not
    /// selected (the owner's call, 2026-12-09); another server's or another show's choice changes
    /// nothing; and the choice overrides no other gate.
    #[test]
    fn the_remembered_choice_outranks_the_library_selection_in_both_directions() {
        use plx_plex::plex::session::{RelayChoice, RelayChoiceEntry};
        let (port, _) = relay(accepted());
        let with = |section: i64, choices: Vec<RelayChoiceEntry>| {
            let mut e = env(RelayFallback::Next, Some(port.clone()));
            e.relay = relay_on(RelayFallback::Next, section);
            if let RelayEnv::On(on) = &mut e.relay { on.choices = choices }
            e
        };
        let never = || vec![RelayChoiceEntry::new(MACHINE, SHOW, Some(RelayChoice::Never))];
        let relay_it = || vec![RelayChoiceEntry::new(MACHINE, SHOW, Some(RelayChoice::Relay))];
        let gate = |e: &ResolveEnv, f: RelayFacts<'_>| relay_gate(e, &f).unwrap().map(|_| ());
        // Selected library.
        assert_eq!(gate(&with(SECTION, Vec::new()), facts()), Ok(()));
        assert_eq!(gate(&with(SECTION, never()), facts()), Err(RelayNotOffered::TurnedOffForShow));
        assert_eq!(gate(&with(SECTION, relay_it()), facts()), Ok(()));
        // A library that is not selected.
        let other = SECTION + 1;
        assert_eq!(gate(&with(other, Vec::new()), facts()), Err(RelayNotOffered::LibraryNotSelected));
        assert_eq!(gate(&with(other, relay_it()), facts()), Ok(()), "a show marked relay is offered");
        assert_eq!(gate(&with(other, never()), facts()), Err(RelayNotOffered::TurnedOffForShow));
        // Another server's show, another show, and an entry that holds no choice are not this show.
        for choices in [
            vec![RelayChoiceEntry::new("m-other", SHOW, Some(RelayChoice::Never))],
            vec![RelayChoiceEntry::new(MACHINE, "4243", Some(RelayChoice::Never))],
            vec![RelayChoiceEntry::new(MACHINE, SHOW, None)],
        ] {
            assert_eq!(gate(&with(SECTION, choices.clone()), facts()), Ok(()), "{choices:?}");
            assert_eq!(gate(&with(other, choices.clone()), facts()), Err(RelayNotOffered::LibraryNotSelected));
        }
        // "relay" overrides the selection and nothing else.
        let mut hdr = facts();
        hdr.hdr = true;
        assert_eq!(gate(&with(other, relay_it()), hdr), Err(RelayNotOffered::Hdr));
        let mut preview = with(other, relay_it());
        preview.preview = true;
        assert_eq!(gate(&preview, facts()), Err(RelayNotOffered::Preview));
    }

    /// **When a resolve offers the player menu's Relay row.** Every gate the row cannot override
    /// takes it away; the selection, the remembered choice, a refusal earlier in this request and an
    /// open the relay could not serve leave it; an open the relay declined by design takes it away.
    #[test]
    fn the_relay_row_is_offered_only_for_a_title_the_relay_could_play() {
        use crate::route::plan::relay::relay_toggle_offer;
        use crate::route::{RelayRefusal, RelayToggle};
        use plx_plex::plex::session::{RelayChoice, RelayChoiceEntry};
        let (port, _) = relay(accepted());
        let base = env(RelayFallback::Next, Some(port));
        let row = Some(RelayToggle { rating_key: SHOW.into() });
        let offer = |e: &ResolveEnv, f: RelayFacts<'_>, o: Option<&RelayOutcome>| relay_toggle_offer(e, &f, o);
        assert_eq!(offer(&base, facts(), None), row, "the reference title offers the row");

        let mut off = base.clone();
        off.relay = RelayEnv::Off;
        assert_eq!(offer(&off, facts(), None), None, "the relay off offers nothing");

        let none_for: Vec<(&str, Box<dyn Fn(&mut ResolveEnv, &mut RelayFacts<'static>)>)> = vec![
            ("no address", Box::new(|e, _| if let RelayEnv::On(on) = &mut e.relay { on.address = None })),
            ("no port", Box::new(|e, _| e.relay_port = None)),
            ("no Feed", Box::new(|e, _| e.backends.feed = false)),
            ("a preview", Box::new(|e, _| e.preview = true)),
            ("no source", Box::new(|_, f| f.part = "")),
            ("no key to remember", Box::new(|_, f| f.choice_key = "")),
            ("Dolby Vision", Box::new(|_, f| f.dolby_vision = true)),
            ("HDR", Box::new(|_, f| f.hdr = true)),
            ("too large", Box::new(|_, f| f.width = 3840)),
            ("audio", Box::new(|_, f| f.audio_plays = false)),
            ("container", Box::new(|_, f| f.container_plays = false)),
            ("Quality", Box::new(|_, f| f.quality_allows_original = false)),
            ("link", Box::new(|_, f| f.link_allows_original = false)),
            ("burn", Box::new(|_, f| f.subtitle_burn = true)),
        ];
        for (what, change) in none_for {
            let mut e = base.clone();
            let mut f = facts();
            change(&mut e, &mut f);
            assert_eq!(offer(&e, f, None), None, "{what}");
        }

        let some_for: Vec<(&str, Box<dyn Fn(&mut ResolveEnv, &mut RelayFacts<'static>)>)> = vec![
            ("library not selected", Box::new(|_, f| f.section = SECTION + 1)),
            ("refused earlier in this request", Box::new(|e, _| e.relay_refused = true)),
            ("marked never", Box::new(|e, _| if let RelayEnv::On(on) = &mut e.relay {
                on.choices = vec![RelayChoiceEntry::new(MACHINE, SHOW, Some(RelayChoice::Never))];
            })),
        ];
        for (what, change) in some_for {
            let mut e = base.clone();
            let mut f = facts();
            change(&mut e, &mut f);
            assert_eq!(offer(&e, f, None), row, "{what}");
        }

        let refused = |reason| RelayOutcome::Refused(RelayRefusal { reason });
        for reason in [RelayReason::Busy, RelayReason::Unreachable] {
            assert_eq!(offer(&base, facts(), Some(&refused(reason.clone()))), row, "{reason:?}: the relay could not, this time");
        }
        for reason in [RelayReason::Hdr, RelayReason::Other("new".into())] {
            assert_eq!(offer(&base, facts(), Some(&refused(reason.clone()))), None, "{reason:?}: declined by design");
        }
        assert_eq!(offer(&base, facts(), Some(&RelayOutcome::NotOffered(RelayNotOffered::LibraryNotSelected))), row);
    }

    /// The fallback setting applies only to an unavailable relay, and an earlier candidate's
    /// refusal is carried over without a second open.
    #[test]
    fn standard_skips_the_experimental_offer_only_when_the_relay_is_unavailable() {
        for (answer, fallback, skip) in [
            (RelayAnswer::Refused(RelayReason::Busy), RelayFallback::Standard, true),
            (RelayAnswer::Refused(RelayReason::Unreachable), RelayFallback::Standard, true),
            (RelayAnswer::Refused(RelayReason::Busy), RelayFallback::Next, false),
            (RelayAnswer::Refused(RelayReason::Hdr), RelayFallback::Standard, false),
            (RelayAnswer::Refused(RelayReason::Other("new".into())), RelayFallback::Standard, false),
            (accepted(), RelayFallback::Standard, false),
        ] {
            let (port, opener) = relay(answer.clone());
            let e = env(fallback, Some(port));
            let first = decide_relay(&e, &facts(), None);
            assert_eq!(first.skip_experimental, skip, "{answer:?} {fallback:?}");
            let again = decide_relay(&e, &facts(), first.outcome.as_ref().filter(|o| o.refusal().is_some()));
            assert_eq!(again.skip_experimental, skip);
            let opens = if matches!(answer, RelayAnswer::Accepted(_)) { 2 } else { 1 };
            assert_eq!(opener.asked.lock().unwrap().len(), opens, "a refusal is not asked twice");
        }
    }
}

/// **Cross-lane (the wave-1 integration): what the Relay player page writes is what `/v1/open` is
/// sent.** Each control's write goes through the door the page uses (`confirm` for the four
/// pickers, `set_relay_address` for the address, `confirm_relay_libraries` for the selection), the
/// resolve's snapshot is the unmodified one (`ResolveEnv::snapshot` reads the live cells, the
/// session cache and the seat's mirror), and the relay behind the port records the request. No
/// single lane could hold this: the doors are `relay-prefs`', the page is `relay-settings`', and the
/// snapshot and the open are `relay-route`'s.
#[test]
#[cfg(feature = "devtriggers")]
fn each_relay_setting_written_through_its_door_reaches_the_open() {
    use crate::route::{confirm, confirm_relay_libraries, seed_profile_prefs_for_test};
    use plx_plex::plex::session::prefs::{RelayCachePref, RelayEnginePref, RelayFallbackPref, RelayPresetPref, RelayWindowPref};
    use plx_plex::plex::session::{self, RelayEngine};
    const TOKEN: &str = "acct-relay-open";

    /// Puts the four live cells back however the test ends, while the temporary session still
    /// takes the writes.
    struct Defaults;
    impl Drop for Defaults {
        fn drop(&mut self) {
            confirm::<RelayEnginePref>(RelayEngine::Off);
            confirm::<RelayFallbackPref>(RelayFallback::Next);
            confirm::<RelayCachePref>(RelayCache::Window);
            confirm::<RelayWindowPref>(RelayWindow::DEFAULT);
            confirm::<RelayPresetPref>(RelayPreset::Auto);
        }
    }

    fn opened(ps: &mut PlaybackSession) -> (Plan, Vec<String>) {
        let (port, opener) = relay(accepted());
        let r = resolve(ps, hd_item, |env| env.relay_port = Some(port));
        let urls = opener.asked.lock().unwrap().iter().map(RelayOpenRequest::url).collect();
        (r.plan, urls)
    }

    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let stored = session::TempSession::new("relay-open-settings");
    stored.seated("u1", TOKEN);
    let mut record = session::Session { account_token: TOKEN.into(), ..Default::default() };
    record.client_id = "cid-test".into();
    session::save(&record);
    seed_profile_prefs_for_test(&session::peek());
    let _defaults = Defaults;
    let selection = || vec![RelayLibrary { machine_id: MACHINE.into(), key: SECTION }];

    // The defaults: Relay player Off. Nothing is sent and the plan carries no relay outcome.
    let (plan, urls) = opened(&mut ps);
    assert!(urls.is_empty(), "Off contacts no relay: {urls:?}");
    assert_eq!(plan.relay, None);

    // On alone, then with an address, relays nothing: no library is selected.
    assert!(confirm::<RelayEnginePref>(RelayEngine::On));
    assert!(opened(&mut ps).1.is_empty(), "On without an address or a library sends nothing");
    assert!(session::set_relay_address("192.168.1.20"));
    assert!(opened(&mut ps).1.is_empty(), "On with an address and no library sends nothing");

    // The library selected: one open, at the address with the default port, with the default cache.
    assert!(confirm_relay_libraries(selection()));
    let (plan, urls) = opened(&mut ps);
    assert_eq!(urls.len(), 1, "{urls:?}");
    assert!(urls[0].starts_with("http://192.168.1.20:8787/v1/open?server=m-relay&part="), "{}", urls[0]);
    assert!(urls[0].contains("&cache=window&ahead_s=600"), "{}", urls[0]);
    assert!(!urls[0].contains("preset"), "Automatic sends no preset: {}", urls[0]);
    assert_eq!(plan.url, STREAM, "and the accepted open is the play");

    // Preset: a forced one is sent as its word, at the end; Automatic again sends none.
    assert!(confirm::<RelayPresetPref>(RelayPreset::BB));
    let urls = opened(&mut ps).1;
    assert!(urls[0].ends_with("&preset=bb"), "{}", urls[0]);
    assert!(confirm::<RelayPresetPref>(RelayPreset::A));
    assert!(opened(&mut ps).1[0].ends_with("&preset=a"));
    assert!(confirm::<RelayPresetPref>(RelayPreset::Auto));
    assert!(!opened(&mut ps).1[0].contains("preset"));

    // Window length.
    assert!(confirm::<RelayWindowPref>(RelayWindow::of_minutes(4).unwrap()));
    let urls = opened(&mut ps).1;
    assert!(urls[0].contains("&cache=window&ahead_s=240"), "{}", urls[0]);

    // Cache.
    assert!(confirm::<RelayCachePref>(RelayCache::File));
    let urls = opened(&mut ps).1;
    assert!(urls[0].contains("&cache=file&"), "{}", urls[0]);

    // Address, with its own port.
    assert!(session::set_relay_address("192.168.1.21:9000"));
    let with_next = opened(&mut ps).1;
    assert!(with_next[0].starts_with("http://192.168.1.21:9000/v1/open?"), "{}", with_next[0]);

    // If the relay is unavailable: the choice is the app's own and is not sent.
    assert!(confirm::<RelayFallbackPref>(RelayFallback::Standard));
    let with_standard = opened(&mut ps).1;
    let stable = |url: &str| url.split("&psid=").next().unwrap_or_default().to_string();
    assert_eq!(stable(&with_standard[0]), stable(&with_next[0]), "the fallback changes nothing that is sent");

    // The library taken out again, then the switch turned Off: nothing is sent either time.
    assert!(confirm_relay_libraries(Vec::new()));
    assert!(opened(&mut ps).1.is_empty(), "no library selected sends nothing");
    assert!(confirm_relay_libraries(selection()));
    assert_eq!(opened(&mut ps).1.len(), 1);
    assert!(confirm::<RelayEnginePref>(RelayEngine::Off));
    let (plan, urls) = opened(&mut ps);
    assert!(urls.is_empty(), "Off again contacts no relay: {urls:?}");
    assert_eq!(plan.relay, None);
}

/// **Cross-lane (the relay x track memory): a relayed plan reads the show's remembered tracks as a
/// direct play does.** The control is the same episode with no record: the file's default audio and
/// the subtitle today's rules pick. With the profile's record (Japanese audio, subtitles Off) both
/// the direct and the relayed plan land on the remembered pair, with the same write-back.
#[test]
#[cfg(feature = "devtriggers")]
fn a_relayed_plan_applies_the_shows_remembered_tracks_like_a_direct_play() {
    use plx_plex::plex::session::prefs::{AudioMemo, SubtitleMemo, TrackMemoryEntry};
    const SHOW: &str = "4242";
    fn episode(sid: ServerId) -> plx_data::metadata::PlayingItem {
        plx_data::metadata::PlayingItem { kind: "episode".into(), show_rk: SHOW.into(), ..hd_item(sid) }
    }
    let remembered = || vec![TrackMemoryEntry::new(
        MACHINE,
        SHOW,
        Some(AudioMemo { lang: "jpn".into(), codec: "ac3".into(), channels: 2, ..Default::default() }),
        Some(SubtitleMemo::Off),
    )];
    let picks = |plan: &Plan| (plan.audio.as_ref().map(|a| a.sid), plan.feed_audio_ordinal, plan.sub_sid,
        plan.sub_render_ordinal, plan.write_back.is_some());
    let play = |memory: Vec<TrackMemoryEntry>, relayed: bool| {
        let mut ps = PlaybackSession::IDLE;
        let _g = fresh_registry(&mut ps);
        let (port, opener) = relay(accepted());
        let r = resolve(&mut ps, episode, |env| {
            env.memory = memory;
            env.fresh_play = true;
            if relayed {
                env.relay = relay_on(RelayFallback::Next, SECTION);
                env.relay_port = Some(port);
            }
        });
        assert_eq!(opener.asked.lock().unwrap().len(), usize::from(relayed));
        assert_eq!(r.plan.url == STREAM, relayed, "{}", r.plan.url);
        picks(&r.plan)
    };
    let control = play(Vec::new(), false);
    let direct = play(remembered(), false);
    let relayed = play(remembered(), true);
    assert_eq!(control.0, Some(11), "control: the file's default audio");
    assert_eq!((direct.0, direct.2), (Some(12), 0), "the record: Japanese audio, subtitles Off");
    assert_ne!(direct, control, "the record changed the play");
    assert_eq!(relayed, direct, "and the relayed plan is the same play");
}

/// **Cross-lane (the player menu's Relay row x the fallback x the library selection): a show turned
/// On that the relay then declines plays as it did before, with one notice.** The episode's library
/// is not selected, so only the remembered "relay" (`relay-toggle`) has the resolve ask the relay at
/// all; the relay answers `busy` (`relay-fallback`'s start refusal), and the plan is today's for the
/// same episode with the row still offered, reading Off, and the notice owed once. The control is
/// the same resolve without the choice: the relay is not asked and nothing is owed. A show turned
/// Off in a selected library is likewise never asked and owes nothing.
#[test]
#[cfg(feature = "devtriggers")]
fn a_show_turned_on_that_the_relay_declines_plays_as_before_with_one_notice() {
    use crate::route::{RelayNotice, RelayToggle};
    use plx_plex::plex::session::{RelayChoice, RelayChoiceEntry};
    const SHOW: &str = "4242";
    fn episode(sid: ServerId) -> plx_data::metadata::PlayingItem {
        plx_data::metadata::PlayingItem { kind: "episode".into(), show_rk: SHOW.into(), ..hd_item(sid) }
    }
    let base = today(episode);
    let row = Some(RelayToggle { rating_key: SHOW.into() });
    let run = |section: i64, choice: Option<RelayChoice>| {
        let mut ps = PlaybackSession::IDLE;
        let _g = fresh_registry(&mut ps);
        let (port, opener) = relay(RelayAnswer::Refused(RelayReason::Busy));
        let r = resolve(&mut ps, episode, |env| {
            env.relay = relay_on(RelayFallback::Next, section);
            if let RelayEnv::On(on) = &mut env.relay {
                on.choices = vec![RelayChoiceEntry::new(MACHINE, SHOW, choice)];
            }
            env.relay_port = Some(port);
        });
        assert_eq!(fingerprint(&r.plan), base, "{section} {choice:?}: the play is today's");
        assert_eq!(r.plan.relay_toggle, row, "{section} {choice:?}: the row stays offered");
        super::test_support::apply_plan(&mut ps, r.plan, "rk-relay");
        assert_eq!(relay_toggle(&ps), Some(false), "{section} {choice:?}: and reads Off");
        let asked = opener.asked.lock().unwrap().len();
        let first = take_relay_notice(&mut ps);
        assert_eq!(take_relay_notice(&mut ps), None, "{section} {choice:?}: a notice is owed once");
        (asked, first)
    };
    let unselected = SECTION + 1;
    assert_eq!(run(unselected, Some(RelayChoice::Relay)), (1, Some(RelayNotice::Busy)), "turned On, declined");
    assert_eq!(run(unselected, None), (0, None), "the control: an unselected library asks nothing");
    assert_eq!(run(SECTION, Some(RelayChoice::Never)), (0, None), "turned Off in a selected library");
    assert_eq!(run(SECTION, None), (1, Some(RelayNotice::Busy)), "the selection alone asks, as before");
}

fn carried_plan(item: fn(ServerId) -> plx_data::metadata::PlayingItem, spent: bool) -> (Plan, Arc<FixedRelay>) {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let (port, opener) = relay(accepted());
    let plan = resolve(&mut ps, item, |env| {
        env.relay_refused = spent;
        env.relay = relay_on(RelayFallback::Next, SECTION);
        env.relay_port = Some(port);
        let retry = RetryContext {
            selection: Some(HeldSelection { part_id: 970001, audio_sid: 12, sub_sid: 21 }),
            ..current_retry_context(&PlaybackSession::IDLE, 61_000_000_000)
        };
        env.resume_ns = retry.resume_ns;
        apply_retry(env, retry);
    }).plan;
    (plan, opener)
}

#[test]
fn relay_carried_embedded_pick_keeps_the_open_and_the_row() {
    let (plan, opener) = carried_plan(hd_item, false);
    assert!(matches!(plan.relay, Some(RelayOutcome::Relayed(_))),
        "relay={:?} toggle={:?}", plan.relay, plan.relay_toggle);
    assert!(plan.relay_toggle.is_some());
    let asked = opener.asked.lock().unwrap();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].start_ms, 61_000);
    assert_eq!((plan.sub_sid, plan.sub_render_ordinal), (21, Some(0)));
    assert_eq!(plan.audio.as_ref().map(|a| a.sid), Some(12));
}

#[test]
fn relay_carried_pick_does_not_reopen_a_failed_relay() {
    let (plan, opener) = carried_plan(hd_item, true);
    assert!(matches!(plan.relay, Some(RelayOutcome::NotOffered(RelayNotOffered::RefusedForThisPlay))));
    assert!(opener.asked.lock().unwrap().is_empty());
    assert!(plan.relay_toggle.is_some(), "the viewer can still turn the relay back on");
}

#[test]
fn relay_carried_sidecar_must_be_the_one_the_direct_landing_restores() {
    fn sidecar(sid: ServerId, codec: &str, id: i64) -> plx_data::metadata::PlayingItem {
        let mut item = hd_item(sid);
        item.subs = vec![plx_data::metadata::Stream {
            key: format!("/library/streams/{id}"), codec: codec.into(), ..sub(id, -1, "eng", true)
        }];
        item
    }
    let (plan, opener) = carried_plan(|sid| sidecar(sid, "srt", 21), false);
    assert!(matches!(plan.relay, Some(RelayOutcome::Relayed(_))));
    assert!(plan.relay_toggle.is_some());
    assert_eq!(opener.asked.lock().unwrap().len(), 1);

    assert_eq!(plan.playing.as_ref().and_then(plx_data::metadata::server_selected_sidecar).map(|s| s.id), Some(21));

    // A PGS sidecar needs a server burn. A different text sidecar cannot replace a missing pick.
    for (plan, opener) in [
        carried_plan(|sid| sidecar(sid, "pgs", 21), false),
        carried_plan(|sid| sidecar(sid, "srt", 22), false),
    ] {
        assert!(matches!(plan.relay, Some(RelayOutcome::NotOffered(RelayNotOffered::SubtitleBurn))));
        assert!(plan.relay_toggle.is_none());
        assert!(opener.asked.lock().unwrap().is_empty());
    }
}

/// A discarded acceptance is still proof that the relay answered. Its close
/// was sent before the PMS retry, so there is no close left on this landing.
#[test]
#[cfg(feature = "devtriggers")]
fn a_stream_limit_retry_remembers_the_discarded_relay_answer() {
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let (port, opener) = relay(accepted());
    let discarded = RelayOutcome::NotOffered(RelayNotOffered::Audio);
    let r = resolve(&mut ps, hd_item, |env| {
        env.relay = relay_on(RelayFallback::Next, SECTION);
        env.relay_port = Some(port);
        env.relay_before_stream_limit = Some(discarded.clone());
    });
    assert!(opener.asked.lock().unwrap().is_empty(), "one open per resolve");
    assert_eq!(r.plan.relay, Some(discarded));
    assert!(r.plan.relay_toggle.is_none());
    assert!(r.plan.relay_closes.is_empty());
    let mut absence = RelayAbsence { since: Some(0), ..RelayAbsence::CLEAR };
    assert_eq!(absence.land(&r.plan, RELAY_ABSENCE_MS, false), None);
    assert_eq!(absence.since, None, "a successful open clears the old outage");
}
