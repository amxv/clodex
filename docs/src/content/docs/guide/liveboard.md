---
title: "Liveboard"
description: "Watch every agent's commands, output and file changes live in your browser."
order: 5
category: Guide
summary: "A column per agent, live command output, highlighted diffs, aliases and focus views."
---

While clodex runs, the Liveboard is at `http://127.0.0.1:47787/`: open it in any browser on this computer, bookmark it, or run `clodex watch` (`--print` prints the link instead). There is no sign-in. It is read-only and local: it never goes through the relay, only this computer can open it, web pages on other sites can neither read it nor call it (see [Security](/docs/reference/security)), and closing it does not stop clodex.

Change the port with `clodex liveboard-port 6666` (or **Configure > Change Liveboard Port…** in the menu bar); it applies the next time clodex starts, and the Liveboard is then at `http://127.0.0.1:6666/`.

When a new claude.ai chat (or the first Gemini chat) makes its first tool call, clodex copies that chat's focused Liveboard link (`/?agent=k7m2`) to the clipboard, so you can paste it into a new tab or a split view. On macOS a small toast confirms it; on Linux it uses `wl-copy`, `xclip` or `xsel` if one is installed, and on Windows `clip`.

Every claude.ai chat, and every thread in a [Claude Project](/docs/guide/claude-projects), is an **Agent** with a 4-character ID derived from its session key, and each Agent gets its own column, labelled **claude.ai** or **Gemini**. Gemini sends no chat ID, so all Gemini chats share one Agent, `gemo`. `clodex history` shows the app next to each call's Agent ID.

- **Bash** commands as cards with live output, duration, exit status and killed, timed-out or cancelled markers. Output is bounded and expandable.
- **Edit** as file-change cards with syntax-highlighted unified diffs and added/removed counts. Open the file in your editor from the card (set the editor in Settings).
- **Read**, **ReceiveFile** (running until the file has arrived) and **TaskStop** calls, the Agent's working directories and its running-process count.

The toolbar has the **All Agents** drawer, the number of visible columns (1 to 8), defaults for command output and diffs, theme (system, light or dark) and hiding of inactive Agents. Columns can be renamed, reordered and resized, and **Focus Agent** opens `/?agent=k7m2` to keep beside one chat. Tabs in the same browser share one event stream.

Claude can name its own column with the optional `SetAgentAlias` tool, for example "Release checklist". Aliases and layout are saved in `liveboard-preferences.json` and change only what the Liveboard shows.

Earlier activity, including activity from previous runs, loads on demand when you scroll back. The same chat keeps the same Agent ID after clodex restarts.
