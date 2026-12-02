#!/usr/bin/env bash
# Add Clodex.app (the Swift menu bar app) to the macOS release archives.
# Run on a Mac after fetching the sandbox-built archives into dist/:
#   boatparty run dist && boatparty fetch dist ./dist && scripts/package-macos.sh
# Rewrites dist/clodex-*-apple-darwin.tar.gz and dist/SHA256SUMS.
set -euo pipefail

cd "$(dirname "$0")/.."
[[ "$(uname -s)" == "Darwin" ]] || { echo "package-macos.sh must run on macOS (it builds Swift)" >&2; exit 1; }
for target in aarch64-apple-darwin x86_64-apple-darwin; do
  archive="dist/clodex-$target.tar.gz"
  [[ -f "$archive" ]] || { echo "missing $archive (run boatparty run dist and fetch dist/)" >&2; exit 1; }
  case "$target" in aarch64-*) arch=arm64 ;; *) arch=x86_64 ;; esac
  stage=$(mktemp -d)
  tar -xzf "$archive" -C "$stage"
  apps/menubar/build.sh "$stage/clodex-$target/Clodex.app" "$arch" >/dev/null
  codesign --verify --strict "$stage/clodex-$target/Clodex.app"
  tar -C "$stage" -czf "$archive" "clodex-$target"
  rm -rf "$stage"
  echo "added Clodex.app ($arch) to $archive"
done
(cd dist && shasum -a 256 clodex-* > SHA256SUMS)
cat dist/SHA256SUMS
