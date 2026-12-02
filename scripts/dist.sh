#!/usr/bin/env bash
# Cross-compile clodex release archives for every supported platform.
# Runs on Linux x86_64 with cargo-zigbuild and zig (the boatparty sandbox):
#   boatparty run dist
# Output: dist/clodex-<target>.tar.gz (zip on Windows) and dist/SHA256SUMS.
set -euo pipefail

cd "$(dirname "$0")/.."
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n1)
targets=(
  aarch64-apple-darwin
  x86_64-apple-darwin
  x86_64-unknown-linux-musl
  aarch64-unknown-linux-musl
  x86_64-pc-windows-gnu
)
if [ "$#" -gt 0 ]; then
  targets=("$@")
fi

(cd liveboard && bun install --frozen-lockfile && bun run build)
rm -rf dist
mkdir -p dist
for target in "${targets[@]}"; do
  echo "==> $target"
  case "$target" in
    *-apple-darwin) sdk_env=(env "SDKROOT=$(scripts/macos-sdkroot.sh)") ;;
    *) sdk_env=(env) ;;
  esac
  "${sdk_env[@]}" cargo zigbuild --release --locked --target "$target"
  stage=$(mktemp -d)
  name="clodex-$target"
  mkdir -p "$stage/$name"
  cp README.md "$stage/$name/"
  case "$target" in
    *windows*)
      cp "target/$target/release/clodex.exe" "$stage/$name/"
      (cd "$stage" && zip -qr "$OLDPWD/dist/$name.zip" "$name")
      ;;
    *)
      cp "target/$target/release/clodex" "$stage/$name/"
      tar -C "$stage" -czf "dist/$name.tar.gz" "$name"
      ;;
  esac
  rm -rf "$stage"
done
(cd dist && sha256sum clodex-* > SHA256SUMS)
echo "clodex $version archives:"
ls -l dist
