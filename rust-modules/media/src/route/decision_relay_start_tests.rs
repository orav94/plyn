//! **A resumed play tells the relay where it starts** (`docs/pc-shader-relay.md`, "The route";
//! the relay's contract, `/v1/open`'s `start_ms`). The resume a play starts at is part of the play
//! REQUEST: the request door snapshots the resolve's environment and hands it to the worker at the
//! press, so a position attached any later never reaches the open. These tests drive the real door
//! and the real worker against a loopback server, with a relay behind the port that records what it
//! is asked.
use super::test_support::*;
use super::*;
use crate::route::{RelayAccepted, RelayAnswer, RelayOpenRequest, RelayOpener, RelayPort};
use plx_plex::plex::session::{self as session, RelayCache, RelayEngine, RelayFallback, RelayLibrary, RelayPreset, RelayWindow};
use std::sync::{Arc, Mutex};

const MACHINE: &str = "m-relay-start";
const SECTION: i64 = 7;
const TOKEN: &str = "acct-relay-start";
const PART: &str = "/library/parts/5101/1/file.mkv";

/// A 1080p SDR h264/ac3 film in library section [`SECTION`], twenty minutes long: a title the relay
/// takes.
const FILM: &[u8] = br#"{"MediaContainer":{"Metadata":[{"ratingKey":"rk-rs","type":"movie","librarySectionID":7,"duration":1200000,"Media":[
  {"id":5100,"duration":1200000,"bitrate":2372,"width":1920,"height":1080,"videoCodec":"h264","audioCodec":"ac3","container":"mkv",
   "Part":[{"id":5101,"duration":1200000,"key":"/library/parts/5101/1/file.mkv","container":"mkv","Stream":[
     {"id":51011,"streamType":1,"codec":"h264","index":0},
     {"id":51012,"streamType":2,"codec":"ac3","channels":6,"index":1,"languageCode":"eng","default":true,"selected":true}]}]}]}]}}"#;

struct Recording {
    asked: Mutex<Vec<RelayOpenRequest>>,
    busy: bool,
}

impl RelayOpener for Recording {
    fn open(&self, request: &RelayOpenRequest) -> RelayAnswer {
        self.asked.lock().unwrap().push(request.clone());
        if self.busy {
            return RelayAnswer::Refused(crate::route::RelayReason::Busy);
        }
        RelayAnswer::Accepted(RelayAccepted {
            sparse: None,
            url: "http://192.168.1.20:8787/v1/s/0a1b2c3d4e5f6a7b/stream.mkv".into(),
            session: "0a1b2c3d4e5f6a7b".into(),
            width: 3840,
            height: 2160,
            preset: "A+A".into(),
        })
    }
}

/// A direct play, optionally preceded by one stream-limit refusal.
fn film_server(stream_limit: bool) -> (i32, std::sync::mpsc::Sender<()>, std::thread::JoinHandle<usize>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port() as i32;
    listener.set_nonblocking(true).unwrap();
    let (done, stop) = std::sync::mpsc::channel::<()>();
    let mut decisions = 0;
    let handle = std::thread::spawn(move || loop {
        match plx_base::testnet::accept(&listener) {
            Ok((mut socket, _)) => {
                let line = drain_http(&mut socket);
                let body: &[u8] = if line.starts_with("GET /library/metadata/rk-rs") {
                    FILM
                } else if line.contains("/decision?") {
                    decisions += 1;
                    if stream_limit && decisions == 1 {
                        super::stream_limit_tests::STREAM_LIMIT_BODY
                    } else {
                        MDE_DIRECTPLAY
                    }
                } else {
                    EMPTY_MC
                };
                write_json(&mut socket, body);
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if !matches!(stop.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)) {
                    break decisions;
                }
                std::thread::yield_now();
            }
            Err(e) => panic!("fixture accept: {e}"),
        }
    });
    (port, done, handle)
}

/// Puts the relay's live cells back however the test ends, while the temporary session still takes
/// the writes.
struct Defaults;
impl Drop for Defaults {
    fn drop(&mut self) {
        use plx_plex::plex::session::prefs::{RelayCachePref, RelayEnginePref, RelayFallbackPref, RelayPresetPref, RelayWindowPref};
        let _ = confirm_relay_libraries(Vec::new());
        confirm::<RelayEnginePref>(RelayEngine::Off);
        confirm::<RelayFallbackPref>(RelayFallback::Next);
        confirm::<RelayCachePref>(RelayCache::Window);
        confirm::<RelayWindowPref>(RelayWindow::DEFAULT);
        confirm::<RelayPresetPref>(RelayPreset::Auto);
    }
}

/// **Press Play on the film** at `resume_ns` through the request door, as the app does, and return
/// every open the relay was sent by the resolve that press started.
fn opens_for_a_fresh_play(resume_ns: i64) -> Vec<RelayOpenRequest> {
    resolve_film(resume_ns, false)
}

fn resolve_film(resume_ns: i64, stream_limit: bool) -> Vec<RelayOpenRequest> {
    use plx_plex::plex::session::prefs::RelayEnginePref;
    let mut ps = PlaybackSession::IDLE;
    let _g = fresh_registry(&mut ps);
    let stored = session::TempSession::new("relay-start");
    stored.seated("u1", TOKEN);
    let record = session::Session { account_token: TOKEN.into(), client_id: "cid-relay-start".into(), ..Default::default() };
    session::save(&record);
    seed_profile_prefs_for_test(&session::peek());
    let _defaults = Defaults;
    assert!(confirm::<RelayEnginePref>(RelayEngine::On));
    assert!(session::set_relay_address("192.168.1.20"));
    assert!(confirm_relay_libraries(vec![RelayLibrary { machine_id: MACHINE.into(), key: SECTION }]));

    assert!(plx_net::net::global_init() && crate::curlio::available());
    let (port, done, server) = film_server(stream_limit);
    let sid = plx_plex::plex::register_for_test(MACHINE, "127.0.0.1", port, "token", "cid-relay-start");
    plx_plex::plex::client_for(sid).unwrap().set_link(plx_plex::plex::probe::Location::Local);
    let opener = Arc::new(Recording { asked: Mutex::new(Vec::new()), busy: stream_limit });
    ps.install_relay_port(RelayPort::new(opener.clone()));
    let mut meta = plx_data::stores::metadata::MetadataStore::default();

    assert!(request_play(&mut ps, &mut meta, plx_os::devcaps::caps(), sid, "rk-rs", PART, "h264", "ac3",
        "Film", "", None, "", resume_ns));
    let finished = wait_resolve_workers_for_test(std::time::Duration::from_secs(15));
    assert_eq!(has_pending_play_resume_for_test(), resume_ns > 0);
    if stream_limit {
        use crate::route::resolve_mailbox::{MailboxFx, MailboxInput};
        assert!(play_pending());
        assert!(arm_play_resume(&mut ps, 93_000_000_000));
        let mut fx = step_mailbox(MailboxInput::TakeLanding);
        let Some(MailboxFx::DeliverLanding { landing, resume_ns }) = fx.pop() else {
            panic!("missing retry landing");
        };
        assert_eq!(resume_ns, 93_000_000_000);
        assert!(!landing.plan.url.is_empty());
        assert_eq!(landing.plan.relay.as_ref().and_then(crate::route::RelayOutcome::refusal)
            .map(|r| &r.reason), Some(&crate::route::RelayReason::Busy));
        retire_abandoned_plan(landing.plan);
        assert!(!arm_play_resume(&mut ps, 1));
    }
    cancel_play(&mut ps);
    assert!(!has_pending_play_resume_for_test());
    assert!(wait_resolve_workers_for_test(std::time::Duration::from_secs(15)));
    done.send(()).unwrap();
    let decisions = server.join().unwrap();
    if stream_limit { assert_eq!(decisions, 2, "one stream-limit retry"); }
    plx_plex::plex::reset_servers_for_test();
    assert!(finished, "the resolve worker ended");
    let asked = opener.asked.lock().unwrap().clone();
    asked
}

/// A fresh play resumed at 854 s sends `start_ms=854000` with its open: the relay prepares that
/// group beside the first ones instead of the file's beginning (the journal's cold 2.2 s seek).
#[test]
fn a_fresh_play_resumed_at_a_position_opens_the_relay_there() {
    let asked = opens_for_a_fresh_play(854_000_000_000);
    assert_eq!(asked.len(), 1, "one open per resolve: {asked:?}");
    assert_eq!(asked[0].start_ms, 854_000, "the open carries the resume the play was requested at");
    assert_eq!(asked[0].part, PART);
}

/// A play from the beginning sends `start_ms=0`.
#[test]
fn a_fresh_play_from_the_beginning_opens_the_relay_at_zero() {
    let asked = opens_for_a_fresh_play(0);
    assert_eq!(asked.len(), 1, "one open per resolve: {asked:?}");
    assert_eq!(asked[0].start_ms, 0);
}

#[test]
fn a_stream_limit_retry_keeps_the_relay_refusal_and_late_resume_override() {
    let asked = resolve_film(61_000_000_000, true);
    assert_eq!(asked.len(), 1, "the retry is still the same resolve");
    assert_eq!(asked[0].start_ms, 61_000, "the open uses the position at the press");
}
