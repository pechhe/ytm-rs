# Disposable iPhone handoff peer

On the Mac, open **Settings → Devices → Pair iPhone**. Find the Mac's LAN port
using `dns-sd -B _peach-handoff._tcp local` and then
`dns-sd -L '<instance>' _peach-handoff._tcp local`.

```sh
cargo run --locked --example handoff-peer -- ws://mac-name.local:PORT
```

Enter the code at the prompt (not on the command line, and don't save it in
logs). The peer pairs over `/pair`, then connects over `/link`. It prints peer
state and effects, not pairing data or relay credentials. It does not actually
play media or call YouTube Music. Its state is disposable: after quitting, the
Mac must forget this peer and pair again. Switch modes without quitting to test
reconnection with the same keys and sequences.

- `play`, `pause`, `next`, `prev`, `seek MS`: control the Mac.
- `pull`: request playback from the Mac. `push`: send the current simulated
  playback to the Mac. `track VIDEO_ID TITLE` sets simulated playback; use a
  playable video ID to test actual Mac playback on a push.
- `hold`: toggle holding the next start acknowledgment. `ack` sends the held
  acknowledgment, `fail` rejects the held transfer.
- `lan`, `relay`, `both`: select the transports. `relay` closes the LAN link;
  it uses only the configuration received in encrypted pairing.
- `quit`: announce departure and close the peer.

For an iPhone Simulator check without the Mac app, run
`cargo run --locked --example handoff-peer -- --role mac`. It advertises
**Peach Music Test Mac**, prints its one-time code to the terminal, and simulates
playing a fixture track. Use Ctrl+C to quit; restart and re-pair for a new
session. Don't save the terminal output containing the PIN. If built with the
Mac app's relay environment, this fixture also joins the configured relay.
