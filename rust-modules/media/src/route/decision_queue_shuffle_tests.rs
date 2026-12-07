//! **A shuffled play stays in its shuffled queue.** The viewer's Shuffle on a show or a season
//! creates one PlayQueue with `shuffle=1` (`plx_plex::plex::Client::create_shuffled_play_queue`) and
//! starts its selected row ([`request_play_shuffled`]). From there the queue's OWN order is the
//! authority: the row the resolve lands is that queue's, Up Next is the queue's next row (not the
//! next episode in broadcast order), the last row of the queue has no Up Next, and a re-resolve of
//! a play in the queue re-reads it ([`kept_queue`]) instead of POSTing a new show-keyed queue,
//! which would come back in broadcast order.
//!
//! The loopback PMS answers the window read of the shuffled queue with its rows in the shuffled
//! order, and counts every `POST /playQueues`: none may be sent.
use super::test_support::*;
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const SHOW: &str = "50";
const QUEUE: i64 = 91;
/// The shuffled queue: (ratingKey, playQueueItemID, episode index), in the SERVER's order, which
/// is not broadcast order.
const SHUFFLED: [(&str, i64, i64); 4] = [("103", 9003, 3), ("101", 9001, 1), ("104", 9004, 4), ("102", 9002, 2)];

fn shuffled_rows(sid: plx_plex::plex::ServerId) -> Vec<plx_plex::plex::QueueRow> {
    SHUFFLED
        .iter()
        .map(|(rk, id, index)| plx_plex::plex::QueueRow {
            item_id: *id,
            sid,
            rk: (*rk).to_owned(),
            kind: "episode".into(),
            show_rk: SHOW.into(),
            show_title: "Show".into(),
            season: 1,
            index: *index,
            part: format!("/library/parts/{rk}/file.mkv"),
            vcodec: "h264".into(),
            acodec: "aac".into(),
            ..Default::default()
        })
        .collect()
}

/// The window read of the shuffled queue: every row, in the shuffled order, the first selected.
fn window_answer() -> Vec<u8> {
    let rows: Vec<String> = SHUFFLED
        .iter()
        .map(|(rk, id, index)| {
            format!(
                r#"{{"ratingKey":"{rk}","playQueueItemID":{id},"type":"episode","title":"E{index}",
                "grandparentRatingKey":"{SHOW}","grandparentTitle":"Show","parentIndex":1,"index":{index},
                "duration":1200000,"Media":[{{"videoCodec":"h264","audioCodec":"aac",
                "Part":[{{"key":"/library/parts/{rk}/file.mkv"}}]}}]}}"#
            )
        })
        .collect();
    format!(
        r#"{{"MediaContainer":{{"size":4,"playQueueID":{QUEUE},"playQueueVersion":3,"playQueueShuffled":1,
        "playQueueSelectedItemID":9003,"playQueueSelectedItemOffset":0,"playQueueTotalCount":4,"Metadata":[{}]}}}}"#,
        rows.join(",")
    )
    .into_bytes()
}

struct Pms {
    port: i32,
    requests: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Pms {
    fn serving() -> Pms {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        listener.set_nonblocking(true).expect("nonblocking");
        let port = listener.local_addr().unwrap().port() as i32;
        let requests = Arc::new(Mutex::new(Vec::<String>::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (log, stopping) = (Arc::clone(&requests), Arc::clone(&stop));
        let worker = std::thread::spawn(move || {
            while !stopping.load(Ordering::Acquire) {
                match plx_base::testnet::accept(&listener) {
                    Ok((mut socket, _)) => {
                        socket.set_nonblocking(false).expect("blocking");
                        let line = drain_http(&mut socket);
                        log.lock().unwrap().push(line.clone());
                        let body = if line.contains("/decision?") {
                            MDE_DIRECTPLAY.to_vec()
                        } else if line.starts_with(&format!("GET /playQueues/{QUEUE}?")) {
                            window_answer()
                        } else {
                            EMPTY_MC.to_vec()
                        };
                        write_json(&mut socket, &body);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(2))
                    }
                    Err(e) => panic!("accept: {e}"),
                }
            }
        });
        Pms { port, requests, stop, worker: Some(worker) }
    }

    fn queue_posts(&self) -> Vec<String> {
        self.requests.lock().unwrap().iter().filter(|l| l.starts_with("POST /playQueues")).cloned().collect()
    }
}

impl Drop for Pms {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        plx_plex::plex::reset_servers_for_test();
    }
}

/// The registry guard, the session and the server of one test. Field order is drop order.
struct Fx {
    pms: Pms,
    ps: PlaybackSession,
    _guard: plx_base::testlock::Serial,
}

impl Fx {
    fn new() -> Fx {
        let mut ps = PlaybackSession::IDLE;
        let guard = fresh_registry(&mut ps);
        Fx { pms: Pms::serving(), ps, _guard: guard }
    }

    fn sid(&self) -> plx_plex::plex::ServerId {
        assert!(plx_net::net::global_init());
        plx_plex::plex::register_for_test("shuffle-queue", "127.0.0.1", self.pms.port, "token", "shuffle-client")
    }

    /// The plan a play of row `at` of the shuffled queue lands, the queue handed in as a just-created
    /// continuation (what [`request_play_shuffled`] hands the resolve).
    fn play(&self, sid: plx_plex::plex::ServerId, at: usize) -> Plan {
        let rows = shuffled_rows(sid);
        let target = rows[at].clone();
        let mut env = ResolveEnv::snapshot(&self.ps, plx_data::stores::metadata::MetadataStore::default().view(), sid, &target.rk);
        env.cached_item = Some(fourk_item(sid, vec![eac3_track()]));
        env.queue_show_rk = SHOW.into();
        env.adopted_play_queue = Some(QUEUE);
        env.queue_continuation = Some(
            crate::route::QueueContinuation::created(QUEUE.to_string(), 3, rows, &target)
                .expect("the row is in the queue"),
        );
        build_stream(&plx_base::task::OffFrame::for_test(), &target.rk, &target.part, "hevc", "eac3", &env)
    }
}

fn rks(plan: &Plan) -> Vec<&str> {
    plan.queue.iter().map(|r| r.rk.as_str()).collect()
}

/// **The shuffled queue is the one the play lands, in the server's order**: no queue is POSTed,
/// the timeline's ids are the shuffled queue's own, and Up Next is the queue's next row (episode 1
/// after episode 3), not the next episode of the show.
#[test]
#[cfg(feature = "devtriggers")]
fn a_shuffled_play_lands_its_own_queue_and_offers_the_queues_next_row() {
    let fx = Fx::new();
    let sid = fx.sid();
    let plan = fx.play(sid, 0);
    assert_eq!(rks(&plan), ["103", "101", "104", "102"], "the server's order, not broadcast order");
    assert_eq!((plan.pq_id.as_str(), plan.pq_item_id.as_str()), ("91", "9003"));
    assert_eq!(plan.up_next.as_ref().map(|u| u.rk.as_str()), Some("101"), "Up Next is the queue's next row");
    assert!(fx.pms.queue_posts().is_empty(), "no queue was created: {:?}", fx.pms.queue_posts());
}

/// **The last row of the shuffled queue ends the play as a show's last episode does**: it has no
/// Up Next, even though episodes of the show (in broadcast order, 103 and 104) follow it.
#[test]
#[cfg(feature = "devtriggers")]
fn the_last_row_of_a_shuffled_queue_has_no_up_next() {
    let fx = Fx::new();
    let sid = fx.sid();
    let plan = fx.play(sid, 3);
    assert_eq!(plan.pq_item_id, "9002");
    assert!(plan.up_next.is_none(), "nothing follows the queue's last row");
    assert!(fx.pms.queue_posts().is_empty(), "{:?}", fx.pms.queue_posts());
}

/// The session as a landed play of row `at` of the shuffled queue leaves it.
fn playing(ps: &mut PlaybackSession, sid: plx_plex::plex::ServerId, at: usize) {
    let rows = shuffled_rows(sid);
    ps.cur_sid = sid;
    ps.cur_rk = rows[at].rk.clone();
    ps.pq_id = QUEUE.to_string();
    ps.pq_item_id = rows[at].item_id.to_string();
    ps.pq_version = 3;
    ps.queue = rows;
}

fn request(sid: plx_plex::plex::ServerId, rk: &str, adopted: Option<i64>) -> PlaybackRequest {
    PlaybackRequest {
        sid, rk: rk.into(), part: format!("/library/parts/{rk}/file.mkv"), vcodec: "h264".into(),
        acodec: "aac".into(), title: "Show".into(), ctx: String::new(), preview: false, live: None,
        version: None, show_rk: SHOW.into(), adopted_play_queue: adopted,
    }
}

/// **A re-resolve of a play in the shuffled queue stays in it.** Every retry path (a quality change,
/// a recovery, a foreground restore) hands the common door no continuation; for a request in a kept
/// queue the door re-reads that queue around the request's own row, so Next after a quality change
/// is still the queue's next row. A request in no kept queue (an ordinary play) gets nothing, and
/// re-resolves exactly as before; so does one whose queue is no longer the session's.
#[test]
#[cfg(feature = "devtriggers")]
fn a_re_resolve_of_a_play_in_a_kept_queue_re_reads_that_queue() {
    let mut ps = PlaybackSession::IDLE;
    let _guard = fresh_registry(&mut ps);
    let sid = plx_plex::plex::ServerId::from_raw(1);
    playing(&mut ps, sid, 1);

    let kept = kept_queue(&ps, &request(sid, "101", Some(QUEUE))).expect("the playing row of the kept queue");
    let landed = kept.resolve();
    assert_eq!((landed.id.as_str(), landed.item_id.as_str()), ("91", "9001"));
    assert_eq!(landed.rows.iter().map(|r| r.rk.as_str()).collect::<Vec<_>>(), ["103", "101", "104", "102"]);
    assert_eq!(landed.up_next.as_ref().map(|u| u.rk.as_str()), Some("104"), "the queue's next row");

    // A re-resolve of the NEXT row before its plan landed (the session still plays 101): found by key.
    let pending = kept_queue(&ps, &request(sid, "104", Some(QUEUE))).expect("a row of the kept queue");
    assert_eq!(pending.resolve().item_id, "9004");

    assert!(kept_queue(&ps, &request(sid, "101", None)).is_none(), "an ordinary play keeps no queue");
    assert!(kept_queue(&ps, &request(sid, "101", Some(88))).is_none(), "the session holds another queue");
    assert!(kept_queue(&ps, &request(sid, "999", Some(QUEUE))).is_none(), "an item the queue does not hold");
}
