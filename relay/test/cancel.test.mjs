// The relay in workerd (Miniflare), as `clodex setup` deploys it, with a
// stand-in clodex on the device link. MCP (2026-07-28) defines closing a
// request as cancelling it: claude.ai does that when the user stops a tool
// call, and the relay must then send clodex a cancel frame.

import { afterAll, beforeAll, expect, test } from "bun:test";
import { createHash, randomBytes } from "node:crypto";
import { readFileSync } from "node:fs";
import { createServer } from "node:net";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { Miniflare, supportedCompatibilityDate } from "miniflare";

const RELAY_DIR = join(dirname(fileURLToPath(import.meta.url)), "..");
const SECRET = "test-device-secret-0123456789";
const CALLBACK = "https://claude.ai/api/mcp/auth_callback";
const CALL = 1;
const REPLY = 2;
const CANCEL = 3;

/** The compatibility settings `clodex setup` deploys with (src/setup/deploy.rs). */
function deploySettings() {
  const source = readFileSync(join(RELAY_DIR, "../src/setup/deploy.rs"), "utf8");
  const date = source.match(/const COMPATIBILITY_DATE: &str = "([^"]+)"/)[1];
  const flags = [...source.match(/const COMPATIBILITY_FLAGS: &\[&str\] = &\[([^\]]*)\]/)[1].matchAll(/"([^"]+)"/g)].map(m => m[1]);
  // Miniflare's workerd may predate the deployed date; behaviour here hangs on the flags.
  return { date: date < supportedCompatibilityDate ? date : supportedCompatibilityDate, flags };
}

function freePort() {
  return new Promise(resolve => {
    const server = createServer().listen(0, "127.0.0.1", () => {
      const { port } = server.address();
      server.close(() => resolve(port));
    });
  });
}

const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
const b64url = bytes => Buffer.from(bytes).toString("base64url");

let mf;
let origin;
let device;
let token;
const frames = [];

/** Pair and sign in the way claude.ai does, for an access token. */
async function signIn() {
  const json = { "content-type": "application/json" };
  const client = await (await fetch(`${origin}/register`, {
    method: "POST", headers: json, body: JSON.stringify({ redirect_uris: [CALLBACK], token_endpoint_auth_method: "none" }),
  })).json();
  const verifier = b64url(randomBytes(32));
  const challenge = b64url(createHash("sha256").update(verifier).digest());
  const page = await fetch(`${origin}/authorize?client_id=${client.client_id}&redirect_uri=${encodeURIComponent(CALLBACK)}&response_type=code&code_challenge=${challenge}&code_challenge_method=S256&state=s`);
  const cookie = page.headers.get("set-cookie").split(";")[0];
  const handle = (await page.text()).match(/name="handle" value="([^"]+)"/)[1];
  const pairing = await (await fetch(`${origin}/device/pair`, { method: "POST", headers: { authorization: `Bearer ${SECRET}` } })).json();
  const consent = await fetch(`${origin}/authorize`, {
    method: "POST", redirect: "manual",
    headers: { cookie, "content-type": "application/x-www-form-urlencoded" },
    body: new URLSearchParams({ handle, code: pairing.code }),
  });
  const code = new URL(consent.headers.get("location")).searchParams.get("code");
  const tokens = await (await fetch(`${origin}/token`, {
    method: "POST",
    body: new URLSearchParams({ grant_type: "authorization_code", code, client_id: client.client_id, code_verifier: verifier }),
  })).json();
  return tokens.access_token;
}

beforeAll(async () => {
  const port = await freePort();
  origin = `http://127.0.0.1:${port}`;
  const { date, flags } = deploySettings();
  mf = new Miniflare({
    host: "127.0.0.1",
    port,
    modulesRoot: RELAY_DIR,
    modules: ["worker.js", "relay.js", "oauth.js", "common.js"].map(name => ({ type: "ESModule", path: join(RELAY_DIR, name) })),
    compatibilityDate: date,
    compatibilityFlags: flags,
    durableObjects: { RELAY: { className: "Relay", useSQLite: true } },
    bindings: { ORIGIN: origin, RELAY_BUILD: "test", DEVICE_SECRET: SECRET },
  });
  await mf.ready;
  device = new WebSocket(`ws://127.0.0.1:${port}/device/connect`, { headers: { authorization: `Bearer ${SECRET}` } });
  device.binaryType = "arraybuffer";
  device.onmessage = event => {
    if (typeof event.data === "string") return;
    const bytes = new Uint8Array(event.data);
    frames.push({ at: Date.now(), kind: bytes[0], id: Buffer.from(bytes.subarray(1, 9)).toString("hex") });
  };
  await new Promise((resolve, reject) => { device.onopen = resolve; device.onerror = reject; });
  token = await signIn();
}, 60_000);

afterAll(async () => {
  device?.close();
  await mf?.dispose();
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
  const body = new TextEncoder().encode(JSON.stringify({ jsonrpc: "2.0", id: 1, result: { content: [{ type: "text", text: "done" }], isError: false } }));
  const head = new TextEncoder().encode(JSON.stringify({ "content-type": "application/json" }));
  const frame = new Uint8Array(15 + head.length + body.length);
  frame[0] = REPLY;
  frame.set(Buffer.from(call.id, "hex"), 1);
  const view = new DataView(frame.buffer);
  view.setUint16(9, 200);
  view.setUint32(11, head.length);
  frame.set(head, 15);
  frame.set(body, 15 + head.length);
  device.send(frame);
  const reply = await (await call.response).json();
  expect(reply.result.content[0].text).toBe("done");
  expect(await cancelFor(call.id, 1_000)).toBeNull();
}, 30_000);
