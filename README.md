# clodex

Give claude.ai a Claude Code style toolkit (Bash, Read, Edit, Write) on your own computer, in near real time.

## Auth spike

`spike/auth/` holds a minimal proof that claude.ai can reach a loopback Rust MCP
server through a Cloudflare named Tunnel, signed in with Cloudflare Access
Managed OAuth. See [spike/auth/README.md](spike/auth/README.md) for how to run it.
