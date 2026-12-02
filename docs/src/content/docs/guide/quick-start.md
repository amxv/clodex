---
title: "Quick start"
description: "Install clodex, set it up, connect claude.ai, and run your first chat on your own computer."
order: 1
category: Guide
summary: "From nothing to Claude running Bash, Read and Edit on your machine: install, set up, connect, start."
---

clodex gives claude.ai Claude Code's own small toolkit (`Bash`, `Read`, `Edit`) on **your** Mac, Linux or Windows machine. You add it to claude.ai as a connector, start it when you want Claude to work on your computer, and stop it when you are done.

You need a free Cloudflare account, which setup walks you through. No domain, payment card or other software is needed.

clodex runs in **trusted-host mode, not a sandbox**: Claude can do what your user account can do. Start it when you want it, give it a time limit, and stop it when you are done.

## 1. Install

macOS or Linux:

```bash
curl -fsSL https://clodex.ashray.xyz/install.sh | sh
```

Windows (PowerShell):

```powershell
irm https://clodex.ashray.xyz/install.ps1 | iex
```

On macOS this also installs the **Clodex** menu bar app. On Windows, install [Git for Windows](https://git-scm.com/downloads/win) for the Bash tool. When the installer finishes, it offers to run setup.

## 2. Set up

```bash
clodex setup
```

Setup asks a few things and does the rest:

1. It opens Cloudflare so you can sign in or create a free account.
2. It opens a page that creates an API token with one permission already filled in. Click **Continue to summary**, then **Create Token**, and paste the token into the terminal. clodex uses it for this setup only and does not save it.
3. It puts a small relay, which only you control, into your Cloudflare account. claude.ai talks to the relay, and the relay passes requests to clodex on your computer.

At the end it prints your **connector URL** (it looks like `https://clodex-a1b2c3d4.you.workers.dev/mcp`), copies it, opens claude.ai's connector settings, and prints a **pairing code**.

## 3. Connect claude.ai

1. In claude.ai, open **Settings > Connectors** and click **Add custom connector**.
2. Name it `clodex` and paste the connector URL. Leave the advanced fields empty. Click **Add**.
3. Click **Connect**. On the page that opens, type the pairing code from setup.

The code works once, within 10 minutes. If it expires, run `clodex pair` (or choose **Connect claude.ai** in the menu bar) for a new one. You only do this once; claude.ai stays connected.

## 4. Start, watch, stop

```bash
cd ~/code/my-project
clodex start --ttl 4h   # claude.ai can use this computer until it stops
clodex watch            # see what Claude is doing, live
clodex stop             # turn it off
```

On macOS the menu bar item does the same without a terminal. In a claude.ai chat, turn on the clodex connector and ask Claude to work on your machine.

While clodex is stopped, the connector stays connected in claude.ai and its tool calls just answer that clodex is off. Start clodex again and the next call works, with nothing to reconnect.
