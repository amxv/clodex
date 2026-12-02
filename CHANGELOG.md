# Changelog

## 0.1.0

First release.

- Claude Code style `Bash`, `Read`, `Edit`, `Write` and `TaskStop` tools for claude.ai on your own computer, with per-chat working directories, read-before-edit tracking, and background tasks within claude.ai's 240-second limit.
- Cloudflare named Tunnel and Access Managed OAuth, provisioned by `clodex setup`. Every request's Access JWT is verified at the origin.
- Explicit `start`/`stop` with an optional time limit.
- The Liveboard (ported from Zodex) with per-chat columns, live output and highlighted diffs, plus the optional `SetAgentAlias` tool.
- Durable SQLite history across restarts.
- A macOS menu bar app.
- Builds for macOS (Apple Silicon and Intel), Linux (x86_64 and arm64, static) and Windows (x86_64).
