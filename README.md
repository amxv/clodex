# clodex

**Give claude.ai your computer.** clodex gives claude.ai the `Bash`, `Read` and `Edit` tools Claude already knows from Claude Code, running on your own Mac, Linux or Windows machine. The same connector works in the Gemini web app.

claude.ai (or Gemini) reaches clodex as a custom connector through a small relay that `clodex setup` puts in your own free Cloudflare account. You approve each app once with a one-time pairing code. Nothing on your computer listens for the internet: clodex connects out to the relay while it runs. A browser **Liveboard** shows every chat's commands, output and file changes live. History survives restarts. On macOS, a menu bar app starts and stops it.

```
claude.ai or Gemini -> your relay (https://clodex-xxxx.<you>.workers.dev/mcp) <- clodex on your computer (outbound)
```

clodex runs in **trusted-host mode, not a sandbox**: Claude can do what your user account can do. Start it when you want it, give it a time limit, and stop it when you're done.

## Quick start

```bash
curl -fsSL https://clodex.ashray.xyz/install.sh | sh        # Windows: irm https://clodex.ashray.xyz/install.ps1 | iex
clodex setup        # free Cloudflare account, one pasted token; no domain or card
clodex start --ttl 4h
clodex watch
```

Setup prints your connector URL and a pairing code. In claude.ai, open **Settings > Connectors > Add custom connector**, paste the URL, click **Connect** and enter the code. In Gemini, open **Settings > Connected Apps > Add a custom app**, paste the same URL and enter a code. While clodex is stopped, the connector stays connected and its tool calls answer that clodex is off.

clodex updates itself once a day, only while it is stopped or has been idle for 10 minutes, and starts again where it was (`clodex update --auto off` to opt out, `clodex update` to update now).

## Documentation

Everything else is at **[clodex.ashray.xyz/docs](https://clodex.ashray.xyz/docs)**:

- [Setup](https://clodex.ashray.xyz/docs/guide/setup): what setup deploys, pairing codes, automatic updates, and moving from 0.1
- [Daily use](https://clodex.ashray.xyz/docs/guide/daily-use), the [Liveboard](https://clodex.ashray.xyz/docs/guide/liveboard) and the [menu bar](https://clodex.ashray.xyz/docs/guide/menu-bar)
- [Tools](https://clodex.ashray.xyz/docs/reference/tools): how the Claude Code contract is adapted to claude.ai's and Gemini's limits
- [Security model](https://clodex.ashray.xyz/docs/reference/security) and [Development](https://clodex.ashray.xyz/docs/reference/development)

## License

[Apache-2.0](LICENSE)
