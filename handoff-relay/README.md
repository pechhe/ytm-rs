# Peach Music handoff relay

`peach-handoff` is a Cloudflare Worker for already paired devices. Connect via
binary WebSocket at `wss://<worker-host>/r/<64-hex-room-id>` with
`Authorization: Bearer <token>`. The apps pair on LAN and derive the 256-bit
room ID from the pairing key; this service never sees the pairing code or key.
Clients must refuse redirects and never forward the bearer token on a redirect.
The relay rejects missing or incorrect tokens before looking up a Durable Object.
A missing or invalid Worker secret fails closed. Use the SQLite-backed Durable Object migration and
WebSocket hibernation, available on Cloudflare's free plan. No accounts, stats
endpoint, or Worker observability logs are enabled.

The Worker reads only the [PH v1 routing header](../crates/ytm-core/src/handoff/README.md#encrypted-frames)
and forwards bytes unmodified to the other sockets. It saves the highest-
sequence cacheable State envelope per sender, up to eight senders. A reconnect
is sent the retained State frames immediately, not an old command or transfer
ack. Cache rows expire after one hour (filtered on read and deleted by an
alarm); clients separately reject stale frames. Treat room URLs as sensitive:
someone with both the URL and token can disrupt delivery but cannot decrypt
or forge messages. Don't include either in error reports.

Connect throttle: about 30 authorized upgrades per minute per IP per Cloudflare
location, using a Workers Rate Limiting binding before the Durable Object lookup.
This is a reconnect-storm brake, not a global hard quota. Unauthorized requests
still count toward the public Worker's request allowance, but cannot allocate rooms.

Room limits: four sockets per room (HTTP 429 above that), 64 KiB per frame (close
1009 above that), binary PH v1 frames only, and 20 frames of burst capacity
replenished at five per second per socket. Excess frames are dropped. Idle
clients can send text `ping` for an automatic `pong` without waking the object.

## Local smoke test

Requires Node 22.15+ (WebSocket request headers), Rust with `wasm32-unknown-unknown`, and `worker-build` 0.8.x on
`PATH`. To provision them on a build machine:

```sh
rustup target add wasm32-unknown-unknown
cargo install worker-build --version '~0.8' --locked
cd handoff-relay
# Generate a disposable local fixture (do not use the deployed credential).
umask 077
export RELAY_ACCESS_TOKEN="$(openssl rand -hex 32)"
printf 'RELAY_ACCESS_TOKEN=%s\n' "$RELAY_ACCESS_TOKEN" > .dev.vars
npx wrangler dev
```

In another terminal from `handoff-relay`, run
`node --env-file=.dev.vars smoke/smoke.mjs`. Set
`HANDOFF_URL=ws://127.0.0.1:8794` if using a nondefault local port. The script
uses random fixture rooms and does not need an account login. Remove the
disposable `.dev.vars` when finished. `cargo test --locked` from this directory
also checks authorization and token bucket behavior.

## Deployment (after review)

From `handoff-relay`, with the tools above and an authorized Cloudflare account:

```sh
npx wrangler login  # only if not already authenticated
# Set a secret version without placing a token in the command history.
npx wrangler secret put RELAY_ACCESS_TOKEN
npx wrangler deploy
```

Use a unique, random 32-byte token encoded as 64 hex characters (e.g.
`openssl rand -hex 32`). Store it securely and enter it at Wrangler's prompt.
Choose a `ratelimits.namespace_id` unique within the Cloudflare account if the
configured one is already in use. Configure the Mac with the same token and
the resulting `wss://peach-handoff.<account>.workers.dev` origin. LAN pairing
provisions the iPhone. To rotate the token, update the Worker and Mac, then
re-pair. No production deployment is part of the phase-1 implementation.
