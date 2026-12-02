---
title: "Liveboard"
description: "Watch every chat's commands, output and file changes live in your browser."
order: 4
category: Guide
summary: "Per-chat columns, live command output, highlighted diffs, aliases and focus views."
---

`clodex watch` opens the Liveboard at `http://127.0.0.1:47787` with a one-time sign-in link (`--print` prints it instead). It is read-only and local: it never goes through the tunnel, and closing it does not stop clodex.

Every claude.ai chat is an **Agent** with a 4-character ID derived from the chat's session key, and each Agent gets its own column:

- **Bash** commands as cards with live output, duration, exit status and kill or timeout markers. Output is bounded and expandable.
- **Edit** and **Write** as file-change cards with syntax-highlighted unified diffs and added/removed counts. Open the file in your editor from the card (set the editor in Settings).
- **Read** and **TaskStop** calls, the Agent's working directories and its running-process count.

The toolbar has the **All Agents** drawer, the number of visible columns (1 to 8), defaults for command output and diffs, theme (system, light or dark) and hiding of inactive Agents. Columns can be renamed, reordered and resized, and **Focus Agent** opens `/?agent=k7m2` to keep beside one chat. Tabs in the same browser share one event stream.

Claude can name its own column with the optional `SetAgentAlias` tool, for example "Release checklist". Aliases and layout are saved in `liveboard-preferences.json` and change only what the Liveboard shows.

Earlier activity, including activity from previous runs, loads on demand when you scroll back. The same chat keeps the same Agent ID after clodex restarts.
