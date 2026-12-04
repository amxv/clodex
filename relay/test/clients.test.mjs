// One relay serves claude.ai and Gemini: which redirect URIs may register,
// sign-in for each, which chat app each MCP request is tagged with, refresh
// behaviour per app, and the answers given while clodex is off.

import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import {
  CLAUDE_CALLBACK, GEMINI_REDIRECT, authorizeUrl, connectDevice, consent, device, mcp, pkce, register,
  http, returnTarget, signIn, startRelay, tokenRequest,
} from "./harness.mjs";

let relay;
let origin;

beforeAll(async () => {
  relay = await startRelay();
  origin = relay.origin;
}, 60_000);

afterAll(async () => {
  await relay?.mf.dispose();
});

describe("dynamic client registration", () => {
  // Google's documented list (developers.google.com/connected-apps/mcp/oauth).
  const documented = [
    "https://oauth-redirect.googleusercontent.com/r/",
    "https://oauth-redirect-sandbox.googleusercontent.com/r/",
    "https://oauth-redirect-test.googleusercontent.com/r/",
    "https://oauth-redirect.googleusercontent.com/a/",
    "https://oauth-redirect-sandbox.googleusercontent.com/a/",
    "https://oauth-redirect-test.googleusercontent.com/a/",
  ];

  test("accepts claude.ai's callback and each Google redirect Google documents", async () => {
    for (const uri of [CLAUDE_CALLBACK, GEMINI_REDIRECT, ...documented.map(prefix => prefix + "user_bound_custom-mcp-42-x_y_z")]) {
      const response = await register(origin, { redirect_uris: [uri] });
      expect(response.status, uri).toBe(201);
      expect((await response.json()).redirect_uris).toEqual([uri]);
    }
  });

  test("accepts several Google redirects in one registration", async () => {
    const uris = [GEMINI_REDIRECT, GEMINI_REDIRECT.replace("oauth-redirect.", "oauth-redirect-sandbox.")];
    const response = await register(origin, { redirect_uris: uris });
    expect(response.status).toBe(201);
    expect((await response.json()).redirect_uris).toEqual(uris);
  });

  test("refuses everything else", async () => {
    const refused = [
      [],
      [CLAUDE_CALLBACK, GEMINI_REDIRECT],
      [GEMINI_REDIRECT, GEMINI_REDIRECT],
      Array.from({ length: 9 }, (_, i) => `${GEMINI_REDIRECT}${i}`),
      ["http://127.0.0.1:8080/callback"],
      ["http://localhost/callback"],
      ["https://localhost/callback"],
      ["https://claude.ai/api/mcp/auth_callback/"],
      ["https://claude.ai/api/mcp/auth_callback?x=1"],
      ["http://oauth-redirect.googleusercontent.com/r/abc"],
      ["https://oauth-redirect.googleusercontent.com/r/"],
      ["https://oauth-redirect.googleusercontent.com/r/.."],
      ["https://oauth-redirect.googleusercontent.com/r/./x"],
      ["https://oauth-redirect.googleusercontent.com/r/abc/def"],
      ["https://oauth-redirect.googleusercontent.com/r/abc?next=https://evil.example"],
      ["https://oauth-redirect.googleusercontent.com/r/abc#x"],
      ["https://oauth-redirect.googleusercontent.com:8443/r/abc"],
      ["https://evil@oauth-redirect.googleusercontent.com/r/abc"],
      ["https://oauth-redirect.googleusercontent.com.evil.example/r/abc"],
      ["https://evil.oauth-redirect.googleusercontent.com/r/abc"],
      ["https://oauth-redirect-staging.googleusercontent.com/r/abc"],
      ["https://oauth-redirect.googleusercontent.com/x/abc"],
      ["https://oauth-redirect.googleusercontent.com/R/abc"],
      ["https://OAUTH-REDIRECT.googleusercontent.com/r/abc"],
      ["https://oauth-redirect.googleusercontent.com/r/abc%2Fdef"],
      ["https://www.google.com/r/abc"],
      [42],
    ];
    for (const redirect_uris of refused) {
      const response = await register(origin, { redirect_uris });
      expect(response.status, JSON.stringify(redirect_uris)).toBe(400);
      expect((await response.json()).error).toBe("invalid_redirect_uri");
    }
    for (const body of [{}, { redirect_uris: GEMINI_REDIRECT }, { redirect_uris: null }]) {
      expect((await register(origin, body)).status).toBe(400);
    }
  });
});

describe("Gemini sign-in", () => {
  test("pairs, redirects to the registered Google address and exchanges the code", async () => {
    const client = await (await register(origin, { redirect_uris: [GEMINI_REDIRECT], token_endpoint_auth_method: "client_secret_post" })).json();
    expect(client.client_secret).toBeTruthy();
    const { verifier, challenge } = pkce();
    const { page, html, submitted } = await consent(origin, client.client_id, GEMINI_REDIRECT, challenge);
    expect(html).toContain("Connect Gemini to your computer");
    const csp = page.headers.get("content-security-policy");
    expect(csp).toContain("form-action 'self';");
    expect(csp).not.toContain("claude.ai");
    // A page that forwards itself, so Chrome's form-action CSP does not stop Google's onward redirects.
    expect(submitted.status).toBe(200);
    expect(submitted.headers.get("content-security-policy")).toContain("form-action 'self';");
    expect(submitted.headers.get("set-cookie")).toContain("Max-Age=0");
    const location = await returnTarget(submitted);
    expect(location.origin + location.pathname).toBe(GEMINI_REDIRECT);
    expect(location.searchParams.get("state")).toBe("s");
    expect(location.searchParams.get("iss")).toBe(origin);
    const code = location.searchParams.get("code");

    // The code is bound to the redirect URI used to get it.
    const elsewhere = await tokenRequest(origin, client, {
      grant_type: "authorization_code", code, code_verifier: verifier,
      redirect_uri: GEMINI_REDIRECT.replace("oauth-redirect.", "oauth-redirect-sandbox."),
    });
    expect((await elsewhere.json()).error).toBe("invalid_grant");

    // That attempt used the code up; sign in again for a real exchange.
    const again = await consent(origin, client.client_id, GEMINI_REDIRECT, challenge);
    const code2 = (await returnTarget(again.submitted)).searchParams.get("code");
    const tokens = await (await tokenRequest(origin, client, {
      grant_type: "authorization_code", code: code2, code_verifier: verifier, redirect_uri: GEMINI_REDIRECT,
    })).json();
    expect(tokens.token_type).toBe("Bearer");
    expect(tokens.refresh_token).toBeTruthy();
  });

  test("refuses a redirect address the client did not register", async () => {
    const client = await (await register(origin, { redirect_uris: [GEMINI_REDIRECT] })).json();
    const { challenge } = pkce();
    for (const uri of [CLAUDE_CALLBACK, GEMINI_REDIRECT + "x", GEMINI_REDIRECT.replace("/r/", "/a/")]) {
      const page = await http(authorizeUrl(origin, client.client_id, uri, challenge));
      expect(page.status, uri).toBe(400);
    }
    // And a claude.ai client cannot be sent to Google.
    const claude = await (await register(origin, { redirect_uris: [CLAUDE_CALLBACK] })).json();
    expect((await http(authorizeUrl(origin, claude.client_id, GEMINI_REDIRECT, challenge))).status).toBe(400);
  });

  test("claude.ai's page names Claude, and its form posts only to the relay", async () => {
    const client = await (await register(origin, { redirect_uris: [CLAUDE_CALLBACK] })).json();
    const { challenge } = pkce();
    const page = await http(authorizeUrl(origin, client.client_id, CLAUDE_CALLBACK, challenge));
    expect(await page.text()).toContain("Connect Claude to your computer");
    expect(page.headers.get("content-security-policy")).toContain("form-action 'self';");
  });
});

describe("refresh tokens", () => {
  test("Gemini keeps its refresh token (Google's persistent linking)", async () => {
    const { client, tokens } = await signIn(origin, { redirectUri: GEMINI_REDIRECT, authMethod: "client_secret_basic" });
    for (let i = 0; i < 3; i++) {
      const refreshed = await (await tokenRequest(origin, client, { grant_type: "refresh_token", refresh_token: tokens.refresh_token })).json();
      expect(refreshed.refresh_token).toBe(tokens.refresh_token);
      expect(refreshed.access_token).not.toBe(tokens.access_token);
    }
  });

  test("claude.ai's refresh token rotates", async () => {
    const { client, tokens } = await signIn(origin);
    const refreshed = await (await tokenRequest(origin, client, { grant_type: "refresh_token", refresh_token: tokens.refresh_token })).json();
    expect(refreshed.refresh_token).toBeTruthy();
    expect(refreshed.refresh_token).not.toBe(tokens.refresh_token);
  });

  test("revoking a Gemini refresh token ends the grant", async () => {
    const { client, tokens } = await signIn(origin, { redirectUri: GEMINI_REDIRECT, authMethod: "client_secret_post" });
    const revoked = await http(`${origin}/revoke`, {
      method: "POST",
      body: new URLSearchParams({ token: tokens.refresh_token, client_id: client.client_id, client_secret: client.client_secret }),
    });
    expect(revoked.status).toBe(200);
    const refreshed = await tokenRequest(origin, client, { grant_type: "refresh_token", refresh_token: tokens.refresh_token });
    expect((await refreshed.json()).error).toBe("invalid_grant");
    expect((await mcp(origin, tokens.access_token, { jsonrpc: "2.0", id: 1, method: "ping" })).status).toBe(401);
  });
});

describe("MCP requests", () => {
  let gemini;
  let claude;

  beforeAll(async () => {
    gemini = (await signIn(origin, { redirectUri: GEMINI_REDIRECT, authMethod: "client_secret_post" })).tokens.access_token;
    claude = (await signIn(origin)).tokens.access_token;
  }, 30_000);

  test("while clodex is off, both apps get the snapshot handshake and the off message", async () => {
    const snapshot = {
      clodex_version: "9.9.9",
      modern: { "server/discover": { modern: true }, "tools/list": { tools: [{ name: "Bash" }] } },
      legacy: {
        initialize: { protocolVersion: "2025-11-25", capabilities: { tools: {} }, serverInfo: { name: "clodex" }, instructions: "hi" },
        "tools/list": { tools: [{ name: "Bash", annotations: { destructiveHint: true } }] },
      },
      legacy_versions: ["2025-03-26", "2025-06-18", "2025-11-25"],
    };
    expect((await device(origin, "/device/snapshot", { body: JSON.stringify(snapshot) })).status).toBe(204);
    for (const token of [gemini, claude]) {
      const init = await (await mcp(origin, token, {
        jsonrpc: "2.0", id: 1, method: "initialize",
        params: { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "Google", version: "1" } },
      }, { "user-agent": "Google" })).json();
      expect(init.result.protocolVersion).toBe("2025-06-18");
      expect(init.result.instructions).toBe("hi");
      const initialized = await mcp(origin, token, { jsonrpc: "2.0", method: "notifications/initialized" }, { "mcp-protocol-version": "2025-06-18" });
      expect(initialized.status).toBe(202);
      const list = await (await mcp(origin, token, { jsonrpc: "2.0", id: 2, method: "tools/list" }, { "mcp-protocol-version": "2025-06-18" })).json();
      expect(list.result.tools[0].annotations.destructiveHint).toBe(true);
      const call = await (await mcp(origin, token, {
        jsonrpc: "2.0", id: 3, method: "tools/call", params: { name: "Bash", arguments: { command: "date" } },
      }, { "mcp-protocol-version": "2025-06-18" })).json();
      expect(call.result.isError).toBe(true);
      expect(call.result.content[0].text).toContain("clodex is off");
    }
  });

  test("tells clodex which app each request came from, and ignores a client's own claim", async () => {
    const link = await connectDevice(relay);
    try {
      for (const [token, app] of [[gemini, "gemini"], [claude, "claude"]]) {
        const before = link.frames.length;
        const response = mcp(origin, token, { jsonrpc: "2.0", id: 7, method: "tools/list" }, { "x-clodex-client": "claude", "user-agent": "Google" });
        const call = await link.nextCall(before);
        expect(call.headers["x-clodex-client"]).toBe(app);
        link.reply(call.id, { jsonrpc: "2.0", id: 7, result: { tools: [] } });
        expect((await (await response).json()).result.tools).toEqual([]);
      }
    } finally {
      link.socket.close();
    }
  });

  test("a GET on /mcp is 405 (no server-to-client stream), with or without a token", async () => {
    expect((await http(`${origin}/mcp`)).status).toBe(405);
    expect((await http(`${origin}/mcp`, { headers: { authorization: `Bearer ${gemini}` } })).status).toBe(405);
  });
});

describe("discovery Gemini reads", () => {
  test("authorization server metadata has every field Google requires, with HTTP 200", async () => {
    const response = await http(`${origin}/.well-known/oauth-authorization-server`);
    expect(response.status).toBe(200);
    const meta = await response.json();
    expect(meta.authorization_endpoint).toBe(`${origin}/authorize`);
    expect(meta.token_endpoint).toBe(`${origin}/token`);
    expect(meta.registration_endpoint).toBe(`${origin}/register`);
    expect(meta.response_types_supported).toContain("code");
    expect(meta.grant_types_supported).toEqual(["authorization_code", "refresh_token"]);
    expect(meta.code_challenge_methods_supported).toEqual(["S256"]);
  });

  test("protected resource metadata names this exact origin", async () => {
    for (const path of ["/.well-known/oauth-protected-resource", "/.well-known/oauth-protected-resource/mcp"]) {
      const meta = await (await http(origin + path)).json();
      expect(meta.resource).toBe(`${origin}/mcp`);
      expect(meta.authorization_servers).toEqual([origin]);
    }
    const challenge = (await http(`${origin}/mcp`, { method: "POST", body: "{}" })).headers.get("www-authenticate");
    expect(challenge).toContain(`resource_metadata="${origin}/.well-known/oauth-protected-resource/mcp"`);
  });
});
