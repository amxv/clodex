// The clodex relay Durable Object: one instance ("owner") per deployment.
//
// - Holds the device link: a hibernatable WebSocket opened by clodex on the
//   owner's computer and authenticated with DEVICE_SECRET.
// - Runs the OAuth endpoints (oauth.js) and verifies the bearer token on
//   every MCP request.
// - While clodex is connected, passes each MCP request through to it as raw
//   bytes and passes the reply back as raw bytes, without parsing either.
// - While clodex is off, answers the MCP handshake and tool list itself from
//   the snapshot clodex last uploaded, and answers tool calls with a short
//   "clodex is off" result, so claude.ai and Gemini keep showing a healthy
//   connector.
// - Tells clodex which chat app each MCP request came from (`x-clodex-client`),
//   from the OAuth client its token was issued to, never from the request.
// - Pipes one-time file uploads through to clodex (upload.js).

import { decoder, encoder, hex, jsonResponse, sha256, sameSecret, unauthorized } from "./common.js";
import {
  PAIRING_TTL_MS, SCHEMA, accessApp, authorizePage, authorizeSubmit, liveGrants, migrate, newPairingCode,
  register, revoke, revokeEverything, token,
} from "./oauth.js";
import { Uploads } from "./upload.js";

/** Bumped when the device link or the device API changes incompatibly. */
export const RELAY_PROTOCOL = 1;

const CALL = 1;
const REPLY = 2;
const CANCEL = 3;
const MAX_BODY_BYTES = 4 * 1024 * 1024;
const MAX_SNAPSHOT_BYTES = 512 * 1024;
/** clodex pings every 20 s; a link silent for longer than this is dead. */
const LINK_STALE_MS = 65 * 1000;
/** Replies faster than this go back as plain JSON; slower ones as SSE with keepalives. */
const DIRECT_REPLY_MS = 8 * 1000;
/**
 * The relay only learns that claude.ai closed a request (which cancels the
 * call) when it next writes to the response, so keepalives also bound how
 * long a cancelled command keeps running.
 */
const KEEPALIVE_MS = 5 * 1000;
// claude.ai abandons a tool call after 230 s (observed 2026-12-02: a 230 s call
// failed with "timed out after 230s", a 215 s call passed). clodex caps
// foreground Bash at 200 s, so it normally answers well before this; the relay
// gives up at 215 s so claude.ai still gets a definite answer.
const RELAY_DEADLINE_MS = 215 * 1000;
const MODERN_PROTOCOL = "2026-07-28";

const OFF = "clodex is off on this computer, so this tool call did not run. Start clodex from the menu bar or run `clodex start`, then try again.";
const UNREACHABLE = "clodex is not reachable right now (the computer may be asleep or offline), so this tool call did not run. Try again once the computer is awake and online.";
const STOPPED = "The link to clodex dropped or clodex stopped before this tool call finished, so the command was stopped part way. Check the Liveboard or `clodex history` on the computer.";
const TIMED_OUT = "clodex did not answer within 215 seconds, so the relay cancelled the call and clodex stopped the command. Check the Liveboard or `clodex history` for its output.";
/** Not shown to anyone: claude.ai closed the request, which MCP defines as cancelling it. */
const CLIENT_GONE = "The call was cancelled.";

const FORWARDED_HEADERS = ["accept", "content-type", "x-anthropic-client", "cf-ray"];

export class Relay {
  constructor(ctx, env) {
    this.ctx = ctx;
    this.env = env;
    this.sql = ctx.storage.sql;
    this.sql.exec(SCHEMA);
    migrate(this.sql);
    this.pending = new Map();
    this.uploads = new Uploads(this.sql, () => this.liveSocket());
    // Answered by the runtime without waking this object (no CPU, no duration).
    ctx.setWebSocketAutoResponse(new WebSocketRequestResponsePair("ping", "pong"));
  }

  async fetch(request) {
    const path = new URL(request.url).pathname;
    const origin = this.env.ORIGIN;
    switch (path) {
      case "/mcp":
        return this.mcp(request);
      case "/register":
        return register(this.sql, request);
      case "/authorize":
        if (request.method === "GET") return authorizePage(this.sql, request, origin);
        if (request.method === "POST") return authorizeSubmit(this.sql, request, origin);
        return new Response(null, { status: 405, headers: { allow: "GET, POST" } });
      case "/token":
        return token(this.sql, request, origin);
      case "/revoke":
        return revoke(this.sql, request);
    }
    if (path.startsWith("/device/")) return this.device(request, path);
    if (path.startsWith("/upload/")) return this.uploads.receive(request, path.slice("/upload/".length));
    return new Response("Not found", { status: 404 });
  }

  // ------------------------------------------------------------ device API

  async deviceAuthorized(request) {
    const header = request.headers.get("authorization") ?? "";
    if (!header.startsWith("Bearer ") || !this.env.DEVICE_SECRET) return false;
    const [supplied, expected] = await Promise.all([sha256(header.slice(7)), sha256(this.env.DEVICE_SECRET)]);
    return sameSecret(supplied, expected);
  }

  async device(request, path) {
    if (!await this.deviceAuthorized(request)) return new Response("Unauthorized", { status: 401 });
    if (path === "/device/connect") {
      if (request.headers.get("upgrade")?.toLowerCase() !== "websocket") return new Response("Expected a WebSocket", { status: 426 });
      for (const old of this.ctx.getWebSockets("device")) {
        try {
          old.close(4000, "replaced by a newer connection");
        } catch {}
      }
      const [client, server] = Object.values(new WebSocketPair());
      this.ctx.acceptWebSocket(server, ["device"]);
      server.serializeAttachment({ since: Date.now(), version: request.headers.get("x-clodex-version") ?? "" });
      return new Response(null, { status: 101, webSocket: client });
    }
    if (request.method === "GET" && path === "/device/status") {
      const snapshot = this.snapshot();
      return jsonResponse({
        relay_protocol: RELAY_PROTOCOL,
        relay_build: this.env.RELAY_BUILD ?? "",
        connected: !!this.liveSocket(),
        connections: liveGrants(this.sql),
        snapshot_version: snapshot?.clodex_version ?? null,
      });
    }
    if (path === "/device/upload" || path.startsWith("/device/upload/")) {
      return this.uploads.device(request, path.slice("/device/upload/".length));
    }
    if (request.method !== "POST") return new Response(null, { status: 405 });
    if (path === "/device/pair") {
      return jsonResponse({ code: await newPairingCode(this.sql), expires_in: PAIRING_TTL_MS / 1000 });
    }
    if (path === "/device/snapshot") {
      const text = await request.text();
      if (text.length > MAX_SNAPSHOT_BYTES) return new Response("Snapshot too large", { status: 413 });
      try {
        JSON.parse(text);
      } catch {
        return new Response("Snapshot must be JSON", { status: 400 });
      }
      this.sql.exec("INSERT OR REPLACE INTO meta (key, value) VALUES ('snapshot', ?)", text);
      this.cachedSnapshot = undefined;
      return new Response(null, { status: 204 });
    }
    if (path === "/device/revoke") {
      return jsonResponse({ revoked: revokeEverything(this.sql) });
    }
    return new Response("Not found", { status: 404 });
  }

  snapshot() {
    if (this.cachedSnapshot === undefined) {
      const row = this.sql.exec("SELECT value FROM meta WHERE key = 'snapshot'").toArray()[0];
      this.cachedSnapshot = row ? JSON.parse(row.value) : null;
    }
    return this.cachedSnapshot;
  }

  /** The device socket if clodex is connected and has pinged recently. */
  liveSocket() {
    const now = Date.now();
    for (const socket of this.ctx.getWebSockets("device")) {
      if (socket.readyState !== WebSocket.OPEN) continue;
      const since = socket.deserializeAttachment()?.since ?? 0;
      const pinged = this.ctx.getWebSocketAutoResponseTimestamp(socket)?.getTime() ?? 0;
      if (now - Math.max(since, pinged) < LINK_STALE_MS) return socket;
    }
    return null;
  }

  // ------------------------------------------------------------ MCP

  async mcp(request) {
    if (request.method !== "POST") return new Response(null, { status: 405, headers: { allow: "POST" } });
    const auth = request.headers.get("authorization") ?? "";
    const app = auth.startsWith("Bearer ") ? await accessApp(this.sql, auth.slice(7)) : null;
    if (!app) return unauthorized(this.env.ORIGIN, "invalid_token");
    const body = new Uint8Array(await request.arrayBuffer());
    if (body.length > MAX_BODY_BYTES) return new Response("Request too large", { status: 413 });
    const socket = this.liveSocket();
    if (!socket) {
      const stale = this.ctx.getWebSockets("device").length > 0;
      return this.offline(request, body, stale ? UNREACHABLE : OFF);
    }
    return this.forward(socket, request, body, app);
  }

  forward(socket, request, body, app) {
    const id = crypto.getRandomValues(new Uint8Array(8));
    const key = hex(id);
    const headers = {};
    for (const [name, value] of request.headers) {
      if (name.startsWith("mcp-") || FORWARDED_HEADERS.includes(name)) headers[name] = value;
    }
    headers["x-clodex-client"] = app;
    const head = encoder.encode(JSON.stringify(headers));
    const frame = new Uint8Array(13 + head.length + body.length);
    frame[0] = CALL;
    frame.set(id, 1);
    new DataView(frame.buffer).setUint32(9, head.length);
    frame.set(head, 13);
    frame.set(body, 13 + head.length);

    let settle;
    const reply = new Promise(resolve => { settle = resolve; });
    const timer = setTimeout(() => settle({ failure: TIMED_OUT }), RELAY_DEADLINE_MS);
    this.pending.set(key, { settle, socket });
    reply.then(() => {
      clearTimeout(timer);
      this.pending.delete(key);
    });
    try {
      socket.send(frame);
    } catch {
      settle({ failure: OFF });
    }
    // MCP (2026-07-28) defines closing the request as cancelling it. claude.ai
    // does that when the user stops a call or gives up waiting, so tell clodex,
    // which stops the command. `request.signal` needs `enable_request_signal`.
    const gone = () => settle({ failure: CLIENT_GONE });
    if (request.signal?.aborted) gone();
    request.signal?.addEventListener("abort", gone, { once: true });
    reply.then(result => {
      if (result.failure === TIMED_OUT || result.failure === CLIENT_GONE) this.cancel(socket, id);
    });

    const respond = result => result.failure
      ? this.offline(request, body, result.failure)
      : new Response(result.body, { status: result.status, headers: { "content-type": result.contentType, "cache-control": "no-store" } });
    const quick = new Promise(resolve => setTimeout(() => resolve(null), DIRECT_REPLY_MS));
    const wantsStream = (request.headers.get("accept") ?? "").includes("text/event-stream");
    return Promise.race([reply, quick]).then(early => {
      if (early || !wantsStream) return early ? respond(early) : reply.then(respond);
      return this.stream(reply, respond, gone);
    });
  }

  /**
   * Hold a slow call open as SSE with keepalive comments, then send the reply
   * as one event. A keepalive that cannot be written means the client left.
   */
  stream(reply, respond, gone) {
    const { readable, writable } = new TransformStream();
    const writer = writable.getWriter();
    const write = text => writer.write(typeof text === "string" ? encoder.encode(text) : text).catch(gone);
    write(": clodex is working\n\n");
    const pulse = setInterval(() => write(": clodex is still working\n\n"), KEEPALIVE_MS);
    reply.then(async result => {
      clearInterval(pulse);
      const response = await respond(result);
      const bytes = new Uint8Array(await response.arrayBuffer());
      if (bytes.length) {
        // Raw newlines in JSON can only be whitespace, so they become spaces.
        for (let i = bytes.indexOf(10); i !== -1; i = bytes.indexOf(10, i + 1)) bytes[i] = 32;
        for (let i = bytes.indexOf(13); i !== -1; i = bytes.indexOf(13, i + 1)) bytes[i] = 32;
        write("event: message\ndata: ");
        write(bytes);
        write("\n\n");
      }
      writer.close().catch(() => {});
    });
    return new Response(readable, {
      headers: { "content-type": "text/event-stream", "cache-control": "no-store" },
    });
  }

  cancel(socket, id) {
    const frame = new Uint8Array(9);
    frame[0] = CANCEL;
    frame.set(id, 1);
    try {
      socket.send(frame);
    } catch {}
  }

  /** Answer without clodex: handshake and tool list from the snapshot, tool calls with `message`. */
  offline(request, body, message) {
    let rpc;
    try {
      rpc = JSON.parse(decoder.decode(body));
    } catch {
      return jsonResponse({ jsonrpc: "2.0", id: null, error: { code: -32700, message: "Parse error" } }, 400);
    }
    if (!rpc || typeof rpc !== "object" || Array.isArray(rpc) || typeof rpc.method !== "string") {
      return jsonResponse({ jsonrpc: "2.0", id: null, error: { code: -32600, message: "Invalid request" } }, 400);
    }
    if (rpc.id === undefined) return new Response(null, { status: 202 });
    const version = request.headers.get("mcp-protocol-version")
      ?? rpc.params?._meta?.["io.modelcontextprotocol/protocolVersion"] ?? "";
    const modern = version >= MODERN_PROTOCOL;
    const snapshot = this.snapshot() ?? {};
    const answers = (modern ? snapshot.modern : snapshot.legacy) ?? {};
    const reply = result => jsonResponse({ jsonrpc: "2.0", id: rpc.id, result });
    switch (rpc.method) {
      case "tools/call": {
        const result = { content: [{ type: "text", text: message }], isError: true };
        if (modern) result.resultType = "complete";
        return reply(result);
      }
      case "ping":
        return reply({});
      case "initialize": {
        const result = answers.initialize;
        if (!result) break;
        const requested = rpc.params?.protocolVersion;
        const supported = snapshot.legacy_versions ?? [];
        return reply({ ...result, protocolVersion: supported.includes(requested) ? requested : result.protocolVersion });
      }
      default:
        if (answers[rpc.method]) return reply(answers[rpc.method]);
    }
    return jsonResponse({ jsonrpc: "2.0", id: rpc.id, error: { code: -32601, message: "Method not found" } });
  }

  // ------------------------------------------------------------ WebSocket events

  webSocketMessage(socket, message) {
    if (typeof message === "string") return;
    const bytes = new Uint8Array(message);
    if (bytes.length < 15 || bytes[0] !== REPLY) return;
    const pending = this.pending.get(hex(bytes.subarray(1, 9)));
    if (!pending || pending.socket !== socket) return;
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    const status = view.getUint16(9);
    const headLength = view.getUint32(11);
    let contentType = "application/json";
    try {
      contentType = JSON.parse(decoder.decode(bytes.subarray(15, 15 + headLength)))["content-type"] ?? contentType;
    } catch {}
    pending.settle({ status, contentType, body: status === 202 || status === 204 ? null : bytes.subarray(15 + headLength) });
  }

  webSocketClose(socket, code) {
    for (const pending of this.pending.values()) {
      if (pending.socket === socket) pending.settle({ failure: STOPPED });
    }
    try {
      socket.close(code === 1005 || code === 1006 ? 1000 : code, "closed");
    } catch {}
  }

  webSocketError(socket) {
    this.webSocketClose(socket, 1011);
  }
}
