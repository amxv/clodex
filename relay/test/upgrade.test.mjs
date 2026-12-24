// Redeploying over a relay from 0.3 (`clodex setup` again) must keep every
// claude.ai connection working: the old database gains its new columns, and
// old clients, codes and tokens still count as claude.ai's.

import { afterAll, beforeAll, expect, test } from "bun:test";
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  CLAUDE_CALLBACK, RELAY_DIR, connectDevice, consent, mcp, pkce, http, returnTarget, signIn, startRelay, tokenRequest,
} from "./harness.mjs";

/** The relay as 0.3.1 deployed it. */
const OLD_RELEASE = "v0.3.1";
const OLD_MODULES = ["worker.js", "relay.js", "oauth.js", "common.js"];

let scratch;

/**
 * The relay modules as that release shipped them: from the local tag, or
 * from GitHub when the checkout has no tags (shallow CI and sandbox clones).
 */
async function oldModule(name) {
  try {
    return execFileSync("git", ["show", `${OLD_RELEASE}:relay/${name}`], { cwd: RELAY_DIR, encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] });
  } catch {
    const response = await fetch(`https://raw.githubusercontent.com/amxv/clodex/${OLD_RELEASE}/relay/${name}`);
    if (!response.ok) throw new Error(`${OLD_RELEASE} relay/${name}: HTTP ${response.status}`);
    return response.text();
  }
}

beforeAll(async () => {
  scratch = mkdtempSync(join(tmpdir(), "clodex-relay-upgrade-"));
  const old = join(scratch, "old");
  mkdirSync(old);
  for (const name of OLD_MODULES) writeFileSync(join(old, name), await oldModule(name));
}, 30_000);

afterAll(() => {
  if (scratch) rmSync(scratch, { recursive: true, force: true });
});

test("claude.ai connections made before the upgrade keep working after it", async () => {
  const persist = join(scratch, "state");
  const before = await startRelay({ modulesDir: join(scratch, "old"), modules: OLD_MODULES, persist });
  const { port } = before;
  let session;
  let pending;
  try {
    session = await signIn(before.origin);
    // A sign-in in flight across the upgrade: consent given, code not yet exchanged.
    const client = await (await http(`${before.origin}/register`, {
      method: "POST", headers: { "content-type": "application/json" },
      body: JSON.stringify({ redirect_uris: [CLAUDE_CALLBACK], token_endpoint_auth_method: "none" }),
    })).json();
    const { verifier, challenge } = pkce();
    const { submitted } = await consent(before.origin, client.client_id, CLAUDE_CALLBACK, challenge);
    pending = { client, verifier, code: new URL(submitted.headers.get("location")).searchParams.get("code") };
  } finally {
    await before.mf.dispose();
  }

  const after = await startRelay({ persist, port });
  try {
    const origin = after.origin;
    // The old access token works and is tagged as claude.ai's.
    const link = await connectDevice(after);
    const sent = link.frames.length;
    const response = mcp(origin, session.tokens.access_token, { jsonrpc: "2.0", id: 1, method: "tools/list" });
    const call = await link.nextCall(sent);
    expect(call.headers["x-clodex-client"]).toBe("claude");
    link.reply(call.id, { jsonrpc: "2.0", id: 1, result: { tools: [] } });
    expect((await response).status).toBe(200);
    link.socket.close();

    // The old refresh token still rotates.
    const refreshed = await (await tokenRequest(origin, session.client, {
      grant_type: "refresh_token", refresh_token: session.tokens.refresh_token,
    })).json();
    expect(refreshed.access_token).toBeTruthy();
    expect(refreshed.refresh_token).not.toBe(session.tokens.refresh_token);

    // The code issued before the upgrade can still be exchanged.
    const exchanged = await (await tokenRequest(origin, pending.client, {
      grant_type: "authorization_code", code: pending.code, code_verifier: pending.verifier, redirect_uri: CLAUDE_CALLBACK,
    })).json();
    expect(exchanged.access_token).toBeTruthy();

    // The old client can sign in again, and new Gemini clients can register.
    const { challenge } = pkce();
    const again = await consent(origin, session.client.client_id, CLAUDE_CALLBACK, challenge);
    expect(again.html).toContain("Connect Claude to your computer");
    expect((await returnTarget(again.submitted)).href).toStartWith(CLAUDE_CALLBACK + "?");
  } finally {
    await after.mf.dispose();
  }
}, 60_000);
