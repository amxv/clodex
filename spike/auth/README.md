# clodex auth spike

Proof that claude.ai can run tools on this computer through:

```
claude.ai (Anthropic cloud)
  -> https://clodex.ashray.xyz (Cloudflare edge)
  -> Cloudflare Access, Managed OAuth (Access is the OAuth server; DCR + PKCE)
  -> Cloudflare named Tunnel "clodex" (outbound-only cloudflared, no inbound port)
  -> clodex-spike on 127.0.0.1:8787/mcp (Rust, RMCP Streamable HTTP)
```

The server trusts nothing but a valid `Cf-Access-Jwt-Assertion`: RS256 signature
against the team's `/cdn-cgi/access/certs`, issuer = team domain, audience = the
Access app's AUD tag, and email = the one allowed address. Every path, not only
`/mcp`, is rejected with `403` otherwise. It refuses to bind a non-loopback address.

Tools (descriptions say they run on the user's own computer, not a sandbox):

- `Bash(command, timeout?, description?)`: `/bin/bash -c` in `$HOME`, stdout then
  stderr, 30,000-char head/tail truncation, default timeout 120 s, capped at 230 s
  (claude.ai kills calls at 240 s), process group killed on timeout.
- `Whoami`: OS user, hostname, OS, home, and the Access identity that authorized the call.

## Run

Cloudflare resources (account `74f4e8fc...`, zone `ashray.xyz`) already exist:
Access app `clodex` (self-hosted, Managed OAuth on, DCR redirect allowlist
`https://claude.ai/api/mcp/auth_callback`, email policy), tunnel `clodex`
(`c9b2d3ab-7102-41ed-9589-18c88cadce5e`, ingress `clodex.ashray.xyz -> http://127.0.0.1:8787`),
and a proxied CNAME. The connector token lives in `~/.config/clodex/tunnel.token` (0600).

Rust is never built on the developer's Mac. Build on the boatparty sandbox
(Linux) and cross-compile the macOS binary there, then fetch it:

```bash
boatparty run mac-spike     # cargo zigbuild --release --target aarch64-apple-darwin
boatparty fetch target/aarch64-apple-darwin/release/clodex-spike /tmp/clodex-spike/clodex-spike

CLODEX_TEAM_DOMAIN=zueai.cloudflareaccess.com \
CLODEX_ACCESS_AUD=39e0e0a055c34592319d84e26f555f2dd5b608f6288468a87fc3dd807c327e90 \
CLODEX_ALLOWED_EMAIL=you@example.com   # the one email in the Access policy \
CLODEX_PUBLIC_HOST=clodex.ashray.xyz \
  /tmp/clodex-spike/clodex-spike            # listens on 127.0.0.1:8787

# separate terminal; cloudflared 2024.12 has no --token-file, so use the env var
TUNNEL_TOKEN="$(cat ~/.config/clodex/tunnel.token)" cloudflared tunnel --no-autoupdate run
```

In claude.ai: Settings > Connectors > Add custom connector, URL
`https://clodex.ashray.xyz/mcp`, no client ID/secret. Connect, sign in with the
Access email one-time PIN, then ask Claude to call `Whoami`.

Stop both processes with Ctrl-C. Cloudflare resources stay in place; to tear
down, delete the `clodex` CNAME, then the tunnel, then the Access app (never the
shared one-time PIN identity provider).

## Checks

```bash
boatparty run check   # cargo fmt --check, cargo clippy -D warnings (lib/bin and all targets), cargo test
```

`tests/fixtures/test-signing-key.pem` is a throwaway RSA key used only to sign
test JWTs; it has no meaning outside the tests.
