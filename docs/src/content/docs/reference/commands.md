---
title: "Commands"
description: "Every clodex command and flag."
order: 3
category: Reference
---

| Command | What it does |
| --- | --- |
| `clodex setup` | Deploy or update your relay in your own Cloudflare account (interactive). Token from a hidden prompt, `CLOUDFLARE_API_TOKEN` or `--api-token-stdin`. Also `--account-id`, `--no-open`, `--no-menu-bar`. |
| `clodex start [DIR] [--ttl DUR] [--foreground]` | Start in the background (or in this terminal) with `DIR` as the initial working directory. |
| `clodex stop` | Stop clodex and every command it started. claude.ai and Gemini stay connected but their tool calls answer that clodex is off. |
| `clodex pair [--json]` | Print a one-time pairing code for the Connect page claude.ai, or Gemini (experimental), opens (works while clodex is stopped). |
| `clodex disconnect [--yes]` | Revoke every claude.ai and Gemini connection and token the relay issued. |
| `clodex status [--json]` | Running state, relay link, time left, background tasks, connector URL, version and updates, and anything that needs you (a failed update, a relay to update with `clodex setup`). |
| `clodex watch [--print]` | Open the Liveboard (`http://127.0.0.1:<port>/`), or print its link. |
| `clodex liveboard-port [PORT]` | Show or change the Liveboard port (default 47787; applies at the next start). |
| `clodex update [--check [--json]] [--auto on\|off]` | Install the latest release now, only check for one, or turn automatic daily updates on or off. |
| `clodex history [--last N] [--conversation ID] [--id N] [--runs] [--json]` | Read durable history. |
| `clodex autostart status [--json] \| folder PATH \| enable [PATH] \| disable` | Start folder and start-at-login settings used by the menu bar app. |
| `clodex menu` | Open the macOS menu bar app. |
| `clodex paths` | Show where config, state, history and logs live. |

Files: `~/.config/clodex` (`config.toml`, `relay.secret`, `login.json`) and `~/.local/state/clodex` (`runtime.json`, `daemon.log`, `history.sqlite3`, `liveboard-preferences.json`, `tasks/`, `update.json`, `update.log`). `CLODEX_HOME` puts both under one directory. On Windows they are under `%APPDATA%\clodex` and `%LOCALAPPDATA%\clodex`.
