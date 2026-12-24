---
title: "Troubleshooting"
description: "Fix common setup, connection and startup problems."
order: 6
category: Guide
---

- **claude.ai says the connector needs to connect again.** Click **Connect** and enter a new code from `clodex pair` (or **Connect claude.ai or Gemini** in the menu bar). This happens after `clodex disconnect`, or if claude.ai has not used the connector for 30 days.
- **The pairing page says the code is not right or has expired.** Codes work once, within 10 minutes, and five wrong tries cancel a code. Run `clodex pair` for a new one and enter it on the same page.
- **The pairing page says it was opened in another browser or has expired.** Start again from claude.ai's **Connect** button (or Gemini's connect step), so the page and the form are in the same browser session. Each sign-in page works once: after a correct code it says **Connected** and returns you to the chat app, and submitting it again shows this message.
- **Gemini's pairing page accepted the code but stayed put, and Gemini never connected.** Your relay predates Gemini support. Run `clodex setup` once to update it.
- **Gemini says "MCP request timed out".** Gemini gives up on a tool call after about a minute. Relays and clodex versions with Gemini support move Bash commands to the background after 50 seconds; for longer work ask for `run_in_background`. The command Gemini gave up on may still be running: check the Liveboard.
- **Gemini can't see an image it read.** Gemini drops images in tool results. clodex tells it so; attach the image to the chat instead.
- **Tool calls answer "clodex is off on this computer".** clodex is stopped. Run `clodex start` or use the menu bar; the next call works without reconnecting.
- **Tool calls answer that clodex is not reachable.** The computer is asleep or offline, or its connection to the relay dropped. clodex reconnects by itself; `clodex status` shows the relay link.
- **`clodex start` waits for the relay, or `clodex status` shows `relay link: reconnecting`.** The detail says why. "did not accept this computer's secret" or "run `clodex setup`" means the relay and this computer disagree (for example after deleting `relay.secret`): run `clodex setup` again. Otherwise check the network; the runtime log is `~/.local/state/clodex/daemon.log`.
- **Setup: "Authentication error" or HTTP 403 from Cloudflare.** The token lacks **Account > Workers Scripts > Edit** for the account. Create it again from the link setup prints.
- **Setup: the workers.dev name is taken.** Names are global across Cloudflare. Pick another; setup asks again.
- **A tool call timed out in claude.ai.** claude.ai gives up on a tool call after 230 seconds. Bash moves a command to the background at 200 seconds and tells Claude where its output goes; use `run_in_background` for long builds and servers.
- **Claude can't upload a file from its sandbox to your computer** (`curl` reports a blocked host or HTTP 403). The sandbox isn't allowed to connect to your relay. In claude.ai, add your relay's host as an additional allowed domain under **Settings > Capabilities** (an owner does this on Team and Enterprise), then start a new chat. See [Files from Claude's sandbox](/docs/reference/tools#files-from-claudes-sandbox).
- **`ReceiveFile` says the relay was deployed by an older clodex version.** Run `clodex setup` once to update it.
- **A command kept running after you stopped it in claude.ai.** Relays deployed by clodex 0.3.0 or earlier never pass the cancel on to clodex. Run `clodex setup` once to update the relay Worker (`clodex status` says when the relay is from another version). To end a command that is still running, run `clodex stop` and start clodex again.
- **macOS asks whether Clodex (or your terminal) may access Photos, Contacts, Desktop, Documents or another protected place.** A command Claude ran tried to read that place, for example a search through your home folder. macOS names the app that started clodex: Clodex when it starts from the menu bar, your terminal when you ran `clodex start`. Choosing **Don't Allow** only makes that command fail to read there. Whatever you choose applies to every later command, and you can change it in System Settings > Privacy & Security. To keep searches out of these places, ask Claude to search a specific folder or to skip `~/Library` and `~/Pictures`.
- **The Liveboard port is in use.** Set another `liveboard_port` in `config.toml`.
- **"another clodex runtime is still shutting down".** Wait a moment and start again; `clodex stop` waits for the old process to exit.
- **Windows: "clodex needs Git Bash".** Install Git for Windows, or set `CLODEX_GIT_BASH_PATH` to `bash.exe`.
- **Claude used its own sandbox instead of your computer.** Ask explicitly ("use the clodex tools on my computer") or turn off claude.ai's code execution for that chat.
