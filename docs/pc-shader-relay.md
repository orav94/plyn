# The PC shader relay

The relay is a service on a PC on the same network. It fetches a title from the Plex server,
upscales its video with Anime4K shaders on the PC's GPU, and serves the result to the television as
one Matroska file over plain HTTP. To the television a relayed play is a direct play of a file at
another address: it runs on the Feed pipeline, its bytes come from the relay, and its video is HEVC.

The stored settings are in `docs/playback-settings.md`, "Relay".

## The viewer's side

Everything is under Settings > Video & playback > **Relay player**, and nothing changes until the
viewer turns it on: **Off** is the default, and while it is Off the app contacts no relay and plays
every title as before. The stored keys and their scopes are in
[`playback-settings.md`](playback-settings.md#relay-pc-shader-relay), which also describes each row.

- **Relay player** (per profile): Off or On.
- **Address** (this television, every profile): the relay's address, for example
  `192.168.1.20:8787`. Only a private IPv4 address on the local network is accepted, over plain
  `http://`; the port is 8787 when none is typed. A refused address is never stored.
- **Libraries** (per profile): which movie and show libraries play through the relay. None is the
  default, so turning the relay on without choosing a library relays nothing.
- **Cache** (per profile): **Window** keeps a span of the title ahead of the playhead on the relay;
  **Whole file** prepares the whole title. **Window length** (2 to 20 minutes, 10 by default) sizes
  the window and is dim under Whole file.
- **If the relay is unavailable** (per profile): **Next player** tries the next player in the order
  (the Playback engine row's choice); **Standard** goes straight to the standard player.

### What is relayed, and what is sent

Only titles from the selected libraries go to the relay, and only while Relay player is On and an
address is set. For such a title the app sends the relay the server's identifier, the file's path on
that server and the player's client and session identifiers; it sends no account credential
([`PRIVACY.md`](../PRIVACY.md), "Relay player"). Everything else plays exactly as it does with the
relay off.
