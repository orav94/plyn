//! The PC shader relay's fixed-layout Matroska file, read by the app's own demuxer.
//!
//! **What this proves.** The relay (a service on the owner's PC) serves a transcode as a file
//! whose layout is fixed before a frame is encoded: the header (Info, Attachments, Tracks, Cues),
//! then one slot of exactly `slot_bytes` per 2 s group, each slot a Cluster followed by Void
//! padding. The design was proven against the `ffmpeg` command line tool's own HTTP reader; these
//! tests run it through what the television runs instead: `plx_play_feed::demux` with its AVIO
//! callbacks (`read_cb`, `seek_cb`), its own socket code (`plx_net::stream`), and the bundled
//! FFmpeg build. A loopback server stands in for the relay and records every request it is sent,
//! and the assertions are on what it saw and on what reached the lanes.
//!
//! Dense streams use one GET. A negotiated stream uses one ranged GET per
//! region on the same connection and reconstructs the canonical shortest-field
//! Voids in AVIO. The original wide-field fixture remains a dense-only control.
//! [`relay_compatibility_to_eof`] accepts a real open answer from a disposable
//! loopback relay and checks both queues through EOF, including payloads.
//!
//! **The fixture is made here, never committed.** The system `ffmpeg` encodes a few seconds of a
//! generated picture (`testsrc2`, HEVC, no B-frames, a keyframe every 2 s), a sine tone (AC-3), an
//! ASS track and one attached font (`pkg/appfont.ttf`, renamed by `synth_fonts`); [`fixed_layout`]
//! then rewrites that file into the layout the relay contract describes (an independent writer,
//! deliberately not the relay's own, so the tests pin the contract and not one implementation).
//! Variants differ only in padding ([`Padding`]) and in an optional offset between the Cues'
//! nominal group starts and the keyframes' own timestamps.
//!
//! **How a mid-play seek is driven.** The lanes are given small caps, so the demuxer parks in
//! `aq_push` once a second or so is queued. The test arms `seek_to_ns` while it is parked, which
//! the demuxer takes at the top of its next packet loop, exactly where the pump's in-place seek
//! hands it over; the queued pre-seek access units are told from post-seek ones by the break in
//! the video's 40 ms series ([`Lanes::seek`]).
//!
//! Needs the host build of the bundled FFmpeg and the `ffmpeg` CLI (with libx265), so
//! every test is `#[ignore]`d in the plain suite; each skips, loudly, when the CLI is absent. Run:
//! `cd rust-modules && PLX_FFMPEG_DIR=<dir holding libav*-plx.*> CARGO_INCREMENTAL=0
//! cargo test --lib -p plx_media ff::relay_layout_tests -- --ignored --test-threads=1`.
//! On Linux the directory is the cached host build,
//! `~/.cache/plxnative/ffmpeg/host-<version>/destdir/plx/lib`.
//!
//! [`a_live_relay_stream_is_measured`] is the harness for a running relay: it reads
//! `PLX_RELAY_STREAM_URL` and runs the same open, read-on and seeks against it through a
//! recording loopback proxy, printing what it measured. It never runs in `make check`.

use plx_play_feed::shared::FEED_SHARED;
use super::*;
use super::image_subtitle_tests::bind_host_ffmpeg;
use std::io::{Read, Write};
use std::os::raw::c_long;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The contract's group length.
const GROUP_MS: i64 = 2000;
/// The fixture's frame period (25 fps).
const FRAME_MS: i64 = 40;
/// The fixture's length: six groups, the last one partial.
const SOURCE_S: u32 = 11;
/// Every fixture's slot size. The biggest generated Cluster is well under 100 KiB, so one Void
/// per slot is larger than the AVIO buffer plus FFmpeg's short-seek threshold (64 + 32 KiB).
const SLOT_BYTES: usize = 256 * 1024;
/// The contract's largest Void.
const SMALL_VOID: usize = 16 * 1024;
const NS_PER_MS: i64 = 1_000_000;
/// How long a lane may take to deliver what a step waits for before the test fails.
const DEADLINE: Duration = Duration::from_secs(20);

// -- a minimal EBML reader and writer -------------------------------------------------------------

const ID_EBML: u64 = 0x1A45DFA3;
const ID_SEGMENT: u64 = 0x18538067;
const ID_INFO: u64 = 0x1549A966;
const ID_TRACKS: u64 = 0x1654AE6B;
const ID_ATTACHMENTS: u64 = 0x1941A469;
const ID_CLUSTER: u64 = 0x1F43B675;
const ID_CUES: u64 = 0x1C53BB6B;
const ID_CUE_POINT: u64 = 0xBB;
const ID_CUE_TIME: u64 = 0xB3;
const ID_CUE_TRACK_POSITIONS: u64 = 0xB7;
const ID_CUE_TRACK: u64 = 0xF7;
const ID_CUE_CLUSTER_POSITION: u64 = 0xF1;
const ID_TIMESTAMP: u64 = 0xE7;
const ID_SIMPLE_BLOCK: u64 = 0xA3;
const ID_BLOCK_GROUP: u64 = 0xA0;
const ID_BLOCK: u64 = 0xA1;
const ID_REFERENCE_BLOCK: u64 = 0xFB;
const ID_VOID: u64 = 0xEC;

fn vint_len(first: u8) -> usize {
    first.leading_zeros() as usize + 1
}

fn read_id(b: &[u8], p: usize) -> (u64, usize) {
    let n = vint_len(b[p]);
    (b[p..p + n].iter().fold(0, |v, &x| (v << 8) | u64::from(x)), p + n)
}

/// A size field: `None` for the "unknown" value.
fn read_size(b: &[u8], p: usize) -> (Option<u64>, usize) {
    let n = vint_len(b[p]);
    let raw = b[p..p + n].iter().fold(0u64, |v, &x| (v << 8) | u64::from(x));
    let val = raw & ((1u64 << (7 * n)) - 1);
    ((val != (1u64 << (7 * n)) - 1).then_some(val), p + n)
}

/// One element's id, payload start and end.
fn read_elem(b: &[u8], p: usize) -> (u64, usize, usize) {
    let (id, q) = read_id(b, p);
    let (size, q) = read_size(b, q);
    let end = size.map_or(b.len(), |s| q + s as usize);
    (id, q, end)
}

fn enc_id(id: u64) -> Vec<u8> {
    let n = (64 - id.leading_zeros() as usize).div_ceil(8);
    id.to_be_bytes()[8 - n..].to_vec()
}

/// An element with an 8-byte size field (fixed width keeps every offset computable up front).
fn elem(id: u64, payload: &[u8]) -> Vec<u8> {
    let mut out = enc_id(id);
    out.push(0x01);
    out.extend_from_slice(&(payload.len() as u64).to_be_bytes()[1..]);
    out.extend_from_slice(payload);
    out
}

fn uint8(id: u64, v: u64) -> Vec<u8> {
    let mut out = enc_id(id);
    out.push(0x88);
    out.extend_from_slice(&v.to_be_bytes());
    out
}

/// One Void element occupying exactly `total` bytes (`total` is 0 or at least 2).
fn void(total: usize) -> Vec<u8> {
    assert!(total != 1, "a Void cannot be one byte");
    match total {
        0 => Vec::new(),
        9.. => elem(ID_VOID, &vec![0; total - 9]),
        _ => {
            let n = total - 1; // a size field of n bytes encoding 0, no payload
            let mut out = vec![0xEC, 0x80 >> (n - 1)];
            out.resize(total, 0);
            out
        }
    }
}

/// Voids filling exactly `total` bytes, none larger than `max`.
fn voids(mut total: usize, max: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(total);
    while total > max {
        let piece = if total - max < 2 { max - 2 } else { max };
        out.extend(void(piece));
        total -= piece;
    }
    out.extend(void(total));
    out
}

// -- the fixture ----------------------------------------------------------------------------------

fn tool_present(name: &str) -> bool {
    Command::new(name).arg("-version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
}

/// A scratch directory removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Scratch {
        let dir = std::env::temp_dir().join(format!("plx-relay-layout-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create the scratch directory");
        Scratch(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The attached font's family, and its attachment's file name.
const FONT_FAMILY: &str = "Plx Relay";
const FONT_FILE: &str = "relay.ttf";

/// An ordinary Matroska file as `ffmpeg` writes it: HEVC 320x180 25 fps with a keyframe every
/// 2 s and no B-frames, AC-3, one ASS track with three events, one attached font.
fn generate_source(dir: &Path) -> PathBuf {
    let inter = std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../pkg/appfont.ttf"))
        .expect("pkg/appfont.ttf, the font the fixture attaches");
    std::fs::write(dir.join(FONT_FILE), crate::player::ass::synth_fonts::rename(&inter, FONT_FAMILY, "Regular", None))
        .expect("write the font");
    std::fs::write(
        dir.join("sub.ass"),
        format!(
            "[Script Info]\nScriptType: v4.00+\nPlayResX: 320\nPlayResY: 180\n\n[V4+ Styles]\n\
             Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n\
             Style: Default,{FONT_FAMILY},24,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,0,0,2,0,0,0,1\n\n\
             [Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n\
             Dialogue: 0,0:00:00.50,0:00:01.50,Default,,0,0,0,,one\n\
             Dialogue: 0,0:00:04.50,0:00:05.50,Default,,0,0,0,,two\n\
             Dialogue: 0,0:00:10.20,0:00:10.80,Default,,0,0,0,,three\n"
        ),
    )
    .expect("write the ASS script");
    let out = dir.join("source.mkv");
    let status = Command::new("ffmpeg")
        .current_dir(dir)
        .args(["-nostdin", "-v", "error", "-y"])
        .args(["-f", "lavfi", "-i", &format!("testsrc2=s=320x180:r=25:d={SOURCE_S}")])
        .args(["-f", "lavfi", "-i", &format!("sine=frequency=440:sample_rate=48000:duration={SOURCE_S}")])
        .args(["-i", "sub.ass", "-attach", FONT_FILE, "-metadata:s:t:0", "mimetype=font/ttf"])
        .args(["-map", "0:v", "-map", "1:a", "-map", "2:s"])
        .args(["-c:v", "libx265", "-preset", "ultrafast", "-pix_fmt", "yuv420p"])
        .args(["-x265-params", "log-level=error:keyint=50:min-keyint=50:scenecut=0:open-gop=0:bframes=0"])
        .args(["-c:a", "ac3", "-b:a", "96k", "-c:s", "copy"])
        .arg(&out)
        .status()
        .expect("run ffmpeg");
    assert!(status.success(), "ffmpeg could not write the fixture (is libx265 in this ffmpeg?)");
    out
}

/// How a slot's padding is written.
#[derive(Clone, Copy, Debug)]
enum Padding {
    /// Voids of at most 16 KiB, as the contract requires.
    Small,
    Canonical,
    /// One Void per slot: the layout the rule exists to forbid.
    OneLarge,
}

/// A fixed-layout file and the numbers its index was built from.
struct Layout {
    bytes: Vec<u8>,
    header_bytes: u64,
    groups: u64,
    ends: Vec<usize>,
}

impl Layout {
    fn slot_at(&self, n: u64) -> u64 {
        self.header_bytes + n * SLOT_BYTES as u64
    }
}

/// One block of the source, re-timed into its group.
struct Block {
    abs_ms: i64,
    id: u64,
    payload: Vec<u8>,
    /// Where the Block's 16-bit relative timestamp sits in `payload`.
    ts_at: usize,
    /// The video track's block (track 1), and whether it is a keyframe.
    video: bool,
    key: bool,
}

/// Rewrite an `ffmpeg`-muxed Matroska file into the contract's layout: EBML header, one sized
/// Segment holding Info, Attachments, Tracks and Cues, Void up to `header_bytes`, then one slot of
/// [`SLOT_BYTES`] per [`GROUP_MS`] group. `video_shift_ms` delays every video block, so each
/// group's keyframe sits that far after the nominal start its Cue names; it must stay under a
/// frame, as a real grid offset does, so the frame before each keyframe stays in the group before
/// (asserted: every group's first video block is a keyframe, CONTRACT's rule).
fn fixed_layout(src: &[u8], padding: Padding, video_shift_ms: i64) -> Layout {
    let (id, _, ebml_end) = read_elem(src, 0);
    assert_eq!(id, ID_EBML);
    let ebml_head = &src[..ebml_end];
    let (id, seg_start, seg_end) = read_elem(src, ebml_end);
    assert_eq!(id, ID_SEGMENT);
    let (mut info, mut tracks, mut attachments) = (None, None, Vec::new());
    let mut blocks = Vec::new();
    let mut p = seg_start;
    while p < seg_end {
        let (id, q, end) = read_elem(src, p);
        match id {
            ID_INFO => info = Some(elem(ID_INFO, &src[q..end])),
            ID_TRACKS => tracks = Some(elem(ID_TRACKS, &src[q..end])),
            ID_ATTACHMENTS => attachments = elem(ID_ATTACHMENTS, &src[q..end]),
            ID_CLUSTER => {
                let mut cluster_ms = 0i64;
                let mut c = q;
                while c < end {
                    let (cid, cq, cend) = read_elem(src, c);
                    let body = &src[cq..cend];
                    // (where the timestamp sits, whether the block is a keyframe)
                    let found = match cid {
                        ID_TIMESTAMP => {
                            cluster_ms = body.iter().fold(0, |v, &x| (v << 8) | i64::from(x));
                            None
                        }
                        ID_SIMPLE_BLOCK => {
                            let ts_at = vint_len(body[0]);
                            Some((ts_at, body[ts_at + 2] & 0x80 != 0))
                        }
                        ID_BLOCK_GROUP => {
                            let (bid, bq, mut g) = read_elem(body, 0);
                            assert_eq!(bid, ID_BLOCK, "a BlockGroup leads with its Block");
                            let mut key = true; // a BlockGroup without a ReferenceBlock is a keyframe
                            while g < body.len() {
                                let (gid, _, gend) = read_elem(body, g);
                                key &= gid != ID_REFERENCE_BLOCK;
                                g = gend;
                            }
                            Some((bq + vint_len(body[bq]), key))
                        }
                        _ => None,
                    };
                    if let Some((ts_at, key)) = found {
                        let track = body[ts_at - 1] & 0x7f; // one-byte track numbers only
                        let rel = i16::from_be_bytes([body[ts_at], body[ts_at + 1]]);
                        let video = track == 1;
                        let shift = if video { video_shift_ms } else { 0 };
                        blocks.push(Block { abs_ms: cluster_ms + i64::from(rel) + shift, id: cid, payload: body.to_vec(), ts_at, video, key });
                    }
                    c = cend;
                }
            }
            _ => {} // SeekHead, Cues, Tags, Void: rebuilt or dropped
        }
        p = end;
    }
    let (info, tracks) = (info.expect("an Info element"), tracks.expect("a Tracks element"));
    let last_ms = blocks.iter().map(|b| b.abs_ms).max().expect("blocks");
    let groups = (last_ms / GROUP_MS + 1) as u64;

    let cue_len = elem(ID_CUE_POINT, &[uint8(ID_CUE_TIME, 0), elem(ID_CUE_TRACK_POSITIONS, &[uint8(ID_CUE_TRACK, 1), uint8(ID_CUE_CLUSTER_POSITION, 0)].concat())].concat()).len();
    let cues_len = 4 + 8 + groups as usize * cue_len;
    let seg_data_at = ebml_head.len() + 4 + 8;
    let raw = seg_data_at + info.len() + attachments.len() + tracks.len() + cues_len;
    // Leave substantial header padding in the short-range fixture, as on a real relay.
    let gap = if matches!(padding, Padding::Canonical) { 4 * 1024 * 1024 } else { 9 };
    let header_bytes = (raw + gap).div_ceil(4096) * 4096;
    let first_slot_rel = (header_bytes - seg_data_at) as u64;
    let cues = elem(
        ID_CUES,
        &(0..groups)
            .flat_map(|n| {
                elem(ID_CUE_POINT, &[
                    uint8(ID_CUE_TIME, n * GROUP_MS as u64),
                    elem(ID_CUE_TRACK_POSITIONS, &[uint8(ID_CUE_TRACK, 1), uint8(ID_CUE_CLUSTER_POSITION, first_slot_rel + n * SLOT_BYTES as u64)].concat()),
                ].concat())
            })
            .collect::<Vec<u8>>(),
    );
    assert_eq!(cues.len(), cues_len);

    let mut out = ebml_head.to_vec();
    out.extend(enc_id(ID_SEGMENT));
    out.push(0x01);
    out.extend_from_slice(&(first_slot_rel + groups * SLOT_BYTES as u64).to_be_bytes()[1..]);
    for part in [&info, &attachments, &tracks, &cues] {
        out.extend_from_slice(part);
    }
    let mut ends = vec![out.len()];
    let gap = header_bytes - out.len();
    out.extend(if matches!(padding, Padding::Canonical) { reference_padding(gap) } else { voids(gap, SMALL_VOID) });
    assert_eq!(out.len(), header_bytes);
    for n in 0..groups as i64 {
        let mut cluster = uint8(ID_TIMESTAMP, (n * GROUP_MS) as u64);
        let first_video = blocks.iter().find(|b| b.video && (b.abs_ms.max(0) / GROUP_MS) == n);
        assert!(first_video.is_some_and(|b| b.key), "CONTRACT: group {n}'s first video frame is a keyframe");
        for b in blocks.iter().filter(|b| (b.abs_ms.max(0) / GROUP_MS) == n) {
            let rel = i16::try_from(b.abs_ms - n * GROUP_MS).expect("a block's offset in its group fits 16 bits");
            let mut payload = b.payload.clone();
            payload[b.ts_at..b.ts_at + 2].copy_from_slice(&rel.to_be_bytes());
            cluster.extend(elem(b.id, &payload));
        }
        let cluster = elem(ID_CLUSTER, &cluster);
        assert!(cluster.len() + 2 <= SLOT_BYTES, "group {n}'s Cluster ({} bytes) fits its slot", cluster.len());
        let pad = SLOT_BYTES - cluster.len();
        out.extend(cluster);
        ends.push(out.len());
        out.extend(match padding {
            Padding::Canonical => reference_padding(pad),
            Padding::Small => voids(pad, SMALL_VOID),
            Padding::OneLarge => void(pad),
        });
    }
    assert_eq!(out.len() as u64, header_bytes as u64 + groups * SLOT_BYTES as u64);
    Layout { ends, bytes: out, header_bytes: header_bytes as u64, groups }
}

// -- the stand-in relay ---------------------------------------------------------------------------

/// One request the server was sent.
#[derive(Clone, Debug)]
struct Seen {
    /// Which accepted connection carried it (0-based).
    conn: usize,
    /// The `Range: bytes=N-` start, `None` without a Range header.
    range: Option<u64>,
    skip: bool,
    at: Instant,
}

/// What the server does differently from the contract.
#[derive(Clone, Copy, Default)]
struct Misbehave {
    /// Wait this long before answering a Range request.
    range_delay: Duration,
    short: bool,
    /// Answer the first GET with no `Content-Length` (and close at the end of the body).
    no_length: bool,
    /// Answer a Range request from this many bytes AFTER the one asked for, saying so in
    /// `Content-Range`.
    range_skew: u64,
}

#[derive(Default)]
struct Log {
    seen: Mutex<Vec<Seen>>,
    conns: AtomicUsize,
    refuse_ranges: AtomicBool,
    sent: AtomicUsize,
    faults: Mutex<Vec<(u64, Fault)>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fault { DropIdle, Cut, Gone, NoHead, WrongTotal, WrongEnd }

impl Log {
    fn fault(&self, at: u64, fault: Fault) {
        self.faults.lock().unwrap().push((at, fault));
    }

    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }
    fn ranges(&self) -> Vec<Option<u64>> {
        self.seen().iter().map(|s| s.range).collect()
    }
}

use std::sync::atomic::AtomicUsize;

/// A loopback HTTP server: serves `body` by the contract's rules (or a `Misbehave`), keeps a
/// connection alive between requests, and records every request.
struct Relay {
    port: u16,
    log: Arc<Log>,
    stop: Arc<AtomicBool>,
}

impl Relay {
    fn start(body: Vec<u8>, how: Misbehave) -> Relay {
        Self::regions(body, how, vec![])
    }

    fn regions(body: Vec<u8>, how: Misbehave, ends: Vec<usize>) -> Relay {
        let body = Arc::new((body, ends));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).expect("set_nonblocking");
        let (log, stop) = (Arc::new(Log::default()), Arc::new(AtomicBool::new(false)));
        let (accept_log, accept_stop) = (log.clone(), stop.clone());
        std::thread::spawn(move || {
            while !accept_stop.load(Ordering::Acquire) {
                match plx_base::testnet::accept(&listener) {
                    Ok((s, _)) => {
                        let conn = accept_log.conns.fetch_add(1, Ordering::AcqRel);
                        let (body, log, stop) = (body.clone(), accept_log.clone(), accept_stop.clone());
                        std::thread::spawn(move || serve(s, conn, &body.0, &body.1, how, &log, &stop));
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(1)),
                    Err(_) => break,
                }
            }
        });
        Relay { port, log, stop }
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

/// Read one request head; `None` when the peer closed.
fn read_head(s: &mut std::net::TcpStream) -> Option<String> {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        match s.read(&mut byte) {
            Ok(1) => head.push(byte[0]),
            _ => return None,
        }
    }
    Some(String::from_utf8_lossy(&head).into_owned())
}

fn range_of(head: &str) -> Option<u64> {
    head.lines().find_map(|l| {
        let lower = l.to_ascii_lowercase();
        let rest = lower.strip_prefix("range:")?.trim().strip_prefix("bytes=")?.to_owned();
        rest.split('-').next()?.trim().parse().ok()
    })
}

fn serve(mut s: std::net::TcpStream, conn: usize, body: &[u8], ends: &[usize], how: Misbehave, log: &Log, stop: &AtomicBool) {
    let size = body.len() as u64;
    while let Some(head) = read_head(&mut s) {
        let range = range_of(&head);
        let skip = asks_skip(&head);
        let mut end = body.len();
        if skip && how.short {
            let at = range.expect("pad=skip requires a Range") as usize;
            for (i, &content) in ends.iter().enumerate() {
                let boundary = body.len() - (ends.len() - i - 1) * SLOT_BYTES;
                if at < boundary {
                    end = if at < content { content } else { boundary };
                    break;
                }
            }
        }
        log.seen.lock().unwrap().push(Seen { conn, range, skip, at: Instant::now() });
        let fault = {
            let mut faults = log.faults.lock().unwrap();
            faults.iter().position(|(at, _)| Some(*at) == range).map(|i| faults.remove(i).1)
        };
        match fault {
            Some(Fault::Gone) => {
                let _ = s.write_all(b"HTTP/1.1 410 Gone\r\nContent-Length: 0\r\n\r\n");
                return;
            }
            Some(Fault::NoHead) => {
                std::thread::sleep(Duration::from_secs(7));
                return;
            }
            _ => {}
        }
        let common = "Content-Type: video/x-matroska\r\nAccept-Ranges: bytes\r\n";
        let (status, from, close) = match range {
            Some(n) if n >= size => {
                let _ = s.write_all(format!("HTTP/1.1 416 Range Not Satisfiable\r\n{common}Content-Range: bytes */{size}\r\nContent-Length: 0\r\n\r\n").as_bytes());
                continue;
            }
            Some(n) => {
                std::thread::sleep(how.range_delay);
                let skew = if log.refuse_ranges.load(Ordering::Acquire) { 1 } else { how.range_skew };
                let from = (n + skew).min(size);
                let total = size + u64::from(fault == Some(Fault::WrongTotal));
                let last = end - 1 + usize::from(fault == Some(Fault::WrongEnd));
                (format!("206 Partial Content\r\n{common}Content-Range: bytes {from}-{last}/{total}\r\nContent-Length: {}\r\n", end as u64 - from), from, false)
            }
            None if how.no_length => ("200 OK\r\nConnection: close\r\n".to_owned() + common, 0, true),
            None => (format!("200 OK\r\n{common}Content-Length: {size}\r\n"), 0, false),
        };
        if s.write_all(format!("HTTP/1.1 {status}\r\n").as_bytes()).is_err() {
            return;
        }
        if fault == Some(Fault::Cut) { end = end.min(from as usize + 31); }
        for chunk in body[from as usize..end].chunks(16 * 1024) {
            if stop.load(Ordering::Acquire) || s.write_all(chunk).is_err() {
                return;
            }
            log.sent.fetch_add(chunk.len(), Ordering::Release);
        }
        if close || matches!(fault, Some(Fault::Cut | Fault::DropIdle)) {
            return;
        }
    }
}

/// A recording loopback proxy in front of a live relay: the demuxer talks to it, it forwards each
/// connection to `upstream` unchanged and records the requests exactly like [`Relay`].
fn proxy(upstream: String) -> (u16, Arc<Log>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().unwrap().port();
    let log = Arc::new(Log::default());
    let accept_log = log.clone();
    std::thread::spawn(move || {
        for client in listener.incoming() {
            let Ok(mut client) = client else { break };
            let conn = accept_log.conns.fetch_add(1, Ordering::AcqRel);
            let (log, upstream) = (accept_log.clone(), upstream.clone());
            std::thread::spawn(move || {
                let Ok(mut up) = std::net::TcpStream::connect(&upstream) else { return };
                let mut down = up.try_clone().expect("clone");
                let mut to_client = client.try_clone().expect("clone");
                std::thread::spawn(move || { let _ = std::io::copy(&mut down, &mut to_client); });
                while let Some(head) = read_head(&mut client) {
                    log.seen.lock().unwrap().push(Seen { conn, range: range_of(&head), skip: asks_skip(&head), at: Instant::now() });
                    let head = head.lines().map(|l| if l.to_ascii_lowercase().starts_with("host:") { format!("Host: {upstream}") } else { l.to_owned() })
                        .collect::<Vec<_>>().join("\r\n") + "\r\n";
                    if up.write_all(head.as_bytes()).is_err() {
                        return;
                    }
                }
                let _ = up.shutdown(std::net::Shutdown::Both);
            });
        }
    });
    (port, log)
}

// -- the demuxer over two lanes -------------------------------------------------------------------

/// One access unit popped from a lane.
#[derive(Clone, PartialEq, Eq)]
struct Au {
    payload: Vec<u8>,
    video: bool,
    key: bool,
    pts_ms: i64,
    pts_ns: i64,
    seek_epoch: Option<u32>,
}

impl std::fmt::Debug for Au {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Au").field("video", &self.video).field("key", &self.key)
            .field("pts_ns", &self.pts_ns).field("len", &self.payload.len())
            .field("seek_epoch", &self.seek_epoch).finish()
    }
}

/// `ff::demux` running over two lanes, torn down however the test leaves.
struct Lanes {
    video: Box<AuQueue>,
    audio: Box<AuQueue>,
    thread: Option<std::thread::JoinHandle<()>>,
    hs: Box<HttpStream>,
    /// The last video pts popped, the end of the series a seek breaks.
    last_video_ms: Option<i64>,
    /// The demuxer's event log, filled when its thread returns.
    events: Arc<Mutex<String>>,
}

/// The lane caps: `Wide` lets the demuxer read a fixture to its end without a consumer; `Narrow`
/// parks it after about a second of media, so a seek can be armed mid-file.
#[derive(Clone, Copy)]
enum Caps {
    Wide,
    Narrow,
}

/// Reset the shared fields one demux run reads, and declare `declared_v` (the Load's video code:
/// 0 none, 1 H.264, 2 HEVC).
fn arm(declared_v: u8, subtitle: i32) {
    FEED_SHARED.seek_to_ns.store(-1, Ordering::Relaxed);
    FEED_SHARED.desired_audio_idx.store(-1, Ordering::Relaxed);
    FEED_SHARED.dg_load_v.store(declared_v, Ordering::Relaxed);
    FEED_SHARED.dg_load_a.store(0, Ordering::Relaxed);
    FEED_SHARED.dg_demux_exit.store(0, Ordering::Relaxed);
    FEED_SHARED.file_size.store(-1, Ordering::Relaxed);
    FEED_SHARED.duration_ns.store(0, Ordering::Relaxed);
    FEED_SHARED.side_subs_owner.store(false, Ordering::Relaxed);
    FEED_SHARED.demux_failed.store(false, Ordering::Relaxed);
    FEED_SHARED.demux_io_failed.store(false, Ordering::Relaxed);
    FEED_AUDIO.store(true, Ordering::Relaxed);
    crate::player::ass_source::reset();
    crate::player::request_subtitle(subtitle);
}

impl Lanes {
    fn start(origin: plx_plex::plex::Origin, path: &str, caps: Caps) -> Lanes {
        Lanes::start_as(origin, path, caps, false)
    }

    /// [`Lanes::start`] with the reader's patience of a relayed source (`SourceBudget::RELAYED`:
    /// 8 s of silence, one reopen) when `relayed`, else of every other source, as `start` always was.
    fn start_as(origin: plx_plex::plex::Origin, path: &str, caps: Caps, relayed: bool) -> Lanes {
        Self::with_transport(origin, path, caps, DemuxTransport::new(crate::curlio::range_factory(), crate::curlio::CREDENTIAL_GATE).for_source(relayed))
    }

    fn with_transport(origin: plx_plex::plex::Origin, path: &str, caps: Caps, transport: DemuxTransport) -> Lanes {
        let (video_cap, audio_cap) = match caps {
            Caps::Wide => crate::player::engine::aq_caps(),
            Caps::Narrow => (48 * 1024, 16 * 1024),
        };
        let mut video = plx_play_feed::aq::aq_new(video_cap as c_long);
        let mut audio = plx_play_feed::aq::aq_new(audio_cap as c_long);
        let mut hs = plx_net::stream::http_stream_boxed();
        let (vp, ap, hp) = (
            SendPtr(&mut *video as *mut AuQueue),
            SendPtr(&mut *audio as *mut AuQueue),
            SendPtr(&mut *hs as *mut HttpStream),
        );
        let path = path.to_owned();
        let events = Arc::new(Mutex::new(String::new()));
        let log = events.clone();
        let thread = std::thread::spawn(move || {
            let off = plx_base::task::OffFrame::for_test();
            plx_base::eventlog::with_private_log(|| {
                super::test_support::with_demux_session(|session| {
                    demux(&off, origin, path, "ac3".into(), transport, session, None, None, vp, ap, hp)
                });
                *log.lock().unwrap() = std::fs::read_to_string(plx_base::eventlog::events_log()).unwrap_or_default();
            })
        });
        Lanes { video, audio, thread: Some(thread), hs, last_video_ms: None, events }
    }

    fn local(port: u16, caps: Caps) -> Lanes {
        Lanes::start(plx_plex::plex::Origin::http("127.0.0.1", i32::from(port)), "/v1/s/fixture/stream.mkv", caps)
    }

    fn finished(&self) -> bool {
        self.thread.as_ref().is_none_or(|t| t.is_finished())
    }

    fn pop(&mut self) -> Option<Au> {
        for (lane, video) in [(&mut *self.video as *mut AuQueue, true), (&mut *self.audio as *mut AuQueue, false)] {
            let node = plx_play_feed::aq::aq_pop(lane, std::ptr::null_mut());
            if !node.is_null() {
                let (_es, key, pts, len, data) = unsafe { plx_play_feed::aq::au_fields(node) };
                let payload = unsafe { std::slice::from_raw_parts(data, len as usize) }.to_vec();
                let seek_epoch = unsafe { plx_play_feed::aq::au_seek_epoch(node) };
                unsafe { libc::free(node as *mut c_void) };
                if video {
                    self.last_video_ms = Some(pts / NS_PER_MS);
                }
                return Some(Au { payload, video, seek_epoch, key: key != 0, pts_ns: pts, pts_ms: pts / NS_PER_MS });
            }
        }
        None
    }

    /// Pop until the demuxer has ended and both lanes are empty.
    fn drain_to_end(&mut self) -> Vec<Au> {
        self.drain_until(DEADLINE)
    }

    fn drain_until(&mut self, timeout: Duration) -> Vec<Au> {
        let until = Instant::now() + timeout;
        let mut out = Vec::new();
        loop {
            match self.pop() {
                Some(au) => out.push(au),
                None if self.finished() => {
                    while let Some(au) = self.pop() {
                        out.push(au);
                    }
                    return out;
                }
                None => {
                    assert!(Instant::now() < until, "the demuxer did not reach the end in {timeout:?}");
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
        }
    }

    /// Pop until the first video AU arrives; how long it took.
    fn first_video(&mut self) -> (Au, Duration) {
        let began = Instant::now();
        loop {
            if let Some(au) = self.pop().filter(|a| a.video) {
                return (au, began.elapsed());
            }
            assert!(began.elapsed() < DEADLINE && !(self.finished() && self.lanes_empty()), "no video AU arrived");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn lanes_empty(&mut self) -> bool {
        plx_play_feed::aq::aq_bytes(&mut *self.video) == 0 && plx_play_feed::aq::aq_bytes(&mut *self.audio) == 0
    }

    /// Stream discovery can read into slot 2. A short backward avio_seek there can
    /// reopen half a buffer early instead of requesting the cue itself. Observe
    /// slot 3's keyframe before measuring a seek back to slot 2, so that even
    /// the start of the AVIO buffer is well beyond the target.
    fn read_past_first_target(&mut self, shift_ms: i64) {
        let until = Instant::now() + DEADLINE;
        loop {
            let (au, _) = self.first_video();
            if au.pts_ms >= 3 * GROUP_MS + shift_ms {
                assert_eq!((au.pts_ms, au.key), (3 * GROUP_MS + shift_ms, true));
                return;
            }
            assert!(Instant::now() < until, "never reached slot 3");
        }
    }

    /// Observe backpressure instead of guessing from a quiet interval.
    fn wait_parked(&mut self) {
        let until = Instant::now() + DEADLINE;
        loop {
            assert!(!self.finished(), "the demuxer ended instead of parking: the lanes are too wide for the fixture");
            if plx_play_feed::aq::aq_would_park(&mut *self.video)
                || (plx_play_feed::aq::aq_bytes(&mut *self.video) > 0 && plx_play_feed::aq::aq_would_park(&mut *self.audio))
            {
                return;
            }
            assert!(Instant::now() < until, "the demuxer never parked");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Arm a seek to `target_ms` while the demuxer is parked, then pop until the first video AU
    /// AFTER the seek: the first one that does not continue the 40 ms series already queued.
    /// Returns it and the time from arming to its arrival.
    fn seek(&mut self, target_ms: i64) -> (Au, Duration) {
        self.seek_where(target_ms, None)
    }

    /// [`Lanes::seek`] for a stream whose frame grid is unknown (a live relay may encode B-frames,
    /// so its pts do not form a series): the first video AU within `window_ms` before the target
    /// is the post-seek one. The caller keeps targets further than that from the play position.
    fn seek_within(&mut self, target_ms: i64, window_ms: i64) -> (Au, Duration) {
        self.seek_where(target_ms, Some(window_ms))
    }

    fn seek_where(&mut self, target_ms: i64, window_ms: Option<i64>) -> (Au, Duration) {
        let armed = Instant::now();
        FEED_SHARED.seek_to_ns.store(target_ms * NS_PER_MS, Ordering::Release);
        let mut prev = self.last_video_ms;
        loop {
            match self.pop() {
                Some(au) if au.video => {
                    if let Some(w) = window_ms {
                        if (target_ms - w..=target_ms).contains(&au.pts_ms) {
                            return (au, armed.elapsed());
                        }
                        continue;
                    }
                    // A post-seek keyframe exactly one frame after the last queued pre-seek pts
                    // would read as part of the run; no caller's target lands there (each lands on a keyframe
                    // a group or more past the queued run, or behind it).
                    if prev.is_some_and(|p| au.pts_ms == p + FRAME_MS) {
                        prev = Some(au.pts_ms); // still the queued pre-seek run
                        continue;
                    }
                    return (au, armed.elapsed());
                }
                Some(_) => {}
                None => {
                    assert!(armed.elapsed() < DEADLINE && !(self.finished() && self.lanes_empty()), "no video AU arrived after the seek to {target_ms} ms");
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        }
    }
}

impl Drop for Lanes {
    fn drop(&mut self) {
        plx_play_feed::aq::aq_abort(&mut *self.video);
        plx_play_feed::aq::aq_abort(&mut *self.audio);
        plx_net::stream::http_shutdown(&mut *self.hs);
        if let Some(t) = self.thread.take() {
            let until = Instant::now() + Duration::from_secs(10);
            while !t.is_finished() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(10));
            }
            if t.is_finished() {
                let _ = t.join();
            } else if !std::thread::panicking() {
                panic!("the demuxer did not stop within 10 s of its lanes being aborted");
            }
        }
    }
}

/// The source, generated once per test, and the bound FFmpeg. `None` (a skip) without the CLI.
struct Fixture {
    source: Vec<u8>,
    _ffmpeg: super::image_subtitle_tests::HostFfmpeg,
    _scratch: Scratch,
}

fn fixture(tag: &str) -> Option<Fixture> {
    if !tool_present("ffmpeg") {
        assert!(std::env::var_os("CI").is_none(), "{tag}: the ffmpeg CLI is missing under CI");
        eprintln!("SKIP {tag}: the ffmpeg command line tool is not installed");
        return None;
    }
    let ffmpeg = bind_host_ffmpeg();
    let scratch = Scratch::new(tag);
    let source = std::fs::read(generate_source(&scratch.0)).expect("read the source");
    Some(Fixture { source, _ffmpeg: ffmpeg, _scratch: scratch })
}

fn keyframes(aus: &[Au]) -> Vec<i64> {
    aus.iter().filter(|a| a.video && a.key).map(|a| a.pts_ms).collect()
}

// -- the tests ------------------------------------------------------------------------------------

/// Brief items 1 and 2: the open is ONE request from byte 0 with no Range, nothing near the end
/// of the file is asked for, and reading on through every slot, past every run of 16 KiB Voids,
/// opens no further connection. The size and the duration are the file's own.
#[test]
#[ignore = "needs the host build of the bundled FFmpeg and the ffmpeg CLI — see the module doc"]
fn the_open_and_a_read_through_every_slot_is_one_request() {
    let _g = plx_base::testlock::serial();
    let Some(fx) = fixture("small") else { return };
    let layout = fixed_layout(&fx.source, Padding::Small, 0);
    arm(2, -1);
    let relay = Relay::start(layout.bytes.clone(), Misbehave::default());
    let mut lanes = Lanes::local(relay.port, Caps::Wide);
    let aus = lanes.drain_to_end();
    let seen = relay.log.seen();
    eprintln!("requests: {:?}, connections {}", relay.log.ranges(), relay.log.conns.load(Ordering::Acquire));
    assert_eq!(relay.log.ranges(), vec![None], "one request, from byte 0, with no Range");
    assert_eq!(seen.len(), 1);
    assert_eq!(relay.log.conns.load(Ordering::Acquire), 1, "one connection");
    assert_eq!(FEED_SHARED.file_size.load(Ordering::Acquire), layout.bytes.len() as i64, "the size is the file's");
    assert_eq!(FEED_SHARED.duration_ns.load(Ordering::Acquire), i64::from(SOURCE_S) * 1000 * NS_PER_MS, "the duration is the header's");
    let expected: Vec<i64> = (0..layout.groups as i64).map(|n| n * GROUP_MS).collect();
    assert_eq!(keyframes(&aus), expected, "every group's keyframe, in order");
    let frames = aus.iter().filter(|a| a.video).count() as i64;
    assert_eq!(frames, i64::from(SOURCE_S) * 1000 / FRAME_MS, "every frame");
    assert!(aus.iter().any(|a| !a.video), "audio reached its lane");
    assert!(!FEED_SHARED.demux_failed.load(Ordering::Acquire));
}

/// Brief item 3: the same read with ONE Void per slot reconnects at each slot, which is the
/// reason for the contract's 16 KiB rule. `matroskadec` skips an element it does not parse by
/// `avio_skip(length - 1)` and reads the last byte to detect a cut (`ebml_parse`), so each reopen
/// asks for the LAST byte of a slot's Void: one byte before the next slot, and for the final slot
/// the file's last byte.
#[test]
#[ignore = "needs the host build of the bundled FFmpeg and the ffmpeg CLI — see the module doc"]
fn one_large_void_per_slot_reconnects_at_every_slot() {
    let _g = plx_base::testlock::serial();
    let Some(fx) = fixture("large") else { return };
    let layout = fixed_layout(&fx.source, Padding::OneLarge, 0);
    arm(2, -1);
    let relay = Relay::start(layout.bytes.clone(), Misbehave::default());
    let mut lanes = Lanes::local(relay.port, Caps::Wide);
    let aus = lanes.drain_to_end();
    let ranges = relay.log.ranges();
    eprintln!("requests: {ranges:?}, connections {}", relay.log.conns.load(Ordering::Acquire));
    let expected: Vec<Option<u64>> = std::iter::once(None)
        .chain((1..=layout.groups).map(|n| Some(layout.slot_at(n) - 1)))
        .collect();
    assert_eq!(ranges, expected, "one reopen at the end of every slot's Void");
    assert_eq!(relay.log.conns.load(Ordering::Acquire), layout.groups as usize + 1, "each reopen is a new connection");
    assert_eq!(keyframes(&aus), (0..layout.groups as i64).map(|n| n * GROUP_MS).collect::<Vec<_>>());
}

/// Brief item 4: each seek is exactly one Range request, at the first byte of the slot holding the
/// target, and the first video AU after it is that slot's keyframe: a target on a group's first
/// frame, one just before a boundary, a backward one, and one in the last group.
///
/// The last group is the exception, and it is FFmpeg's: when the index entry found is the LAST
/// one, `matroska_read_seek` jumps to it, parses Clusters onward looking for a later entry, and
/// having read the final slot to the end of the file seeks to the entry again. So a seek into the
/// last group is TWO identical Range requests on two connections, the second after the whole
/// final slot was read (the relay's "repeats are the same request" rule covers it).
#[test]
#[ignore = "needs the host build of the bundled FFmpeg and the ffmpeg CLI — see the module doc"]
fn a_seek_is_one_range_request_at_the_slot_and_lands_on_its_keyframe() {
    let _g = plx_base::testlock::serial();
    let Some(fx) = fixture("seek") else { return };
    let layout = fixed_layout(&fx.source, Padding::Small, 0);
    seeks_land(&layout, 0, Misbehave::default());
}

/// Brief item 5: the Cues name the NOMINAL group starts while each keyframe sits up to a frame
/// later (here 39 ms, the most a 40 ms frame allows while the frame before the keyframe stays in
/// the previous group). A seek still lands on the right group's keyframe, including a target
/// between the nominal start and the keyframe and one just before the next boundary.
#[test]
#[ignore = "needs the host build of the bundled FFmpeg and the ffmpeg CLI — see the module doc"]
fn nominal_cue_times_up_to_a_frame_before_the_keyframes_still_land_in_the_group() {
    let _g = plx_base::testlock::serial();
    let Some(fx) = fixture("nominal") else { return };
    let layout = fixed_layout(&fx.source, Padding::Small, FRAME_MS - 1);
    seeks_land(&layout, FRAME_MS - 1, Misbehave::default());
}

/// Brief item 6: a relay that takes 3 s to answer a Range request is waited for by the reader
/// itself (the shorter seek watchdog is the pump's, not the demuxer's).
#[test]
#[ignore = "needs the host build of the bundled FFmpeg and the ffmpeg CLI — see the module doc"]
fn a_range_answer_three_seconds_late_is_tolerated() {
    let _g = plx_base::testlock::serial();
    let Some(fx) = fixture("slow") else { return };
    let layout = fixed_layout(&fx.source, Padding::Small, 0);
    let took = seeks_land(&layout, 0, Misbehave { range_delay: Duration::from_secs(3), ..Misbehave::default() });
    assert!(took.iter().all(|t| *t >= Duration::from_secs(3)), "every seek waited for the late answer: {took:?}");
}

/// Seek a parked demuxer through `layout` (keyframes `shift_ms` after their nominal starts) and
/// check each seek's request and landing. Returns each seek's time to its first video AU.
fn seeks_land(layout: &Layout, shift_ms: i64, how: Misbehave) -> Vec<Duration> {
    arm(2, -1);
    let relay = Relay::start(layout.bytes.clone(), how);
    let mut lanes = Lanes::local(relay.port, Caps::Narrow);
    let (first, _) = lanes.first_video();
    assert_eq!((first.pts_ms, first.key), (shift_ms, true), "playback starts on group 0's keyframe");
    lanes.read_past_first_target(shift_ms);
    let last = layout.groups as i64 - 1;
    let targets = [
        (2 * GROUP_MS + shift_ms, 2),         // a group's first frame
        (4 * GROUP_MS - FRAME_MS / 2, 3),     // just before a boundary
        (GROUP_MS + shift_ms / 2, 1),         // backward; between the Cue time and the keyframe
        (last * GROUP_MS + 500, last),        // the last group
    ];
    let mut took = Vec::new();
    for (target_ms, group) in targets {
        lanes.wait_parked();
        let before = relay.log.seen().len();
        let (au, elapsed) = lanes.seek(target_ms);
        let after: Vec<Seen> = relay.log.seen()[before..].to_vec();
        eprintln!("seek {target_ms} ms: {:?} in {elapsed:?}, requests {:?}", au, after.iter().map(|s| (s.conn, s.range)).collect::<Vec<_>>());
        let requests = if group == last { 2 } else { 1 };
        assert_eq!(after.iter().map(|s| s.range).collect::<Vec<_>>(), vec![Some(layout.slot_at(group as u64)); requests],
            "the seek to {target_ms} ms is {requests} Range request(s), at slot {group}");
        assert_eq!((au.pts_ms, au.key), (group * GROUP_MS + shift_ms, true), "the seek to {target_ms} ms lands on slot {group}'s keyframe");
        took.push(elapsed);
    }
    took
}

/// Brief item 7, the first half: a first GET answered with no `Content-Length` leaves the file
/// unsized, and the pump's in-place seek is gated on a sized file (`pump.rs`, the pending-seek
/// branch: `file_size > 0`), so such a relay can never be seeked in place.
#[test]
#[ignore = "needs the host build of the bundled FFmpeg and the ffmpeg CLI — see the module doc"]
fn a_first_answer_without_content_length_leaves_the_file_unsized() {
    let _g = plx_base::testlock::serial();
    let Some(fx) = fixture("unsized") else { return };
    let layout = fixed_layout(&fx.source, Padding::Small, 0);
    arm(2, -1);
    let relay = Relay::start(layout.bytes.clone(), Misbehave { no_length: true, ..Misbehave::default() });
    let mut lanes = Lanes::local(relay.port, Caps::Narrow);
    let _ = lanes.first_video();
    let size = FEED_SHARED.file_size.load(Ordering::Acquire);
    eprintln!("unsized: file_size={size}, requests {:?}", relay.log.ranges());
    assert!(size <= 0, "an answer with no Content-Length gives no size (file_size={size}), so the pump refuses an in-place seek");
}

/// Brief item 7, the second half: a Range answer whose `Content-Range` starts at another byte than
/// the one asked for is refused by `seek_cb` (`status == 206 && start == target`): its body is
/// never read, the seek never lands, the reader's heals are refused the same way, and the demuxer
/// ends on a transport failure.
///
/// Observed, not asserted: `av_seek_frame` returns 0 although its reopen was refused, and the
/// demuxer then reads on from the bytes still in its buffer; in some runs that delivered one
/// keyframe stamped 10 s (no request for slot 5 was accepted, so it is stale data mislabelled).
/// That is the app's behaviour after any refused seek, not the relay's to cure.
#[test]
#[ignore = "needs the host build of the bundled FFmpeg and the ffmpeg CLI — see the module doc"]
fn a_range_answer_from_the_wrong_byte_is_refused() {
    let _g = plx_base::testlock::serial();
    let Some(fx) = fixture("skew") else { return };
    let layout = fixed_layout(&fx.source, Padding::Small, 0);
    arm(2, -1);
    let relay = Relay::start(layout.bytes.clone(), Misbehave { range_skew: 4096, ..Misbehave::default() });
    let mut lanes = Lanes::local(relay.port, Caps::Narrow);
    let _ = lanes.first_video();
    lanes.wait_parked();
    FEED_SHARED.seek_to_ns.store(4 * GROUP_MS * NS_PER_MS, Ordering::Release);
    let rest = lanes.drain_to_end();
    let ranges = relay.log.ranges();
    eprintln!("skew: requests {ranges:?}; after the seek: keyframes {:?}, {} video AUs, io_failed={}, failed={}",
        keyframes(&rest), rest.iter().filter(|a| a.video).count(),
        FEED_SHARED.demux_io_failed.load(Ordering::Acquire), FEED_SHARED.demux_failed.load(Ordering::Acquire));
    let slot = layout.slot_at(4);
    assert_eq!(ranges[..2], [None, Some(slot)], "the open, then the seek's request for slot 4");
    let events = lanes.events.lock().unwrap().clone();
    assert!(
        events.contains(&format!("seek_cb reopen refused: status=206 range_start={} wanted={slot}", slot + 4096)),
        "seek_cb refused the skewed answer",
    );
    assert!(!events.lines().any(|l| l.contains("reopen off=") && l.contains("ok=true")), "no reopen was accepted");
    assert!(
        !rest.iter().any(|a| a.video && (4 * GROUP_MS..5 * GROUP_MS).contains(&a.pts_ms)),
        "nothing was delivered as slot 4's: {rest:?}",
    );
    assert!(FEED_SHARED.demux_io_failed.load(Ordering::Acquire), "the read ends as a transport failure");
}

/// Brief item 8: Attachments written BEFORE Tracks are still found, and the subtitle track and its
/// font reach the ASS store exactly as they do from the ordinary file `ffmpeg` wrote.
#[test]
#[ignore = "needs the host build of the bundled FFmpeg and the ffmpeg CLI — see the module doc"]
fn attachments_before_tracks_reach_the_same_places() {
    let _g = plx_base::testlock::serial();
    let _reset = super::image_subtitle_tests::AssReset; // the ASS store and the subtitle request start clean after
    let Some(fx) = fixture("attach") else { return };
    let layout = fixed_layout(&fx.source, Padding::Small, 0);
    let read = |bytes: Vec<u8>| {
        arm(2, 0);
        let relay = Relay::start(bytes, Misbehave::default());
        let mut lanes = Lanes::local(relay.port, Caps::Wide);
        let _ = lanes.drain_to_end();
        let (_, fonts) = crate::player::ass_source::font_snapshot();
        let source = crate::player::ass_source::selected(0).expect("the ASS track is in the store");
        let crate::player::ass::Content::Embedded { header, events, fonts: track_fonts } = &source.content else {
            panic!("an embedded track");
        };
        (fonts.to_vec(), header.to_vec(), events.to_vec(), track_fonts.to_vec())
    };
    let ordinary = read(fx.source.clone());
    let fixed = read(layout.bytes.clone());
    eprintln!(
        "fonts {:?}, events {:?}",
        fixed.0.iter().map(|f| (&f.name, f.data.len())).collect::<Vec<_>>(),
        fixed.2.iter().map(|e| (e.start_ms, e.duration_ms)).collect::<Vec<_>>()
    );
    assert_eq!(fixed.0.len(), 1, "the one attached font reached the store");
    assert_eq!(fixed.0, ordinary.0, "the store's fonts");
    assert_eq!(fixed.1, ordinary.1, "the track's header");
    assert_eq!(fixed.2.len(), 3, "every event");
    assert_eq!(fixed.2, ordinary.2, "the track's events");
    assert_eq!(fixed.3, ordinary.3, "the track's fonts");
}

/// Brief item 9: the Load's declared codec is checked against the file: `hevc` plays, `h264` is
/// refused as a mismatch.
#[test]
#[ignore = "needs the host build of the bundled FFmpeg and the ffmpeg CLI — see the module doc"]
fn the_declared_codec_must_be_hevc() {
    let _g = plx_base::testlock::serial();
    let Some(fx) = fixture("codec") else { return };
    let layout = fixed_layout(&fx.source, Padding::Small, 0);
    let mismatch = crate::player::demux_session::demux_exit_latch(plx_playback_contract::demux::DemuxFault::LoadMismatch);
    for (declared, plays) in [(2u8, true), (1u8, false)] {
        arm(declared, -1);
        let relay = Relay::start(layout.bytes.clone(), Misbehave::default());
        let mut lanes = Lanes::local(relay.port, Caps::Wide);
        let aus = lanes.drain_to_end();
        let exit = FEED_SHARED.dg_demux_exit.load(Ordering::Acquire);
        assert_eq!(aus.iter().any(|a| a.video), plays, "declared {declared}: video delivered");
        assert_eq!(exit == mismatch, !plays, "declared {declared}: exit latch {exit} (LoadMismatch is {mismatch})");
    }
}

/// Brief step 4: the harness for a running relay. `PLX_RELAY_STREAM_URL=http://<host>:<port>/v1/s/<id>/stream.mkv`
/// (from a `/v1/open`); `PLX_RELAY_SEEKS_MS` optionally lists seek targets (default: a third, two
/// thirds and back to the start of `PLX_RELAY_DURATION_MS`, default 60000; keep them more than
/// two groups apart) and `PLX_RELAY_GROUP_MS` the group length (default 2000). Prints each request,
/// the time to the first video packet and each seek's time to its first video packet; asserts only
/// that each seek lands on a keyframe in the target's group or the one before. A seek into the
/// file's last group is two requests (see the seek test), any other one.
///
/// `cargo test --lib -p plx_media ff::relay_layout_tests::a_live_relay_stream_is_measured --
/// --ignored --nocapture`, with `PLX_FFMPEG_DIR` as for the other tests.
#[test]
#[ignore = "drives a live relay: set PLX_RELAY_STREAM_URL"]
fn a_live_relay_stream_is_measured() {
    let _g = plx_base::testlock::serial();
    let Ok(url) = std::env::var("PLX_RELAY_STREAM_URL") else {
        eprintln!("SKIP: PLX_RELAY_STREAM_URL is not set");
        return;
    };
    let rest = url.strip_prefix("http://").expect("a plain http:// relay URL");
    let (authority, path) = rest.split_at(rest.find('/').expect("a path"));
    let _ffmpeg = bind_host_ffmpeg();
    let duration_ms: i64 = std::env::var("PLX_RELAY_DURATION_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(60_000);
    let targets: Vec<i64> = std::env::var("PLX_RELAY_SEEKS_MS").ok()
        .map(|v| v.split(',').filter_map(|t| t.trim().parse().ok()).collect())
        .unwrap_or_else(|| vec![duration_ms / 3, 2 * duration_ms / 3, 0]);
    let group_ms: i64 = std::env::var("PLX_RELAY_GROUP_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(GROUP_MS);
    arm(2, -1);
    let (port, log) = proxy(authority.to_owned());
    let began = Instant::now();
    let mut lanes = Lanes::start(plx_plex::plex::Origin::http("127.0.0.1", i32::from(port)), path, Caps::Narrow);
    let (first, to_first) = lanes.first_video();
    eprintln!("live: open → first video AU {first:?} in {to_first:?}; requests {:?}", log.ranges());
    for target in targets {
        lanes.wait_parked();
        let before = log.seen().len();
        let (au, took) = lanes.seek_within(target, 2 * group_ms);
        let after: Vec<Option<u64>> = log.seen()[before..].iter().map(|s| s.range).collect();
        eprintln!("live: seek {target} ms → {au:?} in {took:?}; requests {after:?}");
        assert!(au.key && au.pts_ms > target - 2 * group_ms, "the seek to {target} ms lands on a keyframe of its group");
    }
    let at: Vec<(usize, Option<u64>, Duration)> = log.seen().iter().map(|s| (s.conn, s.range, s.at.duration_since(began))).collect();
    eprintln!("live: total {:?}, {} connections; requests (connection, range, sent at) {at:?}", began.elapsed(), log.conns.load(Ordering::Acquire));
}

// -- a relayed source cut twice, with video queued between the cuts (relay-bounded) ----------------

/// How much of a slot a cut answer delivers: the Cluster's own header, no access unit.
const CUT_AFTER: usize = 64;

/// A relay whose answer to every seek is cut: a Range request for the first byte of a slot gets
/// [`CUT_AFTER`] bytes of it and a close, with the whole rest promised in `Content-Length`. The
/// reopen that follows (the byte after the cut) is held until `release`, then served to the end,
/// as every other request is.
struct CuttingRelay {
    port: u16,
    ranges: Arc<Mutex<Vec<Option<u64>>>>,
    release: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
}

impl CuttingRelay {
    fn start(body: Vec<u8>, slots: Vec<u64>) -> CuttingRelay {
        let (body, slots) = (Arc::new(body), Arc::new(slots));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).expect("set_nonblocking");
        let ranges = Arc::new(Mutex::new(Vec::new()));
        let (release, stop) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let (seen, go, end) = (ranges.clone(), release.clone(), stop.clone());
        std::thread::spawn(move || {
            while !end.load(Ordering::Acquire) {
                match plx_base::testnet::accept(&listener) {
                    Ok((s, _)) => {
                        let (body, slots, seen, go, end) = (body.clone(), slots.clone(), seen.clone(), go.clone(), end.clone());
                        std::thread::spawn(move || CuttingRelay::serve(s, &body, &slots, &seen, &go, &end));
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(1)),
                    Err(_) => break,
                }
            }
        });
        CuttingRelay { port, ranges, release, stop }
    }

    fn serve(mut s: std::net::TcpStream, body: &[u8], slots: &[u64], seen: &Mutex<Vec<Option<u64>>>,
        release: &AtomicBool, stop: &AtomicBool) {
        let size = body.len();
        while let Some(head) = read_head(&mut s) {
            let range = range_of(&head);
            seen.lock().unwrap().push(range);
            let from = range.unwrap_or(0) as usize;
            let cut = range.is_some_and(|n| slots.contains(&n));
            if range.is_some_and(|n| slots.iter().any(|slot| slot + CUT_AFTER as u64 == n)) {
                while !release.load(Ordering::Acquire) && !stop.load(Ordering::Acquire) {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            let status = match range {
                Some(_) => format!("206 Partial Content\r\nContent-Range: bytes {from}-{}/{size}", size - 1),
                None => "200 OK".to_owned(),
            };
            let head = format!("HTTP/1.1 {status}\r\nContent-Type: video/x-matroska\r\nAccept-Ranges: bytes\r\nContent-Length: {}\r\n\r\n", size - from);
            if s.write_all(head.as_bytes()).is_err() {
                return;
            }
            if cut {
                let _ = s.write_all(&body[from..from + CUT_AFTER]);
                return;
            }
            for chunk in body[from..].chunks(16 * 1024) {
                if stop.load(Ordering::Acquire) || s.write_all(chunk).is_err() {
                    return;
                }
            }
        }
    }

    fn ranges(&self) -> Vec<Option<u64>> {
        self.ranges.lock().unwrap().clone()
    }
}

impl Drop for CuttingRelay {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

/// **Video queued since a cut renews a relayed source's one reopen, also when the next thing
/// the demuxer does is a seek** (relay-bounded, review R1-4). A relayed source has one reopen per
/// cut, renewed by video queued since it was charged, not by bytes (`HealBudget`). The seek's
/// flush puts the published video tail back at -1, where a cut before any picture was charged.
///
/// The run: a seek whose answer is cut before any video (the reopen is charged with no video
/// queued) and whose reopen is held; a second seek is armed while the demuxer waits in that read;
/// the reopen then delivers the first group's keyframe, which is queued, and the demuxer takes the
/// second seek at the top of its next loop, with no read in between. The second seek's answer is
/// cut the same way. That cut is a new one: it is reopened and the seek lands on its keyframe.
#[test]
#[ignore = "needs the host build of the bundled FFmpeg and the ffmpeg CLI — see the module doc"]
fn a_relayed_cut_after_a_seek_is_reopened_when_video_was_queued_since_the_last_cut() {
    let _g = plx_base::testlock::serial();
    let Some(fx) = fixture("recut") else { return };
    let layout = fixed_layout(&fx.source, Padding::Small, 0);
    arm(2, -1);
    let (first, second) = (2u64, 4u64);
    let slot = |n: u64| layout.slot_at(n);
    let relay = CuttingRelay::start(layout.bytes.clone(), vec![slot(first), slot(second)]);
    let origin = plx_plex::plex::Origin::http("127.0.0.1", i32::from(relay.port));
    let mut lanes = Lanes::start_as(origin, "/v1/s/fixture/stream.mkv", Caps::Narrow, true);
    let _ = lanes.first_video();
    lanes.read_past_first_target(0);
    lanes.wait_parked();
    let until = Instant::now() + DEADLINE;
    // The first seek: its answer is cut, and the demuxer waits in the held reopen.
    FEED_SHARED.seek_to_ns.store(first as i64 * GROUP_MS * NS_PER_MS, Ordering::Release);
    while relay.ranges().len() < 3 {
        let _ = lanes.pop();
        assert!(Instant::now() < until && !lanes.finished(), "the first seek's cut was not reopened: {:?}", relay.ranges());
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(relay.ranges(), [None, Some(slot(first)), Some(slot(first) + CUT_AFTER as u64)], "the seek, its cut, the one reopen");
    // The second seek, armed during that read; then the reopen is answered.
    FEED_SHARED.seek_to_ns.store(second as i64 * GROUP_MS * NS_PER_MS, Ordering::Release);
    relay.release.store(true, Ordering::Release);
    let mut popped = Vec::new();
    let landed = loop {
        match lanes.pop() {
            Some(au) if au.video && au.pts_ms >= second as i64 * GROUP_MS => break Some(au),
            Some(au) => popped.push(au),
            None if lanes.finished() && lanes.lanes_empty() => break None,
            None => {
                assert!(Instant::now() < until, "neither a landing nor an end: {:?}", relay.ranges());
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    };
    let ranges = relay.ranges();
    let events = lanes.events.lock().unwrap().clone();
    eprintln!("recut: requests {ranges:?}, landed {landed:?}, io_failed={}", FEED_SHARED.demux_io_failed.load(Ordering::Acquire));
    assert!(
        popped.iter().any(|a| a.video && a.key && a.pts_ms == first as i64 * GROUP_MS),
        "PRECONDITION: the first seek's keyframe was queued before the second seek was taken: {popped:?}",
    );
    assert_eq!(
        ranges,
        [None, Some(slot(first)), Some(slot(first) + CUT_AFTER as u64), Some(slot(second)), Some(slot(second) + CUT_AFTER as u64)],
        "the cut after the second seek is reopened; events:\n{events}",
    );
    let landed = landed.expect("the second seek lands");
    assert_eq!((landed.pts_ms, landed.key), (second as i64 * GROUP_MS, true), "on its group's keyframe");
    assert!(!FEED_SHARED.demux_io_failed.load(Ordering::Acquire), "no transport failure");
}

/// The same zero-origin access units must reach both lanes byte for byte with
/// the relay's fixed slots, including its first keyframe at zero.
#[test]
#[ignore = "needs host FFmpeg and the ffmpeg CLI"]
fn zero_origin_relay_preserves_the_source_clock_and_payloads() {
    let _g = plx_base::testlock::serial();
    let Some(fx) = fixture("zero-origin") else { return };
    let layout = fixed_layout(&fx.source, Padding::Small, 0);
    let read = |bytes, relayed| {
        arm(2, -1);
        let relay = Relay::start(bytes, Misbehave::default());
        let origin = plx_plex::plex::Origin::http("127.0.0.1", i32::from(relay.port));
        let mut lanes = Lanes::start_as(origin, "/v1/s/fixture/stream.mkv", Caps::Wide, relayed);
        let until = Instant::now() + DEADLINE;
        while !lanes.finished() {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(!lanes.events.lock().unwrap().contains("the stream's clock starts at"));
        let mut packets = Vec::new();
        for lane in [&mut lanes.video, &mut lanes.audio] {
            loop {
                let node = plx_play_feed::aq::aq_pop(&mut **lane, std::ptr::null_mut());
                if node.is_null() { break; }
                let (es, key, pts, len, data) = unsafe { plx_play_feed::aq::au_fields(node) };
                let bytes = unsafe { std::slice::from_raw_parts(data, len as usize) }.to_vec();
                unsafe { libc::free(node as *mut c_void) };
                packets.push((es, key, pts, bytes));
            }
        }
        assert!(matches!(packets.first(), Some((1, 1, 0, _))));
        assert!(packets.iter().any(|p| p.0 == 2));
        packets
    };
    let source = read(fx.source, false);
    let fixed = read(layout.bytes, true);
    assert_eq!(source.len(), fixed.len());
    for (i, (a, b)) in source.iter().zip(&fixed).enumerate() {
        assert!(a == b, "access unit {i} changed");
    }
}

/// A first group can start late. Its timestamps must still match the relay's
/// group clock, including the start_ms the app supplies on open.
#[test]
#[ignore = "needs host FFmpeg and the ffmpeg CLI"]
fn a_late_relay_origin_keeps_the_group_clock() {
    let _g = plx_base::testlock::serial();
    let Some(fx) = fixture("late-origin") else { return };
    let dir = &fx._scratch.0;
    let out = dir.join("late.mkv");
    assert!(Command::new("ffmpeg").args(["-nostdin", "-v", "error", "-i"])
        .arg(dir.join("source.mkv"))
        .args(["-map", "0:v", "-map", "0:a", "-c", "copy", "-t", "0.6", "-output_ts_offset", "1.2"])
        .arg(&out).status().unwrap().success());
    let layout = fixed_layout(&std::fs::read(out).unwrap(), Padding::Small, 0);
    assert_eq!(layout.groups, 1);
    arm(2, -1);
    let relay = Relay::start(layout.bytes, Misbehave::default());
    let origin = plx_plex::plex::Origin::http("127.0.0.1", i32::from(relay.port));
    let mut lanes = Lanes::start_as(origin, "/v1/s/fixture/stream.mkv", Caps::Wide, true);
    let aus = lanes.drain_to_end();
    assert!(aus.iter().any(|au| !au.video));
    assert!(matches!(keyframes(&aus).as_slice(), [1200..=1240]));
    assert!(aus.iter().all(|au| au.pts_ms >= 1000));
    assert!(!lanes.events.lock().unwrap().contains("the stream's clock starts at"));
}

struct RestoreSeekMarks;
impl Drop for RestoreSeekMarks {
    fn drop(&mut self) {
        FEED_SHARED.demux_seek_epoch.store(0, Ordering::Relaxed);
        FEED_SHARED.failed_seek_epoch.store(0, Ordering::Relaxed);
    }
}

#[test]
#[ignore = "needs the host build of the bundled FFmpeg and the ffmpeg CLI"]
fn seek_prime_only_post_seek_video_carries_the_new_mark() {
    let _g = plx_base::testlock::serial();
    let Some(fx) = fixture("seek-mark") else { return };
    let layout = fixed_layout(&fx.source, Padding::Small, 0);
    arm(2, -1);
    let _restore = RestoreSeekMarks;
    let relay = Relay::start(layout.bytes, Misbehave::default());
    let mut lanes = Lanes::local(relay.port, Caps::Narrow);
    assert_eq!(lanes.first_video().0.seek_epoch, Some(0));
    lanes.read_past_first_target(0);
    lanes.wait_parked();
    FEED_SHARED.demux_seek_epoch.store(12, Ordering::Relaxed);
    let (landing, _) = lanes.seek(2 * GROUP_MS);
    assert!(landing.key);
    assert_eq!((landing.pts_ms, landing.seek_epoch), (2 * GROUP_MS, Some(12)));
}

#[test]
#[ignore = "needs the host build of the bundled FFmpeg and the ffmpeg CLI"]
fn seek_prime_refused_forward_reopen_reports_the_failed_seek() {
    let _g = plx_base::testlock::serial();
    // Matroska returns success even after a refused Range. MPEG-TS binary
    // seek propagates a negative av_seek_frame result. Let probing finish
    // before refusing the forward seek's requests.
    if !tool_present("ffmpeg") {
        assert!(std::env::var_os("CI").is_none(), "seek-failed: the ffmpeg CLI is missing under CI");
        eprintln!("SKIP seek-failed: the ffmpeg command line tool is not installed");
        return;
    }
    let _restore = RestoreSeekMarks;
    let _ffmpeg = bind_host_ffmpeg();
    let dir = Scratch::new("seek-failed");
    let stream = seek_transport_stream(&dir.0);
    arm(1, -1);
    let relay = Relay::start(stream, Misbehave::default());
    let mut lanes = Lanes::local(relay.port, Caps::Narrow);
    refused_forward_seek(&relay, &mut lanes);
}

fn seek_transport_stream(dir: &Path) -> Vec<u8> {
    let status = Command::new("ffmpeg").current_dir(dir)
        .args(["-nostdin", "-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=640x360:r=25:d=12",
               "-c:v", "libx264", "-preset", "ultrafast", "-g", "50", "-threads", "2", "seek.ts"])
        .status().unwrap();
    assert!(status.success());
    std::fs::read(dir.join("seek.ts")).unwrap()
}

fn refused_forward_seek(relay: &Relay, lanes: &mut Lanes) {
    lanes.first_video();
    lanes.wait_parked();
    let before = relay.log.seen().len();
    relay.log.refuse_ranges.store(true, Ordering::Release);
    FEED_SHARED.demux_seek_epoch.store(17, Ordering::Relaxed);
    FEED_SHARED.seek_to_ns.store(4 * GROUP_MS * NS_PER_MS, Ordering::Release);
    let rest = lanes.drain_to_end();
    let failed = FEED_SHARED.failed_seek_epoch.load(Ordering::Acquire);
    assert_eq!(failed, 17);
    assert!(!FEED_SHARED.demux_io_failed.load(Ordering::Acquire));
    let events = lanes.events.lock().unwrap().clone();
    assert!(relay.log.ranges()[before..].iter().any(Option::is_some));
    assert!(events.contains("seek_cb reopen refused"));
    let result = events.lines().find(|l| l.contains("ff: seek 8s rv=")).expect("seek result");
    eprintln!("{result}, subsequent keys {:?}", keyframes(&rest));
    assert!(events.contains("ff: seek failed"), "the demuxer must report a failed seek: {result}");
    assert!(keyframes(&rest).is_empty(), "no landing from the old position");
}

#[test]
#[ignore = "needs the host build of the bundled FFmpeg and the ffmpeg CLI"]
fn seek_prime_first_vorbis_packet_is_not_the_first_pcm_au() {
    let _g = plx_base::testlock::serial();
    let Some(fx) = fixture("seek-vorbis") else { return };
    let dir = &fx._scratch.0;
    let status = Command::new("ffmpeg").current_dir(dir)
        .args(["-nostdin", "-v", "error", "-y", "-i", "source.mkv",
               "-itsoffset", "11", "-f", "lavfi", "-i", "sine=sample_rate=48000:duration=1",
               "-map", "0:v", "-map", "1:a", "-c:v", "copy", "-ac", "2", "-c:a", "vorbis",
               "-strict", "-2", "-b:a", "192k", "late.mkv"]).status().unwrap();
    assert!(status.success());
    arm(2, -1);
    struct ResetPcm;
    impl Drop for ResetPcm {
        fn drop(&mut self) { plx_play_feed::set_pcm_out(None, false); }
    }
    let _reset = ResetPcm;
    plx_play_feed::set_pcm_out(Some(plx_play_feed::ff_pcm::PcmOut::exact(48_000, 16, 2)), true);
    let relay = Relay::start(std::fs::read(dir.join("late.mkv")).unwrap(), Misbehave::default());
    let mut lanes = Lanes::local(relay.port, Caps::Wide);
    let aus = lanes.drain_to_end();
    let events = lanes.events.lock().unwrap().clone();
    assert!(events.contains("vorbis -> PCM decoding on"), "{}", events.lines().filter(|l| l.contains("ff:")).collect::<Vec<_>>().join("\n"));
    let first = aus.iter().find(|a| !a.video).unwrap().pts_ns;
    assert!(first >= 10_900 * NS_PER_MS);
    let mark = FEED_SHARED.first_audio_pts.load(Ordering::Acquire);
    assert_eq!(mark, first, "the first AU must open the late audio lead-in");
    assert!(plx_play_feed::native_executor::audio_lead_in(first, mark == first, None));
}

// Independent dense reference from relay-core's Chunks::push_voids and ebml::void_head.
// Keep the old wide-field fixture for the dense regression cases.
fn reference_padding(n: usize) -> Vec<u8> {
    assert_ne!(n, 1);
    let mut pieces = vec![SMALL_VOID; n / SMALL_VOID];
    match n % SMALL_VOID {
        0 => {}
        1 => {
            *pieces.last_mut().unwrap() -= 1;
            pieces.push(2);
        }
        tail => pieces.push(tail),
    }
    let mut out = Vec::with_capacity(n);
    for len in pieces {
        let end = out.len() + len;
        out.push(0xec);
        if len <= 128 {
            out.push(0x80 | (len - 2) as u8);
        } else {
            out.extend((0x4000 | (len - 3) as u16).to_be_bytes());
        }
        out.resize(end, 0);
    }
    out
}

fn asks_skip(head: &str) -> bool {
    head.lines().next().unwrap().contains(".mkv?pad=skip ")
}

fn accepted(port: u16, body: &[u8]) -> crate::route::RelayAccepted {
    let base = format!("http://127.0.0.1:{port}");
    let crate::route::RelayAnswer::Accepted(answer) = crate::route::parse_open_answer(&base, Some(200), body)
        else { panic!("relay did not accept the open") };
    answer
}

fn negotiated(port: u16, answer: crate::route::RelayAccepted, caps: Caps) -> Lanes {
    let open = crate::player::engine::relay_fixture_open(answer);
    assert_eq!(open.origin.port() as u16, port);
    assert!(open.relayed);
    let transport = DemuxTransport::new(crate::curlio::range_factory(), crate::curlio::CREDENTIAL_GATE)
        .for_source(open.relayed).with_sparse(open.sparse);
    Lanes::with_transport(open.origin, &open.path, caps, transport)
}

impl Layout {
    fn play(&self, offer: bool, short: bool, caps: Caps) -> (Relay, Lanes) {
        let relay = Relay::regions(self.bytes.clone(), Misbehave { short, ..Default::default() }, self.ends.clone());
        let word = if offer { r#","sparse":1"# } else { "" };
        let body = format!(r#"{{"ok":true,"session":"fixture","stream":"/v1/s/fixture/stream.mkv","size":{},"header_bytes":{},"slot_bytes":{SLOT_BYTES}{word}}}"#, self.bytes.len(), self.header_bytes);
        arm(2, -1);
        let lanes = negotiated(relay.port, accepted(relay.port, body.as_bytes()), caps);
        (relay, lanes)
    }
}

fn clean_play(lanes: &mut Lanes) -> Vec<Au> {
    let aus = lanes.drain_to_end();
    assert!(!FEED_SHARED.demux_failed.load(Ordering::Acquire));
    assert!(!FEED_SHARED.demux_io_failed.load(Ordering::Acquire));
    assert_eq!(aus.iter().filter(|a| a.video).count(), SOURCE_S as usize * 25);
    assert!(aus.iter().any(|a| !a.video));
    aus
}

fn same_tracks(dense: &[Au], sparse: &[Au]) {
    for video in [true, false] {
        assert!(dense.iter().filter(|a| a.video == video).eq(sparse.iter().filter(|a| a.video == video)),
            "access units differ (video={video})");
    }
}

#[test]
#[ignore = "host FFmpeg"]
fn sparse_content_only_and_dense_without_an_offer() {
    let _g = plx_base::testlock::serial();
    let fx = fixture("sparse").unwrap();
    let file = fixed_layout(&fx.source, Padding::Canonical, 0);
    let (old, mut dense) = file.play(false, true, Caps::Wide);
    let expected = clean_play(&mut dense);
    assert_eq!(old.log.ranges(), [None]);
    assert!(!old.log.seen()[0].skip);
    drop(dense);
    let (relay, mut lanes) = file.play(true, true, Caps::Wide);
    same_tracks(&expected, &clean_play(&mut lanes));
    assert_eq!(FEED_SHARED.file_size.load(Ordering::Acquire), file.bytes.len() as i64);
    let starts: Vec<_> = std::iter::once(0).chain((0..file.groups).map(|i| file.slot_at(i))).collect();
    let bytes: usize = file.ends.iter().zip(&starts).map(|(end, start)| end - *start as usize).sum();
    let sent = relay.log.sent.load(Ordering::Acquire);
    eprintln!("dense={} sparse={sent} expected={bytes} requests={:?}", old.log.sent.load(Ordering::Acquire), relay.log.ranges());
    assert_eq!(relay.log.conns.load(Ordering::Acquire), 1);
    assert_eq!(relay.log.ranges(), starts.into_iter().map(Some).collect::<Vec<_>>());
    assert!(relay.log.seen().iter().all(|s| s.skip));
    assert_eq!(sent, bytes);
    assert!(sent * 3 < file.bytes.len());
}

#[test]
#[ignore = "host FFmpeg"]
fn sparse_ignored_query_falls_back_for_subsequent_seeks() {
    let _g = plx_base::testlock::serial();
    let fx = fixture("ignored-word").unwrap();
    let file = fixed_layout(&fx.source, Padding::Canonical, 0);
    let (_old, mut dense) = file.play(false, false, Caps::Wide);
    let expected = clean_play(&mut dense);
    drop(dense);
    let (relay, mut lanes) = file.play(true, false, Caps::Wide);
    same_tracks(&expected, &clean_play(&mut lanes));
    assert_eq!(relay.log.ranges(), [Some(0)]);
    assert!(relay.log.seen()[0].skip);
    drop(lanes);
    let (relay, mut lanes) = file.play(true, false, Caps::Narrow);
    lanes.read_past_first_target(0);
    lanes.wait_parked();
    assert_eq!(lanes.seek(2 * GROUP_MS).0.pts_ms, 2 * GROUP_MS);
    assert_eq!(relay.log.seen().iter().map(|r| r.skip).collect::<Vec<_>>(), [true, false]);
}

#[test]
#[ignore = "host FFmpeg"]
fn sparse_seek_lands_on_the_requested_keyframe() {
    let _g = plx_base::testlock::serial();
    let fx = fixture("sparse-seek").unwrap();
    let file = fixed_layout(&fx.source, Padding::Canonical, 0);
    let (relay, mut lanes) = file.play(true, true, Caps::Narrow);
    lanes.read_past_first_target(0);
    for group in [2, 4, 1, 3, 0] {
        lanes.wait_parked();
        let before = relay.log.seen().len();
        let conns = relay.log.conns.load(Ordering::Acquire);
        let target = group as i64 * GROUP_MS;
        let landing = lanes.seek(target).0;
        assert_eq!((landing.key, landing.pts_ms), (true, target));
        let request = &relay.log.seen()[before];
        assert_eq!(request.range, Some(file.slot_at(group)));
        assert!(request.skip);
        assert_eq!(relay.log.conns.load(Ordering::Acquire), conns + 1);
        assert!(!FEED_SHARED.demux_seek_failed());
        assert!(!FEED_SHARED.demux_io_failed.load(Ordering::Acquire));
    }
}

fn with_sparse_reader<R>(relay: &Relay, file: &Layout, f: impl FnOnce(&mut AvioState) -> R) -> R {
    let layout = plx_playback_contract::feed::SparseLayout {
        header_bytes: file.header_bytes as i64, slot_bytes: SLOT_BYTES as i64, size: file.bytes.len() as i64,
    };
    with_range_reader(relay.port, "/v1/s/fixture/stream.mkv", layout, f)
}

fn with_range_reader<R>(port: u16, path: &str, layout: plx_playback_contract::feed::SparseLayout,
    f: impl FnOnce(&mut AvioState) -> R) -> R {
    let mut hs = plx_net::stream::http_stream_boxed();
    let mut aq = plx_play_feed::aq::aq_new(1 << 20);
    let (body_silence, heal) = DemuxTransport::new(crate::curlio::range_factory(), crate::curlio::CREDENTIAL_GATE)
        .for_source(true).body_patience();
    let mut state = AvioState {
        observer: super::test_support::demux_observer(),
        src: Src::Socket {
            hs: &mut *hs, host: CString::new("127.0.0.1").unwrap(), port: port.into(),
            path: CString::new(path).unwrap(),
        },
        range: crate::curlio::range_factory(), credential_gate: crate::curlio::CREDENTIAL_GATE,
        aq: &mut *aq, off: 0, size: layout.size, io_failed: false, body_active_us: 0, body_bytes: 0,
        first_byte_at: None, reserve_deadline: ReserveDeadlineState::new(None, false, super::test_support::demux_observer()),
        transport_watchdog: None, acquisition: None, bounce: Vec::new(), bounce_pos: 0,
        parked_at_end: false, body_silence, heal, sparse: Some(layout.into()),
    };
    let result = f(&mut state);
    plx_net::stream::http_close(&mut *hs);
    plx_play_feed::aq::aq_destroy(&mut *aq);
    result
}

fn read_sparse(state: &mut AvioState) -> (Vec<u8>, c_int) {
    let mut bytes = Vec::new();
    let mut buf = [0u8; 8191];
    loop {
        let n = read_cb(std::ptr::from_mut(state).cast(), buf.as_mut_ptr(), buf.len() as c_int);
        if n <= 0 { return (bytes, n); }
        bytes.extend_from_slice(&buf[..n as usize]);
        state.drain_wire();
    }
}

fn sparse_relay(file: &Layout) -> Relay {
    Relay::regions(file.bytes.clone(), Misbehave { short: true, ..Default::default() }, file.ends.clone())
}

#[test]
#[ignore = "host FFmpeg"]
fn sparse_bytes_bounce_eof_and_padding_seeks() {
    let _g = plx_base::testlock::serial();
    let fx = fixture("sparse-bytes").unwrap();
    let file = fixed_layout(&fx.source, Padding::Canonical, 0);
    let relay = sparse_relay(&file);
    with_sparse_reader(&relay, &file, |s| {
        let before = FEED_SHARED.dg_net_rx.load(Ordering::Acquire);
        let (got, end) = read_sparse(s);
        assert_eq!(end, AVERROR_EOF);
        assert!(got == file.bytes, "canonical dense bytes differ");
        assert_eq!(s.off, s.size);
        assert_eq!(s.body_bytes, relay.log.sent.load(Ordering::Acquire) as u64);
        assert_eq!(FEED_SHARED.dg_net_rx.load(Ordering::Acquire) - before, s.body_bytes as i64);
        assert_eq!(s.heal.spent, 0);
        for pos in [file.ends[2] + 7, file.bytes.len() - 1, file.bytes.len()] {
            assert_eq!(seek_cb(std::ptr::from_mut(s).cast(), pos as i64, SEEK_SET), pos as i64);
            let (got, end) = read_sparse(s);
            assert_eq!(end, AVERROR_EOF);
            assert!(got == file.bytes[pos..]);
        }
    });
}

#[test]
#[ignore = "host FFmpeg"]
fn sparse_void_vectors_and_two_cuts() {
    let _g = plx_base::testlock::serial();
    for gap in [0, 2, 3, 128, 129, 16383, 16384, 16385, 16386, 32769, 10_000_000] {
        let mut bytes = vec![1; 100];
        bytes.extend(reference_padding(gap));
        let header_bytes = bytes.len() as u64;
        bytes.extend(vec![2; SLOT_BYTES]);
        let file = Layout { bytes, header_bytes, groups: 1, ends: vec![100, header_bytes as usize + SLOT_BYTES] };
        let relay = sparse_relay(&file);
        with_sparse_reader(&relay, &file, |s| {
            let (got, end) = read_sparse(s);
            assert_eq!(end, AVERROR_EOF);
            assert!(got == file.bytes, "wrong padding for {gap}");
        });
        if gap == 0 {
            for fault in [Fault::Cut, Fault::WrongTotal, Fault::WrongEnd] {
                let relay = sparse_relay(&file);
                let second = if fault == Fault::Cut { 31 } else { 0 };
                relay.log.fault(0, fault);
                relay.log.fault(second, fault);
                with_sparse_reader(&relay, &file, |s| {
                    let (got, end) = read_sparse(s);
                    assert_eq!(end, AVERROR_IO);
                    assert_eq!(got.len(), 2 * second as usize);
                    assert_eq!(s.heal.spent, 1);
                    assert_eq!(relay.log.ranges(), [Some(0), Some(second)]);
                });
            }
        }
    }
}

#[test]
#[ignore = "host FFmpeg"]
fn sparse_seeks_reconnect_cut_and_lost_session() {
    let _g = plx_base::testlock::serial();
    let _marks = RestoreSeekMarks;
    let fx = fixture("sparse-joined").unwrap();
    let file = fixed_layout(&fx.source, Padding::Canonical, 0);
    for fault in [Fault::DropIdle, Fault::Cut, Fault::Gone] {
        let (relay, mut lanes) = file.play(true, true, Caps::Narrow);
        lanes.read_past_first_target(0);
        lanes.wait_parked();
        let before = relay.log.seen().len();
        let at = file.slot_at(2);
        relay.log.fault(at, fault);
        FEED_SHARED.demux_seek_epoch.store(27, Ordering::Relaxed);
        FEED_SHARED.seek_to_ns.store(2 * GROUP_MS * NS_PER_MS, Ordering::Release);
        let rest = lanes.drain_to_end();
        let seen = relay.log.seen();
        let requests = &seen[before..];
        assert_eq!(requests[0].range, Some(at));
        assert!(requests.iter().all(|r| r.skip));
        let events = lanes.events.lock().unwrap().clone();
        let result = events.lines().find(|l| l.contains("ff: seek 4s rv=")).unwrap();
        eprintln!("{fault:?} {result} ranges {:?}", relay.log.ranges());
        assert!(!FEED_SHARED.demux_seek_failed());
        if fault == Fault::Gone {
            assert_eq!(FEED_SHARED.dg_http_status.load(Ordering::Acquire), 410);
            assert!(FEED_SHARED.demux_io_failed.load(Ordering::Acquire));
            assert_eq!(requests.len(), 1);
            drop(lanes);
            let (fresh, mut next) = file.play(true, true, Caps::Wide);
            clean_play(&mut next);
            assert!(fresh.log.seen().iter().all(|s| s.skip));
            continue;
        }
        assert!(result.contains("rv=0"));
        assert!(events.contains(&format!("seek_cb reopen off={at} ok=true")));
        let landing = rest.iter().find(|a| a.video && a.seek_epoch == Some(27)).unwrap();
        assert_eq!((landing.key, landing.pts_ms), (true, 2 * GROUP_MS));
        assert_eq!(requests[1].conn, requests[0].conn + 1);
        let cut = fault == Fault::Cut;
        assert_eq!(requests[1].range, Some(if cut { at + 31 } else { file.slot_at(3) }));
        assert_eq!(events.matches("body ended early").count(), usize::from(cut));
        assert!(!FEED_SHARED.demux_io_failed.load(Ordering::Acquire));
        assert!(!FEED_SHARED.demux_failed.load(Ordering::Acquire));
    }
}

#[test]
#[ignore = "host FFmpeg"]
fn sparse_refused_seek_reaches_the_reload_door() {
    let _g = plx_base::testlock::serial();
    let _restore = RestoreSeekMarks;
    let _ffmpeg = bind_host_ffmpeg();
    let dir = Scratch::new("sparse-refused");
    // MPEG-TS propagates a negative av_seek_frame. Use two unpadded regions
    // so every byte remains the TS writer's, including the probing seeks.
    let bytes = seek_transport_stream(&dir.0);
    let header = bytes.len() - SLOT_BYTES;
    let body = format!(r#"{{"ok":true,"session":"fixture","stream":"/v1/s/fixture/stream.mkv","size":{},"header_bytes":{header},"slot_bytes":{SLOT_BYTES},"sparse":1}}"#, bytes.len());
    let ends = vec![header, bytes.len()];
    let relay = Relay::regions(bytes, Misbehave { short: true, ..Default::default() }, ends);
    arm(1, -1);
    let mut lanes = negotiated(relay.port, accepted(relay.port, body.as_bytes()), Caps::Narrow);
    refused_forward_seek(&relay, &mut lanes);
    assert!(relay.log.seen().iter().all(|s| s.skip));
    crate::player::engine::assert_sparse_seek_reload();
}

#[test]
#[ignore = "host FFmpeg, two seven-second relay waits"]
fn sparse_missing_group_gets_one_bounded_reopen() {
    let _g = plx_base::testlock::serial();
    let fx = fixture("sparse-silent").unwrap();
    let file = fixed_layout(&fx.source, Padding::Canonical, 0);
    let relay = sparse_relay(&file);
    let at = file.slot_at(4);
    relay.log.fault(at, Fault::NoHead);
    relay.log.fault(at, Fault::NoHead);
    arm(2, -1);
    let body = format!(r#"{{"ok":true,"session":"fixture","stream":"/v1/s/fixture/stream.mkv","size":{},"header_bytes":{},"slot_bytes":{SLOT_BYTES},"sparse":1}}"#, file.bytes.len(), file.header_bytes);
    let began = Instant::now();
    let mut lanes = negotiated(relay.port, accepted(relay.port, body.as_bytes()), Caps::Wide);
    lanes.drain_to_end();
    eprintln!("silent group {:?} {:?}", began.elapsed(), relay.log.ranges());
    assert!(began.elapsed() >= Duration::from_secs(14) && began.elapsed() < Duration::from_secs(18));
    assert!(FEED_SHARED.demux_io_failed.load(Ordering::Acquire));
    assert_eq!(relay.log.ranges().iter().filter(|&&n| n == Some(at)).count(), 2);
}

/// Check an actual answer, never a hand-decorated URL. The caller owns the
/// /open and /close pair. A complete run prints the marker only after all
/// assertions. With no external inputs, exercise both directions on loopback.
#[test]
#[ignore = "host FFmpeg and optional disposable loopback endpoint"]
fn relay_compatibility_to_eof() {
    let _g = plx_base::testlock::serial();
    let var = |k| std::env::var(k).expect("missing relay compatibility input");
    if ["PLX_RELAY_COMPAT_PORT", "PLX_RELAY_COMPAT_ANSWER", "PLX_RELAY_COMPAT_MODE"]
        .iter().any(|k| std::env::var_os(k).is_some())
    {
        let _ffmpeg = bind_host_ffmpeg();
        let port: u16 = var("PLX_RELAY_COMPAT_PORT").parse().unwrap();
        assert!(port > 0 && port != 8787, "use a disposable loopback port");
        let body = std::fs::read(var("PLX_RELAY_COMPAT_ANSWER")).unwrap();
        let mode = var("PLX_RELAY_COMPAT_MODE");
        match mode.as_str() {
            "old" => compatibility_play::<&[u8]>(port, &body, None),
            "new" => compatibility_play(port, &body, Some(std::fs::File::open(var("PLX_RELAY_COMPAT_DENSE")).unwrap())),
            _ => panic!("expected old or new"),
        }
        eprintln!("COMPAT-EOF {mode}");
    } else {
        let fx = fixture("compat-eof").unwrap();
        let file = fixed_layout(&fx.source, Padding::Canonical, 0);
        let relay = sparse_relay(&file);
        for sparse in [false, true] {
            let word = if sparse { r#","sparse":1"# } else { "" };
            let body = format!(r#"{{"ok":true,"session":"fixture","stream":"/v1/s/fixture/stream.mkv","duration_ms":11000,"size":{},"header_bytes":{},"slot_bytes":{SLOT_BYTES}{word}}}"#, file.bytes.len(), file.header_bytes);
            compatibility_play(relay.port, body.as_bytes(), sparse.then_some(file.bytes.as_slice()));
        }
    }
}

fn compatibility_play<R: Read>(upstream: u16, body: &[u8], dense: Option<R>) {
    let json: serde_json::Value = serde_json::from_slice(body).unwrap();
    let duration = json["duration_ms"].as_i64().unwrap();
    let size = json["size"].as_i64().unwrap();
    assert!(duration > 0 && size > 0);
    let timeout = Duration::from_secs(60 + duration as u64 / 250);
    let offered = dense.is_some();
    let run = |force_dense: bool| {
        let (port, log) = proxy(format!("127.0.0.1:{upstream}"));
        let mut answer = accepted(port, body);
        assert_eq!(answer.sparse.is_some(), offered);
        if force_dense { answer.sparse = None; }
        let layout = answer.sparse;
        arm(2, -1);
        FEED_SHARED.dg_net_rx.store(0, Ordering::Relaxed);
        let mut lanes = negotiated(port, answer, Caps::Wide);
        let aus = lanes.drain_until(timeout);
        assert!(lanes.thread.take().unwrap().join().is_ok());
        for queue in [&mut *lanes.video, &mut *lanes.audio] {
            let mut eof = 0;
            assert!(plx_play_feed::aq::aq_pop(queue, &mut eof).is_null());
            assert_eq!(eof, 1);
        }
        for video in [true, false] {
            let track = aus.iter().filter(|au| au.video == video);
            let last = track.clone().map(|au| au.pts_ms).max().expect("empty track");
            eprintln!("video={video} units={} terminal_ms={last} duration_ms={duration}", track.count());
            assert!(last >= duration - 1000 && last <= duration + 1000);
        }
        assert_eq!(FEED_SHARED.file_size.load(Ordering::Acquire), size);
        assert_eq!(FEED_SHARED.dg_demux_exit.load(Ordering::Acquire), 0);
        assert!(!FEED_SHARED.demux_failed.load(Ordering::Acquire));
        assert!(!FEED_SHARED.demux_io_failed.load(Ordering::Acquire));
        let bytes = FEED_SHARED.dg_net_rx.load(Ordering::Acquire);
        eprintln!("sparse={} wire={bytes} size={size} requests={} connections={}", layout.is_some(), log.seen().len(), log.conns.load(Ordering::Acquire));
        assert_eq!(log.conns.load(Ordering::Acquire), 1);
        if let Some(l) = layout {
            assert!(bytes > 0 && bytes < size);
            assert!(log.seen().iter().all(|r| r.skip));
            let starts = std::iter::once(Some(0)).chain((l.header_bytes..size).step_by(l.slot_bytes as usize).map(|n| Some(n as u64)));
            assert!(log.ranges().into_iter().eq(starts));
        } else {
            assert_eq!(bytes, size);
            assert_eq!(log.ranges(), [None]);
            assert!(!log.seen()[0].skip);
        }
        aus
    };
    let actual = run(false);
    if let Some(mut reference) = dense {
        same_tracks(&run(true), &actual);
        let answer = accepted(upstream, body);
        let path = answer.url.strip_prefix(&format!("http://127.0.0.1:{upstream}")).unwrap();
        let layout = answer.sparse.unwrap();
        with_range_reader(upstream, path, layout, |s| {
            let mut got = [0; 32768];
            let mut want = [0; 32768];
            let mut boundary = layout.header_bytes;
            let mut wire = 0;
            loop {
                let n = read_cb(std::ptr::from_mut(s).cast(), got.as_mut_ptr(), got.len() as c_int);
                if n == AVERROR_EOF { break; }
                assert!(n > 0);
                let n = n as usize;
                reference.read_exact(&mut want[..n]).unwrap();
                assert!(got[..n] == want[..n], "byte mismatch ending at {}", s.off);
                if s.off == boundary {
                    eprintln!("region_end={boundary} wire={}", s.body_bytes - wire);
                    wire = s.body_bytes;
                    boundary = boundary.saturating_add(layout.slot_bytes);
                }
            }
            assert_eq!(s.off, size);
            assert_eq!(reference.read(&mut want).unwrap(), 0);
        });
    } else {
        assert!(json.get("sparse").is_none());
    }
}
