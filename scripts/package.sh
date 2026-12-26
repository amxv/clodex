#!/usr/bin/env bash
# Package a natively built clodex release binary into its release archive.
# Runs in .github/workflows/release.yml on the target's own runner, after
#   cargo build --release --locked --target <target>
#   scripts/package.sh <target>
# Output: dist/clodex-<target>.tar.gz (dist/clodex-<target>.zip on Windows).
# Linux and Windows only; scripts/release-mac.sh makes the Mac archive.
set -euo pipefail

cd "$(dirname "$0")/.."
target="${1:?usage: scripts/package.sh <target>}"
name="clodex-$target"
case "$target" in
  *windows*) exe=clodex.exe ;;
  *) exe=clodex ;;
esac
binary="target/$target/release/$exe"
[[ -f "$binary" ]] || { echo "missing $binary (build it first)" >&2; exit 1; }

# The archive must hold a binary that runs on this host.
"$binary" --version

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
mkdir -p "$stage/$name" dist
cp README.md "$binary" "$stage/$name/"

case "$target" in
  *windows*)
    rm -f "dist/$name.zip"
    (cd "$stage" && 7z a -tzip -bso0 -bsp0 "$OLDPWD/dist/$name.zip" "$name")
    ;;
  *)
    tar -C "$stage" -czf "dist/$name.tar.gz" "$name"
    ;;
esac
ls -l "dist/$name".*
