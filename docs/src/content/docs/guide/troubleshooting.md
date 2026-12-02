---
title: "Troubleshooting"
description: "Fix common setup, connection and startup problems."
order: 6
category: Guide
---

- **claude.ai says the connector needs to connect again.** Click **Connect** and enter a new code from `clodex pair` (or **Connect claude.ai** in the menu bar). This happens after `clodex disconnect`, or if claude.ai has not used the connector for 30 days.
- **The pairing page says the code is not right or has expired.** Codes work once, within 10 minutes, and five wrong tries cancel a code. Run `clodex pair` for a new one and enter it on the same page.
- **The pairing page says it was opened in another browser or has expired.** Start again from claude.ai's **Connect** button, so the page and the form are in the same browser session.
- **Tool calls answer "clodex is off on this computer".** clodex is stopped. Run `clodex start` or use the menu bar; the next call works without reconnecting.
- **Tool calls answer that clodex is not reachable.** The computer is asleep or offline, or its connection to the relay dropped. clodex reconnects by itself; `clodex status` shows the relay link.
- **`clodex start` waits for the relay, or `clodex status` shows `relay link: reconnecting`.** The detail says why. "did not accept this computer's secret" or "run `clodex setup`" means the relay and this computer disagree (for example after deleting `relay.secret`): run `clodex setup` again. Otherwise check the network; the runtime log is `~/.local/state/clodex/daemon.log`.
- **Setup: "Authentication error" or HTTP 403 from Cloudflare.** The token lacks **Account > Workers Scripts > Edit** for the account. Create it again from the link setup prints.
- **Setup: the workers.dev name is taken.** Names are global across Cloudflare. Pick another; setup asks again.
- **A tool call timed out in claude.ai.** claude.ai gives up on a tool call after 230 seconds. Bash moves a command to the background at 200 seconds and tells Claude where its output goes; use `run_in_background` for long builds and servers.
- **The Liveboard port is in use.** Set another `liveboard_port` in `config.toml`.
- **"another clodex runtime is still shutting down".** Wait a moment and start again; `clodex stop` waits for the old process to exit.
- **Windows: "clodex needs Git Bash".** Install Git for Windows, or set `CLODEX_GIT_BASH_PATH` to `bash.exe`.
- **Claude used its own sandbox instead of your computer.** Ask explicitly ("use the clodex tools on my computer") or turn off claude.ai's code execution for that chat.
