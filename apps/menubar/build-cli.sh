#!/usr/bin/env bash
# Builds the CLI for the Mac app: apps/menubar/build-cli.sh OUTPUT
set -euo pipefail
output="$1"
target=aarch64-apple-darwin
cd "$(dirname "$0")/../.."
(cd liveboard && bun install --frozen-lockfile && bun run build)
rustup target add "$target" >/dev/null 2>&1
# Keep this computer's paths out of panic messages.
export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$HOME=/home --remap-path-prefix=$PWD=/src"
cargo build --release --locked --target "$target"
cp "${CARGO_TARGET_DIR:-target}/$target/release/clodex" "$output"
