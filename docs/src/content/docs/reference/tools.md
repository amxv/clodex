---
title: "Tools"
description: "The exact contract of clodex's Bash, Read, Edit, ReceiveFile, TaskStop and SetAgentAlias tools."
order: 1
category: Reference
summary: "Names, parameters and results follow Claude Code, adjusted for claude.ai's limits, and for Gemini's (experimental)."
---
The tool names, parameters and messages follow Claude Code. Differences come from the limits of claude.ai, and of Gemini, which clodex supports experimentally. In claude.ai a tool call must finish within **230 seconds** (claude.ai's documentation says 240, but it gives up at 230), and a result can be at most about **150,000 characters**. Gemini (experimental) gives up on a tool call after **about a minute**; see [Gemini](#gemini) below.

| Tool | Parameters | Behaviour |
| --- | --- | --- |
| `Bash` | `command`, `timeout?` (ms), `description?`, `run_in_background?` | Runs in your shell: `$SHELL` if it is bash or zsh, otherwise bash; Git Bash on Windows. stdout and stderr are combined. In claude.ai the default timeout is 120 s, capped at 200 s so the reply arrives well inside its limit; in Gemini both are 50 s. A command still running at its timeout moves to the background (unless it starts with `sleep`), as in Claude Code. If the call is cancelled instead (you stop it in claude.ai, or the link to clodex drops), clodex stops the command and everything it started. Output up to 30,000 characters comes back inline. Longer successful output is saved to a file, and the result gives its path and a 2 KB preview. Failed commands get a head-and-tail excerpt and `Exit code N`. Exit 1 from `grep`, `rg`, `find`, `diff`, `test` and `git diff` is not a failure. A `cd` in a command that exits 0 carries over to the next command in the same conversation. Environment variables don't persist. |
| `Read` | `file_path`, `offset?`, `limit?` | `cat -n` numbering, 2,000 lines by default, lines cut at 2,000 characters. Returns PNG, JPEG, GIF and WebP as images (in Gemini, a short note instead; see below). Refuses directories and binary files with Claude Code's messages. A whole-file read over about 25,000 tokens returns the first page as a `PARTIAL view`, which doesn't count as having read the file. Files over 256 KB need `offset` and `limit`. |
| `Edit` | `file_path`, `old_string`, `new_string`, `replace_all?` | Exact string replacement. Fails with Claude Code's errors if the file wasn't read in this conversation, the string isn't found, the string matches more than once without `replace_all`, or the two strings are identical. If the file changed on disk since it was read, the edit still applies when `old_string` matches exactly and uniquely, and the result says to re-read it. An empty `old_string` creates a new file. Handles CRLF files. |
| `ReceiveFile` | `file_path`, `size`, `sha256`, `overwrite?` | Copies a file of up to 100 MB from Claude's own sandbox to your computer (see [below](#files-from-claudes-sandbox)). Returns a one-time upload link that Claude sends the file to with `curl`. Fails if the file exists, unless `overwrite` is true. |
| `TaskStop` | `task_id` | Stops a background command and every process it started (see below). |
| `SetAgentAlias` | `alias` | Optional. Labels this chat's Liveboard column (2-7 words; empty clears it). It changes nothing else and adds no timeline entry. |

There is no `Write` tool: Claude creates or replaces whole files with `Bash` (for example a quoted heredoc), and changes existing files with `Edit`.

**Context from your computer.** Like Claude Code, clodex gives Claude your instructions and skills. On a chat's first tool call, the result also carries your global `CLAUDE.md` and the name, description and path of each skill in your skills folder, both from `$CLAUDE_CONFIG_DIR` (default `~/.claude`; set the variable in the environment clodex starts from). The first time a chat works in a folder (its working directory after a successful call), it is told if the folder has a `CLAUDE.md`, `.claude/CLAUDE.md` or `CLAUDE.local.md`, and given the project's skills in `.claude/skills`. Claude reads a skill's `SKILL.md` with `Read` when it uses it. Each piece is sent once per chat, also across restarts.

Background commands write to `~/.local/state/clodex/tasks/<id>.output`. Claude reads that file with `Read`, as it reads background output in Claude Code. When the command ends, clodex appends `[clodex] background command exited with code N` to the file and adds a `<task-notification>` to the conversation's next tool result.

## Files from Claude's sandbox

When claude.ai makes a file with its own code execution (a PDF, an image, a zip), that file is in Anthropic's sandbox, not on your computer. `ReceiveFile` brings it over byte for byte:

1. Claude calls `ReceiveFile` with the destination path and the file's size and SHA-256, and gets back a link on your relay, `https://clodex-xxxx.<you>.workers.dev/upload/<token>`.
2. Claude runs `curl -T <file> <link>` in its sandbox. The relay passes the bytes straight on to clodex while they arrive and stores nothing.
3. clodex writes a temporary file next to the destination, checks size and SHA-256, and moves it into place. `curl` prints the outcome.

- **Your Claude settings have to allow it.** By default the sandbox reaches package registries and a few other sites, not your relay. In claude.ai, open **Settings > Capabilities**, turn on **Allow network egress**, add your relay's host (`clodex-xxxx.<you>.workers.dev`, without `https://`) as an additional allowed domain, and start a new chat. On Team and Enterprise only an owner can do this, in the organization's settings. In Claude Code on the web, set it in the cloud environment's [network access](https://code.claude.com/docs/en/cloud-environments#network-access). Anthropic describes the claude.ai settings under [network access](https://support.claude.com/en/articles/12111783-create-and-edit-files-with-claude). If the sandbox can't connect, Claude can still give you the file in the chat to download.
- **100 MB per file.** Cloudflare [limits request bodies](https://developers.cloudflare.com/workers/platform/limits/) to 100 MB on its Free plan. Claude can split a larger file and join the parts with `Bash`.
- **A link** lasts 10 minutes, saves one file, and works for that file only. A failed upload can be retried on the same link.
- **Free plan use.** One file takes four requests of the 100,000 a day.
- The relay must be from a clodex version with `ReceiveFile`. With an older one the tool asks you to run `clodex setup` once.
- `ReceiveFile` is for chat apps whose sandbox can reach the internet. It has not been tried with Gemini.

## How calls behave

**Cancelled calls.** MCP treats closing a tool call's request as cancelling it. claude.ai does that when you stop a call, and the relay then tells clodex, which stops the command. The relay notices within about 5 seconds for a call that has run longer than 8 seconds, and at the 8-second mark for a shorter one. A call is also cancelled when the link between clodex and its relay drops, because its reply can no longer arrive. The command shows as **Cancelled** on the Liveboard and as `cancelled` in `clodex history`. Only a command that reaches its timeout keeps running in the background, because only then is Claude told its task ID.

**How commands are stopped.** TaskStop, a cancelled call, a `sleep` timeout and `clodex stop` all stop the whole process tree. On macOS and Linux each command's shell leads its own process group. TaskStop and a cancelled call send the group SIGTERM, then SIGKILL after up to 2 seconds to whatever is left, even if the shell has already exited; a `sleep` timeout and `clodex stop` send SIGKILL at once. Children that left the group (`setsid`, Node's `detached`, Python's `start_new_session`) are found by walking the process table from the shell and get the same signals. On Windows each command runs in a Job Object, which every process it starts joins, and stopping it ends the job.

**Per-conversation state.** claude.ai's MCP traffic is stateless: there is no MCP session. Every tool call does carry `_meta["com.anthropic/session"]`, which stays the same across a conversation. clodex keys each conversation's working directory, read-before-edit tracking and task notifications on it. History and the Liveboard show a 4-character Agent ID derived from a hash of the key, never the key itself. The same chat keeps the same Agent ID after clodex restarts. Calls without the key share one `anon` Agent.

## Gemini

Gemini support is **experimental**: it works, with tighter limits than claude.ai. The same relay and connector URL serve the Gemini web app, which Google opens to custom apps only for personal accounts in the US. The relay knows which app a call comes from by the sign-in its token belongs to, and clodex adapts to Gemini's limits, all observed in real Gemini chats:

- **About a minute per call.** Gemini ends a tool call with "MCP request timed out" (`DEADLINE_EXCEEDED`) somewhere between 55 and 80 seconds, and documents no limit. So Bash waits 50 s by default and at most, then moves the command to the background and returns its task ID, as at claude.ai's limit. Use `run_in_background` for anything longer. Gemini does not close the request when it gives up, so clodex cannot tell a timed-out call from a slow one; a command Gemini gave up on keeps running to its own timeout.
- **No conversation ID.** Gemini sends nothing that tells one chat from another, so every Gemini chat shares one Agent, `gemo`, with one working directory and one read-before-edit state. Two Gemini chats working at once share them too.
- **No images.** Gemini drops images in tool results (the model sees an empty result), so `Read` of an image returns a short note saying so instead.
- **Confirmations.** Google documents that Gemini uses `destructiveHint` and `openWorldHint` to decide when to ask you before a tool runs, and that it currently asks before any write action. clodex marks its tools truthfully: `Bash` is destructive and open-world, `Edit` and `TaskStop` are destructive, so Gemini asks before each of them; `Read` is `readOnlyHint` and does not need asking. `SetAgentAlias` changes only a Liveboard label (not destructive). Gemini's settings can also let you always allow an app, which skips these prompts; that is your choice, not clodex's.
- **Protocol.** Gemini speaks MCP 2025-11-25 with an `initialize` handshake, which it repeats before every call. clodex answers it without sessions, and while clodex is off the relay answers it, and lists the tools, from the snapshot clodex last uploaded, as it does for claude.ai.
