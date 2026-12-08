# PC shader relay (Anime4K-style): brief for the planning session

Status: ideas only. Nothing here is designed, built or measured. This is the input to a planning
session, which should turn it into a plan and correct anything below that the code contradicts.

## The goal

On a PC, a Plex client with Anime4K receives the Plex stream, decodes it, runs GLSL shaders on each
frame and shows the result. The TV cannot do the middle step: compressed video goes from the app
into LG's hardware decoder and onto the hardware video plane, and the app never holds a decoded
frame (`rust-modules/media/src/player/CLAUDE.md`, "Pipeline").

So the stream takes a detour: **Plex server (homelab) -> PC with a GPU (relay) -> TV**. The relay
receives the same Plex stream the TV would have fetched, does what the PC client does (decode,
shaders), then re-encodes and forwards it. When the relay does not answer, the TV fetches the
stream from Plex exactly as today.

## Decided by the owner

- **It is a setting in the TV client**, off by default, that the viewer turns on and off from the
  app itself. Off means the relay is never contacted and playback is exactly today's.
- **The fallback is the player the viewer already chose.** When the setting is on but the relay is
  unavailable, or the title is HDR or Dolby Vision, the title plays as if the setting were off:
  the same route, on the Playback engine the viewer selected (Standard, or the Experimental URI
  engine where it qualifies). The relay never changes what the fallback is.
- **The relayed stream should be byte-seekable**, so a seek behaves as it does on an original
  file. "Byte-seekable: the virtual indexed file" below is the way found for it; it is the target
  shape, and the time-offset shape is what remains if its spike fails.

Assumed hardware: a Debian PC with an RTX 4090, a Plex server on another machine, one LAN.

## Shape: intercept at the stream URL

The app resolves playback against Plex as it does now and ends with the media URL it would fetch.
For a relayed play it fetches that URL *through* the relay instead:

```text
today:    TV --GET <plex stream url>--------------------------> Plex
relayed:  TV --GET http://<relay>/stream?u=<plex stream url>&t=<s>--> relay --GET <plex stream url>--> Plex
```

- The relay needs no knowledge of Plex: it fetches the URL it is handed, and Plex sees the TV's own
  session and client identifiers on that request.
- Browsing, metadata, timeline and progress reports, and subtitles stay TV <-> Plex, unchanged.
- This is not a network-level man-in-the-middle the app is unaware of, and cannot be one: the app
  seeks an original file by byte range, and byte offsets in a re-encoded stream mean nothing; the
  control plane is often HTTPS to a `plex.direct` name; and the app has to know to fall back.

The consequence that shapes the app work: **a plain live transcode is not byte-seekable**, because
nobody knows where in the output a given moment will land until it has been encoded. Left at that,
the relayed stream has to behave like the existing server remux route: a live progressive Matroska
stream, where a seek is a new request at a time offset (`&t=` above), which the relay maps to an
input seek on the Plex URL (Plex serves byte ranges for the original file, `docs/pms-api.md`).
The next section removes that limit.

## Byte-seekable: the virtual indexed file

The app seeks an original by asking libavformat for a time; the demuxer looks the time up in the
file's index (Matroska Cues) and issues an HTTP Range request for that byte offset
(`player/CLAUDE.md`, "Pipeline"). A relayed stream can serve that same contract if its layout is
**fixed before a single frame is encoded**:

- Cut the output into groups of pictures of one fixed duration `T` (say 2 s), each starting on a
  forced keyframe and decodable alone, each written as one Matroska Cluster holding that span's
  video and copied audio.
- Give every Cluster the same byte size `S`: encode under a hard rate cap so no group exceeds it,
  and pad the rest with a Void element.
- Then everything is arithmetic. Cluster `n` covers time `n*T` and sits at byte `H + n*S` (`H` is
  the header's size). The relay writes the complete index and the total `Content-Length` up front,
  from the duration alone, and puts the index at the front of the file.
- A Range request for byte `x` names Cluster `(x - H) / S`. The relay starts (or keeps) its
  pipeline at that Cluster's time and answers. Sequential reading is the same pipeline running on.
- Keep produced Clusters in memory for the session (the owner's decision: RAM, never the SSD),
  as a window around the playhead, described next.

### The window (owner's decision)

The relay does not encode only what the TV asks for. Every time the playhead moves, by playing or
by a seek, it keeps a window of Clusters ready on both sides of it:

- **Ahead:** the pipeline runs as fast as the GPU allows, not at playback speed, until the window's
  leading edge is reached, then waits. A forward skip inside the window is answered from memory.
- **Behind:** Clusters already played stay. After a seek to somewhere new, the stretch before the
  new position was never encoded, so the relay fills it in as well, so that a short skip back is
  answered from memory too.
- **Priority:** the Cluster the TV is waiting for, then ahead, then the backfill. The backfill
  wants a second pipeline beside the first (two encodes at once on one GPU: confirm the driver
  allows it and what it costs the first); otherwise the two are interleaved.
- **A seek outside the window** restarts the pipeline at the target. Clusters from the old window
  stay while memory allows, and a stretch that is already held is not encoded again when playback
  reaches it.
- **Memory:** the PC has 96 GB. At a constant 40 Mbit/s the stream is 18 GB an hour, so a budget
  of 48 GB holds 2 h 40 min: a whole episode with room to spare, and most films entire. For most
  titles the "window" is therefore the whole file, filled outward from the playhead, and the
  budget is only a ceiling. Past it, the Cluster farthest from the playhead goes first, and one
  that is needed again is encoded again (it need not be byte-identical, since each Cluster decodes
  alone). Everything is freed when the session ends.

### Whole-file caching (owner's decision: a second toggle in the app)

The app gets a second setting beside the relay's on/off: **cache the entire file in advance**.

- **On:** the relay does not stop at a window's edge. From the first request it keeps encoding,
  outward from the playhead, until every Cluster of the file is in memory. After that every seek,
  anywhere, is answered from memory and the GPU is idle for the rest of the title.
- **Off:** the bounded window above.
- Playback starts at once in both; the setting changes how far the relay runs on, not when the
  picture appears. (If the owner meant "finish the whole encode before playback starts", that is a
  different and slower start; confirm in the planning session.)
- The owner does not play large files, so the whole file is expected to fit the budget. A file
  that does not fit is played with the bounded window, not refused.
- The setting travels with the request: the app snapshots it at the press with the relay's on/off
  and states it on the relay URL, so the relay needs no configuration of its own for it.
- It has no meaning while the relay is off, and the settings form should show that (the shared
  form's way of making one row depend on another, not a screen-local rule).

To settle in the plan: the budget, how far ahead and behind when the file does not fit (ahead
should be the larger side), and how long an idle session keeps its memory. How quickly the window
fills is the spike's first measurement: it is the pipeline's speed over real time.

What this buys:

- A seek is the demuxer's ordinary seek. The TV sees a slow Range response while the relay's
  pipeline restarts, not a new stream.
- The app side shrinks. The relayed file can ride the Original route's machinery (same demuxer
  path, same seeks, same duration and index handling) instead of a new remux-shaped delivery. What
  the app must still know is that the stream it will feed is HEVC at the relay's raster, not the
  codec and size Plex's metadata states for the Part, because the decoder is loaded from declared
  facts.

What it costs:

- The relay is no longer a thin ffmpeg wrapper. It owns a small Matroska writer (header, front
  index, fixed-size Clusters) around the encoder's output, and the Range-to-time bookkeeping.
- The stream is constant-rate at the worst case: every Cluster is `S` bytes however simple the
  picture. On a LAN this is only bandwidth, and `S*8/T` has to fit the TV's link with margin.
- Each group must fit `S`. The encoder's rate cap has to be a real bound, or the relay re-encodes
  a group that overshoots at a lower quality.
- Group boundaries must not depend on where the pipeline started: a group is "the frames whose
  timestamps fall in `[n*T, (n+1)*T)`", so a restart at any `n` yields the same cut. Variable
  frame-rate sources and copied audio packets that straddle a boundary need a stated rule.
- Stream headers (the HEVC parameter sets, the audio's codec data) must be identical on every
  restart, since the file's header is written once.

To verify in a spike, before trusting any of it:

- The app's bundled libavformat reads a Matroska with a front index and Void-padded Clusters and
  seeks through it by the index alone (no scanning, no reads at the end of the file).
- NVENC can be held to a hard per-group size at a quality that is still worth the detour.
- Time from a Range request at a cold position to its first byte (the seek latency the viewer
  sees outside the window).
- The pipeline's speed over real time, alone and with the backfill running beside it.

Alternatives considered:

- **HLS from the relay.** A playlist listing every fixed-duration segment, each produced on
  demand, is the standard seekable-transcode shape, and needs no padding. It is seekable by
  segment, not by byte, and the app's HLS path is bound to the server's session and to the
  adaptive-rung logic (`docs/adaptive-playback.md`).
- **A constant-rate MPEG-TS**, where byte offset is proportional to time. No index to build, but
  libavformat finds a time in a transport stream by bisection: several Range requests per seek,
  each restarting the relay's pipeline.
- **Encode the whole file first, then serve it.** Seekable only once it is finished. The window
  gets the same result without the wait, by filling outward from wherever the viewer is. Nothing
  survives a session: a second viewing is encoded again.

## The relay (PC side)

- A small HTTP service wrapping one ffmpeg process per stream: input is the Plex URL, the video
  filter is `libplacebo` loading the Anime4K GLSL files (the same renderer library and shader
  format mpv uses), the encoder is `hevc_nvenc`, audio is copied, the output is Matroska on the
  response body.
- `GET /health` for the app's availability check; it should fail when the GPU or ffmpeg is not
  usable, not only when the process is down.
- One stream at a time is enough (one television). Client disconnect kills ffmpeg; a seek is a new
  request and a new process.
- Because the video is re-encoded, the relay can start exactly at the requested time, which the
  server remux cannot (it starts on an earlier keyframe; the app has anchor machinery for that,
  `player/CLAUDE.md` around the sidecar clock). The relay should state its real start time.

To verify, not assumed:

- mpv's own encode mode probably does not apply `--glsl-shaders` (they belong to the GPU video
  output); hence ffmpeg + `libplacebo`. Confirm.
- Anime4K modes are chains of several shader files; confirm how `libplacebo`'s custom-shader option
  takes a chain (one concatenated file, or several filter instances).
- Whether Debian's packaged ffmpeg has `libplacebo`, Vulkan and NVENC together, or a custom build
  or container is needed.
- NVENC settings the LG decoder accepts and that start fast: profile (Main or Main10), level,
  B-frames, keyframe interval, bitrate.

## The app (TV side)

Where it lands, to be confirmed by the planning session reading these first:
`rust-modules/media/src/player/CLAUDE.md`, `docs/sans-io-guide.md`, `docs/playback-settings.md`,
`docs/module-layers.md`.

1. **A route, not a hack on the URL.** The route layer already has Original, server remux, burn
   and HLS deliveries (`rust-modules/media/src/route/plan.rs`, `build_stream`). With the virtual
   indexed file, a relayed delivery is an Original read from another address, with the fed
   stream's codec and raster stated by the relay. Without it, it is a new member of the family
   shaped like the remux (time-offset seeks, duration from Plex metadata, no index).
2. **Qualification.** Offer the relay only when the setting is on and the title would direct-play
   on its own, reusing the verdicts the plan already computes (`StandardDirectPlay`), plus
   relay-specific limits: SDR only (HDR10, HLG and every Dolby Vision profile decline), no Live TV,
   no hero preview, a local link. A decline is not a failure: the resolve continues into the
   ordinary plan, including the Experimental engine's own offer, so the relay's check has to sit
   where a "no" leaves that plan untouched. Read `route/uri_offer.rs` and `uri_preflight.rs`: the
   opt-in engine is the existing example of "offer a different executor, else play as Standard".
3. **Availability as a typed effect.** A bounded health probe at resolve time, modelled on the
   side reader's link probe (`route/link_probe.rs`: a port carried in `ResolveEnv`, answered by
   the app, a test delivers a value without a socket). No answer means "plan as today".
4. **Fallback after the start.** A relay that fails before the first picture goes through the
   open-recovery ladder (`player/recovery.rs`); a relay that dies mid-play needs a reload of the
   normal route at the current position. Find the existing mechanism for a mid-play source loss
   and extend it; do not write a second one.
5. **Settings.** An on/off beside the other playback settings (the Playback engine row is the
   nearest neighbour), through the shared settings form, and the relay's address. Snapshot the
   toggle into `ResolveEnv` at the press like the other preferences (`uri_engine` is the model),
   so a resolve worker never reads it. Decide whether it is per profile, as Playback engine is.
   The address needs an entry method on a remote control (typed, or discovered on the LAN), which
   is its own design question.
6. **Transport.** The relay URL is plaintext HTTP on the LAN, which the media plane's socket
   transport handles; the wrapped Plex URL carries a token and must never be logged.
7. **Read-out.** The player's diagnostics should say the stream is relayed, so a quality or
   stutter report can be attributed.
8. **Prose.** `PRIVACY.md` lists where the app connects; a relay is a new destination.

## Decisions the planning session needs from the owner

- **Token handling.** Pass the Plex URL with its token to the relay (simplest, truly "the same
  stream", but the token crosses the LAN in plaintext), or give the relay its own token and send
  only identifiers.
- **Which streams are intercepted.** The original file only (recommended first step: best source,
  simplest), or also the server's remux and HLS outputs. HLS interacts with the adaptive-rung
  measurements (`docs/adaptive-playback.md`) and should stay out of the first version.
- **Which titles are relayed.** A per-library switch, a per-title toggle in the player menu, or a
  rule. Anime4K degrades live-action video, so "everything" is wrong.
- **Output raster.** Always the panel's 2160p, or a fixed 2x of the source.
- **Where the relay's code lives.** This repository (it is public, and the relay is not a webOS
  component) or its own.
- **Failure UX.** Silent fallback, or a brief notice that enhancement is off. With a toggle the
  viewer set, an HDR title and a sleeping PC look the same on screen unless something says which.
- **A quick toggle.** Only in Settings, or also in the player's menu so it can be flipped during a
  title (which is a reload of the stream at the current position).
- **Whole-file caching: start now or wait.** Recorded above as "playback starts at once and the
  relay runs on to the end". Confirm that is the meaning, and whether it should also prepare the
  next episode of a series while the current one plays.
- **How the relay's address is entered.** Typed in Settings, or found automatically.
- **Audio the TV cannot play.** Out of scope at first (such titles are not offered), or the relay
  converts audio too.

## Known costs

- A second lossy encode. A high bitrate hides most of it, bounded by what the TV's link sustains
  (to measure; the dev set's Ethernet is believed to be 100 Mbit).
- Start and every seek restart a decode-shade-encode pipeline: slower than a direct play.
- A relay failure mid-play costs a visible reload.
- Dolby Vision cannot survive it; HDR10 needs deliberate handling and is out of the first version.

## Order of work (each step can end the project cheaply)

1. **Relay pipeline by hand.** One ffmpeg command on the PC reading a Plex original, Anime4K
   through `libplacebo`, NVENC out to a file. Measure frames per second; look at the picture.
2. **Does the TV decode it.** Play that file on the TV through the existing path. This answers the
   NVENC-compatibility and bitrate questions before any app code.
3. **Live, as a virtual indexed file.** Build the smallest relay that serves the fixed layout
   above with Range support, and play it with the `/tmp/plxnative-playurl` dev trigger
   (`docs/agent-reference.md`: the player pipeline with no Plex). Seek forwards and backwards;
   measure start time and seek latency. If the layout cannot be made to work, fall back to the
   time-offset shape and record why.
4. **Plan the route.** Only now: the delivery variant, qualification, probe port, recovery,
   settings, tests (`which-tier` skill for what needs the TV), with the relay service written
   properly beside it.
