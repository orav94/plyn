//! The menu-play wait of a Shuffle press (`MenuPlayAwait::for_shuffle`, `app::shuffle`): the
//! shuffled PlayQueue is asked for off the frame, and its landing plays the queue's selected
//! episode in that queue; a press whose queue never comes lands on the show's page.
//!
//! Every tick runs inside `task::FrameScope::enter()`, as `app/run.rs` drives the wait, so a queue
//! POST made ON the frame would trip `assert_may_block`.

use super::*;
use plx_data::stores::metadata::MetadataCmd;
use plx_plex::plex::ServerId;
use crate::app::bridge::test_support::Pms;

const SHOW: &str = "50";

/// `GET /identity`: the machine id the queue's `uri` names (a test server registers with none).
fn identity() -> (&'static str, String) {
    ("200 OK", r#"{"MediaContainer":{"machineIdentifier":"mach-shuffle"}}"#.into())
}

/// The server's shuffled queue of show 50, episode 3 first: answered ONLY to a `shuffle=1` POST
/// whose `uri` is the show, so a play here proves what was asked.
fn shuffled(path: &str, query: &str) -> (&'static str, String) {
    if path == "/identity" {
        return identity();
    }
    if path == "/playQueues" && query.contains("shuffle=1") && query.contains("metadata%2F50") {
        let row = |id: i64, rk: &str, index: i64| format!(
            r#"{{"playQueueItemID":{id},"ratingKey":"{rk}","type":"episode","title":"E{index}","grandparentTitle":"Show",
            "grandparentRatingKey":"50","parentIndex":1,"index":{index},"duration":1200000,
            "Media":[{{"videoCodec":"h264","audioCodec":"aac","Part":[{{"key":"/library/parts/{rk}/file.mkv"}}]}}]}}"#);
        return ("200 OK", format!(
            r#"{{"MediaContainer":{{"playQueueID":2,"playQueueVersion":1,"playQueueShuffled":1,"playQueueSelectedItemID":3,
            "playQueueSelectedItemOffset":0,"playQueueTotalCount":3,"Metadata":[{},{},{}]}}}}"#,
            row(3, "103", 3), row(1, "101", 1), row(2, "102", 2)));
    }
    ("200 OK", r#"{"MediaContainer":{}}"#.into())
}

/// A server that never shuffles: every POST answers the show's own row, which plays nothing.
fn unshuffled(path: &str, _query: &str) -> (&'static str, String) {
    if path == "/identity" {
        return identity();
    }
    if path == "/playQueues" {
        return ("200 OK", r#"{"MediaContainer":{"playQueueID":1,"playQueueSelectedItemID":1,"playQueueTotalCount":1,
            "Metadata":[{"playQueueItemID":1,"ratingKey":"50","type":"show"}]}}"#.into());
    }
    ("200 OK", r#"{"MediaContainer":{}}"#.into())
}

struct Rig {
    ps: plx_media::route::PlaybackSession,
    pa: plx_media::player::adapter::PlayerAdapter,
    pages: plx_ui::dispatch::Dispatcher<super::bridge::AppHost>,
    bridge: crate::app::runtime_owners::Harness,
    wait: Option<MenuPlayAwait>,
    /// The press's ticket, kept past the wait so the rig outlives the worker that settles it.
    ticket: crate::app::shuffle::Ticket,
    sid: ServerId,
    _guard: plx_base::testlock::Serial,
}

impl Rig {
    /// A Shuffle press on show 50 of the server at `port`, its queue just asked for.
    fn press(port: i32) -> Rig {
        let guard = plx_base::testlock::serial();
        assert!(plx_net::net::global_init() && plx_net::net::available() && plx_net::net::threaded_tls_ready());
        let mt = unsafe { plx_base::task::MainThread::assume() };
        let owner = crate::app::runtime_owners::Harness::new(|| 0);
        plx_plex::plex::reset_servers_for_test();
        let sid = plx_plex::plex::register_for_test("shuffle", "127.0.0.1", port, "t", "c-shuffle");
        plx_plex::plex::client_for(sid).unwrap().set_link(plx_plex::plex::probe::Location::Local);
        let ticket = crate::app::shuffle::ask(sid, SHOW);
        Rig {
            ps: plx_media::route::PlaybackSession::default(),
            pa: plx_media::player::adapter::PlayerAdapter::new(mt),
            pages: plx_ui::dispatch::Dispatcher::<super::bridge::AppHost>::new(),
            bridge: owner,
            wait: Some(MenuPlayAwait::for_shuffle(sid, SHOW.into(), ticket.clone(), 1000, 0)),
            ticket,
            sid,
            _guard: guard,
        }
    }

    fn tick(&mut self, now: u32) {
        let _frame = plx_base::task::FrameScope::enter();
        unsafe {
            menu_play_tick(&mut self.ps, &mut self.pa, &mut self.pages, &mut self.bridge.bridge(), &mut self.wait, now);
        }
    }

    /// Tick until the wait ends, or ~5 s of 2 ms naps.
    fn tick_until_settled(&mut self) {
        for n in 0..2500u32 {
            self.tick(n);
            if self.wait.is_none() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        panic!("the shuffle wait never settled");
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        // The queue worker reads the server registry: it settles before the registry is reset.
        for _ in 0..2500 {
            if self.ticket.poll() != crate::app::shuffle::Poll::Asking {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        // The rig in `menu_play_season_tests.rs`, for the same reason: a landing that played began a
        // resolve, withdrawn and joined before the registry it reads is reset.
        plx_media::route::cancel_play(&mut self.ps);
        let joined = plx_media::route::wait_resolve_workers_for_test(std::time::Duration::from_secs(5));
        self.bridge.metadata_mut().run(MetadataCmd::Clear);
        plx_plex::plex::reset_servers_for_test();
        assert!(joined || std::thread::panicking(), "a resolve worker outlived its test");
    }
}

/// **The press plays the server's first pick, in the shuffled queue.** The frame that armed the
/// wait made no request; the landing requests the queue's selected episode (103, episode 3) and
/// enters the player, and the play stays in queue 2 (the id the timeline and a re-resolve use).
#[test]
fn a_shuffle_press_plays_the_queues_first_pick_in_that_queue() {
    let pms = Pms::serve_query(shuffled);
    let mut rig = Rig::press(pms.port);
    rig.tick_until_settled();
    let readout = plx_media::route::external_player_readout(&rig.ps);
    assert_eq!(plx_media::route::request_sid(&rig.ps), Some(rig.sid), "a play was requested");
    assert_eq!((readout.rk.as_str(), readout.pq_id.as_str()), ("103", "2"), "the server's first pick, in its queue");
    assert!(rig.pages.has_pending_navigation(), "and the player is entered");
}

/// **A press whose queue starts on nothing playable lands on the show's page** and plays nothing:
/// a server that answered the show's own row (it did not expand the show) shuffles nothing.
#[test]
fn a_shuffle_press_with_no_playable_queue_opens_the_show_instead() {
    let pms = Pms::serve_query(unshuffled);
    let mut rig = Rig::press(pms.port);
    rig.tick_until_settled();
    assert_eq!(plx_media::route::request_sid(&rig.ps), None, "nothing was requested");
    assert!(rig.pages.has_pending_navigation(), "the show's page opens instead");
}

/// The wait's 12 s ceiling bounds a queue that never answers: a refused port's POST fails fast,
/// so the ceiling is driven by a frame past it while the ticket may still be asking.
#[test]
fn the_ceiling_ends_a_shuffle_wait() {
    let mut rig = Rig::press(1);
    rig.tick(12_001);
    assert!(rig.wait.is_none(), "past the ceiling, or on the failure, the wait ends");
    assert_eq!(plx_media::route::request_sid(&rig.ps), None);
    assert!(rig.pages.has_pending_navigation(), "and lands on the page");
}
