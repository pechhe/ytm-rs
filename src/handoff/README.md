# Mac playback handoff

**Settings → Devices → Pair iPhone** opens a five-minute pairing window. The
same action is available in Settings search. The Mac advertises
`_peach-handoff._tcp` over Bonjour (`v=1`, stable device `id`) on IPv4 and IPv6.
The WebSocket has `/pair` for text PAKE messages (4 KiB cap) and `/link` for
sealed binary frames (64 KiB cap). The paired iPhone connects to the Mac; the
Mac does not initiate a LAN connection to the iPhone. See the [protocol
contract](../../crates/ytm-core/src/handoff/README.md) for framing and transfer
semantics. The [development peer](../../examples/handoff-peer.md) supports both
roles.

Build with `PEACH_HANDOFF_RELAY_URL` and `PEACH_HANDOFF_RELAY_TOKEN` in the
build environment (normally from `bws run`). On Henry's Mac,
`macos/install-local.sh` does the whole install: it takes each from the
environment or else BWS without printing them, warns loudly when either is
missing, signs with a stable Apple Development identity so the Keychain's
"Always Allow" survives updates, and swaps the new app into
`/Applications/Peach Music.app`, deleting the old one only once the new one is in
place. If the swap fails, it puts the old app back or, when it can't, keeps it and
prints where it is and how to restore it. Only one install runs at a time.
To override them at runtime, use a macOS generic-password item with service **Peach Music Handoff**, account
**relay-override**, and the `RelayConfig` JSON (`url`, `access_token`) as the
password. Manage that item in Keychain Access rather than passing secrets on a
command line. Restart after changing the item and pair again to provision the
new configuration. Without either configuration, only LAN is used. The
internet switch controls this Mac's relay connection; the iPhone still owns
its own transport preference.

The profile's `handoff/pair.json` contains the peer metadata and the complete
codec checkpoint, never the key or relay credentials. It is replaced atomically
by the single profile owner. A per-pair Keychain item contains the key, relay
configuration and a checkpoint witness. A dedicated worker commits Keychain
first, then the profile record. The UI continues running but holds the
corresponding frame or playback effect until the worker acknowledges success. A crash
between the two durable writes or a profile-only restore requires pairing again;
neither can roll back accepted counters. The first record is provisional until
`Accepted` is flushed to the pairing socket and the worker confirms it on disk.
Startup never loads a provisional record. “Forget” first writes a restart fence
without blocking the UI, then removes both records.

For a development-only relay check, first pair normally, then restart the Mac
app with `YTM_HANDOFF_NO_LAN=1` and switch the existing peer to `relay`. The
peer retains the pairing as long as its process is running.
