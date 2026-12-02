#!/usr/bin/env bash
# Package a natively built clodex release binary into its release archive.
# Runs in .github/workflows/release.yml on the target's own runner, after
#   cargo build --release --locked --target <target>
#   scripts/package.sh <target>
# Output: dist/clodex-<target>.tar.gz (dist/clodex-<target>.zip on Windows).
# On macOS it also builds and signs Clodex.app (the Swift menu bar app) for the
# same architecture and adds it to the archive next to the CLI.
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
  *-apple-darwin)
    case "$target" in aarch64-*) arch=arm64 ;; *) arch=x86_64 ;; esac
    # The linker ad-hoc signs arm64 binaries only; sign both the same way.
    codesign --force --sign - "$stage/$name/clodex"
    codesign --verify --strict "$stage/$name/clodex"
    apps/menubar/build.sh "$stage/$name/Clodex.app" "$arch" >/dev/null
    codesign --verify --strict "$stage/$name/Clodex.app"
    lipo "$stage/$name/Clodex.app/Contents/MacOS/clodex-menubar" -verify_arch "$arch"
    lipo "$stage/$name/clodex" -verify_arch "$arch"
    ;;
esac

case "$target" in
  *windows*)
    rm -f "dist/$name.zip"
    (cd "$stage" && 7z a -tzip -bso0 -bsp0 "$OLDPWD/dist/$name.zip" "$name")
    ;;
  *)
    # COPYFILE_DISABLE keeps macOS tar from adding AppleDouble (._*) entries.
    COPYFILE_DISABLE=1 tar -C "$stage" -czf "dist/$name.tar.gz" "$name"
    ;;
esac
ls -l "dist/$name".*
