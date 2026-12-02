---
title: "Changelog"
description: "Release notes."
order: 5
category: Reference
---

## 0.1.0

First release.

- Claude Code style `Bash`, `Read`, `Edit`, `Write` and `TaskStop` tools for claude.ai, with per-chat working directories, read-before-edit tracking and background tasks within claude.ai's 240-second limit.
- Cloudflare named Tunnel and Access Managed OAuth, provisioned by `clodex setup`; every request's Access JWT is verified at the origin.
- Explicit `start`/`stop` with an optional time limit.
- The Liveboard (ported from Zodex) with per-chat columns, live output and highlighted diffs, and the optional `SetAgentAlias` tool.
- Durable SQLite history across restarts.
- macOS menu bar app; builds for macOS, Linux and Windows.
