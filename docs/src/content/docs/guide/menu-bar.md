---
title: "Menu bar (macOS)"
description: "Start, stop and watch clodex from the macOS menu bar."
order: 5
category: Guide
summary: "The native Swift menu bar app: start with an optional time limit, stop, Liveboard, pairing codes, start folder and login items."
---

On macOS the installer puts **Clodex.app** next to the `clodex` binary, and `clodex setup` opens it and adds it to your login items. The menu bar item (**C**) launches at login while clodex itself stays off. `clodex menu` opens it at any time.

The menu shows whether clodex is running, whether its relay link is connected, time left and background tasks, and offers:

- while clodex is stopped: **Start clodex** in your start folder, or **Start with Time Limit** (1 hour, 4 hours, 8 hours, 1 day);
- while clodex is running: **Stop clodex**;
- **Open Liveboard** and **Copy Liveboard Link** (a one-time link, valid for two minutes);
- **Connect claude.ai…**: shows a one-time pairing code, copies it, and can open claude.ai's connector settings (works whether clodex is running or not);
- **Configure**: the start folder, **Launch Menu Bar at Login**, **Start clodex at Login** (off by default, asks for confirmation), and **Copy Connector URL**.

The app starts clodex with your login shell's environment, so Claude's commands see the same PATH and tools as your terminal. It has no state of its own: every action runs the `clodex` CLI, and its settings live in `~/.config/clodex/login.json` (`clodex autostart status`).
