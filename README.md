# clodex

**Give claude.ai your computer.** clodex gives claude.ai the `Bash`, `Read`, `Edit` and `Write` tools Claude already knows from Claude Code, running on your own Mac, Linux or Windows machine.

claude.ai reaches clodex as a custom connector through a Cloudflare named Tunnel, and you sign in through Cloudflare Access. There's no inbound port, and clodex runs no OAuth server of its own. A browser **Liveboard** shows every chat's commands, output and file changes live. History survives restarts. On macOS, a menu bar app starts and stops it.

```
claude.ai -> Cloudflare Access (Managed OAuth) -> Cloudflare Tunnel -> clodex on 127.0.0.1
```

clodex runs in **trusted-host mode, not a sandbox**: Claude can do what your user account can do. Start it when you want it, give it a time limit, and stop it when you're done.

## Quick start

```bash
curl -fsSL https://clodex.ashray.xyz/install.sh | sh        # Windows: irm https://clodex.ashray.xyz/install.ps1 | iex
clodex setup --hostname clodex-mcp.example.com --email you@example.com
clodex start --ttl 4h
clodex watch
```

Then in claude.ai, open **Settings > Connectors > Add custom connector**, use `https://clodex-mcp.example.com/mcp`, and sign in. You also need [`cloudflared`](https://developers.cloudflare.com/cloudflare-one/networks/connectors/cloudflare-tunnel/downloads/) and a domain on Cloudflare with Zero Trust turned on (the free plan works).

## Documentation

Everything else is at **[clodex.ashray.xyz/docs](https://clodex.ashray.xyz/docs)**:

- [Setup](https://clodex.ashray.xyz/docs/guide/setup): the Cloudflare token, and what setup provisions
- [Daily use](https://clodex.ashray.xyz/docs/guide/daily-use), the [Liveboard](https://clodex.ashray.xyz/docs/guide/liveboard) and the [menu bar](https://clodex.ashray.xyz/docs/guide/menu-bar)
- [Tools](https://clodex.ashray.xyz/docs/reference/tools): how the Claude Code contract is adapted to claude.ai's limits
- [Security model](https://clodex.ashray.xyz/docs/reference/security) and [Development](https://clodex.ashray.xyz/docs/reference/development)

## License

[Apache-2.0](LICENSE)
