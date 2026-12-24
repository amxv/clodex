---
title: "Development"
description: "Build, test and release clodex."
order: 4
category: Reference
---

The repository holds the Rust runtime (`src/`), the relay Worker (`relay/`, plain JavaScript modules that `clodex setup` uploads as they are; `build.rs` is not involved, `src/relay/mod.rs` embeds them with `include_str!`), the SolidJS Liveboard (`liveboard/`, ported from Zodex and embedded into the binary by `build.rs`), the Swift menu bar app (`apps/menubar/`) and this site (`docs/`).

The maintainer builds and checks on a [boatparty](https://boat.dev) Linux sandbox and in GitHub Actions, with the commands below. Without boatparty, run the same steps directly: `cd liveboard && bun install && bun run check`, then `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` and `cargo test` from the repository root.

```bash
boatparty run check       # relay tests, Liveboard checks, cargo fmt --check, clippy -D warnings, cargo test
boatparty run mac         # the Apple Silicon binary, cross-compiled with cargo-zigbuild
cd liveboard && bun run test:browser   # Liveboard browser tests (Playwright)
apps/menubar/build.sh     # Clodex.app (Swift, on a Mac)
```

The Liveboard must be built (`cd liveboard && bun run build`) before Cargo; the commands above do it for you.

CI (`.github/workflows/ci.yml`) runs clippy and the test suite natively on Linux, macOS and Windows (the MinGW toolchain the release ships), plus the relay tests, the Liveboard checks, the docs site and the menu bar app build.

## Releases

Pushing a `v*` tag that matches the `Cargo.toml` version runs `.github/workflows/release.yml`. Every target builds and runs its test suite on native GitHub runners, all in parallel:

| Archive | Release build | Tests |
| --- | --- | --- |
| `clodex-aarch64-apple-darwin.tar.gz` | `macos-15` (Apple Silicon) | `macos-15` |
| `clodex-x86_64-apple-darwin.tar.gz` | `macos-15` (Apple toolchain, x86_64 target) | `macos-15-intel` |
| `clodex-x86_64-unknown-linux-musl.tar.gz` | `ubuntu-24.04`, static with `musl-gcc` | `ubuntu-24.04` |
| `clodex-aarch64-unknown-linux-musl.tar.gz` | `ubuntu-24.04-arm`, static with `musl-gcc` | `ubuntu-24.04-arm` |
| `clodex-x86_64-pc-windows-gnu.zip` | `windows-2025`, MinGW toolchain | `windows-2025` |

After `cargo build --release`, `scripts/package.sh <target>` runs the binary, packs it with the README, and on macOS builds and ad-hoc signs `Clodex.app` for the same architecture and adds it to the archive. Once every build and test job passes, a final job checks that all five archives are present and writes `SHA256SUMS`, and only a tag push publishes the GitHub Release. The install scripts at `/install.sh` and `/install.ps1` download from the latest release.

To rehearse a release without publishing, run the workflow by hand (`gh workflow run release.yml --ref <branch>`). It builds, tests and packages every target and uploads the archives and `SHA256SUMS` as the `dist` artifact, and skips the publish job.

## The relay Worker

`relay/worker.js` is the entry Worker; it stays thin and hands state to the `Relay` Durable Object in `relay/relay.js`, which holds the device link and runs the OAuth endpoints in `relay/oauth.js` and the one-time uploads in `relay/upload.js`. Keep every route well under the Workers Free plan's 10 ms CPU per request: no bundled libraries, and MCP bodies pass through as bytes without being parsed, and uploads are piped by the runtime without a script touching each chunk. `RELAY_PROTOCOL` in `relay/relay.js` and `src/relay/mod.rs` must match (a unit test checks); bump it when the device link or device API changes incompatibly. `tests/relay.rs` and `tests/cancel.rs` run the device link against a stand-in relay on loopback. `relay/test/` runs the relay modules themselves in workerd through Miniflare (`cd relay && bun install && bun run test`, also part of `boatparty run check` and CI), with the compatibility settings `src/setup/deploy.rs` deploys. To try a Worker change for real, run `clodex setup` with an isolated `CLODEX_HOME` and a test Cloudflare account, and delete the test Worker afterwards.

## Docs site

This site lives in `docs/` (Astro with ZueDocs) on the Vercel project `clodex`, served at `clodex.ashray.xyz` through a DNS-only Cloudflare CNAME. `/install.sh` and `/install.ps1` are served straight from `scripts/`. To deploy:

```bash
cd docs && bun install --frozen-lockfile && bun run check
vercel build --prod && vercel deploy --prebuilt --prod
```
