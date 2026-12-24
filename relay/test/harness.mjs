// Shared setup for the relay tests: the relay modules in workerd (Miniflare)
// with the compatibility settings `clodex setup` deploys, a stand-in clodex
// on the device link, and sign-in the way claude.ai and Gemini do it.

import { createHash, randomBytes } from "node:crypto";
import { readFileSync } from "node:fs";
import { createServer } from "node:net";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { Miniflare, supportedCompatibilityDate } from "miniflare";

export const RELAY_DIR = join(dirname(fileURLToPath(import.meta.url)), "..");
export const SECRET = "test-device-secret-0123456789";
export const CLAUDE_CALLBACK = "https://claude.ai/api/mcp/auth_callback";
/** The shape of the redirect URI Gemini registers (a single user-bound path segment). */
export const GEMINI_REDIRECT = "https://oauth-redirect.googleusercontent.com/r/user_bound_custom-mcp-1234567890-clodex-test_example_workers_dev";
export const CALL = 1;
export const REPLY = 2;
export const CANCEL = 3;
export const UPLOAD = 4;
export const MODULES = ["worker.js", "relay.js", "oauth.js", "upload.js", "common.js"];

export const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
export const b64url = bytes => Buffer.from(bytes).toString("base64url");
const encoder = new TextEncoder();
const decoder = new TextDecoder();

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

/**
 * Start the relay. `modulesDir` runs other copies of the modules (an older
 * release, for upgrade tests, whose list of files is `modules`); `persist` keeps Durable Object storage in a
 * directory so a later relay can open it.
 */
export async function startRelay({ modulesDir = RELAY_DIR, modules = MODULES, persist, port } = {}) {
  port ??= await freePort();
  const origin = `http://127.0.0.1:${port}`;
  const { date, flags } = deploySettings();
  const mf = new Miniflare({
    host: "127.0.0.1",
    port,
    modulesRoot: modulesDir,
    modules: modules.map(name => ({ type: "ESModule", path: join(modulesDir, name) })),
    compatibilityDate: date,
    compatibilityFlags: flags,
    durableObjects: { RELAY: { className: "Relay", useSQLite: true } },
    durableObjectsPersist: persist ?? false,
    bindings: { ORIGIN: origin, RELAY_BUILD: "test", DEVICE_SECRET: SECRET },
  });
  await mf.ready;
  return { mf, origin, port };
}

/** A stand-in clodex on the device link. It records every frame it gets. */
export async function connectDevice(relay) {
  const socket = new WebSocket(`ws://127.0.0.1:${relay.port}/device/connect`, { headers: { authorization: `Bearer ${SECRET}` } });
  socket.binaryType = "arraybuffer";
  const frames = [];
  socket.onmessage = event => {
    if (typeof event.data === "string") return;
    const bytes = new Uint8Array(event.data);
    const frame = { at: Date.now(), kind: bytes[0], id: Buffer.from(bytes.subarray(1, bytes[0] === UPLOAD ? 33 : 9)).toString("hex") };
    if (bytes[0] === CALL) {
      const headLength = new DataView(bytes.buffer, bytes.byteOffset).getUint32(9);
      frame.headers = JSON.parse(decoder.decode(bytes.subarray(13, 13 + headLength)));
      frame.body = JSON.parse(decoder.decode(bytes.subarray(13 + headLength)));
    }
    frames.push(frame);
  };
  await new Promise((resolve, reject) => { socket.onopen = resolve; socket.onerror = reject; });
  return {
    socket,
    frames,
    /** Answer a call frame with a JSON-RPC result. */
    reply(id, value) {
      const body = encoder.encode(JSON.stringify(value));
      const head = encoder.encode(JSON.stringify({ "content-type": "application/json" }));
      const frame = new Uint8Array(15 + head.length + body.length);
      frame[0] = REPLY;
      frame.set(Buffer.from(id, "hex"), 1);
      const view = new DataView(frame.buffer);
      view.setUint16(9, 200);
      view.setUint32(11, head.length);
      frame.set(head, 15);
      frame.set(body, 15 + head.length);
      socket.send(frame);
    },
    /** The next call frame (or frame of another `kind`) after `before` frames, waiting up to 2 s. */
    async nextCall(before, kind = CALL) {
      for (let i = 0; i < 100; i++) {
        const call = frames.slice(before).find(f => f.kind === kind);
        if (call) return call;
        await sleep(20);
      }
      return null;
    },
  };
}

/**
 * `fetch` for requests whose response is not streamed: the body is read in
 * full before returning.
 */
export async function http(url, init) {
  // A fresh connection per request: a kept-alive one that workerd has since
  // closed makes Bun fail the next request with ECONNRESET.
  const response = await fetch(url, { redirect: "manual", keepalive: false, ...init });
  const body = await response.arrayBuffer();
  return new Response(body.byteLength ? body : null, { status: response.status, headers: response.headers });
}

export function device(origin, path, init = {}) {
  return http(`${origin}${path}`, { method: "POST", ...init, headers: { authorization: `Bearer ${SECRET}`, ...init.headers } });
}

export function register(origin, body) {
  return http(`${origin}/register`, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) });
}

export function pkce() {
  const verifier = b64url(randomBytes(32));
  return { verifier, challenge: b64url(createHash("sha256").update(verifier).digest()) };
}

export function authorizeUrl(origin, clientId, redirectUri, challenge, state = "s") {
  const params = new URLSearchParams({
    client_id: clientId, redirect_uri: redirectUri, response_type: "code",
    code_challenge: challenge, code_challenge_method: "S256", state,
  });
  return `${origin}/authorize?${params}`;
}

/** Open the authorize page and submit a fresh pairing code; returns the redirect. */
export async function consent(origin, clientId, redirectUri, challenge) {
  const page = await http(authorizeUrl(origin, clientId, redirectUri, challenge));
  if (page.status !== 200) throw new Error(`authorize page: ${page.status} ${await page.text()}`);
  const cookie = page.headers.get("set-cookie").split(";")[0];
  const html = await page.text();
  const handle = html.match(/name="handle" value="([^"]+)"/)[1];
  const pairing = await (await device(origin, "/device/pair")).json();
  const submitted = await http(`${origin}/authorize`, {
    method: "POST", redirect: "manual",
    headers: { cookie, "content-type": "application/x-www-form-urlencoded" },
    body: new URLSearchParams({ handle, code: pairing.code }),
  });
  return { page, html, submitted };
}

/** Where the page shown after a correct pairing code sends the browser. */
export async function returnTarget(submitted) {
  // Relays from 0.3 redirected the form post instead.
  if (submitted.status === 303) return new URL(submitted.headers.get("location"));
  if (submitted.status !== 200) throw new Error(`pairing submit: ${submitted.status} ${await submitted.clone().text()}`);
  const html = await submitted.clone().text();
  const href = html.match(/<a id="continue" href="([^"]+)"/)[1].replaceAll("&#38;", "&");
  if (!html.includes(`<meta http-equiv="refresh" content="0;url=${html.match(/<a id="continue" href="([^"]+)"/)[1]}">`)) {
    throw new Error("the page does not forward itself");
  }
  return new URL(href);
}

/**
 * Register, pair and sign in the way the chat app does. Returns the client
 * and the token response.
 */
export async function signIn(origin, { redirectUri = CLAUDE_CALLBACK, authMethod = "none" } = {}) {
  const client = await (await register(origin, { redirect_uris: [redirectUri], token_endpoint_auth_method: authMethod })).json();
  const { verifier, challenge } = pkce();
  const { submitted } = await consent(origin, client.client_id, redirectUri, challenge);
  const code = (await returnTarget(submitted)).searchParams.get("code");
  const tokens = await (await tokenRequest(origin, client, {
    grant_type: "authorization_code", code, code_verifier: verifier, redirect_uri: redirectUri,
  })).json();
  return { client, tokens };
}

export function tokenRequest(origin, client, params) {
  const body = new URLSearchParams({ client_id: client.client_id, ...params });
  if (client.client_secret) body.set("client_secret", client.client_secret);
  return http(`${origin}/token`, { method: "POST", body });
}

export function mcp(origin, token, rpc, headers = {}) {
  return http(`${origin}/mcp`, {
    method: "POST",
    headers: {
      authorization: `Bearer ${token}`,
      "content-type": "application/json",
      accept: "application/json, text/event-stream",
      ...headers,
    },
    body: JSON.stringify(rpc),
  });
}
