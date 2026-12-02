#!/usr/bin/env bash
# Build Clodex.app (the macOS menu bar app). Runs on a Mac (Swift, not Rust).
#   apps/menubar/build.sh [OUTPUT.app] [arm64|x86_64]
set -euo pipefail

component_root="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(cd "${component_root}/../.." && pwd)"
output="${1:-${repo_root}/target/menubar/Clodex.app}"
arch="${2:-arm64}"
binary="${output}/Contents/MacOS/clodex-menubar"
version="$(sed -n '/^\[package\]/,/^\[/ s/^version = "\([^"]*\)"/\1/p' "${repo_root}/Cargo.toml" | head -n 1)"
bundle_version="${version%%[-+]*}"
[[ -n "${version}" ]] || { echo "could not read the version from Cargo.toml" >&2; exit 1; }

rm -rf "${output}"
mkdir -p "$(dirname "${binary}")"
cp "${component_root}/Info.plist" "${output}/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString ${bundle_version}" "${output}/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleVersion ${bundle_version}" "${output}/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :ClodexVersion ${version}" "${output}/Contents/Info.plist"

swiftc -O -swift-version 5 \
  -target "${arch}-apple-macos13.0" \
  "${component_root}/Sources/AppDelegate.swift" \
  "${component_root}/Sources/Clodex.swift" \
  "${component_root}/Sources/LiveboardCopyHUD.swift" \
  "${component_root}/Sources/SystemIntegration.swift" \
  "${component_root}/Sources/main.swift" \
  -o "${binary}"

codesign --force --sign - "${output}" >/dev/null
echo "${output}"
