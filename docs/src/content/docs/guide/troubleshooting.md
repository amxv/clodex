---
title: "Troubleshooting"
description: "Fix common startup, connection and sign-in problems."
order: 6
category: Guide
---

- **`clodex start` waits for the tunnel.** Check `~/.local/state/clodex/cloudflared.log` and that `cloudflared` is installed and on PATH (or set `cloudflared = "/path"` in `config.toml`).
- **claude.ai cannot connect.** `clodex status` should say `running` and `tunnel: ready`. `curl -i https://<hostname>/mcp` should return `401` from Cloudflare Access with a `WWW-Authenticate` header, not a Cloudflare error page. The runtime log is `~/.local/state/clodex/daemon.log`.
- **`403 clodex: Access identity not allowed`.** You signed in with a different email from the one in `config.toml`. Run `clodex setup --email ...`.
- **A port is in use.** Run setup with `--mcp-port` or `--liveboard-port`; it updates the tunnel route to match.
- **"another clodex runtime is still shutting down".** Wait a moment and start again; `clodex stop` waits for the old process to exit.
- **Windows: "clodex needs Git Bash".** Install Git for Windows, or set `CLODEX_GIT_BASH_PATH` to `bash.exe`.
- **Claude used its own sandbox instead of your computer.** Ask explicitly ("use the clodex tools on my computer") or turn off claude.ai's code execution for that chat.
