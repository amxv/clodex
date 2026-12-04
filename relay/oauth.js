// OAuth 2.1 for the clodex relay, kept small on purpose (no library): dynamic
// client registration pinned to an exact allowlist of redirect URIs (claude.ai's
// callback and Gemini's documented Google redirects), an authorize page that
// asks for the one-time pairing code clodex shows on the owner's computer,
// PKCE S256, opaque access and refresh tokens, and revocation.
//
// Each registered client belongs to one chat app ("claude" or "gemini"),
// decided by its redirect URIs. The relay tells clodex which app a tool call
// came from, and Gemini clients get the non-rotating refresh tokens Google
// requires.
//
// Every secret (client secrets, consent cookies, pairing codes, authorization
// codes, tokens) is stored only as a SHA-256 hash in the Durable Object's
// SQLite database. SQL calls are synchronous, so a check-then-delete runs
// without interleaving: codes and pairing codes are single use.

import { CLAUDE_CALLBACK, b64url, encoder, jsonResponse, randomToken, redirectClient, sameSecret, sha256 } from "./common.js";

const ACCESS_TTL_MS = 60 * 60 * 1000;
const REFRESH_TTL_MS = 30 * 24 * 60 * 60 * 1000;
/** A rotated refresh token keeps working this long, for concurrent refreshes. */
const REFRESH_GRACE_MS = 60 * 1000;
const CODE_TTL_MS = 5 * 60 * 1000;
const CONSENT_TTL_MS = 10 * 60 * 1000;
export const PAIRING_TTL_MS = 10 * 60 * 1000;
const PAIRING_MAX_FAILURES = 5;
const UNUSED_CLIENT_TTL_MS = 24 * 60 * 60 * 1000;
const MAX_UNUSED_CLIENTS = 100;
const MAX_REDIRECT_URIS = 8;
const CONSENT_COOKIE = "__Host-clodex-consent";
const PAIRING_ALPHABET = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";

export const SCHEMA = `
CREATE TABLE IF NOT EXISTS clients (id TEXT PRIMARY KEY, secret_hash TEXT, name TEXT, created INTEGER NOT NULL, used INTEGER NOT NULL DEFAULT 0, redirect_uris TEXT, app TEXT);
CREATE TABLE IF NOT EXISTS consents (handle TEXT PRIMARY KEY, binding_hash TEXT NOT NULL, client_id TEXT NOT NULL, challenge TEXT NOT NULL, state TEXT, resource TEXT, expires INTEGER NOT NULL, redirect_uri TEXT);
CREATE TABLE IF NOT EXISTS codes (hash TEXT PRIMARY KEY, client_id TEXT NOT NULL, challenge TEXT NOT NULL, resource TEXT, grant_id TEXT NOT NULL, expires INTEGER NOT NULL, redirect_uri TEXT);
CREATE TABLE IF NOT EXISTS tokens (hash TEXT PRIMARY KEY, kind TEXT NOT NULL, client_id TEXT NOT NULL, grant_id TEXT NOT NULL, expires INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS pairing (id INTEGER PRIMARY KEY CHECK (id = 1), hash TEXT NOT NULL, expires INTEGER NOT NULL, failures INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
`;

/**
 * Columns added after the first release. Rows from before them have NULLs,
 * which mean what every client was then: claude.ai with its one callback.
 */
const SCHEMA_VERSION = "2";
const UPGRADES = [
  "ALTER TABLE clients ADD COLUMN redirect_uris TEXT",
  "ALTER TABLE clients ADD COLUMN app TEXT",
  "ALTER TABLE consents ADD COLUMN redirect_uri TEXT",
  "ALTER TABLE codes ADD COLUMN redirect_uri TEXT",
];

/** Bring an older relay database up to date. Cheap after the first run: one read. */
export function migrate(sql) {
  if (first(sql, "SELECT value FROM meta WHERE key = 'schema'")?.value === SCHEMA_VERSION) return;
  for (const statement of UPGRADES) {
    try {
      sql.exec(statement);
    } catch {
      // The column exists already (a database created with the current SCHEMA).
    }
  }
  sql.exec("INSERT OR REPLACE INTO meta (key, value) VALUES ('schema', ?)", SCHEMA_VERSION);
}

/** A client row's chat app and redirect URIs (rows from before 0.4 are claude.ai's). */
function clientApp(row) {
  return row.app ?? "claude";
}

function clientRedirects(row) {
  return row.redirect_uris ? JSON.parse(row.redirect_uris) : [CLAUDE_CALLBACK];
}

function oauthError(error, description, status = 400) {
  return jsonResponse({ error, error_description: description }, status);
}

function first(sql, query, ...args) {
  return sql.exec(query, ...args).toArray()[0];
}

// ---------------------------------------------------------------- tokens

/**
 * The chat app ("claude" or "gemini") a live access token was issued to, or
 * null if the token is not a live access token. Used on every MCP request.
 */
export async function accessApp(sql, token) {
  if (!token || token.length > 200) return null;
  const hash = await sha256(token);
  const row = first(sql,
    "SELECT tokens.expires, clients.app FROM tokens LEFT JOIN clients ON clients.id = tokens.client_id WHERE tokens.hash = ? AND tokens.kind = 'access'",
    hash);
  if (!row || row.expires <= Date.now()) return null;
  return row.app ?? "claude";
}

/**
 * Issue a new access token and a new refresh token, or, with `keepRefresh`,
 * a new access token while the refresh token the client sent stays the same
 * and lives another REFRESH_TTL_MS (Google's "persistent linking").
 */
async function issueTokens(sql, clientId, grantId, keepRefresh = null) {
  const now = Date.now();
  sql.exec("DELETE FROM tokens WHERE expires < ?", now);
  sql.exec("DELETE FROM codes WHERE expires < ?", now);
  sql.exec("DELETE FROM consents WHERE expires < ?", now);
  const access = randomToken();
  sql.exec("INSERT INTO tokens (hash, kind, client_id, grant_id, expires) VALUES (?, 'access', ?, ?, ?)",
    await sha256(access), clientId, grantId, now + ACCESS_TTL_MS);
  let refresh;
  if (keepRefresh) {
    refresh = keepRefresh.token;
    sql.exec("UPDATE tokens SET expires = ? WHERE hash = ?", now + REFRESH_TTL_MS, keepRefresh.hash);
  } else {
    refresh = randomToken();
    sql.exec("INSERT INTO tokens (hash, kind, client_id, grant_id, expires) VALUES (?, 'refresh', ?, ?, ?)",
      await sha256(refresh), clientId, grantId, now + REFRESH_TTL_MS);
  }
  return jsonResponse({
    access_token: access,
    token_type: "Bearer",
    expires_in: ACCESS_TTL_MS / 1000,
    refresh_token: refresh,
  });
}

// ---------------------------------------------------------------- registration

export async function register(sql, request) {
  if (request.method !== "POST") return new Response(null, { status: 405, headers: { allow: "POST" } });
  let meta;
  try {
    meta = await request.json();
  } catch {
    return oauthError("invalid_client_metadata", "Body must be JSON.");
  }
  // Every redirect URI must be on the allowlist, and all of one chat app.
  const uris = meta?.redirect_uris;
  const apps = Array.isArray(uris) && uris.length >= 1 && uris.length <= MAX_REDIRECT_URIS && new Set(uris).size === uris.length
    ? new Set(uris.map(redirectClient))
    : null;
  if (!apps || apps.has(null) || apps.size !== 1) {
    return oauthError("invalid_redirect_uri", "Only claude.ai's callback or Gemini's Google redirect addresses can register.");
  }
  const [app] = apps;
  const grants = meta.grant_types ?? ["authorization_code", "refresh_token"];
  if (!Array.isArray(grants) || grants.some(g => g !== "authorization_code" && g !== "refresh_token")) {
    return oauthError("invalid_client_metadata", "Unsupported grant_types.");
  }
  const responses = meta.response_types ?? ["code"];
  if (!Array.isArray(responses) || responses.some(r => r !== "code")) {
    return oauthError("invalid_client_metadata", "Unsupported response_types.");
  }
  const method = meta.token_endpoint_auth_method ?? "client_secret_basic";
  if (!["none", "client_secret_post", "client_secret_basic"].includes(method)) {
    return oauthError("invalid_client_metadata", "Unsupported token_endpoint_auth_method.");
  }
  const now = Date.now();
  sql.exec("DELETE FROM clients WHERE used = 0 AND created < ?", now - UNUSED_CLIENT_TTL_MS);
  if (first(sql, "SELECT COUNT(*) AS n FROM clients WHERE used = 0").n >= MAX_UNUSED_CLIENTS) {
    return oauthError("temporarily_unavailable", "Too many pending registrations; try again later.", 429);
  }
  const id = "clodex-" + randomToken(16);
  const secret = method === "none" ? null : randomToken();
  const name = typeof meta.client_name === "string" ? meta.client_name.slice(0, 100) : null;
  sql.exec("INSERT INTO clients (id, secret_hash, name, created, redirect_uris, app) VALUES (?, ?, ?, ?, ?, ?)",
    id, secret && await sha256(secret), name, now, JSON.stringify(uris), app);
  const body = {
    client_id: id,
    client_id_issued_at: Math.floor(now / 1000),
    redirect_uris: uris,
    grant_types: grants,
    response_types: ["code"],
    token_endpoint_auth_method: method,
  };
  if (name) body.client_name = name;
  if (secret) {
    body.client_secret = secret;
    body.client_secret_expires_at = 0;
  }
  return jsonResponse(body, 201);
}

// ---------------------------------------------------------------- pairing codes

function normalizeCode(code) {
  return String(code ?? "").toUpperCase().replace(/[^0-9A-Z]/g, "").replaceAll("O", "0").replace(/[IL]/g, "1");
}

/** A fresh one-time pairing code; it replaces any earlier one. */
export async function newPairingCode(sql) {
  const bytes = crypto.getRandomValues(new Uint8Array(12));
  let code = "";
  for (const b of bytes) code += PAIRING_ALPHABET[b & 31];
  sql.exec("INSERT OR REPLACE INTO pairing (id, hash, expires, failures) VALUES (1, ?, ?, 0)",
    await sha256(code), Date.now() + PAIRING_TTL_MS);
  return code.slice(0, 4) + "-" + code.slice(4, 8) + "-" + code.slice(8);
}

/** "ok", or why the code was refused. A correct code works once. */
async function consumePairingCode(sql, supplied) {
  const normalized = normalizeCode(supplied);
  const hash = normalized.length === 12 ? await sha256(normalized) : "";
  const row = first(sql, "SELECT hash, expires, failures FROM pairing WHERE id = 1");
  if (!row || row.expires < Date.now()) {
    sql.exec("DELETE FROM pairing");
    return "expired";
  }
  if (hash && sameSecret(hash, row.hash)) {
    sql.exec("DELETE FROM pairing");
    return "ok";
  }
  if (row.failures + 1 >= PAIRING_MAX_FAILURES) {
    sql.exec("DELETE FROM pairing");
    return "locked";
  }
  sql.exec("UPDATE pairing SET failures = failures + 1 WHERE id = 1");
  return "wrong";
}

// ---------------------------------------------------------------- authorize

const PAGE_HEADERS = {
  "content-type": "text/html; charset=utf-8",
  "cache-control": "no-store",
  // `same-origin` keeps the form's Origin header (claude.ai's flow broke with no-referrer).
  "referrer-policy": "same-origin",
  "x-frame-options": "DENY",
  "x-content-type-options": "nosniff",
  // The pairing form only ever posts to the relay itself (see returnPage).
  "content-security-policy":
    "default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'",
};

const APP_NAMES = { claude: { model: "Claude", site: "claude.ai" }, gemini: { model: "Gemini", site: "Gemini" } };

function escapeHtml(text) {
  return String(text).replace(/[&<>"']/g, c => `&#${c.charCodeAt(0)};`);
}

function page(title, body, status = 200, extraHeaders = {}) {
  const html = `<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>${title}</title>
<style>body{font:16px/1.5 system-ui,sans-serif;max-width:30rem;margin:12vh auto;padding:0 1.25rem;color:#1d1d1f}h1{font-size:1.35rem}input{font:600 1.3rem ui-monospace,monospace;letter-spacing:.08em;padding:.5rem .6rem;width:100%;box-sizing:border-box;text-transform:uppercase}button{font:inherit;margin-top:1rem;padding:.55rem 1.3rem;border-radius:.5rem;border:0;background:#1d1d1f;color:#fff;cursor:pointer}.err{color:#b3261e}.muted{color:#6e6e73;font-size:.9rem}code{font-size:.95em}@media(prefers-color-scheme:dark){body{background:#111;color:#eee}button{background:#eee;color:#111}.muted{color:#999}}</style>
${body}</html>`;
  return new Response(html, { status, headers: { ...PAGE_HEADERS, ...extraHeaders } });
}

function pairingForm(handle, app, error) {
  return `<h1>Connect ${APP_NAMES[app].model} to your computer</h1>
<p>Enter the pairing code clodex shows on your computer. Run <code>clodex pair</code> in a terminal, or choose <b>Connect claude.ai or Gemini</b> in the clodex menu bar.</p>
${error ? `<p class="err">${escapeHtml(error)}</p>` : ""}
<form method="post" action="/authorize">
<input type="hidden" name="handle" value="${escapeHtml(handle)}">
<label for="code">Pairing code</label>
<input id="code" name="code" required autocomplete="one-time-code" autocapitalize="characters" spellcheck="false" placeholder="XXXX-XXXX-XXXX" autofocus>
<button type="submit">Connect</button>
</form>
<p class="muted">Only someone at your computer can see this code. It works once and expires after 10 minutes.</p>`;
}

function badRequest(message) {
  return page("clodex", `<h1>This sign-in link is not valid</h1><p>${escapeHtml(message)}</p><p>Start again from the clodex connector in claude.ai or Gemini settings.</p>`, 400);
}

function resourceAllowed(resource, origin) {
  return resource === null || resource === origin + "/mcp" || resource === origin || resource === origin + "/";
}

export async function authorizePage(sql, request, origin) {
  const params = new URL(request.url).searchParams;
  const clientId = params.get("client_id");
  const client = clientId && first(sql, "SELECT id, redirect_uris, app FROM clients WHERE id = ?", clientId);
  if (!client) return badRequest("Unknown client. The chat app may need to connect again.");
  const redirectUri = params.get("redirect_uri");
  if (!clientRedirects(client).includes(redirectUri)) return badRequest("Unexpected redirect address.");
  if (params.get("response_type") !== "code") return badRequest("Unsupported response type.");
  const challenge = params.get("code_challenge") ?? "";
  if (params.get("code_challenge_method") !== "S256" || !/^[A-Za-z0-9_-]{43}$/.test(challenge)) {
    return badRequest("PKCE with S256 is required.");
  }
  const resource = params.get("resource");
  if (!resourceAllowed(resource, origin)) return badRequest("Unexpected resource.");
  const handle = randomToken(16);
  const binding = randomToken();
  sql.exec("DELETE FROM consents WHERE expires < ?", Date.now());
  sql.exec("INSERT INTO consents (handle, binding_hash, client_id, challenge, state, resource, expires, redirect_uri) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    handle, await sha256(binding), clientId, challenge, params.get("state"), resource, Date.now() + CONSENT_TTL_MS, redirectUri);
  return page("Connect clodex", pairingForm(handle, clientApp(client)), 200, {
    "set-cookie": `${CONSENT_COOKIE}=${binding}; Path=/; Secure; HttpOnly; SameSite=Lax; Max-Age=${CONSENT_TTL_MS / 1000}`,
  });
}

function cookie(request, name) {
  for (const part of (request.headers.get("cookie") ?? "").split(";")) {
    const [key, ...rest] = part.trim().split("=");
    if (key === name) return rest.join("=");
  }
  return "";
}

export async function authorizeSubmit(sql, request, origin) {
  // A form post from our own page carries our Origin; some browsers send
  // `null` or nothing. Anything else is a cross-site post.
  const from = request.headers.get("origin");
  if (from && from !== "null" && from !== origin) return new Response("Cross-site request refused", { status: 403 });
  let form;
  try {
    form = await request.formData();
  } catch {
    return badRequest("The form could not be read.");
  }
  const handle = String(form.get("handle") ?? "");
  const consent = first(sql,
    "SELECT consents.*, clients.app FROM consents LEFT JOIN clients ON clients.id = consents.client_id WHERE consents.handle = ?", handle);
  if (!consent || consent.expires < Date.now()) {
    return badRequest("This page expired. Connect again from the chat app.");
  }
  const binding = cookie(request, CONSENT_COOKIE);
  if (!binding || !sameSecret(await sha256(binding), consent.binding_hash)) {
    return badRequest("This page was opened in another browser. Connect again from the chat app.");
  }
  const redirectUri = consent.redirect_uri ?? CLAUDE_CALLBACK;
  const verdict = await consumePairingCode(sql, form.get("code"));
  if (verdict !== "ok") {
    const message = {
      wrong: "That code is not right. Check it and try again.",
      expired: "No pairing code is waiting, or it expired. Get a new one with `clodex pair` and enter it here.",
      locked: "Too many wrong codes, so this code no longer works. Get a new one with `clodex pair`.",
    }[verdict];
    return page("Connect clodex", pairingForm(handle, clientApp(consent), message), 403);
  }
  sql.exec("DELETE FROM consents WHERE handle = ?", handle);
  sql.exec("UPDATE clients SET used = 1 WHERE id = ?", consent.client_id);
  const code = randomToken();
  sql.exec("INSERT INTO codes (hash, client_id, challenge, resource, grant_id, expires, redirect_uri) VALUES (?, ?, ?, ?, ?, ?, ?)",
    await sha256(code), consent.client_id, consent.challenge, consent.resource, randomToken(12), Date.now() + CODE_TTL_MS, redirectUri);
  const target = new URL(redirectUri);
  target.searchParams.set("code", code);
  if (consent.state !== null) target.searchParams.set("state", consent.state);
  target.searchParams.set("iss", origin);
  return returnPage(target.toString(), clientApp(consent));
}

/**
 * Send the browser back to the chat app with its code. A plain page that
 * forwards itself, not a redirect of the form post: Chrome applies the form's
 * `form-action` CSP to every hop of a redirect after a form submission, and
 * Google's redirect address forwards on to other Google addresses, which that
 * CSP (rightly) does not list. A page's own navigation is not bound by it.
 */
function returnPage(target, app) {
  const name = APP_NAMES[app].site;
  const href = escapeHtml(target);
  return page("Connected", `<meta http-equiv="refresh" content="0;url=${href}">
<h1>Connected</h1>
<p>Returning you to ${name}. If nothing happens, <a id="continue" href="${href}">continue to ${name}</a>.</p>`, 200, {
    "set-cookie": `${CONSENT_COOKIE}=; Path=/; Secure; HttpOnly; SameSite=Lax; Max-Age=0`,
  });
}

// ---------------------------------------------------------------- token

async function authenticateClient(sql, request, form) {
  let id = form.get("client_id");
  let secret = form.get("client_secret");
  const header = request.headers.get("authorization") ?? "";
  if (header.startsWith("Basic ")) {
    try {
      const [user, ...rest] = atob(header.slice(6)).split(":");
      id = decodeURIComponent(user);
      secret = decodeURIComponent(rest.join(":"));
    } catch {
      return null;
    }
  }
  if (!id) return null;
  const client = first(sql, "SELECT id, secret_hash, app FROM clients WHERE id = ?", id);
  if (!client) return null;
  if (client.secret_hash) {
    if (!secret || !sameSecret(await sha256(secret), client.secret_hash)) return null;
  }
  return client;
}

async function pkceMatches(verifier, challenge) {
  if (!/^[A-Za-z0-9._~-]{43,128}$/.test(verifier)) return false;
  const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", encoder.encode(verifier)));
  return sameSecret(b64url(digest), challenge);
}

export async function token(sql, request, origin) {
  if (request.method !== "POST") return new Response(null, { status: 405, headers: { allow: "POST" } });
  let form;
  try {
    form = await request.formData();
  } catch {
    return oauthError("invalid_request", "Expected a form body.");
  }
  const client = await authenticateClient(sql, request, form);
  if (!client) return oauthError("invalid_client", "Unknown client or wrong credentials.", 401);
  const clientId = client.id;
  const grant = form.get("grant_type");
  if (grant === "authorization_code") {
    const code = String(form.get("code") ?? "");
    const hash = await sha256(code);
    const row = first(sql, "SELECT * FROM codes WHERE hash = ?", hash);
    sql.exec("DELETE FROM codes WHERE hash = ?", hash);
    if (!row || row.expires < Date.now() || row.client_id !== clientId) {
      return oauthError("invalid_grant", "The authorization code is invalid, expired or already used.");
    }
    const redirect = form.get("redirect_uri");
    if (redirect !== null && redirect !== (row.redirect_uri ?? CLAUDE_CALLBACK)) return oauthError("invalid_grant", "redirect_uri does not match.");
    const resource = form.get("resource");
    if (resource !== null && !resourceAllowed(resource, origin)) return oauthError("invalid_target", "Unexpected resource.");
    if (!await pkceMatches(String(form.get("code_verifier") ?? ""), row.challenge)) {
      return oauthError("invalid_grant", "PKCE verification failed.");
    }
    return issueTokens(sql, clientId, row.grant_id);
  }
  if (grant === "refresh_token") {
    const supplied = String(form.get("refresh_token") ?? "");
    const hash = await sha256(supplied);
    const row = first(sql, "SELECT * FROM tokens WHERE hash = ? AND kind = 'refresh'", hash);
    if (!row || row.expires < Date.now() || row.client_id !== clientId) {
      return oauthError("invalid_grant", "The refresh token is invalid or expired.");
    }
    // Google requires that a refresh does not rotate the refresh token
    // (developers.google.com/connected-apps/mcp/oauth, "Refresh"). claude.ai's
    // rotate, with a short grace period for concurrent refreshes.
    if (clientApp(client) === "gemini") return issueTokens(sql, clientId, row.grant_id, { token: supplied, hash });
    sql.exec("UPDATE tokens SET expires = MIN(expires, ?) WHERE hash = ?", Date.now() + REFRESH_GRACE_MS, hash);
    return issueTokens(sql, clientId, row.grant_id);
  }
  return oauthError("unsupported_grant_type", "Use authorization_code or refresh_token.");
}

/** RFC 7009: always 200, whether or not the token existed. */
export async function revoke(sql, request) {
  if (request.method !== "POST") return new Response(null, { status: 405, headers: { allow: "POST" } });
  let form;
  try {
    form = await request.formData();
  } catch {
    return oauthError("invalid_request", "Expected a form body.");
  }
  const client = await authenticateClient(sql, request, form);
  if (!client) return oauthError("invalid_client", "Unknown client or wrong credentials.", 401);
  const row = first(sql, "SELECT grant_id, client_id FROM tokens WHERE hash = ?", await sha256(String(form.get("token") ?? "")));
  if (row && row.client_id === client.id) sql.exec("DELETE FROM tokens WHERE grant_id = ?", row.grant_id);
  return new Response(null, { status: 200 });
}

/** `clodex disconnect`: forget every client, grant, token and pending code. */
export function revokeEverything(sql) {
  const grants = first(sql, "SELECT COUNT(DISTINCT grant_id) AS n FROM tokens WHERE kind = 'refresh' AND expires > ?", Date.now()).n;
  for (const table of ["tokens", "codes", "consents", "clients", "pairing"]) sql.exec(`DELETE FROM ${table}`);
  return grants;
}

export function liveGrants(sql) {
  return first(sql, "SELECT COUNT(DISTINCT grant_id) AS n FROM tokens WHERE kind = 'refresh' AND expires > ?", Date.now()).n;
}
