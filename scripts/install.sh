#!/usr/bin/env sh
# Install clodex from GitHub Releases on macOS or Linux.
#   curl -fsSL https://clodex.ashray.xyz/install.sh | sh
# Environment:
#   CLODEX_VERSION   release tag to install (default: latest), e.g. v0.1.0
#   CLODEX_BIN_DIR   directory of the clodex command (default: ~/.local/bin, or /usr/local/bin as root)
#   CLODEX_NO_SETUP  set to skip the offer to run `clodex setup` at the end
set -eu

repo="amxv/clodex"
version="${CLODEX_VERSION:-latest}"

# macOS: Clodex.app, with the CLI inside it, goes to ~/Applications, and the
# clodex command links to it. Mac releases are signed with clodex's own
# certificate, so macOS sees every update as the same app. This is not
# notarization; curl and tar add no quarantine mark.
app_id=xyz.ashray.clodex.menubar
cli_id=xyz.ashray.clodex.cli
# SHA-1 of the release certificate, also in src/layout.rs.
certificate='2587f9ca8ce882159e991a4d959ab15264a5b560'

case "$(uname -s)" in
  Darwin)
    # uname -m says x86_64 in a Rosetta terminal, so ask for the chip itself.
    if [ "$(sysctl -n hw.optional.arm64 2>/dev/null)" != 1 ]; then
      echo "clodex: this needs a Mac with Apple silicon; Intel Macs stay on v0.5.0" >&2
      exit 1
    fi
    target="aarch64-apple-darwin"
    ;;
  Linux)
    case "$(uname -m)" in
      arm64 | aarch64) target="aarch64-unknown-linux-musl" ;;
      x86_64 | amd64) target="x86_64-unknown-linux-musl" ;;
      *) echo "clodex: unsupported CPU $(uname -m)" >&2; exit 1 ;;
    esac
    ;;
  *) echo "clodex: unsupported OS $(uname -s) (use install.ps1 on Windows)" >&2; exit 1 ;;
esac
asset="clodex-$target.tar.gz"

if [ -n "${CLODEX_BIN_DIR:-}" ]; then
  bin_dir="$CLODEX_BIN_DIR"
elif [ "$(id -u)" = "0" ]; then
  bin_dir="/usr/local/bin"
else
  bin_dir="$HOME/.local/bin"
fi

tmp=$(mktemp -d)
swap=""
cleanup() {
  # An interruption must not lose the installed app.
  if [ -n "$swap" ] && [ -d "$swap/previous.app" ] && [ ! -e "$app" ]; then
    mv "$swap/previous.app" "$app"
  fi
  rm -rf "$tmp" ${swap:+"$swap"}
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM
if [ "$version" = "latest" ] && [ "$target" = "aarch64-apple-darwin" ]; then
  # A release can be out for other systems before its Mac download is: use the
  # newest one that has it.
  curl -fsSL "https://api.github.com/repos/$repo/releases?per_page=20" -o "$tmp/releases.json"
  version=$(tr ',' '\n' <"$tmp/releases.json" | awk -v asset="$asset" -F '"' '
    /"tag_name":/ { tag=$4 }
    /"name":/ && index($0, "\"" asset "\"") { print tag; exit }')
  [ -n "$version" ] || { echo "clodex: there is no Mac release yet" >&2; exit 1; }
fi
if [ "$version" = "latest" ]; then
  base="https://github.com/$repo/releases/latest/download"
else
  base="https://github.com/$repo/releases/download/$version"
fi
# scripts/release-mac.sh installs from a local folder before it publishes.
base="${CLODEX_DOWNLOAD_BASE:-$base}"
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
if [ "$target" = "aarch64-apple-darwin" ]; then
  fresh="$tmp/clodex-$target/Clodex.app"
  inner="Contents/Helpers/clodex"
  helper="Contents/MacOS/clodex-menubar"
  app="$HOME/Applications/Clodex.app"
  is_clodex() {
    [ -d "$1" ] && [ ! -L "$1" ] &&
      [ "$(plutil -extract CFBundleIdentifier raw "$1/Contents/Info.plist" 2>/dev/null)" = "$app_id" ]
  }
  # The checksum only shows that the download is complete. The certificate
  # shows who built it.
  codesign --verify --deep --strict "$fresh" &&
    codesign --verify --strict -R="identifier \"$app_id\" and certificate leaf = H\"$certificate\"" "$fresh" &&
    codesign --verify --strict -R="identifier \"$cli_id\" and certificate leaf = H\"$certificate\"" "$fresh/$inner" || {
    echo "clodex: Clodex.app is not signed with clodex's release certificate; nothing was installed" >&2
    exit 1
  }
  if [ -e "$app" ] || [ -L "$app" ]; then
    is_clodex "$app" || { echo "clodex: $app is something else; move it away first" >&2; exit 1; }
  fi
  # Releases before 0.5.1 kept the app next to the command.
  old_app="$bin_dir/Clodex.app"
  is_clodex "$old_app" || old_app=""
  pids=""
  for from in "$app" "$old_app"; do
    [ -z "$from" ] || pids="$pids $(pgrep -f "^$from/$helper" || true)"
  done
  at_login=0
  if [ -n "$old_app" ] && [ "$("$old_app/$helper" --login-item-status 2>/dev/null)" = enabled ]; then
    at_login=1
  fi
  mkdir -p "$HOME/Applications"
  swap=$(mktemp -d "$HOME/Applications/.clodex-install.XXXXXX")
  cp -R "$fresh" "$swap/Clodex.app"
  if [ -d "$app" ]; then mv "$app" "$swap/previous.app"; fi
  mv "$swap/Clodex.app" "$app"
  # Renamed over the old command, which a running clodex may still use.
  ln -s "$app/$inner" "$bin_dir/.clodex-new-$$"
  mv -f "$bin_dir/.clodex-new-$$" "$bin_dir/clodex"
  echo "clodex: installed $app and linked $bin_dir/clodex"
  if [ "$at_login" = 1 ]; then
    # macOS ties a login item to the place of its app.
    "$old_app/$helper" --unregister-login-item >/dev/null 2>&1 || true
    "$app/$helper" --register-login-item >/dev/null ||
      echo "clodex: turn the menu bar's login item on again in its menu" >&2
  fi
  [ -z "$old_app" ] || rm -rf "$old_app"
  # shellcheck disable=SC2086 # a list of process IDs
  if [ -n "${pids# }" ] && kill $pids 2>/dev/null; then
    sleep 1
    open -n "$app" || true
  fi
else
  install -m 0755 "$tmp/clodex-$target/clodex" "$bin_dir/clodex"
  echo "clodex: installed $bin_dir/clodex"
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
