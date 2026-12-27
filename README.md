# clodex

**The missing filesystem connector for claude.ai and Claude Projects.** Just tell Claude to look on your computer.

claude.ai is an amazing place to work with Claude, and [Projects](https://code.claude.com/docs/en/claude-projects) are the best part: you talk to one Claude, the coordinator, while it leads others that work in the cloud. Now and then the answer is only on your own machine: a build that fails nowhere else, notes you never uploaded, a commit you haven't pushed. With clodex on, say "look on my computer" and they can. The coordinator and the agents it leads get your real files and shell, on Mac, Linux or Windows, through the `Bash`, `Read` and `Edit` tools Claude already knows from Claude Code. With clodex off, none of them do. It works the same way in any claude.ai chat.

```
the Claude you talk to --+
an agent it leads      --+-->  your relay  <--  clodex on your computer
an agent it leads      --+     (in your own Cloudflare account)
```

## Full access, only while you allow it

- **Trusted host, not a sandbox.** While clodex is on, Claude and its agents can do what your user account can do. Start it when you want it, give it a time limit, and stop it when you're done.
- **Off until you start it.** `clodex start --ttl 4h` lets Claude in for four hours, and `clodex stop` ends that along with every command it started. While clodex is off, there is no path to your computer. On macOS, a menu bar app does both.
- **You see every call.** The **Liveboard**, a page only your computer can open, shows each agent's commands, output and file changes live. History survives restarts.
- **The path is yours.** Calls come through a small relay that `clodex setup` puts in your own free Cloudflare account. You let claude.ai in once, with a one-time pairing code. Nothing on your computer listens for the internet: clodex connects out to the relay while it runs.

## Quick start

```bash
curl -fsSL https://clodex.ashray.xyz/install.sh | sh        # Windows: irm https://clodex.ashray.xyz/install.ps1 | iex
clodex setup        # free Cloudflare account, one pasted token; no domain or card
clodex start --ttl 4h
clodex watch
```

Setup prints your connector URL and a pairing code. In claude.ai, open **Customize > Connectors**, choose **Add > Add custom connector**, paste the URL, click **Connect** and enter the code. In a Project there is nothing more to add: its agents get the connectors on your Claude account. In any other chat, turn clodex on under **+ > Connectors**. While clodex is stopped, the connector stays connected and its tool calls answer that clodex is off.

clodex updates itself once a day, only while it is stopped or has been idle for 10 minutes, and starts again where it was (`clodex update --auto off` to opt out, `clodex update` to update now).

## Gemini (experimental)

The same connector URL also works in the Gemini web app, as a custom app under **Settings > Connected Apps**. Support is experimental because Gemini allows less: a tool call ends after about a minute, images don't come through, all Gemini chats share one agent and one working folder, and Google offers custom apps only to personal accounts in the US. See [Connecting Gemini](https://clodex.ashray.xyz/docs/guide/setup#connecting-gemini).

## Documentation

Everything else is at **[clodex.ashray.xyz/docs](https://clodex.ashray.xyz/docs)**:

- [Claude Projects](https://clodex.ashray.xyz/docs/guide/claude-projects): what the coordinator and its agents get, how to ask, and how much they ask you first
- [Setup](https://clodex.ashray.xyz/docs/guide/setup): what setup deploys, pairing codes, automatic updates, and moving from 0.1
- [Daily use](https://clodex.ashray.xyz/docs/guide/daily-use), the [Liveboard](https://clodex.ashray.xyz/docs/guide/liveboard) and the [menu bar](https://clodex.ashray.xyz/docs/guide/menu-bar)
- [Tools](https://clodex.ashray.xyz/docs/reference/tools): how the Claude Code contract is adapted to claude.ai's limits, and to Gemini's
- [Security model](https://clodex.ashray.xyz/docs/reference/security) and [Development](https://clodex.ashray.xyz/docs/reference/development)

## License

[Apache-2.0](LICENSE)
