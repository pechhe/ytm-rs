// Node 22+: node smoke/smoke.mjs (with wrangler dev running locally).
import assert from "node:assert/strict";
import { randomBytes } from "node:crypto";
import { request } from "node:http";

const origin = new URL(process.env.HANDOFF_URL ?? "ws://127.0.0.1:8787");
const room = () => `/r/${randomBytes(32).toString("hex")}`;
const token = process.env.RELAY_ACCESS_TOKEN;
assert.ok(/^[0-9a-fA-F]{64}$/.test(token ?? ""), "set the local relay fixture token");
const auth = { Authorization: `Bearer ${token}` };
const sockets = [];

function deadline(promise) {
  let timer;
  return Promise.race([
    promise,
    new Promise((_, reject) => {
      timer = setTimeout(() => reject(new Error("timed out waiting for WebSocket")), 3000);
    }),
  ]).finally(() => clearTimeout(timer));
}

async function connect(path) {
  const ws = new WebSocket(new URL(path, origin), { headers: auth });
  ws.binaryType = "arraybuffer";
  sockets.push(ws);
  const pending = [];
  const messages = [];
  ws.addEventListener("message", ({ data }) => {
    const bytes = typeof data === "string" ? data : Buffer.from(data);
    if (pending.length) pending.shift()(bytes);
    else messages.push(bytes);
  });
  const closed = new Promise((resolve) => ws.addEventListener("close", (event) => resolve(event.code), { once: true }));
  await deadline(new Promise((resolve, reject) => {
    ws.addEventListener("open", resolve, { once: true });
    ws.addEventListener("error", () => reject(new Error("WebSocket upgrade failed")), { once: true });
  }));
  return {
    ws,
    send: (bytes) => ws.send(bytes),
    receive: () => deadline(messages.length ? Promise.resolve(messages.shift()) : new Promise((resolve) => pending.push(resolve))),
    closed: () => deadline(closed),
  };
}

function upgradeStatus(path, headers = auth) {
  return deadline(new Promise((resolve, reject) => {
    const req = request(new URL(path, origin.href.replace(/^ws(s?):/, "http$1:")), {
      headers: { Connection: "Upgrade", Upgrade: "websocket", "Sec-WebSocket-Key": randomBytes(16).toString("base64"), "Sec-WebSocket-Version": "13", ...headers },
    }, (res) => { res.resume(); resolve(res.statusCode); });
    req.on("upgrade", (res, socket) => { socket.destroy(); resolve(res.statusCode); }).on("error", reject).end();
  }));
}

// Real PH v1 clear header, arbitrary opaque fixture bytes in the nonce/body/tag.
function frame(sender, seq, cache = false, size = 64) {
  const bytes = Buffer.alloc(size, 0xa5);
  bytes.set([0x50, 0x48, 1, Number(cache), sender.length]);
  bytes.write(sender, 5, "ascii");
  bytes.writeBigUInt64BE(BigInt(seq), 5 + sender.length);
  return bytes;
}

try {
  const path = room();
  assert.equal(await upgradeStatus("/r/not-hex"), 400);
  const httpOrigin = origin.href.replace(/^ws(s?):/, "http$1:");
  assert.equal((await fetch(new URL(path, httpOrigin))).status, 426);
  assert.equal((await fetch(new URL("/stats", httpOrigin))).status, 404);

  assert.equal(await upgradeStatus(path, {}), 401);
  const wrong = token.replace(/^./, token[0] === "0" ? "1" : "0");
  assert.equal(await upgradeStatus(path, { Authorization: `Bearer ${wrong}` }), 401);

  const sender = await connect(path);
  const receiver = await connect(path.toUpperCase().replace("/R/", "/r/"));
  const state = frame("mac", 2, true, 64 * 1024);
  const old = frame("mac", 1, true);
  const command = frame("mac", 3);
  const reply = frame("iphone", 1);
  for (const bytes of [state, old, command]) {
    sender.send(bytes);
    assert.deepEqual(await receiver.receive(), bytes);
  }
  receiver.send(reply);
  assert.deepEqual(await sender.receive(), reply); // No self echo.

  const newcomer = await connect(path);
  assert.deepEqual(await newcomer.receive(), state); // Not the reordered State or later Command.
  sender.send(command);
  assert.deepEqual(await newcomer.receive(), command); // Exactly one cached frame.
  const fourth = await connect(path);
  assert.deepEqual(await fourth.receive(), state);
  assert.equal(await upgradeStatus(path), 429);
  fourth.send(frame("third", 5, false, 64 * 1024 + 1));
  assert.equal(await fourth.closed(), 1009);
  const replacement = await connect(path);
  assert.deepEqual(await replacement.receive(), state);
  replacement.send("not binary");
  assert.equal(await replacement.closed(), 1003);

  const capPath = room();
  const writer = await connect(capPath);
  const observer = await connect(capPath);
  for (let i = 0; i < 9; i++) {
    const bytes = frame(`sender${i}`, 1, true);
    writer.send(bytes);
    assert.deepEqual(await observer.receive(), bytes);
  }
  const reader = await connect(capPath);
  for (let i = 1; i < 9; i++) assert.deepEqual(await reader.receive(), frame(`sender${i}`, 1, true));
  writer.send(command);
  assert.deepEqual(await reader.receive(), command);
  let throttled = false;
  for (let i = 0; i < 31; i++) {
    // A fresh room can never report "room is full".
    const status = await upgradeStatus(room());
    if (status === 429) {
      throttled = true;
      break;
    }
    assert.equal(status, 101);
  }
  assert.ok(throttled, "authorized upgrade burst should be throttled");
  console.log("Peach handoff relay smoke passed: routes, authorization, connect throttle, binary fan-out, State replay, cache/socket/size limits.");

} finally {
  for (const socket of sockets) if (socket.readyState === WebSocket.OPEN) socket.close();
}
