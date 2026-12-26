#!/usr/bin/env bash
# Build Clodex.app (the macOS menu bar app, with the CLI inside it) for Apple
# silicon. Runs on a Mac (Swift, not Rust).
#   apps/menubar/build.sh OUTPUT.app CLI_BINARY
# With MACOS_SIGNING_KEY (a PEM file) it signs with the project's release
# certificate, so macOS sees every release as the same app and keeps its
# permissions. Without it the build is ad-hoc signed, for development only.
set -euo pipefail

component_root="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(cd "${component_root}/../.." && pwd)"
[[ $# -eq 2 && "$1" = /*.app ]] || { sed -n '4p' "$0" >&2; exit 2; }
output="$1"
cli="$2"
binary="${output}/Contents/MacOS/clodex-menubar"
version="$(sed -n '/^\[package\]/,/^\[/ s/^version = "\([^"]*\)"/\1/p' "${repo_root}/Cargo.toml" | head -n 1)"
bundle_version="${version%%[-+]*}"
[[ -n "${version}" ]] || { echo "could not read the version from Cargo.toml" >&2; exit 1; }
[[ "$(lipo -archs "$cli")" == arm64 ]] || { echo "$cli is not built for Apple silicon" >&2; exit 1; }

rm -rf "${output}"
mkdir -p "$(dirname "${binary}")" "${output}/Contents/Helpers"
cp "${component_root}/Info.plist" "${output}/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString ${bundle_version}" "${output}/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleVersion ${bundle_version}" "${output}/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :ClodexVersion ${version}" "${output}/Contents/Info.plist"

swiftc -O -swift-version 5 \
  -target arm64-apple-macos13.0 \
  "${component_root}/Sources/AppDelegate.swift" \
  "${component_root}/Sources/Clodex.swift" \
  "${component_root}/Sources/LiveboardCopyHUD.swift" \
  "${component_root}/Sources/SystemIntegration.swift" \
  "${component_root}/Sources/main.swift" \
  -o "${binary}"
strip -S -x "${binary}"
install -m 755 "$cli" "${output}/Contents/Helpers/clodex"

app_id=xyz.ashray.clodex.menubar
cli_id=xyz.ashray.clodex.cli
if [[ -n "${MACOS_SIGNING_KEY:-}" ]]; then
  # rcodesign signs with a key file, so no keychain or Apple account is involved.
  tool=0.29.0
  tool_sha256=d98372d5524226ccf9dc0eda03d4e4f5826182dabb2fc3f2bd303ed9113a748d
  tools="$HOME/Library/Caches/apple-codesign-$tool"
  rcodesign="$tools/apple-codesign-$tool-macos-universal/rcodesign"
  if [[ ! -x "$rcodesign" ]]; then
    download="$(mktemp -d)"
    trap 'rm -rf "$download"' EXIT
    curl --proto '=https' --tlsv1.2 -fsSL --retry 3 -o "$download/tool.tar.gz" \
      "https://github.com/indygreg/apple-platform-rs/releases/download/apple-codesign%2F$tool/apple-codesign-$tool-macos-universal.tar.gz"
    echo "$tool_sha256  $download/tool.tar.gz" | shasum -a 256 -c - >/dev/null
    mkdir -p "$tools"
    tar -xzf "$download/tool.tar.gz" -C "$tools"
  fi
  certificate="$component_root/signing/release.pem"
  "$rcodesign" sign --pem-file "$MACOS_SIGNING_KEY" --pem-file "$certificate" \
    --binary-identifier "Contents/Helpers/clodex:$cli_id" "$output" >/dev/null 2>&1 ||
    { echo "rcodesign could not sign $output" >&2; exit 1; }
  leaf="$(/usr/bin/openssl x509 -in "$certificate" -noout -fingerprint -sha1 | sed 's/.*=//; s/://g' | tr 'A-F' 'a-f')"
  codesign --verify --strict -R="identifier \"$app_id\" and certificate leaf = H\"$leaf\"" "$output"
  codesign --verify --strict -R="identifier \"$cli_id\" and certificate leaf = H\"$leaf\"" "$output/Contents/Helpers/clodex"
  signed="release certificate"
else
  codesign --force --sign - --identifier "$cli_id" "$output/Contents/Helpers/clodex"
  codesign --force --sign - "$output"
  signed="ad-hoc, for development only"
fi
codesign --verify --deep --strict "$output"
printf 'Built %s (v%s, %s)\n' "$output" "$version" "$signed"
