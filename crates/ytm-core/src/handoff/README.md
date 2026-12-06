# Peach Music handoff protocol v1

The core does no networking, playback, storage, or clock reads. It supports one
Mac/iPhone pair. Use stable random device IDs (e.g. UUID strings, 1–64 ASCII
letters/digits/`_`/`-`) and names of 1–128 UTF-8 bytes. Both apps still need their
own account credentials; handoff never sends music account credentials or audio.
Update both development clients together and re-pair: earlier development
pairing, frame payload, and checkpoint shapes are not supported.

## Pair once on the LAN

Use a reliable ordered LAN connection. Do not send any pairing messages or PINs
through the relay. `CodeHolder::new(mac, relay, now_ms)` issues a random six-digit PIN
(show `code()` as a string, preserving leading zeros). Keep **one** holder across
all LAN connections for that PIN. `CodeJoiner::join(iphone, pin, now_ms)` produces
an opaque joiner and a `Join` to send. Drive the two handles with `receive`:

1. iPhone → Mac: `Join` carries iPhone metadata and SPAKE2 side B.
2. Mac → iPhone: `Offer` carries Mac metadata, SPAKE2 side A, and a random attempt ID.
3. iPhone → Mac: `Proof` authenticates the derived key. The Mac sends no keyed
   proof until it verifies this, so abandoned offers don't expose PIN guesses.
4. Mac → iPhone: `Accepted` carries the Mac's keyed proof and encrypted relay
   config; `Rejected` signals a failed attempt. Forward `PairingUpdate.outbound`
   even when `error` is set. Both apps get a `Pairing` after verifying their
   peer's proof; the iPhone must also authenticate the config. A successful
   update includes `initial_checkpoint` alongside `pairing`. Persist the
   checkpoint as an opaque blob atomically with the pairing; don't construct it
   by hand. If the final message is lost, discard the incomplete link and pair
   again with a fresh PIN.

Plain pairing JSON is `{ "version": 1, "type": "join" | "offer" | "proof" |
"accepted" | "rejected", ... }`; byte fields are integer arrays. Use a small
transport limit (e.g. 4 KiB) before parsing. Roles use SPAKE2/Ed25519 with fixed
role identities. HKDF-SHA256 uses salt `peach-handoff SPAKE2 v1` and info
`peach-handoff pairing v1\0`, length-delimited Mac ID/name then iPhone ID/name
(one byte per length), then the 16-byte attempt ID. Its 64 output bytes are a
pairing key followed by an HMAC-SHA256 key. Proof labels are `iphone proof v1`
and `mac accepted v1`. Roles and metadata are bound to the exchange. With
`peach-handoff pairing config v1` as info and the pairing key as PRK,
HKDF-SHA256 Expand derives a separate ChaCha20-Poly1305 key. The Mac seals the
relay config as JSON (or `null`) with a random 12-byte `nonce` and the attempt ID
as associated data, then includes `nonce` and `sealed_config` in `Accepted`.

A local-network session is required. Passive transcripts do not verify PIN guesses;
an active LAN attacker can make one online guess per PAKE attempt. A holder
invalidates the PIN after five incorrect proofs, five minutes, or success. Only
show or accept pairing when the user initiates it. Do not regenerate a PIN just
because a connection failed. A relay room derived from a PIN would be an offline
PIN verifier, even with a slow KDF; there is deliberately no such room.

Configure the Mac once with an optional `RelayConfig { url, access_token }`.
Use a `wss://` Worker origin (no path beyond `/`, query, fragment, or user info)
and the Worker secret: 64 hexadecimal characters. Pass `None` for LAN-only
pairing. Persist `Pairing { key, peer_device_id, peer_name, peer_kind, relay }`
in iOS Keychain and Mac secure storage (or a 0600 app-private file). On both apps,
append `/r/<room_id>` to the origin and send `Authorization: Bearer <access_token>`
in the WebSocket upgrade. Relay clients must refuse redirects: never forward
the bearer token to a redirect or put it in the URL. Never log the token, key,
PIN, room URL, or pairing JSON. If the relay token
or origin changes, configure the Mac and re-pair. The room is lower-case hex of
32 bytes from HKDF-SHA256 Expand with the pairing key as PRK and info
`peach-handoff room`.

## Encrypted frames

Use **one** `FrameCodec` and one `Session` per pairing across both LAN and relay.
Seal each outbound `Message` once and fan out the same bytes over the available
links. `FrameCodec::open` rejects tampering and stale frames. State freshness
uses the routing-header sequence. Other messages deduplicate within the last
128 numbers of an independent transient counter, so State heartbeats cannot
displace commands or acknowledgments. Duplicates and frames outside their
replay window return `Replay`. Within the window, one-shot commands and
acknowledgments may arrive out of order. Set commands use last-writer-wins by
sender sequence: `SeekTo` is the seek class, and `Pause` and `Resume` share
the play-state class. `Next`, `Prev`, and transfer requests are not set commands.
There are no volume or track-selection commands yet.
An older command in the same intent class returns `Superseded`; so does an
unseen `Bye` that isn't newer than every accepted frame from that sender.
An accepted `Bye` fences out all older frames (including `State`), even after a
restart. A newer `State` can mark the peer present again.
Don't assume delivery. Pass only accepted messages to the session.

Wire layout, up to 64 KiB total:

```
"PH" | version: u8 | flags: u8 | sender_len: u8 | sender ID (ASCII)
     | sequence: u64 BE | random nonce (12 bytes) | ciphertext + tag (16 bytes)
```

Flag `1` marks a cacheable `State`, `0` is transient. The entire header is
ChaCha20-Poly1305 associated data; the ciphertext is UTF-8 JSON `{sent_at_ms,
transient_sequence, message}`. The header sequence advances on every sealed
frame. The encrypted `transient_sequence` is zero for State and advances by one
for each successfully sealed non-State frame. The AEAD key is HKDF-SHA256 Expand
with info `peach-handoff frame v1`.
The relay can see connection metadata, room ID, opaque device IDs, sequence
numbers, and traffic timing/size. It cannot read or forge playback messages.
The relay access token admits connections; room IDs route them. Possessing
both can let someone occupy a room slot or disrupt forwarding, but cannot
grant playback control.

Supply Unix epoch milliseconds from synced clocks. Frames 20 seconds old or
more, or more than 5 seconds ahead of the recipient clock, are rejected; an old
relay cache entry must not resurrect presence. Initialize a fresh codec with the
`initial_checkpoint` returned from successful pairing. `codec_new_json` rejects
null or omitted checkpoints: treating either as zero after checkpoint loss or
rollback would allow replay. Save the entire updated checkpoint atomically with
the pairing **before** sending bytes or acting on decrypted messages.
Persist `sent`, `sent_transient`, `received_state`, `received_transient`,
`received_window`, `received_latest`, `received_seek`, `received_play_state`,
and `received_bye` together. `received_window` is a 16-byte little-endian bitmap:
bit N records `received_transient - N`. `received_bye` is the last accepted
Bye's routing-header sequence (zero before any Bye). Serialize codec access,
checkpoint writes, and session dispatch. Old checkpoint shapes fail closed:
re-pair instead of zero-filling missing fields. Also re-pair if storage is lost
or after a known checkpoint rollback. Phase 2 must test atomic checkpoint
persistence, including that a failed write prevents sending or dispatching.

## LAN transport

Both apps use this on the same network; the relay carries the same frames
elsewhere.

- **Discovery.** The Mac advertises Bonjour `_peach-handoff._tcp`. The instance
  name is its display name, with TXT `v=1` and `id=<Mac device id>`. The iPhone
  matches its paired Mac by TXT `id`.
- **One plain `ws://` server on that port, with two paths.** SPAKE2 protects
  `/pair`, and `/link` carries only sealed frames, so no TLS is needed.
  - `/pair` carries text messages of `PairingMessage` JSON only, 4 KiB max. The
    Mac accepts it only while its code is on screen, and keeps one PIN holder
    across connections. The iPhone sends `Join`, then `Proof`; the Mac replies
    with `Offer`, then `Accepted` or `Rejected`. After `Rejected` the Mac closes
    `/pair` and counts the attempt against the holder's limit. The iPhone shows
    "Code didn't match" and lets the user retype; it never retries by itself.
  - `/link` carries binary messages of PH v1 frames only, the same bytes as the
    relay, 64 KiB max. Text `ping` gets text `pong` as a keepalive. A frame
    that doesn't open (including one for another room) is dropped; the socket
    stays open.
- **Radio.** `station_id` is the station's stream URL and `station_name` its
  name; `logo`, when the sender has one, is the address of the station's logo (an
  optional field: a peer that doesn't know it ignores it, and one sent without it
  reads as none). Only a web address of at most 2048 bytes goes: the core leaves any
  other out of the frame rather than lose the State as too large. The target tunes its
  own station with that URL (as it keeps it), or an ad-hoc one built from the URL, name
  and logo, and draws the logo it has for the station, else the one sent.
  `live` is whether the sender plays at the station's live edge (playing, and near it,
  with hysteresis: `radio::still_live`); paused is never live. While it isn't,
  `behind_ms`, when the sender knows it, is how far behind live it plays as of
  `sent_at_ms` (an optional field, read and sent like `logo`: a peer that doesn't know it
  ignores it, and one sent without it reads as none). Read it through
  `Radio::behind_live` or `State::behind_at(now_ms)`, which keeps it while playing and
  grows it while paused, as live moves on. The core sends it only while not live and
  re-stamps it with each State it sends, so a frame never says live and behind at once.
  Without it, a station that isn't live shows as plain radio. The target still tunes in
  at live: what the source held behind it isn't there.
- **Device IDs** are random UUID strings, created once and kept per install.

## Session and playback

Messages, commands, events, and effects use `{ "type": "snake_case_variant",
"data": ... }` (unit variants have only `type`). The Rust structs are the JSON
schema. `Device.kind` is `mac` or `iphone`.

- `Hello(Device)` and `Bye` mark presence. Call `Announce` on link establishment.
  Call `Tick` periodically (e.g. once a second) while linked; it sends `State`
  every 5 s while playing, otherwise a `State` or `Hello` every 10 s, and expires
  a silent peer after 20 s. `PeerGone` clears the last known state.
- `State`: device, playing/idle, position/duration/sender time, track (video ID,
  title, artists, album, artwork URL, duration, optional `artist_id`: the first credited
  artist's page, never a later one's; an older peer ignores it, one sent without it or
  with something that isn't an ID, a number included, reads as none and the rest of the
  State still reads; optional `first_artist`: the first credited artist's name where the
  sender knows it, read the same way (a non-string or empty one reads as none), for the
  receiver to look them up by without `artist_id`; `artists` is the credit as shown,
  which can name several in one, "Diplo & DJ Fresh", and is never split to carry it),
  upcoming tracks, source queue
  index, context name, repeat (`off`, `one`, `all`), shuffle, DJ flag, optional
  radio station (`station_id`, `station_name`, `live`, optional `logo`, optional `behind_ms`). `upcoming` excludes the
  current track and is in effective play order; `current_index` is the current
  track's index in the source's queue, not an offset into `upcoming`. For idle, `track` and
  `radio` are absent and `playing` is false. Provide `LocalState { state,
  playback_generation }` on changes including seeks/pauses. Advance the local
  generation for each new playback instance, even when repeating or reloading
  the same track/station. Don't advance it for position/metadata refreshes or
  seek/pause/resume of the same instance. Publish the change before processing
  more inbound frames. `peer_position_now` extrapolates a playing track and
  clamps known-duration media; it does not advance radio (which has no position) or paused media.
  Cap `upcoming` at 200 and trim/degrade metadata as needed to fit 64 KiB even
  with the `Handoff` wrapper, measuring the core's JSON (`state_size_json` on
  iPhone). `FrameTooLarge` means no sequence was used.
- `Command`: `Pause`, `Resume`, `Next`, `Prev`, `SeekTo(ms)`,
  `TransferTo { target_device_id }`, `PullRequest`. There is no toggle on the
  wire: for a local toggle control targeting the peer, use the last known
  remote `State` to send `Pause` if playing or `Resume` otherwise. Use
  `SendCommand` for remote controls. Normal controls produce `ApplyCommand` on
  the receiver.
- To push, supply local `Event::Push`. To pull, use `SendCommand(PullRequest)` (or
  `TransferTo { target_device_id: your_local_id }` via `SendCommand`). The session
  sends a correlated `Message::PullRequest { transfer_id, deadline_ms }` rather
  than a generic command. The source supplies its own snapshot or sends a
  matching `HandoffFailed` (e.g. `no_media` or `busy`), reported by the requester
  as `TransferFailed`. No response by the deadline reports `timeout`.
- The source sends `Handoff { snapshot, transfer_id, deadline_ms, requested }`
  (`requested` is true for a reply to a pull, using that pull's ID) and keeps
  playing. The target handles `StartFromSnapshot` at the latest position
  (`snapshot.position_at(now_ms)`), respecting its paused or live-radio state.
  Report `Started { transfer_id }` only when actually started (or ready if the
  snapshot was paused), and before the deadline. `StartFailed` sends
  `HandoffFailed`. A matching `HandoffStarted` within 10 seconds is the **only**
  thing that yields `PauseLocal { playback_generation }`. A changed track,
  station, or generation cancels the outstanding source transfer. A mismatch,
  failure, or timeout never pauses the source. Apply the pause on the playback
  owner only if that generation is still current at execution time. Phase 2
  must test this on the playback owner by changing generations after the effect
  is produced but before it is executed. A target-side `TransferFailed` with the pending start's ID means
  cancel that start. Do not send a late ack. If the target started and its ack
  was lost, both may be playing; this two-message handshake deliberately favors
  preserving source playback on an uncertain outcome.

## iPhone FFI

Use the `ytm_core_handoff_*` declarations in `include/ytm_core.h`; free returned
strings with `ytm_core_free_string`. Invalid input, version, stale frames, and
replays or superseded frames return `NULL`. A `NULL` from `open_json` means
drop this frame; never tear down the connection because of it. The pairing
drive reports a rejected PIN in its update. The pairing result contains
plaintext secrets in `pairing`: forward only `outbound`, store `pairing`
securely, and never log the full result. Destroy handles once, after all calls
finish. The Mac starts the PIN holder via Rust directly. Data passed to/from C:

| Function suffix | JSON input | Output |
| --- | --- | --- |
| `join_json` | `{local: Device, code: string}` | joiner handle; out pointer gets first `PairingMessage` |
| `pairing_receive_json` | `PairingMessage` | `{outbound, pairing, initial_checkpoint, error}` (nullable slots; checkpoint only on success) |
| `codec_new_json` | `{local: Device, pairing: Pairing, checkpoint: SequenceCheckpoint}` | codec handle |
| `seal_json` / `open_json` | `Message` / base64 JSON string | base64 JSON string / `Message` |
| `checkpoint_json` | none | `SequenceCheckpoint` (all nine fields above) |
| `session_new_json` | `{local: Device, pairing: Pairing}` | session handle |
| `session_apply_json` | `Event` | `{outbound: Message[], effects: Effect[]}` |
| `peer_json` | none | `{present, state, position_ms, last_transport}` |
| `room_id_json` | `Pairing` | hex JSON string |
| `state_size_json` | `State` | byte length of the core's JSON for it (absent fields as `null`), or -1 |

Decode base64 for binary WebSocket/LAN sends; encode received bytes to base64
only for the C ABI. For example, a remote seek input to `session_apply_json` is
`{"type":"send_command","data":{"type":"seek_to","data":12000}}`.
