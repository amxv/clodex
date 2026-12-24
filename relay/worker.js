// clodex relay: the entry Worker.
//
// It stays deliberately thin so every request fits the Workers Free plan's
// 10 ms CPU budget: it answers the static OAuth discovery documents, turns
// away MCP requests that carry no bearer token, and hands everything else,
// unparsed, to the one Durable Object that holds the state.
//
// Bindings (set by `clodex setup`): RELAY (Durable Object namespace),
// ORIGIN (https://<name>.<subdomain>.workers.dev), DEVICE_SECRET (secret).

import { Relay } from "./relay.js";
import { unauthorized } from "./common.js";

export { Relay };

const STATE_PATHS = new Set(["/mcp", "/register", "/authorize", "/token", "/revoke"]);
/** A one-time upload link: 32 random bytes, base64url (see upload.js). */
const UPLOAD_PATH = /^\/upload\/[A-Za-z0-9_-]{43}$/;

function json(value) {
  return new Response(JSON.stringify(value), {
    headers: {
      "content-type": "application/json",
      "cache-control": "public, max-age=300",
      "access-control-allow-origin": "*",
    },
  });
}

function wellKnown(path, origin) {
  if (path === "/.well-known/oauth-protected-resource" || path === "/.well-known/oauth-protected-resource/mcp") {
    return json({
      resource: origin + "/mcp",
      authorization_servers: [origin],
      bearer_methods_supported: ["header"],
      resource_name: "clodex",
    });
  }
  if (path === "/.well-known/oauth-authorization-server" || path === "/.well-known/oauth-authorization-server/mcp") {
    return json({
      issuer: origin,
      authorization_endpoint: origin + "/authorize",
      token_endpoint: origin + "/token",
      registration_endpoint: origin + "/register",
      revocation_endpoint: origin + "/revoke",
      response_types_supported: ["code"],
      response_modes_supported: ["query"],
      grant_types_supported: ["authorization_code", "refresh_token"],
      code_challenge_methods_supported: ["S256"],
      token_endpoint_auth_methods_supported: ["none", "client_secret_post", "client_secret_basic"],
      revocation_endpoint_auth_methods_supported: ["none", "client_secret_post", "client_secret_basic"],
    });
  }
  return new Response("Not found", { status: 404 });
}

export default {
  async fetch(request, env) {
    const url = new URL(request.url);
    if (url.origin !== env.ORIGIN) return new Response("Not found", { status: 404 });
    const path = url.pathname;
    if (path.startsWith("/.well-known/")) {
      if (request.method !== "GET" && request.method !== "HEAD") return new Response(null, { status: 405 });
      return wellKnown(path, env.ORIGIN);
    }
    if (path === "/mcp" && request.method === "POST" && !request.headers.has("authorization")) {
      return unauthorized(env.ORIGIN);
    }
    if (STATE_PATHS.has(path) || path.startsWith("/device/")) {
      return env.RELAY.getByName("owner").fetch(request);
    }
    if (UPLOAD_PATH.test(path)) {
      if (request.method !== "PUT" && request.method !== "POST") return new Response(null, { status: 405, headers: { allow: "PUT, POST" } });
      return env.RELAY.getByName("owner").fetch(request);
    }
    if (path === "/" && request.method === "GET") {
      return new Response("clodex relay. Add " + env.ORIGIN + "/mcp as a custom connector in claude.ai or a custom app in Gemini.\n", {
        headers: { "content-type": "text/plain; charset=utf-8" },
      });
    }
    return new Response("Not found", { status: 404 });
  },
};
