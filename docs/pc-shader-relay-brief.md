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

The consequence that shapes the app work: **a relayed stream is not byte-seekable**. It has to
behave like the existing server remux route: a live progressive Matroska stream, where a seek is a
new request at a time offset. The relay maps that to an input seek on the Plex URL (Plex serves
byte ranges for the original file, `docs/pms-api.md`).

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
   and HLS deliveries (`rust-modules/media/src/route/plan.rs`, `build_stream`). A relayed delivery
   is a new member of that family, shaped like the remux (time-offset seeks, duration from Plex
   metadata, no Cues).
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
3. **Live.** Serve the pipeline's output over HTTP and play it with the `/tmp/plxnative-playurl`
   dev trigger (`docs/agent-reference.md`: the player pipeline with no Plex). Measure start time
   and seek-restart time.
4. **Plan the route.** Only now: the delivery variant, qualification, probe port, recovery,
   settings, tests (`which-tier` skill for what needs the TV), with the relay service written
   properly beside it.
