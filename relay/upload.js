// One-time uploads: how a file gets from Claude's sandbox to the owner's
// computer (clodex's ReceiveFile tool).
//
// - clodex registers a link: the SHA-256 of a random token, the file's exact
//   size and when it expires. The token itself never reaches the relay before
//   the upload does.
// - The sandbox sends the file to /upload/<token>. The relay tells clodex over
//   the device link, clodex opens GET /device/upload/<id>, and the upload's
//   body is piped into that response. The runtime moves the bytes: no script
//   runs per chunk, nothing is stored, and a slow computer slows the sender
//   down instead of filling memory.
// - clodex checks size and hash, moves the file into place, and posts the
//   outcome, which the relay returns to the sandbox.
//
// A link saves one file. Until it has, a failed transfer can be tried again.

import { jsonResponse, sha256 } from "./common.js";

export const UPLOAD_SCHEMA = `
CREATE TABLE IF NOT EXISTS uploads (id TEXT PRIMARY KEY, size INTEGER NOT NULL, expires INTEGER NOT NULL);
`;

const UPLOAD = 4;
const MAX_LINK_TTL_MS = 60 * 60 * 1000;
/** How long clodex has to open its side of the transfer. */
const PICKUP_MS = 20 * 1000;
/** How long clodex has to report the outcome once it has every byte. */
const OUTCOME_MS = 60 * 1000;
/** The same, after a transfer that broke off. */
const BROKEN_OUTCOME_MS = 5 * 1000;

function answer(status, message) {
  return new Response(message + "\n", {
    status,
    headers: { "content-type": "text/plain; charset=utf-8", "cache-control": "no-store" },
  });
}

export class Uploads {
  constructor(sql, liveSocket) {
    this.sql = sql;
    this.liveSocket = liveSocket;
    /** Uploads in progress, by link id: `pickUp(writable)` and `finish(outcome)`. */
    this.active = new Map();
    sql.exec(UPLOAD_SCHEMA);
  }

  /** The device API: /device/upload and /device/upload/<id>. The caller has checked the device secret. */
  async device(request, id) {
    if (!id) {
      if (request.method !== "POST") return new Response(null, { status: 405 });
      return this.register(await request.json().catch(() => null));
    }
    if (request.method === "GET") return this.pickUp(id);
    if (request.method === "POST") return this.finish(id, await request.json().catch(() => null));
    return new Response(null, { status: 405 });
  }

  register(link) {
    const valid = typeof link?.id === "string" && /^[0-9a-f]{64}$/.test(link.id)
      && Number.isSafeInteger(link.size) && link.size >= 0
      && Number.isSafeInteger(link.ttl_ms) && link.ttl_ms > 0 && link.ttl_ms <= MAX_LINK_TTL_MS;
    if (!valid) return jsonResponse({ error: "invalid upload link" }, 400);
    const now = Date.now();
    this.sql.exec("DELETE FROM uploads WHERE expires <= ?", now);
    this.sql.exec("INSERT INTO uploads (id, size, expires) VALUES (?, ?, ?)", link.id, link.size, now + link.ttl_ms);
    return new Response(null, { status: 204 });
  }

  /** clodex is ready for the bytes: its response body is the upload. */
  pickUp(id) {
    const upload = this.active.get(id);
    if (!upload || upload.pickedUp) return new Response("No upload is waiting", { status: 404 });
    upload.pickedUp = true;
    const { readable, writable } = new IdentityTransformStream();
    upload.pickUp(writable);
    return new Response(readable, {
      headers: { "content-type": "application/octet-stream", "cache-control": "no-store, no-transform" },
    });
  }

  finish(id, outcome) {
    if (!Number.isInteger(outcome?.status) || outcome.status < 200 || outcome.status > 599 || typeof outcome.message !== "string") {
      return jsonResponse({ error: "invalid outcome" }, 400);
    }
    // Saved, or clodex no longer knows the link: either way it is used up.
    if (outcome.status === 200 || outcome.status === 410) this.sql.exec("DELETE FROM uploads WHERE id = ?", id);
    this.active.get(id)?.finish(outcome);
    return new Response(null, { status: 204 });
  }

  /** PUT /upload/<token>, from the sandbox. The token is the only credential. */
  async receive(request, token) {
    const id = await sha256(token);
    const link = this.sql.exec("SELECT size FROM uploads WHERE id = ? AND expires > ?", id, Date.now()).toArray()[0];
    if (!link) return answer(404, "Not saved: this upload link was already used or has expired. Call ReceiveFile again for a new one.");
    if (this.active.has(id)) return answer(409, "Not saved: another upload to this link is still in progress.");
    const length = request.headers.get("content-length");
    if (length !== null && Number(length) !== link.size) {
      return answer(400, `Not saved: this link is for a file of exactly ${link.size} bytes, but ${length} bytes were sent. Send the file itself (curl -T), or call ReceiveFile again if the file changed.`);
    }
    const socket = this.liveSocket();
    if (!socket) return answer(503, "Not saved: clodex is off, or the computer is asleep or offline. Try again once it is back.");

    const upload = { pickedUp: false };
    const pickedUp = new Promise(resolve => { upload.pickUp = writable => resolve({ writable }); });
    const finished = new Promise(resolve => { upload.finish = resolve; });
    let timer;
    let over = false;
    const giveUpAfter = ms => new Promise(resolve => {
      clearTimeout(timer);
      if (!over) timer = setTimeout(resolve, ms);
    });
    this.active.set(id, upload);
    try {
      const frame = new Uint8Array(33);
      frame[0] = UPLOAD;
      for (let i = 0; i < 32; i++) frame[i + 1] = parseInt(id.slice(i * 2, i * 2 + 2), 16);
      socket.send(frame);
      let outcome = await Promise.race([pickedUp, finished, giveUpAfter(PICKUP_MS)]);
      if (outcome?.writable) {
        clearTimeout(timer);
        const sent = request.body ? request.body.pipeTo(outcome.writable) : outcome.writable.close();
        outcome = await Promise.race([
          finished,
          sent.then(() => giveUpAfter(OUTCOME_MS), () => giveUpAfter(BROKEN_OUTCOME_MS)),
        ]);
      }
      if (outcome) return answer(outcome.status, outcome.message);
      return answer(504, "clodex did not confirm that it saved the file. Check on the computer whether it is there before trying again.");
    } catch {
      return answer(503, "Not saved: the link to clodex dropped. Try again.");
    } finally {
      over = true;
      clearTimeout(timer);
      this.active.delete(id);
    }
  }
}
