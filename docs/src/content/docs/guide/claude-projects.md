---
title: "Claude Projects"
description: "Let the Claude you talk to, and the agents it leads, look on your own computer."
order: 3
category: Guide
summary: "What a Project's coordinator and agents get from clodex, how to ask, how much they ask you first, and when to run a thread on your computer instead."
---

In a [Project](https://code.claude.com/docs/en/claude-projects) you talk to one Claude, the coordinator. It starts a **thread** for each piece of work. Each thread is a Claude agent of its own, and they work side by side in the cloud while you keep talking. The agents start with the Project's repositories, files and instructions. What they don't have is your computer. (Projects with a coordinator are in beta; [Anthropic's page](https://code.claude.com/docs/en/claude-projects) says which plans have them.)

clodex gives it to them while you have it on. Say "look on my computer", and the coordinator looks there itself or has one of its agents do it.

## Set it up

1. Add clodex to claude.ai once, as in the [Quick start](/docs/guide/quick-start). The connector belongs to your Claude account, and a Project's cloud threads get the connectors on your account, so there is nothing to add to the Project.
2. Start clodex, with a time limit if you like: `clodex start --ttl 4h`.
3. Ask.

To check that an agent has clodex, open its thread and select **+ > Connectors**. A thread that was already running when you added the connector picks it up after your next message to it. If you turn clodex off in that menu, your new threads and chats start without it too, until you turn it back on.

## What to ask for

Anything that is only on your computer:

- "CI is green, but the app won't start on my laptop. Look on my computer."
- "Before you plan this, check what I haven't pushed in `~/code/my-project`."
- "The export is in my Downloads folder, from this morning."
- "When the deck is done, save it to my Desktop."

Files you upload to a Project are copies, so later changes don't reach it until you upload them again. Through clodex, Claude reads the file as it is now.

The last example uses [`ReceiveFile`](/docs/reference/tools#files-from-claudes-sandbox), which needs your relay's host allowed in the network access of the Project's cloud environment. The other tools work without that.

To tell every agent once, use the Project's instructions. The coordinator and each new thread start from them:

```text
You can reach my computer with the clodex tools while I have clodex on.
- My working copy of this project is in ~/code/my-project.
- Look on my computer when the answer is only there. Do the rest in the cloud.
- Ask me before you change or delete anything on it.
- If a call says clodex is off, carry on without it and tell me what you still need.
```

Claude follows instructions like these, but they are not a lock. For real limits, use the controls below.

## How much they ask you first

Threads usually run in Claude's [auto mode](https://code.claude.com/docs/en/permission-modes#eliminate-prompts-with-auto-mode), so most tool calls run without asking you. With clodex on, that includes commands on your computer, which can do [whatever your user account can do](/docs/reference/security). You decide how far that goes:

- **The switch.** While clodex is off, no agent can reach your computer. Start it when you want it, give it a time limit, and stop it when you are done. Stopping it also ends every command it started.
- **Claude's tool permissions.** In claude.ai, open [your connectors](https://claude.ai/customize/connectors/yours) and select clodex. For each tool, choose whether it always runs, needs your approval or is blocked. **Always ask** makes Claude ask even in auto mode, though not every account has it. For example, let `Read` run and have `Bash` and `Edit` ask. An agent that needs your approval asks inside its own thread and waits there.
- **The Liveboard.** Every agent has its own column, with each command, its output and each file change, as it happens. See [Liveboard](/docs/guide/liveboard).

## Several agents on one computer

clodex treats each thread as a separate Agent, with its own ID, working directory and read-before-edit state. An agent's first call also brings your `CLAUDE.md` and skills list from your computer, which cloud threads don't otherwise get (see [Tools](/docs/reference/tools)).

They do share the computer. Two agents changing files in the same folder at once can overwrite each other, so give each its own folder or Git worktree, or have one of them do the local work.

## clodex, or a thread on your own computer

Claude can also run a whole thread on your computer, through [Remote Control](https://code.claude.com/docs/en/claude-projects#run-a-thread-on-your-own-computer). The two fit different moments:

- **Run the thread on your computer** when the whole task belongs there, such as work against a local database or a device emulator. That thread is a Claude Code session in one folder, with that machine's settings.
- **Use clodex** when the agents should stay in the cloud, with their own branch and sandbox, and only reach over now and then. It also works in ordinary chats, and it doesn't need Claude Code on your computer.

## Outside a Project

The connector follows your Claude account, so claude.ai chats, Cowork, Claude Duet and Claude on your phone can use it too. In a chat, turn clodex on from the message box under **+ > Connectors** (**Plugins** in some accounts), and ask. That includes chats in a [classic project](https://support.claude.com/en/articles/9517075-what-are-projects), the earlier kind without a coordinator.
