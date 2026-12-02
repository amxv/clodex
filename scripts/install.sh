#!/usr/bin/env sh
# Install clodex from GitHub Releases on macOS or Linux.
#   curl -fsSL https://clodex.ashray.xyz/install.sh | sh
# Environment:
#   CLODEX_VERSION   release tag to install (default: latest), e.g. v0.1.0
#   CLODEX_BIN_DIR   install directory (default: ~/.local/bin, or /usr/local/bin as root)
#   CLODEX_NO_SETUP  set to skip the offer to run `clodex setup` at the end
set -eu

repo="amxv/clodex"
version="${CLODEX_VERSION:-latest}"

os=$(uname -s)
arch=$(uname -m)
case "$os" in
  Darwin) os_part="apple-darwin" ;;
  Linux) os_part="unknown-linux-musl" ;;
  *) echo "clodex: unsupported OS $os (use install.ps1 on Windows)" >&2; exit 1 ;;
esac
case "$arch" in
  arm64 | aarch64) arch_part="aarch64" ;;
  x86_64 | amd64) arch_part="x86_64" ;;
  *) echo "clodex: unsupported CPU $arch" >&2; exit 1 ;;
esac
target="$arch_part-$os_part"
asset="clodex-$target.tar.gz"
if [ "$version" = "latest" ]; then
  base="https://github.com/$repo/releases/latest/download"
else
  base="https://github.com/$repo/releases/download/$version"
fi

if [ -n "${CLODEX_BIN_DIR:-}" ]; then
  bin_dir="$CLODEX_BIN_DIR"
elif [ "$(id -u)" = "0" ]; then
  bin_dir="/usr/local/bin"
else
  bin_dir="$HOME/.local/bin"
fi

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT INT TERM
echo "clodex: downloading $asset ($version)"
curl -fsSL "$base/$asset" -o "$tmp/$asset"
curl -fsSL "$base/SHA256SUMS" -o "$tmp/SHA256SUMS"
expected=$(grep " $asset\$" "$tmp/SHA256SUMS" | awk '{print $1}')
if [ -z "$expected" ]; then
  echo "clodex: $asset is not listed in SHA256SUMS" >&2
  exit 1
fi
if command -v sha256sum >/dev/null 2>&1; then
  actual=$(sha256sum "$tmp/$asset" | awk '{print $1}')
else
  actual=$(shasum -a 256 "$tmp/$asset" | awk '{print $1}')
fi
if [ "$expected" != "$actual" ]; then
  echo "clodex: checksum mismatch for $asset" >&2
  exit 1
fi
tar -xzf "$tmp/$asset" -C "$tmp"
mkdir -p "$bin_dir"
install -m 0755 "$tmp/clodex-$target/clodex" "$bin_dir/clodex"
echo "clodex: installed $bin_dir/clodex"
if [ -d "$tmp/clodex-$target/Clodex.app" ]; then
  # The menu bar app lives next to the CLI it drives.
  was_running=0
  if pkill -x clodex-menubar 2>/dev/null; then was_running=1; fi
  rm -rf "$bin_dir/Clodex.app"
  cp -R "$tmp/clodex-$target/Clodex.app" "$bin_dir/Clodex.app"
  echo "clodex: installed $bin_dir/Clodex.app (menu bar; \`clodex menu\` opens it)"
  [ "$was_running" -eq 0 ] || open "$bin_dir/Clodex.app" || true
fi
case ":$PATH:" in
  *":$bin_dir:"*) ;;
  *) echo "clodex: add $bin_dir to your PATH, e.g. export PATH=\"$bin_dir:\$PATH\"" ;;
esac
# Hand off to setup. Under `curl | sh` stdin is the script, so ask on the terminal.
if [ -z "${CLODEX_NO_SETUP:-}" ] && (: </dev/tty) 2>/dev/null; then
  printf 'clodex: run `clodex setup` now to connect claude.ai? [Y/n] ' >/dev/tty
  answer=""
  read -r answer </dev/tty || answer="n"
  case "$answer" in
    "" | y | Y | yes | Yes) exec "$bin_dir/clodex" setup </dev/tty ;;
  esac
fi
echo "clodex: next, run: clodex setup"
