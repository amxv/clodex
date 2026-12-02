# Changelog

## 0.2.0

clodex now reaches claude.ai through a small relay in your own free Cloudflare account, replacing the Cloudflare Tunnel and Access setup. You no longer need a domain, Cloudflare Zero Trust, payment details or `cloudflared`.

- `clodex setup` is interactive. It opens a pre-filled Cloudflare token page (one permission: Workers Scripts: Edit), deploys the relay to a `workers.dev` address, and prints the connector URL. The token is not saved.
- Connect claude.ai with a one-time pairing code from `clodex pair` or the menu bar's **Connect claude.ai…**. `clodex disconnect` signs claude.ai out.
- While clodex is stopped, the connector stays healthy in claude.ai. Tool calls report that clodex is off, and work again as soon as you start it, with no reconnect.
- The relay stays within the Workers Free plan: every request measured under 4 ms of CPU.
- Foreground `Bash` stops at 200 seconds and moves the command to the background, because claude.ai gives up on a tool call at 230 seconds, not 240. A cancelled call also moves to the background now.
- The `Write` tool is gone. Claude creates files with `Bash` and changes them with `Edit`.
- The menu bar item no longer shows a hover tooltip.
- Upgrading from 0.1.x: stop clodex, install, run `clodex setup`, then in claude.ai remove the old connector, add the new URL and enter the pairing code. clodex does not delete the old Access app, tunnel or DNS record; remove them in Cloudflare if nothing else uses them.

## 0.1.1

- Menu bar: Start items show only while clodex is stopped and Stop only while it is running, the menu updates live while open (including CLI starts and time-limit expiry), and every item has an icon, kept visible on macOS 27.
- Releases build natively on GitHub Actions for each platform and run the test suite on real macOS (Apple Silicon and Intel), Linux (x86_64 and arm64) and Windows hosts.

## 0.1.0

First release.

- Claude Code style `Bash`, `Read`, `Edit`, `Write` and `TaskStop` tools for claude.ai on your own computer, with per-chat working directories, read-before-edit tracking, and background tasks within claude.ai's 240-second limit.
- Cloudflare named Tunnel and Access Managed OAuth, provisioned by `clodex setup`. Every request's Access JWT is verified at the origin.
- Explicit `start`/`stop` with an optional time limit.
- The Liveboard (ported from Zodex) with per-chat columns, live output and highlighted diffs, plus the optional `SetAgentAlias` tool.
- Durable SQLite history across restarts.
- A macOS menu bar app.
- Builds for macOS (Apple Silicon and Intel), Linux (x86_64 and arm64, static) and Windows (x86_64).
