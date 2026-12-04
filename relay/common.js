// Small helpers shared by the entry Worker, the OAuth endpoints and the relay.

/** claude.ai's OAuth callback: the one redirect URI a claude.ai client may register. */
export const CLAUDE_CALLBACK = "https://claude.ai/api/mcp/auth_callback";

/**
 * Gemini's OAuth redirect URIs, as Google documents them for Connected Apps
 * (developers.google.com/connected-apps/mcp/oauth):
 * `https://oauth-redirect{,-sandbox,-test}.googleusercontent.com/{r,a}/*`.
 * The `*` is one path segment (Gemini uses `user_bound_custom-mcp-...`), so it
 * matches exactly one segment of URL-safe characters: no further path, query,
 * fragment, user info, port, or dot segments.
 */
const GEMINI_REDIRECT = /^https:\/\/oauth-redirect(?:-sandbox|-test)?\.googleusercontent\.com\/[ra]\/[A-Za-z0-9_~-][A-Za-z0-9._~-]{0,199}$/;

/** Which chat app a redirect URI belongs to: "claude", "gemini", or null if it is not allowed. */
export function redirectClient(uri) {
  if (uri === CLAUDE_CALLBACK) return "claude";
  if (typeof uri === "string" && GEMINI_REDIRECT.test(uri)) return "gemini";
  return null;
}

export const encoder = new TextEncoder();
export const decoder = new TextDecoder();

export function unauthorized(origin, error) {
  let challenge = `Bearer realm="clodex", resource_metadata="${origin}/.well-known/oauth-protected-resource/mcp"`;
  if (error) challenge += `, error="${error}"`;
  return new Response(JSON.stringify({ error: error || "unauthorized" }), {
    status: 401,
    headers: { "content-type": "application/json", "www-authenticate": challenge },
  });
}

export function jsonResponse(value, status = 200, headers = {}) {
  return new Response(JSON.stringify(value), {
    status,
    headers: { "content-type": "application/json", "cache-control": "no-store", ...headers },
  });
}

export function b64url(bytes) {
  let text = "";
  for (let i = 0; i < bytes.length; i++) text += String.fromCharCode(bytes[i]);
  return btoa(text).replaceAll("+", "-").replaceAll("/", "_").replace(/=+$/, "");
}

export function randomToken(bytes = 32) {
  return b64url(crypto.getRandomValues(new Uint8Array(bytes)));
}

export function hex(bytes) {
  let out = "";
  for (let i = 0; i < bytes.length; i++) out += bytes[i].toString(16).padStart(2, "0");
  return out;
}

/** SHA-256 of a string, as hex. Secrets are only ever stored this way. */
export async function sha256(text) {
  return hex(new Uint8Array(await crypto.subtle.digest("SHA-256", encoder.encode(text))));
}

export function sameSecret(a, b) {
  const x = encoder.encode(a);
  const y = encoder.encode(b);
  return x.length === y.length && crypto.subtle.timingSafeEqual(x, y);
}
