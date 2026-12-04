# Peach Music handoff protocol v1

The core does no networking, playback, storage, or clock reads. It supports one
Mac/iPhone pair. Use stable random device IDs (e.g. UUID strings, 1–64 ASCII
letters/digits/`_`/`-`) and names of 1–128 UTF-8 bytes. Both apps still need their
own account credentials; handoff never sends credentials or audio.

## Pair once on the LAN

Use a reliable ordered LAN connection. Do not send any pairing messages or PINs
through the relay. `CodeHolder::new(mac, now_ms)` issues a random six-digit PIN
(show `code()` as a string, preserving leading zeros). Keep **one** holder across
all LAN connections for that PIN. `CodeJoiner::join(iphone, pin, now_ms)` produces
an opaque joiner and a `Join` to send. Drive the two handles with `receive`:

1. iPhone → Mac: `Join` carries iPhone metadata and SPAKE2 side B.
2. Mac → iPhone: `Offer` carries Mac metadata, SPAKE2 side A, and a random attempt ID.
3. iPhone → Mac: `Proof` authenticates the derived key. The Mac sends no keyed
   proof until it verifies this, so abandoned offers don't expose PIN guesses.
4. Mac → iPhone: `Accepted` carries the Mac's keyed proof, or `Rejected` signals a
   failed attempt. Forward `PairingUpdate.outbound` even when `error` is set.
   Both apps get a `Pairing` after verifying their peer's proof. If the final
   message is lost, discard the incomplete link and pair again with a fresh PIN.

Plain pairing JSON is `{ "version": 1, "type": "join" | "offer" | "proof" |
"accepted" | "rejected", ... }`; byte fields are integer arrays. Use a small
transport limit (e.g. 4 KiB) before parsing. Roles use SPAKE2/Ed25519 with fixed
role identities. HKDF-SHA256 uses salt `peach-handoff SPAKE2 v1` and info
`peach-handoff pairing v1\0`, length-delimited Mac ID/name then iPhone ID/name
(one byte per length), then the 16-byte attempt ID. Its 64 output bytes are a
pairing key followed by an HMAC-SHA256 key. Proof labels are `iphone proof v1`
and `mac accepted v1`. Roles and metadata are bound to the exchange.

A local-network session is required. Passive transcripts do not verify PIN guesses;
an active LAN attacker can make one online guess per PAKE attempt. A holder
invalidates the PIN after five incorrect proofs, five minutes, or success. Only
show or accept pairing when the user initiates it. Do not regenerate a PIN just
because a connection failed. A relay room derived from a PIN would be an offline
PIN verifier, even with a slow KDF; there is deliberately no such room.

Persist `Pairing { key, peer_device_id, peer_name, peer_kind }` in iOS Keychain
and Mac secure storage (or a 0600 app-private file). Do not log the key, PIN,
room URL, or pairing JSON. The room is lower-case hex of 32 bytes from
HKDF-SHA256 Expand with the pairing key as PRK and info `peach-handoff room`.

## Encrypted frames

Use **one** `FrameCodec` and one `Session` per pairing across both LAN and relay.
Seal each outbound `Message` once and fan out the same bytes over the available
links. `FrameCodec::open` rejects tampering, stale frames, and any sequence at or
below the authenticated per-peer high-water mark. Strict ordering drops late
frames, even if they had not arrived on the faster link; don't assume an
individual command was delivered. Pass only accepted messages to the session.

Wire layout, up to 64 KiB total:

```
"PH" | version: u8 | flags: u8 | sender_len: u8 | sender ID (ASCII)
     | sequence: u64 BE | random nonce (12 bytes) | ciphertext + tag (16 bytes)
```

Flag `1` marks a cacheable `State`, `0` is transient. The entire header is
ChaCha20-Poly1305 associated data; the ciphertext is UTF-8 JSON `{sent_at_ms,
message}`. The AEAD key is HKDF-SHA256 Expand with info `peach-handoff frame v1`.
The relay can see connection metadata, room ID, opaque device IDs, sequence
numbers, and traffic timing/size. It cannot read or forge playback messages.
The room is a bearer capability for routing only; possession does not grant
control, but can let someone occupy a room slot or disrupt forwarding.

Supply Unix epoch milliseconds from synced clocks. Frames 20 seconds old or
more, or more than 5 seconds ahead of the recipient clock, are rejected; an old
relay cache entry must not resurrect presence. `SequenceCheckpoint` starts at
zero only when freshly paired. Save the updated `sent`/`received` checkpoint
atomically with the pairing **before** sending bytes or acting on decrypted
messages. Serialize access to codec/session. If sequence storage is reset, pair
again rather than reusing the same key with reset sequence numbers.

## Session and playback

Messages, commands, events, and effects use `{ "type": "snake_case_variant",
"data": ... }` (unit variants have only `type`). The Rust structs are the JSON
schema. `Device.kind` is `mac` or `iphone`.

- `Hello(Device)` and `Bye` mark presence. Call `Announce` on link establishment.
  Call `Tick` periodically (e.g. once a second) while linked; it sends `State`
  every 5 s while playing, otherwise a `State` or `Hello` every 10 s, and expires
  a silent peer after 20 s. `PeerGone` clears the last known state.
- `State`: device, playing/idle, position/duration/sender time, track (video ID,
  title, artists, album, artwork URL, duration), upcoming tracks, source queue
  index, context name, repeat (`off`, `one`, `all`), shuffle, DJ flag, optional
  radio station (`station_id`, `station_name`, `live`). `upcoming` excludes the
  current track and is in effective play order; `current_index` is the current
  track's index in the source's queue, not an offset into `upcoming`. For idle, `track` and
  `radio` are absent and `playing` is false. Provide `LocalState` on changes
  including seeks/pauses. `peer_position_now` extrapolates a playing track and
  clamps known-duration media; it does not advance live radio or paused media.
  Cap `upcoming` at 200 and trim/degrade metadata as needed to fit 64 KiB even
  with the `Handoff` wrapper. `FrameTooLarge` means no sequence was used.
- `Command`: `TogglePlay`, `Pause`, `Resume`, `Next`, `Prev`, `SeekTo(ms)`,
  `TransferTo { target_device_id }`, `PullRequest`. Use `SendCommand` for remote
  controls. Normal controls produce `ApplyCommand` on the receiver.
- To push, supply local `Event::Push`. To pull, send `PullRequest` (or
  `TransferTo { target_device_id: your_local_id }`); the receiving peer supplies
  its own snapshot.
- The source sends `Handoff { snapshot, transfer_id, deadline_ms }` and keeps
  playing. The target handles `StartFromSnapshot` at the latest position
  (`snapshot.position_at(now_ms)`), respecting its paused or live-radio state.
  Report `Started { transfer_id }` only when actually started (or ready if the
  snapshot was paused), and before the deadline. `StartFailed` sends
  `HandoffFailed`. A matching `HandoffStarted` within 10 seconds is the **only**
  thing that yields `PauseLocal`. A mismatch, failure, or timeout never pauses
  the source. A target-side `TransferFailed` with the pending start's ID means
  cancel that start. Do not send a late ack. If the target started and its ack
  was lost, both may be playing; this two-message handshake deliberately favors
  preserving source playback on an uncertain outcome.

## iPhone FFI

Use the `ytm_core_handoff_*` declarations in `include/ytm_core.h`; free returned
strings with `ytm_core_free_string`. Invalid input, version, stale frames, and
replays return `NULL`; the pairing drive reports a rejected PIN in its update.
Destroy handles once, after all calls finish. The Mac starts the PIN holder via
Rust directly. Data passed to/from C:

| Function suffix | JSON input | Output |
| --- | --- | --- |
| `join_json` | `{local: Device, code: string}` | joiner handle; out pointer gets first `PairingMessage` |
| `pairing_receive_json` | `PairingMessage` | `{outbound, pairing, error}` (nullable slots) |
| `codec_new_json` | `{local: Device, pairing: Pairing, checkpoint: {sent, received}}` | codec handle |
| `seal_json` / `open_json` | `Message` / base64 JSON string | base64 JSON string / `Message` |
| `checkpoint_json` | none | `{sent, received}` |
| `session_new_json` | `{local: Device, pairing: Pairing}` | session handle |
| `session_apply_json` | `Event` | `{outbound: Message[], effects: Effect[]}` |
| `peer_json` | none | `{present, state, position_ms, last_transport}` |
| `room_id_json` | `Pairing` | hex JSON string |

Decode base64 for binary WebSocket/LAN sends; encode received bytes to base64
only for the C ABI. For example, a remote seek input to `session_apply_json` is
`{"type":"send_command","data":{"type":"seek_to","data":12000}}`.
