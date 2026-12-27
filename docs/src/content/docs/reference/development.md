---
title: "Development"
description: "Build, test and release clodex."
order: 4
category: Reference
---

The repository holds the Rust runtime (`src/`), a library with the file tools (`crates/agent-tools/`), the relay Worker (`relay/`, plain JavaScript modules that `clodex setup` uploads as they are; `build.rs` is not involved, `src/relay/mod.rs` embeds them with `include_str!`), the SolidJS Liveboard (`liveboard/`, ported from Zodex and embedded into the binary by `build.rs`), the Swift menu bar app (`apps/menubar/`) and this site (`docs/`).

The maintainer builds and checks on a [boatparty](https://boat.dev) Linux sandbox and in GitHub Actions, with the commands below. Without boatparty, run the same steps directly: `cd liveboard && bun install && bun run check`, then `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace` from the repository root. Without `--all` and `--workspace`, Cargo skips the library.

```bash
boatparty run check       # relay tests, Liveboard checks, then cargo fmt, clippy -D warnings and cargo test for clodex and the library
boatparty run mac dist/clodex   # the Apple silicon CLI, cross-compiled with cargo-zigbuild
cd liveboard && bun run test:browser   # Liveboard browser tests (Playwright)
apps/menubar/build.sh "$PWD/target/menubar/Clodex.app" CLI   # Clodex.app around a Mac clodex binary, on a Mac
```

The menu bar app is built in Swift 6 mode with Swift 6.4.4 (Xcode 27.3), on a Mac and in GitHub Actions.

The Liveboard must be built (`cd liveboard && bun run build`) before Cargo; the commands above do it for you.

`crates/agent-tools` holds Read, Edit and Write and turns a command's output into a tool result. Other programs can use it too, so it knows nothing of clodex: callers pass in a resolved path and what the conversation has read, and keep the state themselves. clodex adds the working directory, history and chat app limits in `src/tools/file_calls.rs` and `src/tools/bash.rs`. It doesn't offer Write. The crate needs neither the Liveboard nor `build.rs`, so `cargo test -p agent-tools` works without building the Liveboard.

CI (`.github/workflows/ci.yml`) runs clippy and the test suite natively on Linux, macOS and Windows (the MinGW toolchain the release ships), plus the relay tests, the Liveboard checks, the docs site and the menu bar app build.

## Releases

Pushing a `v*` tag that matches the `Cargo.toml` version runs `.github/workflows/release.yml`. Linux and Windows build and run the test suite on native GitHub runners, all in parallel:

| Archive | Release build | Tests |
| --- | --- | --- |
| `clodex-x86_64-unknown-linux-musl.tar.gz` | `ubuntu-24.04`, static with `musl-gcc` | `ubuntu-24.04` |
| `clodex-aarch64-unknown-linux-musl.tar.gz` | `ubuntu-24.04-arm`, static with `musl-gcc` | `ubuntu-24.04-arm` |
| `clodex-x86_64-pc-windows-gnu.zip` | `windows-2025`, MinGW toolchain | `windows-2025` |

After `cargo build --release`, `scripts/package.sh <target>` runs the binary and packs it with the README. Once every build and test job passes, a final job checks that all three archives are present and writes `SHA256SUMS`, and only a tag push publishes the GitHub Release. The install scripts at `/install.sh` and `/install.ps1` download from the latest release.

To rehearse a release without publishing, run the workflow by hand (`gh workflow run release.yml --ref <branch>`). It builds, tests and packages every target and uploads the archives and `SHA256SUMS` as the `dist` artifact, and skips the publish job.

### The Mac archive

`.github/workflows/release-macos.yml` waits for that release. A Linux job cross-compiles the tagged CLI for Apple silicon, so Rust never needs a Mac. A Mac job passes it to `scripts/release-mac.sh`, which builds `Clodex.app`, signs both, tries the installer in a throwaway home, and adds `clodex-aarch64-apple-darwin.tar.gz` to the release and its `SHA256SUMS`. Until then, installers and updaters on a Mac keep the version they have. If no Mac runner has started about 10 minutes after the release appeared, publish from the maintainer's Mac, with the CLI from the same run:

```bash
run="$(gh run list --workflow release-macos.yml --branch vX.Y.Z --limit 1 --json databaseId --jq '.[0].databaseId')"
gh run download "$run" --name macos-cli --dir /tmp/clodex-cli
scripts/release-mac.sh X.Y.Z --cli /tmp/clodex-cli/clodex
```

Every Mac release is signed with the certificate in `apps/menubar/signing/release.pem`, which `scripts/install.sh` and `src/layout.rs` pin. Its key is the `MACOS_SIGNING_KEY_BASE64` Actions secret and the Keychain item `amxv/clodex release signing key`. Never replace either, or the bundle identifiers: users would lose their macOS permissions, and installed copies would refuse the update.

`src/layout.rs` owns where things live on a Mac and moves installs from before 0.5.1. The updater of those releases is compiled in. It needs `clodex` and `Clodex.app` side by side in the archive's `clodex-aarch64-apple-darwin` folder, so keep that shape: someone can update from such a release at any time. Never publish an `x86_64-apple-darwin` archive again; its absence is what keeps Intel installs on 0.5.0.

Deploy the site after the Mac archive is up when `scripts/install.sh` changed.

## The relay Worker

`relay/worker.js` is the entry Worker; it stays thin and hands state to the `Relay` Durable Object in `relay/relay.js`, which holds the device link and runs the OAuth endpoints in `relay/oauth.js` and the one-time uploads in `relay/upload.js`. Keep every route well under the Workers Free plan's 10 ms CPU per request: no bundled libraries, and MCP bodies pass through as bytes without being parsed, and uploads are piped by the runtime without a script touching each chunk. `RELAY_PROTOCOL` in `relay/relay.js` and `src/relay/mod.rs` must match (a unit test checks); bump it when the device link or device API changes incompatibly. `tests/relay.rs` and `tests/cancel.rs` run the device link against a stand-in relay on loopback. `relay/test/` runs the relay modules themselves in workerd through Miniflare (`cd relay && bun install && bun run test`, also part of `boatparty run check` and CI), with the compatibility settings `src/setup/deploy.rs` deploys. To try a Worker change for real, run `clodex setup` with an isolated `CLODEX_HOME` and a test Cloudflare account, and delete the test Worker afterwards.

## Docs site

This site lives in `docs/` (Astro with ZueDocs) on the Vercel project `clodex`, served at `clodex.ashray.xyz` through a DNS-only Cloudflare CNAME. `/install.sh` and `/install.ps1` are served straight from `scripts/`. To deploy:

```bash
cd docs && bun install --frozen-lockfile && bun run check
vercel build --prod && vercel deploy --prebuilt --prod
```
