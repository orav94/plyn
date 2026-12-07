# Playback navigation

**Previous/Next** are always part of the default control row for an episode with a neighbor
in its existing PlayQueue; there is no setting for them. Movies, extras and a queue without
either neighbor omit both, which leaves the three existing discs at exactly the same positions.

Settings → Video & playback has one per-profile option, **Instant D-pad seeking**, Off by
default. Off preserves reveal → target → OK for Left/Right. On makes a fresh Left/Right press
jump immediately by the configured Skip interval when the controls are hidden. With controls
visible, it still previews and waits for OK. Holding the D-pad in this optional
hidden-controls path does not start a scrub.

Dedicated **rewind/fast-forward** keys work independently of that option. A tap commits one
Skip interval jump on release, without opening the controls or requiring OK. Waiting for the
release lets a hold use the existing shared held-key mechanism without first seeking. A hold
raises the scrubber, moves its pending target continuously and waits for OK; Back cancels it.

Immediate jumps preserve pause. Fresh taps no more than 1.5 seconds apart accumulate from the
last clamped requested target, including when reversing direction. An earlier keyframe landing
therefore cannot erase the requested travel. After a longer gap, the next tap starts from the
current intended playhead. Another control, pointer interaction, a held scrub or a new item
ends the burst; a same-item seek reload preserves it. A dismissed immediate seek stays hidden
through the first new picture; ordinary rebuffering and failures retain their diagnostic read-out.

The default control row is **Previous, Next**, a wider gap, then **Subtitles, Audio, More**.
Previous always plays the preceding queue item, whatever the playhead: it is the previous episode
and nothing else, and it never seeks. The episode it leaves is stopped at the position it really
reached, so its resume point is kept. It is dimmed on the first episode of the queue. Starting the
current episode over is **From beginning** on the Info tab (and a `…` menu row in a HUD package
that folds it), not a second meaning of Previous.
Unavailable buttons are dimmed, have no pointer stop and are
skipped by keyboard focus. Entering the row focuses Next when enabled, otherwise its first
enabled button. Marker offers and Up Next retain their precedence over this row: while one
occupies it the discs, Previous and Next among them, are not drawn or focusable.

A fresh play of an episode (a Continue Watching tile, the detail page's Play or Resume) creates its
PlayQueue from the **show** with the episode as the queue's `key`, so the queue holds the episodes
before the playing one as well as after it. (Previous, Next, Up Next and autoplay hand off inside
the queue that exists and never create one.) An episode-only queue holds just the episode and its
successors, and Previous then had nowhere to go.
The show-based answer is believed only when its selected row is the episode asked for; otherwise
the play falls back to the episode-only request.

## Shuffle

**Shuffle** plays every episode of a show, or of one season, in an order the server picks. It is a
row of the hold menu of a show card (not a Continue Watching deck card) and of a season tab on the
show's page, and a round disc of its own on the show page's hero row, right after the round
actions (beside Audio & Subtitles). The disc takes none of the row's round slots and is never a
row of the `…`, so the rest of the row stands where it stands without it (`hero::hero_ctls`); with
no playback driver it is drawn disabled and owns no focus stop, like Play. Movies, episodes,
season cards and collections have no Shuffle.

The press creates ONE PlayQueue of the container, the only request in the app that sends
`shuffle=1` (`Client::create_shuffled_play_queue`):

```
POST /playQueues?type=video&uri=server://{machine}/com.plexapp.plugins.library/library/metadata/{showOrSeasonRk}
                 &shuffle=1&repeat=0      (no `key`, no `continuous`)
```

The server picks the first episode as well as the order: the queue's selected row plays from its
beginning, whatever its resume point. The POST runs off the frame on a worker of its own
(`app/shuffle.rs`) under the same menu-play wait a show card's Play uses (`MenuPlayAwait`), so it is
bounded and superseded the same way; an answer with no playable selected episode (no server, a
refused POST, a server that answers the show's own row) lands on the show's page instead. Nothing
falls back to an unshuffled queue. Every other play still sends `shuffle=0`.

While that queue plays, its own order is the authority. Next, Previous, Up Next and autoplay step to
the queue's neighbouring rows, as they do in any queue; the queue's first row has no Previous and its
last row ends playback as a show's last episode does. Auto-advance settings apply unchanged. The play
keeps the queue's id (`PlaybackRequest::adopted_play_queue`, shared with a Companion controller's
adopted queue), Next and Previous carry it on, and every re-resolve of a play in it (a retry, a quality
change, a foreground restore) re-reads that queue around the playing row (`route::kept_queue`)
instead of building a new show-keyed queue, which would come back in broadcast order. The player
shows no shuffle indicator: the context line's season and episode numbers already show the order.

A shuffled play changes nothing about Play or Resume on the show afterwards: the server's on-deck
episode decides them, and each episode reports its progress and watched state through the ordinary
timeline. `tests/mock_pms.py` answers a `shuffle=1` show or season queue with every episode under it
in a fixed permutation (queue id 2), so a test can assert the order.

## Queue continuity and maintenance

The feature reuses the existing player screen, focus engine, transport widget, seek request and
stop/resolve/start transaction. It does not copy a player renderer or change native decoding.
Its main files are:

| File under `rust-modules/` | Responsibility |
| --- | --- |
| `screens/src/player/seek_jump.rs` | FF/REW tap policy and optional D-pad jumps |
| `appkit/src/player_hud/seek_jump.rs` | Short-burst requested-target accumulation |
| `appkit/src/player_hud/state.rs` | One default disc row and its availability |
| `appkit/src/player_hud/classic.rs` | The baseline row's shared HStack geometry (width and band); `render.rs` draws the row and its icons from the compiled `builtin:classic` |
| `media/src/route/queue_navigation.rs` | Queue neighbors and continuation |
| `plex/src/plex/timeline.rs` | `create_play_queue`: an episode's queue is built from its show, so the episodes before it are in it; `create_shuffled_play_queue`: Shuffle's queue |
| `src/app/shuffle.rs` | Shuffle's queue request, off the frame, under the menu-play wait |
| `plex/src/plex/session/playback_options.rs` | Independent preference types and defaults |
| `plex/src/plex/queue_window.rs` | Read the existing PlayQueue around a target item |
| `src/app/playback/queue_transport.rs` | Queue handoff shared with Up Next |

Queue handoffs preserve the PlayQueue ID, selected item ID and known rows through the shared
resolve environment. A play in a queue it must keep (a shuffled one, or a Companion controller's)
carries the queue's ID across handoffs and re-resolves (see Shuffle above). Creating a replacement queue from its remaining tail would lose Previous.
Each handoff reads the existing window around the target item ID using
`GET /playQueues/{playQueueId}` with `center`, `window`, `includeBefore`, `includeAfter` and
`own=0`, as specified in `docs/plex-openapi.json`. Expired, unavailable or mismatched windows
retain the known snapshot. The queue-window behavior is shared with automatic advance.

The D-pad option serves remotes without dedicated FF/REW keys. It can also make frequent jumps
through filler sections in anime more convenient while preserving the ordinary D-pad default.

## Synthetic regression

Use a fresh evidence directory for each run. No household account is needed:

```sh
make sim-macos
python3 tests/fixtures/make_fixtures.py --only mockverify --out /tmp/navigation-media
python3 tests/playback_navigation_sim.py --sim rust-modules/target-sim/debug/plxnative-sim \
  --media /tmp/navigation-media --out /tmp/navigation-evidence
```

This exercises queue continuity, Previous disabled (and never a restart) on the first episode, an immediate hidden-HUD FF tap,
and visible-HUD D-pad confirmation. Add `--instant-dpad` to exercise the optional D-pad path.
For a repeated-keyframe regression, make a copy with 12-second keyframes (24 fps):

```sh
mkdir -p /tmp/navigation-long-gop
ffmpeg -y -i /tmp/navigation-media/mockverify-v1.mkv -t 60 -map 0 \
  -c:v libx264 -preset ultrafast -b:v 8M -minrate 8M -maxrate 8M -bufsize 16M \
  -x264-params nal-hrd=cbr -g 288 -keyint_min 288 -sc_threshold 0 \
  -c:a copy -c:s copy /tmp/navigation-long-gop/mockverify-v1.mkv
cp /tmp/navigation-media/mockverify-v2.mkv /tmp/navigation-media/mockverify-v2.eng.srt /tmp/navigation-long-gop/
python3 tests/playback_navigation_sim.py --sim rust-modules/target-sim/debug/plxnative-sim \
  --media /tmp/navigation-long-gop --out /tmp/navigation-burst --rapid-seeks
```

The burst regression uses FF taps with the D-pad option Off. Three requested targets advance by
exactly ten seconds while two adjacent taps land on the same keyframe and the sequence reaches
a later keyframe. Host tests also cover REW reversal, intervals, bounds, clock wrap, expiry,
reset, tap versus hold, disabled focus, row spacing and title fitting. Simulator checks do not
establish LG decoding, text rasterization or hardware video-plane behavior; use `tv-session`
for those before shipping.
