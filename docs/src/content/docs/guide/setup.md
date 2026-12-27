---
title: "Setup"
description: "What clodex setup does, the one permission its Cloudflare token needs, connecting claude.ai, experimental Gemini support, re-running it, and moving from the older Tunnel setup."
order: 2
category: Guide
summary: "How clodex setup deploys your relay, what the token needs, pairing codes, automatic updates, and moving from 0.1.x."
---

`clodex setup` connects claude.ai, and with it your Claude Projects, to your computer through a **relay**: a small Cloudflare Worker that runs in your own free Cloudflare account, on a `workers.dev` address. claude.ai talks to the relay. clodex opens a connection out to the relay when it starts, so nothing on your computer listens for connections from the internet.

```
claude.ai  ->  https://clodex-xxxx.<you>.workers.dev/mcp   your relay (your Cloudflare account)
           <-  outbound WebSocket opened by clodex         clodex on your computer
```

## Running setup

```bash
clodex setup
```

It needs no flags. It will:

1. Open Cloudflare's sign-up page. Sign in, or create a free account. The Workers Free plan is enough; no card is needed.
2. Open a page that creates an API token with exactly one permission, **Account > Workers Scripts > Edit**. Click **Continue to summary** and **Create Token**, then paste the token into the terminal (input is hidden). If you have several Cloudflare accounts, you can limit the token to one under **Account Resources**.
3. Pick the account (it asks if the token can reach more than one).
4. Register a `workers.dev` name for the account if it has none yet. It suggests one; this name becomes part of your connector URL.
5. Upload the relay Worker, which is built into clodex, with a random name such as `clodex-a1b2c3d4`.
6. Upload the list of clodex tools, so the chat app can see them even while clodex is stopped.
7. Print the connector URL, copy it to the clipboard, open claude.ai's connector settings, and print a pairing code.

The token is used only while setup runs. It is never saved, logged or put on a command line, so you can delete it in the Cloudflare dashboard right after, or give it a short expiry. For scripted installs, pass it in `CLOUDFLARE_API_TOKEN` or with `--api-token-stdin`. `--account-id` chooses the account, `--no-open` skips opening web pages and the clipboard, and on macOS `--no-menu-bar` skips opening the menu bar app and adding it to your login items.

Setup writes `~/.config/clodex/config.toml` (no secrets) and `~/.config/clodex/relay.secret` (owner-only), the secret clodex uses to open its connection to the relay.

## Connecting claude.ai

1. Open [**Customize > Connectors**](https://claude.ai/customize/connectors) (**Plugins** in some accounts), click **Add**, then **Add custom connector**.
2. Paste the connector URL from setup, name it `clodex`, keep the sign-in settings Claude picks, and click **Add** (after **Continue**, if your dialog has it).
3. **Connect**, then type the pairing code on the page that opens.

You do this once. The connector belongs to your Claude account, and the agents in your Projects get it from there: see [Claude Projects](/docs/guide/claude-projects). On Team and Enterprise plans, an owner has to add a custom connector for the organization before you can connect to it. On the Free plan you can have one custom connector.

A pairing code works once and expires after 10 minutes. Five wrong tries cancel it. Get a new one at any time, whether clodex is running or not:

```bash
clodex pair
```

or choose **Connect claude.ai or Gemini** in the macOS menu bar. Pairing is needed again only if you remove the connector, run `clodex disconnect`, or claude.ai has not used the connector for 30 days.

claude.ai cannot edit a connector. To change its URL, remove it and add it again.

## Connecting Gemini

Gemini support is **experimental**. The same connector URL works in the Gemini web app, with no extra setup, but Gemini allows less than claude.ai: a tool call ends after about a minute, images don't come through, and all Gemini chats share one agent and one working folder. Google offers custom apps only to personal Google Accounts in the US, with Gemini Apps Activity (History) on.

1. In [gemini.google.com](https://gemini.google.com), open **Settings > Connected Apps** and click **Add a custom app**.
2. Paste the connector URL. Leave the client ID and secret under **Show more** empty. Click **Next** and accept Google's notice about custom apps.
3. On the page that opens, type a pairing code from `clodex pair`. The page says **Connected** and returns you to Gemini.

Mention the app with `@` in a chat to make sure Gemini uses it. claude.ai and Gemini can be connected at the same time. For the limits in detail, see [Tools > Gemini](/docs/reference/tools#gemini).

## Updates

clodex updates itself. Once a day it looks for a new release on GitHub Releases (the same archive and `SHA256SUMS` the install scripts use), checks the download against `SHA256SUMS`, checks that the new binary runs and reports the expected version, and only then installs it, next to the old one, together with the menu bar app on macOS. It never installs an older version. If anything fails, the current install stays as it is, and the failure shows in `clodex status`, in the menu bar, and in `update.log` in the state folder (`clodex paths`).

It never interrupts work:

- **clodex stopped:** the update installs at any time (on macOS the menu bar app checks while clodex is off), and clodex stays stopped.
- **clodex running:** it waits until clodex has been idle for 10 minutes: no tool call in progress, no command or background task still running, and nothing finished in those 10 minutes. Then it stops clodex, installs the update and starts it again in the same folder with the same time left (a 4-hour limit with 90 minutes left restarts with 90 minutes). claude.ai notices nothing: the relay keeps the connector connected during the few seconds clodex is off, and a tool call that arrives in that moment is told to try again.

```bash
clodex update             # install the latest release now (if clodex is busy, it says so and waits for you)
clodex update --check     # only look
clodex update --auto off  # turn automatic updates off (on again with --auto on)
```

On Windows, where a running `clodex.exe` cannot be overwritten, the old file is renamed aside and removed on a later update.

### Updating the relay

The relay in your Cloudflare account changes only when you run `clodex setup` (it needs your Cloudflare token, which clodex never keeps), so automatic updates must keep working with the relay you already have. New releases keep speaking the relay link protocols older releases deployed. If a release ever needs a newer relay, automatic updates hold it back, your connector keeps working on the current version, and `clodex status` and the menu bar tell you to run `clodex update` and then `clodex setup`. When the relay merely runs older code that still works, they suggest `clodex setup` when convenient.

Run `clodex setup` again (with a new token) to update the relay to the version built into your clodex. It keeps the same Worker, URL and secret, and claude.ai stays connected. A running clodex reconnects by itself after the update.

## Disconnecting claude.ai

```bash
clodex disconnect
```

revokes every connection and token the relay has issued. claude.ai then asks to connect again, which needs a new pairing code. To remove clodex from Cloudflare entirely, delete the `clodex-...` Worker under **Workers & Pages** in the Cloudflare dashboard.

## Moving from clodex 0.1 (Cloudflare Tunnel)

clodex 0.1 used a Cloudflare Tunnel, Access and your own domain. The relay replaces all of that:

1. Upgrade clodex and run `clodex stop` if it is running.
2. Run `clodex setup`. It deploys the relay, keeps your Liveboard port and history settings, and removes the old local tunnel token.
3. In claude.ai, remove the old connector and add the new connector URL, then connect with the pairing code.
4. When you are ready, delete the old Cloudflare Tunnel, Access application and DNS record in the Cloudflare dashboard. clodex does not touch them. `cloudflared` is no longer needed.

## Ports

clodex listens only on `127.0.0.1:47787`, for the Liveboard. Change it with `clodex liveboard-port PORT` (it applies the next time clodex starts).
