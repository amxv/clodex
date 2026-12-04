// The relay in workerd (Miniflare), as `clodex setup` deploys it, with a
// stand-in clodex on the device link. MCP (2026-07-28) defines closing a
// request as cancelling it: claude.ai does that when the user stops a tool
// call, and the relay must then send clodex a cancel frame.

import { afterAll, beforeAll, expect, test } from "bun:test";
import { CALL, CANCEL, connectDevice, signIn, sleep, startRelay } from "./harness.mjs";

let relay;
let origin;
let device;
let token;
let frames;

beforeAll(async () => {
  relay = await startRelay();
  origin = relay.origin;
  device = await connectDevice(relay);
  frames = device.frames;
  token = (await signIn(origin)).tokens.access_token;
}, 60_000);

afterAll(async () => {
  device?.socket.close();
  await relay?.mf.dispose();
});

/**
 * Start a Bash call. Returns its call frame's id, the response and an abort
 * function. `read` keeps reading the response, as claude.ai does.
 */
async function startCall({ read = true } = {}) {
  const before = frames.length;
  const controller = new AbortController();
  const response = fetch(`${origin}/mcp`, {
    method: "POST",
    signal: controller.signal,
    headers: {
      authorization: `Bearer ${token}`,
      "content-type": "application/json",
      accept: "application/json, text/event-stream",
      "mcp-protocol-version": "2026-07-28",
      "mcp-method": "tools/call",
      "mcp-name": "Bash",
    },
    body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/call", params: { name: "Bash", arguments: { command: "sleep 600" } } }),
  });
  if (read) response.then(async r => { try { for await (const _ of r.body) {} } catch {} }).catch(() => {});
  for (let i = 0; i < 100 && !frames.slice(before).some(f => f.kind === CALL); i++) await sleep(20);
  const call = frames.slice(before).find(f => f.kind === CALL);
  expect(call).toBeDefined();
  return { id: call.id, response, abort: () => controller.abort() };
}

async function cancelFor(id, withinMs) {
  const deadline = Date.now() + withinMs;
  while (Date.now() < deadline) {
    const cancel = frames.find(f => f.kind === CANCEL && f.id === id);
    if (cancel) return cancel;
    await sleep(50);
  }
  return null;
}

test("a request closed before the relay starts streaming cancels the call", async () => {
  const call = await startCall();
  await sleep(2_000);
  const closed = Date.now();
  call.abort();
  // The relay switches to a stream at 8 s; it learns of the close by then.
  const cancel = await cancelFor(call.id, 9_000);
  expect(cancel).not.toBeNull();
  expect(cancel.at - closed).toBeLessThan(9_000);
}, 30_000);

test("a request closed while the relay streams keepalives cancels the call", async () => {
  const call = await startCall();
  await sleep(10_000);
  const closed = Date.now();
  call.abort();
  // Keepalives go out every 5 s; the next one finds the request gone.
  const cancel = await cancelFor(call.id, 7_000);
  expect(cancel).not.toBeNull();
  expect(cancel.at - closed).toBeLessThan(7_000);
}, 30_000);

test("a call that gets its reply is not cancelled", async () => {
  const call = await startCall({ read: false });
  device.reply(call.id, { jsonrpc: "2.0", id: 1, result: { content: [{ type: "text", text: "done" }], isError: false } });
  const reply = await (await call.response).json();
  expect(reply.result.content[0].text).toBe("done");
  expect(await cancelFor(call.id, 1_000)).toBeNull();
}, 30_000);
