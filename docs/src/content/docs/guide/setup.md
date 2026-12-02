---
title: "Setup"
description: "What clodex setup does, the one permission its Cloudflare token needs, re-running it, and moving from the older Tunnel setup."
order: 2
category: Guide
summary: "How clodex setup deploys your relay, what the token needs, pairing codes, updates, and moving from 0.1.x."
---

`clodex setup` connects claude.ai to your computer through a **relay**: a small Cloudflare Worker that runs in your own free Cloudflare account, on a `workers.dev` address. claude.ai talks to the relay. clodex opens a connection out to the relay when it starts, so nothing on your computer listens for connections from the internet.

```
claude.ai  ->  https://clodex-xxxx.<you>.workers.dev/mcp   your relay (Cloudflare Worker, your account)
           <-  outbound WebSocket opened by clodex            clodex on your computer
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
6. Upload the list of clodex tools, so claude.ai can see them even while clodex is stopped.
7. Print the connector URL, copy it to the clipboard, open claude.ai's connector settings, and print a pairing code.

The token is used only while setup runs. It is never saved, logged or put on a command line, so you can delete it in the Cloudflare dashboard right after, or give it a short expiry. For scripted installs, pass it in `CLOUDFLARE_API_TOKEN` or with `--api-token-stdin`. `--account-id` chooses the account, `--no-open` skips opening web pages and the clipboard, and on macOS `--no-menu-bar` skips opening the menu bar app and adding it to your login items.

Setup writes `~/.config/clodex/config.toml` (no secrets) and `~/.config/clodex/relay.secret` (owner-only), the secret clodex uses to open its connection to the relay.

## Connecting claude.ai

1. **Settings > Connectors > Add custom connector**.
2. Name `clodex`, the connector URL from setup, advanced OAuth fields empty.
3. **Connect**, then type the pairing code on the page that opens.

A pairing code works once and expires after 10 minutes. Five wrong tries cancel it. Get a new one at any time, whether clodex is running or not:

```bash
clodex pair
```

or choose **Connect claude.ai** in the macOS menu bar. Pairing is needed again only if you remove the connector, run `clodex disconnect`, or claude.ai has not used the connector for 30 days.

claude.ai cannot edit a connector. To change its URL, remove it and add it again.

## Re-running setup and upgrading clodex

Run `clodex setup` again (with a new token) to update the relay to the version built into your clodex. It keeps the same Worker, URL and secret, and claude.ai stays connected. A running clodex reconnects by itself after the update.

After upgrading clodex, `clodex start` tells you if the relay needs updating. Minor changes keep working with an older relay; `clodex setup` brings it up to date.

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

clodex listens only on `127.0.0.1:47787`, for the Liveboard. Change it with `liveboard_port` in `config.toml`.
