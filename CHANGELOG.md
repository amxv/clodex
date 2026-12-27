# Changelog

## 0.5.3

- Large edits are much faster: replacing text across a 50,000-line file took about 10 seconds and now takes about half a second. When an edit changes roughly ten thousand scattered lines or more, its diff in the Liveboard and history is less precise. The edit itself is the same.
- `clodex --help`, setup, pairing and the menu bar's pairing window now introduce clodex as the missing filesystem connector for claude.ai and Claude Projects, point to claude.ai's **Customize > Connectors**, and call Gemini support experimental.
- The file tools moved into a library of their own in clodex's repository. They behave as before.
- There is no need to run `clodex setup` again.

## 0.5.2

- Nothing looks or works differently. The Mac menu bar app is now built with a newer compiler (Swift 6.4.4), with stricter checks that background work can only change the menu safely.
- Linux and Windows are unchanged, and there is no need to run `clodex setup` again.

## 0.5.1

- On a Mac, Clodex.app now lives in `~/Applications` with the `clodex` command inside it, and `~/.local/bin/clodex` is a link to it. An existing install moves by itself: right after an update that restarts clodex, or, if clodex was stopped, the next time you start it or its menu bar app looks for updates. Your relay, connector, settings, history, start folder and login choices stay as they are.
- Mac releases are signed with one clodex certificate that never changes, so macOS keeps permissions through later updates. This one update changes the signature and the place of the app, so macOS may ask for access to protected folders one more time.
- Mac builds are for Apple silicon only from this version on. clodex on an Intel Mac stays on 0.5.0 and keeps working; its automatic update reports that there is no download for it.
- Linux and Windows are unchanged, and there is no need to run `clodex setup` again.

## 0.5.0

- New tool `ReceiveFile`: Claude can save a file from its own sandbox (a PDF, an image, a zip, up to 100 MB) straight to your computer. It uploads the file to a one-time link on your relay, and clodex saves it once its size and SHA-256 match. claude.ai has to allow its sandbox to connect to your relay: add the relay's host as an additional allowed domain under **Settings > Capabilities**. See Tools, "Files from Claude's sandbox".
- **Run `clodex setup` once after updating** to redeploy your relay with upload links. Everything else keeps working on the old relay until you do.

## 0.4.0

- Gemini: the Gemini web app can now use clodex alongside claude.ai, through the same relay and connector URL. Add it under Gemini's Connected Apps as a custom app, then sign in with a pairing code from `clodex pair` or the menu bar's **Connect claude.ai or Gemini…**. See Setup, "Connecting Gemini".
- Gemini limits: Gemini gives up on a tool call after about a minute, so `Bash` stops a Gemini command at 50 seconds. Gemini can't show images from tools, so `Read` returns a short note for an image instead. Gemini doesn't say which chat a call comes from, so all Gemini chats share one agent, `gemo`.
- The Liveboard, history and `clodex history` show whether each call came from claude.ai or Gemini.
- Fixed: after a correct pairing code, Chrome could stay on the sign-in page instead of returning to the chat app. The relay now shows a "Connected" page that forwards you back.
- **Run `clodex setup` once after updating** to redeploy your relay with Gemini support. claude.ai keeps working on the old relay until you do.

## 0.3.1

- Fixed: stopping a `Bash` call in claude.ai left the command running on your computer. The relay now passes claude.ai's cancel on to clodex, and clodex stops the command and everything it started, then shows it as cancelled in the Liveboard and history. The same happens when the relay connection drops mid-call. Only a command that reaches the 200-second limit moves to the background, as before.
- Process trees: on macOS and Linux a stopped command's children are found even if they left its process group, and anything that ignores the first signal is force-killed after 2 seconds. On Windows each command runs in a Job Object. `TaskStop`, `clodex stop`, time-limit expiry and update restarts all use this.
- **Run `clodex setup` once after updating** to redeploy your relay with the cancel fix. Until you do, `clodex status` says the relay is from another version, and cancelled calls keep running as before.
- Troubleshooting now explains macOS privacy prompts that name Clodex.app when a command reaches a protected folder.

## 0.3.0

- Automatic updates: clodex checks for a new release once a day and installs it only while it is stopped or has been idle for 10 minutes, with no command running. A running clodex restarts in the same folder with the same time left, and the connector stays healthy in claude.ai meanwhile. Downloads are verified against `SHA256SUMS`, never downgrade, and an update that needs a newer relay waits and asks you to run `clodex setup`. `clodex update` installs now, `clodex update --check` only looks, and `clodex update --auto off` opts out. The menu bar has matching items under Configure.
- The Liveboard opens at `http://127.0.0.1:<port>/` with no login code. It only answers requests from this computer's own Liveboard page: other websites, other local ports and DNS rebinding are refused. `clodex liveboard-port` changes the port.
- The first tool call of each chat brings your Claude Code instructions (`CLAUDE.md` in `$CLAUDE_CONFIG_DIR`, default `~/.claude`) and your skill list, and the first call in a folder brings that project's `CLAUDE.md` files and skills.
- A new chat's first tool call copies its Liveboard link to the clipboard, with a toast on macOS.
- Menu bar: Connect claude.ai… moved into Configure, which also shows the version and has Change Liveboard Port….
- Fixed: a background command that finished while nobody was waiting on it stayed "running" forever.

## 0.2.0

clodex now reaches claude.ai through a small relay in your own free Cloudflare account, replacing the Cloudflare Tunnel and Access setup. You no longer need a domain, Cloudflare Zero Trust, payment details or `cloudflared`.

- `clodex setup` is interactive. It opens a pre-filled Cloudflare token page (one permission: Workers Scripts: Edit), deploys the relay to a `workers.dev` address, and prints the connector URL. The token is not saved.
- Connect claude.ai with a one-time pairing code from `clodex pair` or the menu bar's **Connect claude.ai…**. `clodex disconnect` signs claude.ai out.
- While clodex is stopped, the connector stays healthy in claude.ai. Tool calls report that clodex is off, and work again as soon as you start it, with no reconnect.
- The relay stays within the Workers Free plan: every request measured under 4 ms of CPU.
- Foreground `Bash` stops at 200 seconds and moves the command to the background, because claude.ai gives up on a tool call at 230 seconds, not 240. A cancelled call also moves to the background now.
- The `Write` tool is gone. Claude creates files with `Bash` and changes them with `Edit`.
- The menu bar item no longer shows a hover tooltip.
- Upgrading from 0.1.x: stop clodex, install, run `clodex setup`, then in claude.ai remove the old connector, add the new URL and enter the pairing code. clodex does not delete the old Access app, tunnel or DNS record; remove them in Cloudflare if nothing else uses them.

## 0.1.1

- Menu bar: Start items show only while clodex is stopped and Stop only while it is running, the menu updates live while open (including CLI starts and time-limit expiry), and every item has an icon, kept visible on macOS 27.
- Releases build natively on GitHub Actions for each platform and run the test suite on real macOS (Apple Silicon and Intel), Linux (x86_64 and arm64) and Windows hosts.

## 0.1.0

First release.

- Claude Code style `Bash`, `Read`, `Edit`, `Write` and `TaskStop` tools for claude.ai on your own computer, with per-chat working directories, read-before-edit tracking, and background tasks within claude.ai's 240-second limit.
- Cloudflare named Tunnel and Access Managed OAuth, provisioned by `clodex setup`. Every request's Access JWT is verified at the origin.
- Explicit `start`/`stop` with an optional time limit.
- The Liveboard (ported from Zodex) with per-chat columns, live output and highlighted diffs, plus the optional `SetAgentAlias` tool.
- Durable SQLite history across restarts.
- A macOS menu bar app.
- Builds for macOS (Apple Silicon and Intel), Linux (x86_64 and arm64, static) and Windows (x86_64).
