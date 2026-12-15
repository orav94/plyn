//! A direct-play body that the server stops sending before its length.
//!
//! Field report (FinNative on webOS 6.5.3, 4K direct play from Jellyfin): seven minutes into a
//! film the transfer stopped at 75.9 MB with the connection still open, the queues ran dry and
//! the picture froze; Play did nothing and a seek (a fresh ranged request) recovered it. The
//! plaintext socket source never reopened a body that ended early or went silent. These serve a
//! body that stops short, then answer the ranged reopen, and read through `read_cb`.
//!
//! A second report (an 18.4 GB direct play from Jellyfin on exFAT): the body ended at the same byte
//! every time and every reopen there answered with nothing. Nine reopens later the demuxer took the
//! cut for the end of the file, pushed EOS and the player sat at "Playing (stalled)" for good.

use super::*;
use std::io::{Read, Write};

/// A loopback server. The first connection gets `first` (a head promising 8 bytes and fewer) and
/// is then closed, or held open without a byte more when `hold` is set; every later connection
/// gets the 206 answer for its `Range`, or a 206 with an empty body when `stuck` is set. Records
/// each request head.
struct ShortBody {
    port: u16,
    /// Lets a held first connection continue: it then gets [`REST`] and is closed.
    release: std::sync::Arc<AtomicBool>,
    heads: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    stop: std::sync::Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

const BODY: &[u8] = b"ABCDEFGH";

/// What a held connection sends once released.
const REST: &[u8] = b"EFGH";

/// A body with no length, as a progressive transcode (`start.mkv`) answers.
const UNSIZED_HEAD: &[u8] = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nABCD";

/// How the server answers a reopen (every request after the first).
#[derive(Clone, Copy, PartialEq)]
enum Reopen {
    /// A 206 for the `Range`, from the byte asked for.
    Honest,
    /// A 206 with an empty body.
    Stuck,
    /// A 200 with the whole body: the Range was ignored (or a transcode restarted).
    Full200,
    /// A 206 whose `Content-Range` starts at byte 0, whatever was asked.
    WrongStart,
    /// A 206 head for the `Range`, then not a byte more on a connection held open.
    Silent,
    /// The request is read and the connection closed with no answer.
    Refused,
    /// The relay has forgotten the session named by the stream URL.
    Gone,
    /// Accept but send no response head until well past the reader's deadline.
    LateHead,
    /// The response head consumes most of the allowance, then no body follows.
    SlowSilent,
    /// Only another byte of the header, then close again.
    Fragment,
    /// Two more bytes, then close again: one read of a byte can succeed between two cuts.
    Pair,
}

const SHORT_HEAD: &[u8] =
    b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-7/8\r\nContent-Length: 8\r\n\r\nABCD";

impl ShortBody {
    fn start(first: &'static [u8], hold: bool, stuck: bool) -> ShortBody {
        ShortBody::start_with(first, hold, if stuck { Reopen::Stuck } else { Reopen::Honest })
    }

    fn start_with(first: &'static [u8], hold: bool, reopen: Reopen) -> ShortBody {
        let srv = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = srv.local_addr().unwrap().port();
        srv.set_nonblocking(true).expect("nonblocking listener");
        let heads = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let release = std::sync::Arc::new(AtomicBool::new(false));
        let (heads_t, stop_t, release_t) = (heads.clone(), stop.clone(), release.clone());
        let thread = std::thread::spawn(move || {
            let mut held: Vec<std::net::TcpStream> = Vec::new();
            while !stop_t.load(Ordering::Acquire) {
                if release_t.load(Ordering::Acquire) {
                    for mut h in held.drain(..) {
                        let _ = h.write_all(REST);
                    }
                }
                let mut s = match plx_base::testnet::accept(&srv) {
                    Ok((s, _)) => s,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(2));
                        continue;
                    }
                    Err(_) => return,
                };
                let _ = s.set_read_timeout(Some(std::time::Duration::from_millis(300)));
                let mut raw = Vec::new();
                let mut chunk = [0u8; 2048];
                while !raw.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => raw.extend_from_slice(&chunk[..n]),
                    }
                }
                let head = String::from_utf8_lossy(&raw).into_owned();
                let first_request = heads_t.lock().unwrap().is_empty();
                heads_t.lock().unwrap().push(head.clone());
                if first_request {
                    let _ = s.write_all(first);
                    let _ = s.flush();
                    if hold {
                        held.push(s);
                    }
                    continue;
                }
                if reopen == Reopen::Refused {
                    continue;
                }
                if reopen == Reopen::LateHead {
                    // Let Drop join immediately once the reader has given up. The
                    // test times the read, not the server's remaining silence.
                    let until = std::time::Instant::now() + super::test_support::fixture_body_silence() * 3;
                    while std::time::Instant::now() < until {
                        if stop_t.load(Ordering::Acquire) { return; }
                        std::thread::sleep(std::time::Duration::from_millis(2));
                    }
                }
                if reopen == Reopen::SlowSilent {
                    std::thread::sleep(super::test_support::fixture_body_silence() * 3 / 4);
                }
                let from = head
                    .split("Range: bytes=")
                    .nth(1)
                    .and_then(|r| r.split('-').next())
                    .and_then(|n| n.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                let rest = match reopen {
                    Reopen::Stuck | Reopen::Refused | Reopen::Gone => &[][..],
                    Reopen::Silent | Reopen::SlowSilent => &BODY[from.min(BODY.len())..],
                    Reopen::Full200 | Reopen::WrongStart => BODY,
                    Reopen::Honest | Reopen::LateHead | Reopen::Fragment | Reopen::Pair => &BODY[from.min(BODY.len())..],
                };
                let (status, range_from) = match reopen {
                    Reopen::Gone => ("410 Gone", None),
                    Reopen::Full200 => ("200 OK", None),
                    Reopen::WrongStart => ("206 Partial Content", Some(0)),
                    _ => ("206 Partial Content", Some(from)),
                };
                let content_range = range_from.map_or_else(String::new, |f| {
                    format!("Content-Range: bytes {f}-{}/{}\r\n", BODY.len() - 1, BODY.len())
                });
                let mut reply = format!(
                    "HTTP/1.1 {status}\r\n{content_range}Content-Length: {}\r\n\
                     Connection: close\r\n\r\n",
                    rest.len()
                )
                .into_bytes();
                if matches!(reopen, Reopen::Silent | Reopen::SlowSilent) {
                    let _ = s.write_all(&reply);
                    let _ = s.flush();
                    held.push(s);
                    continue;
                }
                if reopen == Reopen::Fragment {
                    reply.extend_from_slice(&rest[..1]);
                } else if reopen == Reopen::Pair {
                    reply.extend_from_slice(&rest[..rest.len().min(2)]);
                } else {
                    reply.extend_from_slice(rest);
                }
                let _ = s.write_all(&reply);
                let _ = s.flush();
            }
        });
        ShortBody { port, release, heads, stop, thread: Some(thread) }
    }

    fn heads(&self) -> Vec<String> {
        self.heads.lock().unwrap().clone()
    }
}

impl Drop for ShortBody {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Open the body at byte 0 through `seek_cb` (the reopen path) and hand the AVIO to `f`.
fn with_source<R>(port: u16, f: impl FnOnce(*mut c_void) -> R) -> R {
    with_sized_source(port, BODY.len() as i64, f)
}

/// [`with_source`] for a body of `size` bytes (-1: no length, as a transcode).
fn with_sized_source<R>(port: u16, size: i64, f: impl FnOnce(*mut c_void) -> R) -> R {
    with_budgeted_source(port, size, HealBudget::default(), f)
}

/// [`with_sized_source`] with the reopen budget a source of that kind gets
/// (`plx_play_feed::SourceBudget`).
fn with_budgeted_source<R>(port: u16, size: i64, heal: HealBudget, f: impl FnOnce(*mut c_void) -> R) -> R {
    let mut hs = plx_net::stream::http_stream_boxed();
    let mut aq = plx_play_feed::aq::aq_new(1 << 20);
    let mut state = AvioState {
        observer: super::test_support::demux_observer(),
        src: Src::Socket {
            hs: &mut *hs,
            host: CString::new("127.0.0.1").unwrap(),
            port: port as c_int,
            path: CString::new("/Videos/a/stream.mkv?static=true").unwrap(),
        },
        range: crate::curlio::range_factory(),
        credential_gate: crate::curlio::CREDENTIAL_GATE,
        aq: &mut *aq,
        off: 0,
        size,
        io_failed: false,
        body_active_us: 0,
        body_bytes: 0,
        first_byte_at: None,
        reserve_deadline: ReserveDeadlineState::new(None, false, super::test_support::demux_observer()),
        transport_watchdog: None,
        acquisition: None,
        bounce: Vec::new(),
        bounce_pos: 0,
        sparse: None,
        parked_at_end: false,
        body_silence: super::test_support::fixture_body_silence(),
        heal,
    };
    let op = &mut state as *mut AvioState as *mut c_void;
    assert_eq!(seek_cb(op, 0, SEEK_SET), 0, "the first open");
    let out = f(op);
    plx_net::stream::http_close(&mut *hs);
    plx_play_feed::aq::aq_destroy(&mut *aq);
    out
}

/// Read through `read_cb` until EOF or an error: the bytes read and the terminal answer.
fn read_to_end(op: *mut c_void) -> (Vec<u8>, c_int) {
    let mut got = Vec::new();
    let mut buf = [0u8; 16];
    loop {
        let r = read_cb(op, buf.as_mut_ptr(), buf.len() as c_int);
        if r <= 0 {
            return (got, r);
        }
        got.extend_from_slice(&buf[..r as usize]);
    }
}

#[test]
fn a_body_closed_before_its_length_is_reopened_at_the_byte_reached() {
    let _serial = plx_base::testlock::serial();
    let srv = ShortBody::start(SHORT_HEAD, false, false);
    let got = with_source(srv.port, |op| read_to_end(op).0);
    assert_eq!(got, BODY, "the rest of the body must come from a ranged reopen");
    let heads = srv.heads();
    assert!(heads.len() >= 2 && heads[1].contains("Range: bytes=4-"), "{heads:?}");
}

#[test]
fn a_body_that_goes_silent_is_reopened_at_the_byte_reached() {
    let _serial = plx_base::testlock::serial();
    let srv = ShortBody::start(SHORT_HEAD, true, false);
    let got = with_source(srv.port, |op| read_to_end(op).0);
    assert_eq!(got, BODY, "a silent connection must give way to a ranged reopen");
    let heads = srv.heads();
    assert!(heads.len() >= 2 && heads[1].contains("Range: bytes=4-"), "{heads:?}");
}

#[test]
fn a_cut_no_reopen_crosses_is_a_transport_failure_not_the_end_of_the_file() {
    let _serial = plx_base::testlock::serial();
    let srv = ShortBody::start(SHORT_HEAD, false, true);
    with_source(srv.port, |op| {
        let (got, end) = read_to_end(op);
        assert_eq!(got, b"ABCD");
        assert_eq!(end, AVERROR_IO, "a body that stops below its length did not end");
        assert!(unsafe { (*(op as *mut AvioState)).io_failed }, "the failure is published");
        // libavformat answers the error by seeking back to the byte and reading again. The budget
        // spans those reads: the seek's own reopen, and no fresh round of heals behind it.
        assert_eq!(seek_cb(op, 4, SEEK_SET), 4);
        let reopened = srv.heads().len();
        let mut buf = [0u8; 16];
        assert_eq!(read_cb(op, buf.as_mut_ptr(), buf.len() as c_int), AVERROR_IO);
        assert_eq!(srv.heads().len(), reopened, "{:?}", srv.heads());
    });
}

/// **The reader takes its patience from the transport the demux worker is handed** (CONTRACT,
/// "First byte"): a relayed source's transport gives the `AvioState` 8 s of silence and one reopen,
/// every other source's 15 s and three.
#[test]
fn the_reader_takes_a_relayed_sources_shorter_patience_from_its_transport() {
    use plx_play_feed::DemuxTransport;
    let transport = || DemuxTransport::new(crate::curlio::range_factory(), crate::curlio::CREDENTIAL_GATE);
    let patience = |t: DemuxTransport| {
        let (silence, heal) = t.body_patience();
        (silence.as_secs(), heal.limit, heal.spent)
    };
    assert_eq!(patience(transport().for_source(true)), (8, 1, 0), "a relayed source");
    assert_eq!(patience(transport().for_source(false)), (15, BODY_HEAL_ATTEMPTS, 0), "any other source");
    assert_eq!(patience(transport()), (15, BODY_HEAL_ATTEMPTS, 0), "a transport no source was named for");
}

/// Reads a body cut at byte 4 whose reopens the server answers as `reopen` (the first connection
/// held silent when `hold`), with the reopen budget of a relayed or an ordinary source's transport
/// and the fixture's short silence. The bytes read, the terminal answer and the reopens made.
fn read_cut_body(hold: bool, reopen: Reopen, relayed: bool) -> (Vec<u8>, c_int, usize) {
    let transport = plx_play_feed::DemuxTransport::new(crate::curlio::range_factory(), crate::curlio::CREDENTIAL_GATE)
        .for_source(relayed);
    let srv = ShortBody::start_with(SHORT_HEAD, hold, reopen);
    let (got, end) = with_budgeted_source(srv.port, BODY.len() as i64, transport.body_patience().1, read_to_end);
    (got, end, srv.heads().len() - 1)
}

/// **A relayed source gives a cut up after one reopen**, where every other source tries three:
/// against a server whose every reopen brings nothing back, the relayed budget fails the read after
/// a single reopen, so the play reaches the next player in seconds.
#[test]
fn a_relayed_source_gives_a_cut_up_after_one_reopen() {
    let _serial = plx_base::testlock::serial();
    let (got, end, relayed) = read_cut_body(false, Reopen::Stuck, true);
    assert_eq!((got.as_slice(), end, relayed), (&b"ABCD"[..], AVERROR_IO, 1), "one reopen, then the handoff");
    let (got, end, ordinary) = read_cut_body(false, Reopen::Stuck, false);
    assert_eq!((got.as_slice(), end), (&b"ABCD"[..], AVERROR_IO));
    assert!(ordinary > relayed && ordinary <= BODY_HEAL_ATTEMPTS as usize, "ordinary={ordinary}");
}

/// **A relay that goes silent, and stays silent on its reopen, is a transport failure after one
/// reopen**: the read ends `AVERROR_IO` rather than waiting out three more silences.
#[test]
fn a_relayed_source_that_goes_silent_fails_after_one_reopen() {
    let _serial = plx_base::testlock::serial();
    let (got, end, relayed) = read_cut_body(true, Reopen::Silent, true);
    assert_eq!((got.as_slice(), end, relayed), (&b"ABCD"[..], AVERROR_IO, 1), "one silent reopen, then the handoff");
    let (got, end, ordinary) = read_cut_body(true, Reopen::Silent, false);
    assert_eq!((got.as_slice(), end), (&b"ABCD"[..], AVERROR_IO));
    assert!(ordinary > relayed && ordinary <= BODY_HEAL_ATTEMPTS as usize, "ordinary={ordinary}");
}

#[test]
fn range_reopen_publishes_the_http_status() {
    let _serial = plx_base::testlock::serial();
    let status = &plx_play_feed::shared::FEED_SHARED.dg_http_status;
    for relayed in [true, false] {
        status.store(0, Ordering::Relaxed);
        let (got, end, reopens) = read_cut_body(false, Reopen::Gone, relayed);
        assert_eq!((got.as_slice(), end), (&b"ABCD"[..], AVERROR_IO));
        if relayed {
            assert_eq!(reopens, 1);
        }
        assert_eq!(status.load(Ordering::Relaxed), 410, "relayed={relayed}");
    }
    // A subsequent successful Range request supersedes the refusal.
    let (got, _, _) = read_cut_body(false, Reopen::Honest, false);
    assert_eq!(got, BODY);
    assert_eq!(status.load(Ordering::Relaxed), 206);
}

/// **A relay that refuses the reopen is a transport failure** with the relayed budget spent on that
/// one refusal.
#[test]
fn a_relayed_source_that_refuses_the_reopen_fails_at_once() {
    let _serial = plx_base::testlock::serial();
    let (got, end, relayed) = read_cut_body(false, Reopen::Refused, true);
    assert_eq!((got.as_slice(), end, relayed), (&b"ABCD"[..], AVERROR_IO, 1), "the one refused reopen, then the handoff");
    let (_, end, ordinary) = read_cut_body(false, Reopen::Refused, false);
    assert_eq!(end, AVERROR_IO);
    assert!(ordinary >= relayed, "ordinary={ordinary}");
}

/// A progressive transcode (`start.mkv`) is read through this same AVIO with no length. It cannot
/// be reopened at a byte (the PMS restarts the session and answers 200 from the head), so a cut is
/// not healed. AVIO reports EOF and the demuxer checks the final picture against the duration.
#[test]
fn an_unsized_body_that_is_cut_is_not_reopened() {
    let _serial = plx_base::testlock::serial();
    let srv = ShortBody::start(UNSIZED_HEAD, false, false);
    let (got, end) = with_sized_source(srv.port, -1, read_to_end);
    assert_eq!(got, b"ABCD");
    assert_eq!(end, AVERROR_EOF, "the close of a body with no length is its end");
    assert_eq!(srv.heads().len(), 1, "no reopen: {:?}", srv.heads());
}

#[test]
fn an_unsized_body_is_not_given_the_silence_deadline() {
    let _serial = plx_base::testlock::serial();
    let srv = ShortBody::start(UNSIZED_HEAD, true, false);
    let release = srv.release.clone();
    // Well past the silence a sized body would be reopened after.
    let quiet = super::test_support::fixture_body_silence() * 3;
    let releaser = std::thread::spawn(move || {
        std::thread::sleep(quiet);
        release.store(true, Ordering::Release);
    });
    let began = std::time::Instant::now();
    let (got, end) = with_sized_source(srv.port, -1, read_to_end);
    let _ = releaser.join();
    assert!(began.elapsed() >= quiet, "the read returned before the server spoke again");
    assert_eq!((got.as_slice(), end), (&b"ABCDEFGH"[..], AVERROR_EOF));
    assert_eq!(srv.heads().len(), 1, "a transcode that is slow is not a cut: {:?}", srv.heads());
}

/// The reopen of a sized body must come back from the byte asked for. A server that ignores the
/// Range answers 200 from byte 0; splicing that in as the bytes at the cut is corruption that
/// looks like success.
fn assert_reopen_refused(reopen: Reopen) {
    let srv = ShortBody::start_with(SHORT_HEAD, false, reopen);
    with_source(srv.port, |op| {
        let (got, end) = read_to_end(op);
        assert_eq!(got, b"ABCD", "nothing from the wrong offset may be delivered");
        assert_eq!(end, AVERROR_IO);
        assert!(unsafe { (*(op as *mut AvioState)).io_failed }, "the failure is published");
    });
    assert!(srv.heads().len() >= 2, "the reopen was tried: {:?}", srv.heads());
}

#[test]
fn a_reopen_answered_with_the_whole_body_is_refused() {
    let _serial = plx_base::testlock::serial();
    assert_reopen_refused(Reopen::Full200);
}

#[test]
fn a_reopen_answered_from_the_wrong_byte_is_refused() {
    let _serial = plx_base::testlock::serial();
    assert_reopen_refused(Reopen::WrongStart);
}

/// The same with a transfer that dies (a head promising bytes the connection then never sends)
/// rather than ends: no reopen, whatever the transport reports.
#[test]
fn an_unsized_body_that_dies_is_not_reopened() {
    let _serial = plx_base::testlock::serial();
    let srv = ShortBody::start(SHORT_HEAD, false, false);
    let (got, end) = with_sized_source(srv.port, -1, read_to_end);
    assert_eq!(got, b"ABCD");
    assert!(end < 0 || end == AVERROR_EOF, "{end}");
    assert_eq!(srv.heads().len(), 1, "no reopen: {:?}", srv.heads());
}

/// Read the cut the way the demux loop does while the AU queues are full: through `drain_wire`,
/// which parks the failure in `io_failed` and leaves the bytes it did receive in the bounce.
fn drain_until_failed(op: *mut c_void) {
    let s = unsafe { &mut *(op as *mut AvioState) };
    let began = std::time::Instant::now();
    while !s.io_failed {
        s.drain_wire();
        assert!(began.elapsed() < std::time::Duration::from_secs(5), "the drain never saw the cut");
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(s.bounce_remaining(), "the bytes sent before the cut are in the bounce");
}

/// The usual mid-playback case: the demuxer sits in `aq_push_with_drain`, so it is `drain_wire`,
/// not `read_cb`, that meets the reset or early close. `io_failed` was then answered with EIO
/// before any reopen was considered, and the session ended.
#[test]
fn a_cut_seen_by_the_drain_is_reopened_at_the_byte_reached() {
    let _serial = plx_base::testlock::serial();
    let srv = ShortBody::start(SHORT_HEAD, false, false);
    let got = with_source(srv.port, |op| {
        drain_until_failed(op);
        read_to_end(op).0
    });
    assert_eq!(got, BODY, "the rest of the body must come from a ranged reopen");
    let heads = srv.heads();
    assert!(heads.len() == 2 && heads[1].contains("Range: bytes=4-"), "{heads:?}");
}

/// The reopen a drained cut asks for is bounded and checked like any other: a server that
/// answers it with the whole body ends the read, once, with nothing from the wrong offset.
#[test]
fn a_cut_seen_by_the_drain_whose_reopen_is_refused_fails_without_looping() {
    let _serial = plx_base::testlock::serial();
    let srv = ShortBody::start_with(SHORT_HEAD, false, Reopen::Full200);
    with_source(srv.port, |op| {
        drain_until_failed(op);
        let (got, end) = read_to_end(op);
        assert_eq!(got, b"ABCD", "nothing from the wrong offset may be delivered");
        assert_eq!(end, AVERROR_IO);
        assert!(unsafe { (*(op as *mut AvioState)).io_failed }, "the failure is published");
        let mut buf = [0u8; 16];
        for _ in 0..8 {
            assert_eq!(read_cb(op, buf.as_mut_ptr(), buf.len() as c_int), AVERROR_IO);
        }
        let reopens = srv.heads().len() - 1;
        assert!(reopens <= BODY_HEAL_ATTEMPTS as usize, "unbounded reopens: {:?}", srv.heads());
    });
}

/// An unsized body is not reopened by a drained cut either.
#[test]
fn an_unsized_body_whose_cut_the_drain_saw_is_not_reopened() {
    let _serial = plx_base::testlock::serial();
    let srv = ShortBody::start(SHORT_HEAD, false, false);
    with_sized_source(srv.port, -1, |op| {
        drain_until_failed(op);
        let (got, end) = read_to_end(op);
        assert_eq!(got, b"ABCD");
        assert_eq!(end, AVERROR_IO);
    });
    assert_eq!(srv.heads().len(), 1, "no reopen: {:?}", srv.heads());
}

<<<<<<< HEAD
/// Both requests connect. The first gives the start of a body and falls silent. The
/// second accepts the Range and never answers within the relay's remaining allowance.
#[test]
fn relay_bounded_silent_reopen_includes_the_response_head() {
    let _serial = plx_base::testlock::serial();
    let silence = super::test_support::fixture_body_silence();
    let began = std::time::Instant::now();
    let (got, end, reopens) = read_cut_body(true, Reopen::LateHead, true);
    let elapsed = began.elapsed();
    assert!(elapsed < silence * 2 + std::time::Duration::from_millis(150),
        "two silences of {silence:?}, took {elapsed:?}, got {got:?}, end={end}");
    assert_eq!((got.as_slice(), end, reopens), (&b"ABCD"[..], AVERROR_IO, 1));
}

#[test]
fn relay_bounded_partial_headers_do_not_buy_more_reopens() {
    let _serial = plx_base::testlock::serial();
    let (got, end, reopens) = read_cut_body(false, Reopen::Fragment, true);
    assert_eq!((got.as_slice(), end, reopens), (&b"ABCDE"[..], AVERROR_IO, 1));
}

#[test]
fn ordinary_sources_still_wait_for_the_head_and_refill_on_every_byte() {
    let _serial = plx_base::testlock::serial();
    for reopen in [Reopen::LateHead, Reopen::Fragment] {
        let (got, end, _) = read_cut_body(false, reopen, false);
        assert_eq!((got.as_slice(), end), (BODY, AVERROR_EOF));
    }
}

/// Include libavformat's probing and retries, beyond the AVIO callback tests above.
#[test]
#[ignore = "needs the host build of the bundled FFmpeg"]
fn relay_bounded_demux_cannot_keep_reopening_a_partial_header() {
    let _serial = plx_base::testlock::serial();
    let _ffmpeg = super::image_subtitle_tests::bind_host_ffmpeg();
    let srv = ShortBody::start_with(
        b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\n\r\n\x1a\x45\xdf\xa3",
        false, Reopen::Fragment,
    );
    crate::player::reset_session_for_test();
    let mut video = plx_play_feed::aq::aq_new(1 << 20);
    let mut audio = plx_play_feed::aq::aq_new(1 << 20);
    let mut hs = plx_net::stream::http_stream_boxed();
    super::test_support::with_demux_session(|session| {
        demux(&plx_base::task::OffFrame::for_test(), Origin::http("127.0.0.1", srv.port.into()),
            "/v1/s/fixture/stream.mkv".into(), "aac".into(),
            DemuxTransport::new(crate::curlio::range_factory(), crate::curlio::CREDENTIAL_GATE)
                .for_source(true),
            session, None, None, SendPtr(&mut *video), SendPtr(&mut *audio), SendPtr(&mut *hs));
    });
    plx_net::stream::http_close(&mut *hs);
    plx_play_feed::aq::aq_destroy(&mut *audio);
    plx_play_feed::aq::aq_destroy(&mut *video);
    let failed = plx_play_feed::shared::FEED_SHARED.demux_failed.load(Ordering::Acquire);
    crate::player::reset_session_for_test();
    let heads = srv.heads();
    assert_eq!(heads.len(), 2, "one open and one reopen");
    assert!(heads[1].contains("Range: bytes=4-"));
    assert!(failed, "the failure reaches the pump");
}

#[test]
fn relay_bounded_late_head_and_silent_body_share_one_reopen_budget() {
    let _serial = plx_base::testlock::serial();
    let silence = super::test_support::fixture_body_silence();
    let began = std::time::Instant::now();
    let (got, end, reopens) = read_cut_body(false, Reopen::SlowSilent, true);
    let elapsed = began.elapsed();
    assert!(elapsed < silence + std::time::Duration::from_millis(150),
        "one reopen of {silence:?}, took {elapsed:?}");
    assert_eq!((got.as_slice(), end, reopens), (&b"ABCD"[..], AVERROR_IO, 1));
}

#[test]
fn a_new_video_packet_renews_the_relays_one_reopen() {
    use plx_play_feed::shared::FEED_SHARED;
    let _serial = plx_base::testlock::serial();
    let srv = ShortBody::start_with(SHORT_HEAD, false, Reopen::Fragment);
    let transport = DemuxTransport::new(crate::curlio::range_factory(), crate::curlio::CREDENTIAL_GATE)
        .for_source(true);
    let tail = &FEED_SHARED.hls_video_tail_ns;
    let saved = tail.swap(-1, Ordering::Release);
    let mut buf = [0u8; 16];
    let got = with_budgeted_source(srv.port, BODY.len() as i64, transport.body_patience().1, |op| {
        let mut read = || read_cb(op, buf.as_mut_ptr(), 16);
        let head = read();
        let first = read();
        tail.store(0, Ordering::Release);
        (head, first, read(), read())
    });
    tail.store(saved, Ordering::Release);
    assert_eq!(got, (4, 1, 1, AVERROR_IO));
    assert_eq!(srv.heads().len(), 3);
}

/// **Video that played renews the relay's one reopen, wherever the tail stands at the next cut.**
/// Every seek clears the published video tail to -1 (`ff.rs`, the seek's flush), so the tail a cut
/// meets after a seek is the one the cut before any picture met. The first cut here is charged
/// with no video queued; a video AU is then queued and a read succeeds; a seek clears the tail; and
/// the next cut is a new one, not the spent budget of the first.
#[test]
fn video_that_played_renews_the_relays_reopen_across_a_seek() {
    use plx_play_feed::shared::FEED_SHARED;
    let _serial = plx_base::testlock::serial();
    let srv = ShortBody::start_with(SHORT_HEAD, false, Reopen::Pair);
    let transport = DemuxTransport::new(crate::curlio::range_factory(), crate::curlio::CREDENTIAL_GATE)
        .for_source(true);
    let tail = &FEED_SHARED.hls_video_tail_ns;
    let saved = tail.swap(-1, Ordering::Release);
    let mut buf = [0u8; 16];
    let got = with_budgeted_source(srv.port, BODY.len() as i64, transport.body_patience().1, |op| {
        let mut read = |n| read_cb(op, buf.as_mut_ptr(), n);
        let head = read(16);
        // The cut after the head: the one reopen, charged before any video.
        let reopened = read(1);
        tail.store(40_000_000, Ordering::Release);
        // The reopened connection's second byte: a read that succeeds with video queued.
        let played = read(1);
        tail.store(-1, Ordering::Release);
        (head, reopened, played, read(1))
    });
    tail.store(saved, Ordering::Release);
    assert_eq!(got, (4, 1, 1, 1), "the cut after the seek is reopened");
    assert_eq!(srv.heads().len(), 3);
}

/// **The same with no read between the queued video and the seek** (review R1-4). The demux
/// loop tells the budget where it queues a video AU (`HealBudget::video_queued`, beside the
/// tail's publication), because a seek taken at the top of its next loop clears the tail before
/// any read could notice the AU. The steps here are the loop's own, in its order; the loop itself
/// runs in `relay_layout_tests::a_relayed_cut_after_a_seek_is_reopened_when_video_was_queued_since_the_last_cut`
/// (the real demuxer, `#[ignore]`d).
#[test]
fn queued_video_renews_the_relays_reopen_with_no_read_before_the_seek() {
    use plx_play_feed::shared::FEED_SHARED;
    let _serial = plx_base::testlock::serial();
    let srv = ShortBody::start_with(SHORT_HEAD, false, Reopen::Pair);
    let transport = DemuxTransport::new(crate::curlio::range_factory(), crate::curlio::CREDENTIAL_GATE)
        .for_source(true);
    let tail = &FEED_SHARED.hls_video_tail_ns;
    let saved = tail.swap(-1, Ordering::Release);
    let mut buf = [0u8; 16];
    let got = with_budgeted_source(srv.port, BODY.len() as i64, transport.body_patience().1, |op| {
        let mut read = |n| read_cb(op, buf.as_mut_ptr(), n);
        let head = read(16);
        // The cut after the head: the one reopen, charged before any video.
        let reopened = read(1);
        // The AU those bytes held is queued, and the next thing the loop does is a seek.
        tail.store(40_000_000, Ordering::Release);
        unsafe { (*(op as *mut AvioState)).heal.video_queued(40_000_000) };
        tail.store(-1, Ordering::Release);
        (head, reopened, read(1), read(1))
    });
    tail.store(saved, Ordering::Release);
    assert_eq!(got, (4, 1, 1, 1), "the cut after the seek is reopened");
    assert_eq!(srv.heads().len(), 3);
}

/// Queued video is the relay's renewal only: an ordinary source's budget is per byte and is
/// refilled by bytes, so the loop's call leaves it exactly as it was.
#[test]
fn queued_video_does_not_touch_an_ordinary_sources_budget() {
    let mut ordinary = HealBudget::limited(BODY_HEAL_ATTEMPTS);
    assert!(ordinary.take(7));
    ordinary.video_queued(40_000_000);
    assert_eq!((ordinary.at, ordinary.spent, ordinary.limit), (7, 1, BODY_HEAL_ATTEMPTS));
    let mut relayed = HealBudget::limited(plx_play_feed::SourceBudget::RELAYED.heal_attempts);
    relayed.video_queued(40_000_000);
    assert_eq!((relayed.at, relayed.spent), (0, 0), "nothing charged, nothing to renew");
    assert!(relayed.take(-1) && !relayed.take(-1));
    relayed.video_queued(40_000_000);
    assert!(relayed.take(-1), "video was queued since the charge");
}

#[test]
fn unsized_reopen_refuses_a_restart_at_byte_zero() {
    let _serial = plx_base::testlock::serial();
    let srv = ShortBody::start_with(UNSIZED_HEAD, false, Reopen::Full200);
    plx_base::eventlog::with_private_log(|| {
        with_sized_source(srv.port, -1, |op| {
            assert_eq!(read_to_end(op), (b"ABCD".to_vec(), AVERROR_EOF));
            assert_eq!(seek_cb(op, 2, SEEK_SET), -1);
            let log = std::fs::read_to_string(plx_base::eventlog::events_log()).unwrap();
            assert!(log.contains("seek_cb reopen refused: status=200"), "{log}");
        });
    });
}

#[test]
#[ignore = "waits through the production socket receive timeout"]
fn paused_unsized_transcode_survives_receive_timeout() {
    use plx_play_feed::shared::FEED_TX;
    let _serial = plx_base::testlock::serial();
    let srv = ShortBody::start(UNSIZED_HEAD, true, false);
    let release = srv.release.clone();
    let (got, end, failed) = with_sized_source(srv.port, -1, |op| {
        let paused = FEED_TX.paused.swap(true, Ordering::AcqRel);
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(plx_net::stream::media_stall_budget() + std::time::Duration::from_secs(2));
            release.store(true, Ordering::Release);
        });
        let (got, end) = read_to_end(op);
        FEED_TX.paused.store(paused, Ordering::Release);
        releaser.join().unwrap();
        (got, end, unsafe { (*(op as *mut AvioState)).io_failed })
    });
    assert!(!failed, "receive timeout while paused became io_failed");
    assert_eq!((got.as_slice(), end), (BODY, AVERROR_EOF));
    assert_eq!(srv.heads().len(), 1);
}

/// A fixed positive tail can outlive the last clock callback. Only reserve
/// actually being consumed can extend a playing stream's socket wait.
fn quiet_playing_body(reserve_ns: i64, advance_ns: i64) -> bool {
    use plx_play_feed::shared::{FEED_SHARED, FEED_TX};
    let _serial = plx_base::testlock::serial();
    let srv = ShortBody::start(UNSIZED_HEAD, true, false);
    let release = srv.release.clone();
    with_sized_source(srv.port, -1, |op| {
        let paused = FEED_TX.paused.swap(false, Ordering::AcqRel);
        let shared = &FEED_SHARED;
        let old = [
            (&shared.playpos_ns, 0), (&shared.disp_base, 0),
            (&shared.hls_video_tail_ns, reserve_ns), (&shared.hls_audio_tail_ns, reserve_ns),
        ].map(|(slot, value)| (slot, slot.swap(value, Ordering::AcqRel)));
        let worker = std::thread::spawn(move || {
            let half = plx_net::stream::media_stall_budget() / 2;
            std::thread::sleep(half);
            FEED_SHARED.playpos_ns.store(advance_ns, Ordering::Release);
            std::thread::sleep(half + std::time::Duration::from_secs(2));
            release.store(true, Ordering::Release);
        });
        let (got, end) = read_to_end(op);
        worker.join().unwrap();
        for (slot, value) in old { slot.store(value, Ordering::Release); }
        FEED_TX.paused.store(paused, Ordering::Release);
        let failed = unsafe { (*(op as *mut AvioState)).io_failed };
        if failed {
            assert_eq!((got.as_slice(), end), (&BODY[..4], AVERROR_IO));
        } else {
            assert_eq!((got.as_slice(), end), (BODY, AVERROR_EOF));
        }
        failed
    })
}

#[test]
#[ignore = "waits through the production socket receive timeout"]
fn unsized_moving_reserve_keeps_the_socket() {
    assert!(!quiet_playing_body(20_000_000_000, 8_000_000_000));
}

#[test]
#[ignore = "waits through the production socket receive timeout"]
fn unsized_stale_reserve_cannot_renew_the_timeout() {
    assert!(quiet_playing_body(1_000_000, 0));
}

#[test]
#[ignore = "waits through the production socket receive timeout"]
fn unsized_empty_reserve_cannot_renew_the_timeout() {
    assert!(quiet_playing_body(0, 0));
}

#[test]
fn http_body_missing_last_chunk_is_io_failure_in_avio() {
    let _serial = plx_base::testlock::serial();
    let srv = ShortBody::start(
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nABCD\r\n", false, false,
    );
    let (got, end) = with_sized_source(srv.port, -1, read_to_end);
    assert_eq!(got, b"ABCD");
    assert_eq!(end, AVERROR_IO, "missing final chunk must not signal EOF");
    assert_eq!(srv.heads().len(), 1);
||||||| cd41566e9
=======
/// libavformat heals a failed read by calling `seek_cb` itself. On a plain-HTTP progressive
/// transcode that call must not leave the process: the body has no length, it has already
/// failed, and the Range GET would start a second transcoder.
#[test]
fn a_libavformat_seek_after_an_unsized_socket_body_died_is_not_sent() {
    let _serial = plx_base::testlock::serial();
    let srv = ShortBody::start(SHORT_HEAD, false, false);
    let log = plx_base::eventlog::with_private_log(|| {
        with_sized_source(srv.port, -1, |op| {
            drain_until_failed(op);
            assert_eq!(seek_cb(op, 4, SEEK_SET), -1, "the seek is refused before any request");
            let failed = unsafe { (*(op as *mut AvioState)).io_failed };
            assert!(failed, "the failure stays published");
        });
        std::fs::read_to_string(plx_base::eventlog::events_log()).unwrap_or_default()
    });
    assert_eq!(srv.heads().len(), 1, "no second GET: {:?}", srv.heads());
    assert!(
        log.contains("ff: seek_cb reopen refused: unsized body already failed"),
        "{log}"
    );
}

/// The same seek before the body has failed is still a request. The refusal is the failure,
/// not the missing length on its own.
#[test]
fn an_unsized_socket_seek_before_any_failure_still_reaches_the_server() {
    let _serial = plx_base::testlock::serial();
    let srv = ShortBody::start(UNSIZED_HEAD, false, false);
    with_sized_source(srv.port, -1, |op| {
        assert_eq!(seek_cb(op, 2, SEEK_SET), 2, "a live unsized body is still seekable");
        let failed = unsafe { (*(op as *mut AvioState)).io_failed };
        assert!(!failed);
    });
    let heads = srv.heads();
    assert!(heads.len() >= 2, "the seek is sent: {heads:?}");
    assert!(heads[1].contains("Range: bytes=2-"), "{heads:?}");
}

/// The curl twin: an unsized source whose body already failed refuses `seek_cb`, records the
/// unsent reopen, and does not GET again.
#[test]
fn a_libavformat_seek_after_an_unsized_curl_body_died_is_not_sent() {
    let Some(_gate) = super::test_support::curl_gate() else {
        eprintln!("SKIP: libcurl multi is not available on this host");
        return;
    };
    let srv = ShortBody::start(UNSIZED_HEAD, false, false);
    let url = format!("http://127.0.0.1:{}/library/parts/1/start.mkv", srv.port);
    let mut cs = crate::curlio::CurlSource::open(&url, 0).expect("the unsized open");
    assert!(cs.size() <= 0, "the body is unsized: {}", cs.size());
    let size = cs.size();
    cs.fail_body_for_test(18);
    assert!(cs.body_failure().is_some(), "the body failure is visible before the seek");
    let mut aq = plx_play_feed::aq::aq_new(1 << 20);
    let mut state = AvioState {
        observer: super::test_support::demux_observer(),
        src: Src::Curl(cs),
        range: crate::curlio::range_factory(),
        credential_gate: crate::curlio::CREDENTIAL_GATE,
        aq: &mut *aq,
        off: 4,
        size,
        io_failed: true,
        body_active_us: 0,
        body_bytes: 0,
        first_byte_at: None,
        reserve_deadline: ReserveDeadlineState::new(None, false, super::test_support::demux_observer()),
        transport_watchdog: None,
        acquisition: None,
        bounce: Vec::new(),
        bounce_pos: 0,
        parked_at_end: false,
        body_silence: super::test_support::fixture_body_silence(),
        heal: HealBudget::default(),
    };
    let op = &mut state as *mut AvioState as *mut c_void;
    assert_eq!(seek_cb(op, 4, SEEK_SET), -1, "the seek is refused before any request");
    match &state.src {
        Src::Curl(cs) => {
            let failure = cs.body_failure().expect("the failure is still recorded");
            assert!(failure.reopen_failed, "note_reopen_unsent marks the heal failed");
        }
        _ => panic!("the source stayed curl"),
    }
    assert_eq!(srv.heads().len(), 1, "no second GET: {:?}", srv.heads());
    plx_play_feed::aq::aq_destroy(&mut *aq);
>>>>>>> 2e30bc15e
}
