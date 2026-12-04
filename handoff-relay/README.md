# Peach Music handoff relay

`peach-handoff` is a Cloudflare Worker for already paired devices. Connect via
binary WebSocket at `wss://<worker-host>/r/<64-hex-room-id>`. The apps pair on
LAN and derive the 256-bit room ID from the pairing key; this service never
sees a pairing code or key. Use the SQLite-backed Durable Object migration and
WebSocket hibernation, available on Cloudflare's free plan. No accounts, stats
endpoint, or Worker observability logs are enabled.

The Worker reads only the [PH v1 routing header](../crates/ytm-core/src/handoff/README.md#encrypted-frames)
and forwards bytes unmodified to the other sockets. It saves the highest-
sequence cacheable State envelope per sender, up to eight senders. A reconnect
is sent the retained State frames immediately, not an old command or transfer
ack. Cache rows expire after one hour (filtered on read and deleted by an
alarm); clients separately reject stale frames. Treat room URLs as sensitive:
read access to the room doesn't break encryption, but someone with the URL can
disrupt delivery. Don't include a full room URL in error reports.

Limits: four sockets per room (HTTP 429 above that), 64 KiB per frame (close
1009 above that), binary PH v1 frames only, and 20 frames of burst capacity
replenished at five per second per socket. Excess frames are dropped. Idle
clients can send text `ping` for an automatic `pong` without waking the object.

## Local smoke test

Requires Node 22+, Rust with `wasm32-unknown-unknown`, and `worker-build` 0.8.x on
`PATH`. To provision them on a build machine:

```sh
rustup target add wasm32-unknown-unknown
cargo install worker-build --version '~0.8' --locked
cd handoff-relay
npx wrangler dev
```

In another terminal from `handoff-relay`, run `node smoke/smoke.mjs`. Set
`HANDOFF_URL=ws://127.0.0.1:8794` if using a nondefault local port. The script uses
random fixture rooms and does not need any account login. `cargo test --locked`
from this directory also checks token bucket behavior with a fake clock.

## Deployment (after review)

From `handoff-relay`, with the tools above and an authorized Cloudflare account:

```sh
npx wrangler login  # only if not already authenticated
npx wrangler deploy
```

Use the resulting `peach-handoff.<account>.workers.dev` host in both clients.
No production deployment is part of the phase-1 implementation.
