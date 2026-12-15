# The PC shader relay

The relay is a service on a PC on the same network. It fetches a title from the Plex server,
upscales its video with Anime4K shaders on the PC's GPU, and serves the result to the television as
one Matroska file over plain HTTP. To the television a relayed play is a direct play of a file at
another address: it runs on the Feed pipeline, its bytes come from the relay, and its video is HEVC.

The stored settings are in `docs/playback-settings.md`, "Relay".

## The viewer's side

Setup is under Settings > Video & playback > **Relay player** (the player's menu adds a per-show
switch and the preset, described below), and nothing changes until the viewer turns it on: **Off** is the default, and while it is Off the app contacts no relay and plays
every title as before. The stored keys and their scopes are in
[`playback-settings.md`](playback-settings.md#relay-pc-shader-relay), which also describes each row.

- **Relay player** (per profile): Off or On.
- **Address** (this television, every profile): the relay's address, for example
  `192.168.1.20:8787`. Only a private IPv4 address on the local network is accepted, over plain
  `http://`; the port is 8787 when none is typed. A refused address is never stored.
- **Test connection** checks the saved address with a single `GET /v1/health` using the open's
  timeouts. It shows the relay version on success, or says whether the relay is not ready,
  refused this television or gave no usable answer. It is disabled while Off or without an address.
- **Libraries** (per profile): which movie and show libraries play through the relay. None is the
  default, so turning the relay on without choosing a library relays nothing.
- **Cache** (per profile): **Window** keeps a span of the title ahead of the playhead on the relay;
  **Whole file** prepares the whole title. **Window length** (2 to 20 minutes, 10 by default) sizes
  the window and is dim under Whole file.
- **If the relay is unavailable** (per profile): **Next player** tries the next player in the order
  (the Playback engine row's choice); **Standard** goes straight to the standard player.
- **Preset** (per profile): **Automatic** (the default) lets the relay choose Anime4K's mode by the
  video's height (A+A from about 1080p, B+B for about 720p, C+A below); **A**, **B**, **C**, **A+A**,
  **B+B** or **C+A** forces that mode for every video. The app never chooses a mode from the source:
  that rule is the relay's. See [The forced preset](#the-forced-preset).

### The player menu's toggle

While a title plays, the player's menu (the More menu) lists a **Shader relay** switch first in
Options, ahead of Stats for nerds, when Relay player is On and an address is set and the title is one
the relay could play: it passes every qualification rule below except the library selection (a
title that can never be relayed, HDR, Dolby Vision, larger than 1920x1088, Live TV, a preview,
audio or a container Standard would not play, a Quality or link that forbids the original, a
subtitle the server would burn, or one the relay declined by design, lists no switch). It reads
**On** while the play is relayed and **Off** while it is not.

While the flip resolves, the switch stays on the current route and is disabled. Another
press cannot start a second flip. The menu's reload door (`route::request_viewer_reconfigure`,
`ViewerReconfigure::Relay`) keeps the tracks and starts the replacement at the position and
pause state the outgoing player reports when the plan lands, including a seek made during
the wait. The request's original values are the fallback when there is no live sample.
A Feed that cannot play the selected speed starts at Normal (1×), resets the speed pick and
shows a Playback speed notice.

Off plays without the relay. On asks the relay afresh, even if it failed earlier in the play.
If it is unavailable or declines, playback continues without it. The notice rules below apply.
Only a confirmed start in the requested direction updates the show's choice (a movie's own item)
in the profile's [`relay_choices` memory](playback-settings.md#relay-pc-shader-relay).
Cancellation, failure and a fallback in the other direction leave that choice alone.
The remembered choice outranks the library selection in both directions: a
show marked "never" is not relayed from a selected library, and a show marked "relay" is relayed
from a library that is not selected. Every other qualification rule still applies.

If the new request produces no playable source, the running Feed keeps its picture, tracks
and queue. The switch still describes the stream on screen. A failed On request that leaves
Standard playing can show the relay's unavailable or busy notice on each explicit press,
even during a remembered absence. A server conversion refusal
alone raises no relay notice. Cancelling a paused flip with Back leaves the next title free
to start playing. A recovery of the same play keeps the viewer's pause.

A subtitle drawn by the app keeps the switch through a reload. The preset row remains available
whenever the replacement is relayed.

### The forced preset

The preset is one stored value per profile (`relay_preset`), written from two places: the Settings
row's picker and, while a relayed title plays, the player menu's **Relay preset** row, listed in
Options directly under the Shader relay switch only while the play on screen is relayed. The row
reads the stored preset and then the relay's name for the one playing, on the Quality row's rule:
`Auto · A+A` under Automatic, `B+B` when the forced preset is the one playing, `B+B · A+A` when it is
not yet. Its page lists Automatic and the six modes, the stored one checked.

A pick (`route::set_relay_preset`, the one place the key and the pointer both reach) does nothing
when it equals the stored value, except that a fixed preset the relay is not playing (stored while
another reload was in flight) is asked for again. Any other pick is stored first, so the check is truthful whatever
follows; then, while the play is relayed, the same title is asked of the relay again with the same landing position, pause, speed and track rules as the switch,
through the menu's one reload door (`ViewerReconfigure::RelayPreset`), unless the pick names the preset already playing
(names compare whole: `A` is not `A+A`). Automatic always asks again: what the relay would choose is
the relay's to say. A re-plan refused because another one is in flight leaves the play as it is,
with the value stored for the next play. Nothing is remembered per show or per play.

**A preset pick can close the old relay connection immediately.** While the replacement
resolves and prepares its resume, the player treats a cut or stalled stream as belonging to
the outgoing relayed play (`route::relayed_play_replaced`). The viewer sees the connecting
state without a relay notice, fallback to the next player or error. The replacement's own
outcome decides what plays.

**The re-plan replaces the player once its resume is ready.** A relayed play, and the Standard play an On
flip starts from, is a Feed (Standard) play, so the reload door lands its re-plan over a live
Engine. The start (`player::start_bufferfeed_tracked`) recognises the door's own request (its
landing still holds the play it replaced, `route::ReplacedPlay`; a retry after a declined landing
keeps it) and replaces that Engine the way it replaces a live Experimental
attempt: the old Engine is torn down by a replacement (`Teardown::Replace`). The landed session
stays; the outgoing play, whose server identities the landing set aside (`route::ReplacedPlay`),
gets its `stopped` report at the position it reached and its PMS encoder or Streaming Resource is
closed (nothing is marked watched); and the old object's `Unload` runs off the frame, so the new
Load is deferred behind that release and starts at the viewer's position. The position is held for the
new Engine until the old one's session is reset (`PlayerAdapter::hold_next_open`), so the outgoing
demuxer never seeks there. Any other start over a live Engine is still refused. Switching away
while the request is resolving cancels the edit and preserves the playing item, its tracks and
Up Next for the return. If the plan has already landed and its resume is still being prepared,
the outgoing Feed keeps running until teardown. A refused resume restores the old play.
A suspend during that preparation retires the outgoing play the same way as replacement. A second flip that lands before
the first one's player has started closes what the first landing reserved off the frame; it never
played, so it gets no `stopped`.

### What is relayed, and what is sent

Only titles from the selected libraries, and shows the viewer turned the relay on for with the
player menu's toggle, go to the relay, and only while Relay player is On and an address is set. For such a title the app sends the relay the server's identifier, the file's path on
that server, the start position, the cache mode and window length, a forced preset (Automatic sends
none), and the player's client and
session identifiers; it sends no account credential
([`PRIVACY.md`](../PRIVACY.md), "Relay player"). Everything else plays exactly as it does with the
relay off.

## The route

The order of players is **Relay, Experimental, Standard**. The relay's half of the resolve is
`media/src/route/plan_relay.rs`; the open is a typed effect (`route::RelayPort`, answered by
`route::RelayHttp`, installed at boot in `app/platform.rs`), so the planner performs no IO of its
own and a test hands in a fixed answer.

### Qualification

A title is offered to the relay only when all of these hold, read from values the resolve already
has. The first that fails is the reason, logged once as `relay: not offered (<reason>)`; the relay
is not contacted and the resolve goes on exactly as if the relay were off, the Experimental offer
included, whatever the fallback setting says.

- the profile turned the relay on, an address is stored, the composition has a relay port and the
  Feed pipeline;
- the relay has not already declined the request or exhausted its recovery;
- not a trailer preview, not Live TV;
- the profile did not turn the relay off for the show with the player menu's toggle
  (`relay: not offered (turned off for this show)`), and either turned it on for the show or the title's library is
  one the profile selected (the server's `machineIdentifier` and the section key,
  `PlayingItem::library_section_id`);
- SDR: not HDR and no Dolby Vision record;
- at most 1920 wide and 1088 high;
- Standard would play the audio without the server converting it, and would open the container
  itself (`StandardDirectPlay::audio` and `::container`, the same verdicts the Experimental offer
  hands its qualifier). Standard's video verdict is deliberately not required: the PC decodes video
  the television cannot;
- the viewer's Quality and the link allow the original (`quality_allows_original`,
  `link_allows_original`, as for the Experimental offer);
- no subtitle the server would have to burn in.

A re-plan checks the carried subtitle against the same embedded track pick Feed uses for direct
play. For an external subtitle, the direct landing must be able to restore that exact track from
the resolved item's selection, which includes the viewer's override. A missing or mismatched track leaves the relay unoffered.

The relay also checks the picture and copied tracks when it probes the source. Interlaced video or
an audio or subtitle track whose codec FFmpeg cannot identify is declined (`unsupported`). The app
plays the source directly without showing a relay notice.

### The open

One `GET /v1/open` per resolve at most (a second candidate of the same resolve reuses the first
one's outcome), carrying the server, the Part, the start position, the cache mode, the window, a forced preset
(`preset=<a|b|c|aa|bb|ca>`, left out under Automatic, so that request is unchanged), the
client identifier and the playback session identifier. It goes through the control plane's one
door (`plx_plex::http::request_until_outcome_connect`), so the credential gate sees it; it carries
no token, so the gate lets it through. The budget is 700 ms to connect and 3000 ms in all.

The answer is one of:

- **Accepted.** The plan is a direct play of the original file read from the relay's stream URL
  (`.mkv`, explicit port, no token). Nothing is asked of the server. The declared video codec is
  `hevc`, with the source's frame rate and no Dolby Vision; audio and subtitle picks, their
  write-back and track memory are exactly a direct play's, because the relayed file keeps every
  track in the source's order. The transcode session stays empty, so the play reports to Plex as a
  direct play. The plan and the session carry the fact (`RelayOutcome::Relayed`,
  `route::is_relayed`, `route::relayed_play`). If no audio track plays directly after all, the
  outcome reads `not offered (audio)` and the resolve goes on to Standard; the Experimental offer,
  already passed by then, is not made. The plan carries the unused open to the abandonment worker.
- **Declined by design** (`hdr`, `too_large`, `unsupported`, `unknown_server`, `bad_request`, or a
  reason the app does not know). The relay was never going to play this title: the resolve goes on
  exactly as today, the Experimental offer included. The fallback setting does not apply.
- **Unavailable** (`busy`, `source_unreachable`, `unhealthy`, or no usable answer). The fallback
  setting applies: `next` goes on as today (the Experimental offer if it is on, then Standard);
  `standard` skips the Experimental offer for this resolve and plans Standard.

When an open gets no usable answer (including HTTP 403), the app remembers the absence
for 60 seconds. Another eligible play during that minute uses the selected fallback immediately.
After that the next play tries again. Another failure starts a new minute without repeating the
notice. An accepted open, a change to Address or Relay player, or a successful Test connection
clears the memory. Turning Relay on in the player menu always asks afresh. A valid decline
such as `source_unreachable` says nothing about the next title.

The plan records the outcome in `Plan::relay`. `RelayRefusal::notice` says whether the refusal
qualifies for a notice. At landing, the session suppresses repeated absence notices.

### A relayed play

When the answer offers `"sparse": 1` and a valid fixed layout, the reader requests
`stream.mkv?pad=skip` with `Range: bytes=0-`, then asks for each successive slot on the
same connection. It checks each 206 against the requested byte, response length and
advertised file size. The reader rebuilds the trailing Matroska Voids locally, so only
the content counts towards network progress. Seeking into padding downloads the rest
of that region. With ten-million-byte slots every two seconds the dense stream costs
40 Mbit/s at normal speed, while short ranges follow the encoded content. An older
relay receives ordinary requests. A relay that advertises short ranges but returns
the full remaining file before the last region switches that reader to dense playback.

A cold group can take seven seconds to produce its response head. This wait counts
towards the reader's eight seconds of silence, including the first body byte. A stale
kept connection can redial inside that deadline without spending the reader's reopen.
A close after the full seven seconds uses the ordinary relayed reopen allowance.

- **When a play ends or is replaced**, the ordered stop worker sends
  `GET /v1/close?session=<id>` to the relay that accepted the open after the play's Plex
  reports and resource cleanup. The abandonment worker retires unused opens. The close
  pauses encoding and preserves the cache. It has 700 ms to connect and 1000 ms in all.
  A park keeps the session for a short return. For a started play with a known duration the app
  queues a Plex `paused` report at the saved position. After 15 minutes parked, the next tick
  or wake queues `stopped` there and closes the session. A return after that expiry resolves again with that
  position as `start_ms`. A park whose restore Load was refused or failed has no such deadline
  (`ForegroundState::Prepared` carries no session): it keeps the session until the viewer returns,
  when the Load is retried on the prepared route, or leaves the player. An open on the same port waits for an in-flight close to
  return. A queued retirement skips the close while another open owns the same session,
  including a replay or a successful lost-session reopen.
- **When the television stops reading**, the relay keeps the session. A paused player keeps its
  stream open and the session with it. Once no stream has been open for a minute, the relay
  pauses the session's encoding and keeps its cache; the next request resumes it. A reader that
  vanishes without closing its connection (the set's power pulled) is noticed once at least
  400 s (about 6.5 to 7 minutes) have passed since the connection's last acknowledgement while
  a zero-window probe or a retransmission is still unanswered; its stream then ends like a closed
  one. A session no stream has used for
  the relay's `idle_s` ends.
- **Seeks** are in place, like any direct play. The in-place seek watchdog gives a relayed play
  4000 ms before it retries (`RELAYED_SEEK_STUCK_MS`), since a cold relay seek takes about 2 s;
  every other play keeps 1200 ms.
- **The Load's raster ceiling** is the relay's output size as the open named it, not the source's
  (`sink_max_raster`); an answer with no size declares none.
- **Quality "Auto"** does not watch a relayed play (`auto_original_watched` is false): a starved
  relayed stream is held as an Original is under Quality "Original", never handed to HLS.
- **The stats overlay's Route row** reads `Relayed · <preset> · <height>p`, the preset as the relay
  answered it (`Relayed · B+B · 2160p` after a forced B+B, `Relayed · A · 2160p` after a forced A).
- **The subtitle Timing range** of an embedded track is priced at the relay's video rate
  (`RELAYED_VIDEO_KBPS`, 20 Mbit/s), not the source's: the demuxer's queues hold the relay's
  video, so a low-bitrate source would otherwise promise an advance that was never read
  (`route::subtitle_source`). A sidecar keeps its whole-file range.

Where the rest of the player reads "is this an Original" (`is_transcoding` is false for a relayed
play), it reads the relayed play as the direct play it is: track menus and in-place track switches,
the resume's first-open seek, the playback report and the timeline. The side subtitle reader never
runs (it serves a remux only). A Quality pick mid-play follows a direct play's rules
(`apply_quality_choice`), judged against the source the relay reads (the plan records its measure
as a direct play does): a fixed ceiling the source satisfies keeps the relayed bytes; any other
pick, Auto included (a relayed play has no Auto Original candidate), moves the play to a server
route and leaves the relay. A play that has gained a transcode session is not relayed any more
(`relayed_play` reads none), so the raster and the Route row follow the new route.

If the stream returns HTTP 410, the relay has lost the session. Once per play request the app
silently asks for a new session at the playhead, including after a decoder restore. A second
410 or another stream failure hands the play to the next player (`RecoveryEffect::NextPlayer`)
with one notice per request. The same time limits apply to the new session.

The bound on a relayed play (`route::relay_starved`, one watch per Engine, sampled by the pump
each frame): the first picture has 20 seconds from the first frame the started Engine is pumped,
even if bytes keep arriving. A viewer's pause suspends that wait. After a picture, the watch
fires on 8 seconds of Buffering without new bytes or growth in the playable queue, or on more
than 20 seconds of Buffering in any rolling minute. A hold whose queue grows on every frame is
filling and is left alone, however long. A seek in flight is not sampled; once it has settled,
Buffering with no frame yet is judged by the same rules as any other hold (bytes received and
playable queue), so a relay that trickles bytes without a picture is still handed on at the
20 seconds. A new Engine (a reload, the return from an app switch)
starts the watch over. A bound that passes while the native Load has not returned is delivered
as that Load's timeout, so the teardown parks the Load instead of joining it on the frame
thread. The reader itself allows 8 seconds of silence and one reopen with another
8 seconds including connection and response headers, so an accepted and silent reopen fails
within about 16 seconds. Only video queued since the reopen renews that allowance: header bytes
do not.
