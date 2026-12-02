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
| `clodex stop` | Stop clodex and every command it started. claude.ai stays connected but its tool calls answer that clodex is off. |
| `clodex pair [--json]` | Print a one-time pairing code for claude.ai's Connect page (works while clodex is stopped). |
| `clodex disconnect [--yes]` | Revoke every claude.ai connection and token the relay issued. |
| `clodex status [--json]` | Running state, relay link, time left, background tasks, connector URL. |
| `clodex watch [--print]` | Open the Liveboard, or print a one-time link. |
| `clodex history [--last N] [--conversation ID] [--id N] [--runs] [--json]` | Read durable history. |
| `clodex autostart status [--json] \| folder PATH \| enable [PATH] \| disable` | Start folder and start-at-login settings used by the menu bar app. |
| `clodex menu` | Open the macOS menu bar app. |
| `clodex paths` | Show where config, state, history and logs live. |

Files: `~/.config/clodex` (`config.toml`, `relay.secret`, `login.json`) and `~/.local/state/clodex` (`runtime.json`, `daemon.log`, `history.sqlite3`, `liveboard-preferences.json`, `tasks/`). `CLODEX_HOME` puts both under one directory. On Windows they are under `%APPDATA%\clodex` and `%LOCALAPPDATA%\clodex`.
