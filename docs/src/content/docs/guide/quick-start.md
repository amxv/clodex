---
title: "Quick start"
description: "Install clodex, set it up, connect claude.ai, and tell Claude to look on your computer."
order: 1
category: Guide
summary: "From nothing to Claude running Bash, Read and Edit on your machine: install, set up, connect, start."
---

clodex is the missing filesystem connector for claude.ai and Claude Projects. With it on, you can tell Claude to look on your computer, and the agents it leads in a [Project](/docs/guide/claude-projects) can look there too. They get the small toolkit Claude knows from Claude Code (`Bash`, `Read`, `Edit`) on **your** Mac, Linux or Windows machine. You add it to claude.ai as a connector, start it when you want Claude on your computer, and stop it when you are done.

You need a free Cloudflare account, which setup walks you through. No domain, payment card or other software is needed.

clodex runs in **trusted-host mode, not a sandbox**: while it is on, Claude and its agents can do what your user account can do. Start it when you want it, give it a time limit, and stop it when you are done.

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

<a id="3-connect-claudeai-or-gemini"></a>

## 3. Connect claude.ai

1. In claude.ai, open [**Customize > Connectors**](https://claude.ai/customize/connectors) (**Plugins** in some accounts), click **Add**, then **Add custom connector**.
2. Paste the connector URL and name it `clodex`. Keep the sign-in settings Claude picks. Click **Add** (after **Continue**, if your dialog has it).
3. Click **Connect**. On the page that opens, type the pairing code from setup.

The code works once, within 10 minutes. If it expires, run `clodex pair` (or choose **Connect claude.ai or Gemini** in the menu bar) for a new one. You only do this once; claude.ai stays connected.

**Using Claude Projects?** There is nothing more to add: a Project's agents get the connectors on your Claude account. See [Claude Projects](/docs/guide/claude-projects).

**Gemini (experimental):** the same connector URL also works in the Gemini web app, with tighter limits: a tool call ends after about a minute, Gemini can't see images, all its chats share one agent and folder, and Google offers custom apps only to personal accounts in the US. See [Connecting Gemini](/docs/guide/setup#connecting-gemini).

## 4. Start, watch, stop

```bash
cd ~/code/my-project
clodex start --ttl 4h   # Claude can use this computer until it stops
clodex watch            # see what Claude is doing, live
clodex stop             # turn it off
```

On macOS the menu bar item does the same without a terminal. Then tell Claude to look on your computer: in a Project, just ask; in any other claude.ai chat, turn on the clodex connector first (**+ > Connectors**).

While clodex is stopped, the connector stays connected and its tool calls just answer that clodex is off. Start clodex again and the next call works, with nothing to reconnect.
