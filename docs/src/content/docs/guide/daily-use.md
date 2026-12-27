---
title: "Daily use"
description: "Start and stop clodex, set a time limit, check status, and read history."
order: 4
category: Guide
summary: "The everyday commands, how time limits work, and where history lives."
---

```bash
cd ~/code/my-project
clodex start --ttl 4h   # runs in the background; returns once it is connected to the relay
clodex status           # running? relay link? time left? background tasks?
clodex watch            # open the Liveboard
clodex stop             # turn access off and stop everything clodex started
```

## Start

`clodex start [DIR]` makes `DIR` (default: the current directory) the initial working directory for Bash and for relative paths. It is a starting point, not a boundary. Commands run with the environment of the terminal you started from; the menu bar app uses your login shell's environment.

`--ttl` takes `30m`, `4h`, `2d`, `1h30m` and so on. The time limit is wall-clock time (sleep counts toward it) and nothing extends it. Without one, clodex runs until `clodex stop`, logout or reboot. `--foreground` runs in the terminal with logs on stderr; Ctrl-C stops it.

## Stop

`clodex stop` closes the link to the relay and kills every command clodex started, including background tasks, then returns once the process has exited. It is safe to run when clodex is already stopped.

claude.ai stays connected while clodex is stopped (so does Gemini): the connector still looks healthy and lists its tools, and a tool call answers that clodex is off. The next call after `clodex start` works without reconnecting.

## In claude.ai

Turn the clodex connector on for a chat (**+ > Connectors**) and ask Claude to work on your machine. In a Claude Project, the coordinator's agents get the connector by themselves: see [Claude Projects](/docs/guide/claude-projects). Each chat is its own **Agent** with its own working directory and read-before-edit state, and several chats can work at once. Turning off claude.ai's own code execution in those chats keeps Claude from mixing up its sandbox and your computer. Leave it on if you want Claude to make files there and save them to your computer: ask it to, and it uses [`ReceiveFile`](/docs/reference/tools#files-from-claudes-sandbox).

## In Gemini

Gemini support is **experimental**. Mention the clodex app with `@` and ask Gemini to work on your machine. Gemini asks you to confirm `Bash`, `Edit` and `TaskStop` calls, which change your computer, unless you chose to always allow the app; `Read` does not need confirming. Gemini ends a tool call after about a minute, so Bash moves anything slower to the background after 50 seconds. All Gemini chats share one Agent (`gemo`) and one working directory, because Gemini does not say which chat a call comes from. See [Tools > Gemini](/docs/reference/tools#gemini).

## History

Every tool call is stored in `~/.local/state/clodex/history.sqlite3` (`%LOCALAPPDATA%\clodex` on Windows) for 60 days (`history_retention_days` in `config.toml`), with up to 8 MB of output per call.

```bash
clodex history                         # the last 30 tool calls
clodex history --last 100 --conversation k7m2
clodex history --id 42                 # one call in full: input, result, diff and output
clodex history --runs                  # when clodex started and stopped, and why
clodex history --json
```

`clodex paths` shows where every file lives.
