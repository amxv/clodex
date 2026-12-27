---
title: "Menu bar (macOS)"
description: "Start, stop and watch clodex from the macOS menu bar."
order: 6
category: Guide
summary: "The native Swift menu bar app: start with an optional time limit, stop, Liveboard, pairing codes, start folder, login items and updates."
---

On macOS the installer puts **Clodex.app** in `~/Applications`, with the `clodex` CLI inside it, and links `~/.local/bin/clodex` to that CLI. `clodex setup` opens the app and adds it to your login items. The menu bar item (**C**) launches at login while clodex itself stays off. `clodex menu` opens it at any time.

The menu shows whether clodex is running, whether its relay link is connected, time left and background tasks, and offers:

- while clodex is stopped: **Start clodex** in your start folder, or **Start with Time Limit** (1 hour, 4 hours, 8 hours, 1 day);
- while clodex is running: **Stop clodex**;
- **Open Liveboard** and **Copy Liveboard Link**;
- **Configure**: the start folder, **Change Liveboard Port…**, **Launch Menu Bar at Login**, **Start clodex at Login** (off by default, asks for confirmation), **Connect claude.ai or Gemini…** (Gemini support is experimental; shows a one-time pairing code, copies it, and can open claude.ai's connector settings or Gemini's Connected Apps; works whether clodex is running or not), **Copy Connector URL**, **Automatic Updates (Daily)** (on by default), **Check for Updates…** and the installed version.

When something needs you, such as a failed update or a relay that `clodex setup` should update, a warning line appears under the status line.

While clodex is stopped, the app checks once a day for a new release and installs it (clodex stays stopped); a running clodex updates itself when idle. See [Updates](/docs/guide/setup#updates). An update replaces and reopens the app too.

The app starts clodex with your login shell's environment, so Claude's commands see the same PATH and tools as your terminal. It has no state of its own: every action runs the `clodex` CLI, and its settings live in `~/.config/clodex/login.json` (`clodex autostart status`).
