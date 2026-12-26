#!/usr/bin/env bash
# Builds, signs and publishes the Mac download of a release, for Apple silicon.
#   scripts/release-mac.sh X.Y.Z [--cli FILE]
# GitHub Actions runs it on a Mac runner. Run it on your own Mac when no runner is available: it signs
# with the same key, from the login Keychain. It builds the pushed tag, never the working tree, and
# never replaces a Mac download that is already published.
# --cli uses a CLI binary built elsewhere from the same tag.
set -euo pipefail

repo='amxv/clodex'
cli='clodex'
app='Clodex.app'
workflow=release-macos.yml
die() { echo "release-mac: $*" >&2; exit 1; }
say() { echo "release-mac: $*"; }

version="${1:-}"
version="${version#v}"
prebuilt=''
case "$#:${2:-}" in
  1:) ;;
  3:--cli) prebuilt="$(cd "$(dirname "$3")" && pwd)/$(basename "$3")" ;;
  *) sed -n '2,3p' "$0" >&2; exit 2 ;;
esac
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die "expected a version like 1.2.3"
[[ "$(uname -s)" == Darwin ]] || die "this needs a Mac"
tag="v$version"
cd "$(dirname "$0")/.."
name=clodex-aarch64-apple-darwin
archive="$name.tar.gz"

published() {
  local names
  names="$(gh release view "$tag" --repo "$repo" --json assets --jq '.assets[].name')" ||
    die "there is no $tag release yet; the other platforms' build creates it"
  grep -Fxq "$archive" <<<"$names"
}
if published; then say "$tag already has its Mac download"; exit 0; fi

temporary="$(mktemp -d)"
work="$temporary/source"
cleanup() {
  git worktree remove --force "$work" >/dev/null 2>&1 || true
  rm -rf "$temporary"
}
trap cleanup EXIT
trap 'exit 1' INT TERM HUP

git fetch --quiet --force origin "refs/tags/$tag:refs/tags/$tag" || die "$tag is not pushed"
git worktree add --quiet --detach "$work" "$tag"
grep -Fxq "version = \"$version\"" "$work/Cargo.toml" || die "Cargo.toml in $tag has another version"

# The key is a base64 PKCS#8 key: a secret in GitHub Actions, a login Keychain item on a Mac.
key="$temporary/key.pem"
encoded="${MACOS_SIGNING_KEY_BASE64:-}"
if [[ -z "$encoded" ]]; then
  [[ -z "${GITHUB_ACTIONS:-}" ]] || die "the MACOS_SIGNING_KEY_BASE64 secret is missing. Run node scripts/provision-signing.mjs on the Mac that has the key. Never create a new one"
  encoded="$(security find-generic-password -s "$repo release signing key" -w 2>/dev/null)" ||
    die "this Mac's Keychain has no \"$repo release signing key\""
fi
(umask 077; { echo '-----BEGIN PRIVATE KEY-----'; fold -w 64 <<<"$encoded"; echo '-----END PRIVATE KEY-----'; } >"$key")
unset encoded MACOS_SIGNING_KEY_BASE64
certificate="$work/apps/menubar/signing/release.pem"
[[ -f "$certificate" ]] || die "$tag has no release certificate. Never create a new one; restore apps/menubar/signing/release.pem from Git history"
[[ "$(/usr/bin/openssl pkey -in "$key" -pubout 2>/dev/null)" == "$(/usr/bin/openssl x509 -in "$certificate" -noout -pubkey)" ]] ||
  die "the signing key does not belong to the certificate in $tag"
leaf="$(/usr/bin/openssl x509 -in "$certificate" -noout -fingerprint -sha1 | sed 's/.*=//; s/://g' | tr 'A-F' 'a-f')"
grep -Fxq "certificate='$leaf'" "$work/scripts/install.sh" || die "install.sh in $tag does not pin the release certificate"

out="$temporary/out"
mkdir "$out"
stage="$temporary/stage/$name"
mkdir -p "$stage"
if [[ -n "$prebuilt" ]]; then
  cp "$prebuilt" "$stage/$cli"
else
  "$work/apps/menubar/build-cli.sh" "$stage/$cli"
fi
MACOS_SIGNING_KEY="$key" "$work/apps/menubar/build.sh" "$stage/$app" "$stage/$cli"
rm -f "$key"
if LC_ALL=C grep -raFq -e "$HOME/" -e "$work/" "$stage/$app"; then
  die "the build contains a path from this computer"
fi
cp "$work/README.md" "$stage/"
# The CLI is in the archive twice: inside the app, and beside it for the updaters of releases before
# 0.5.1, which look for it there. Anyone can still update from such a release, so keep both.
cp "$stage/$app/Contents/Helpers/$cli" "$stage/$cli"
[[ "$("$stage/$cli" --version)" == "clodex $version" ]] || die "the CLI does not report version $version"
COPYFILE_DISABLE=1 tar --uid 0 --gid 0 -czf "$out/$archive" -C "$temporary/stage" "$name"
checksum="$(shasum -a 256 "$out/$archive" | awk '{ print $1 }')"
echo "$checksum  $archive" >"$out/SHA256SUMS"

# Install the result the way a user would, in a throwaway home: first from scratch, then as an update.
home="$temporary/home"
mkdir "$home"
for _ in fresh update; do
  HOME="$home" CLODEX_HOME="$home/.clodex" CLODEX_BIN_DIR='' CLODEX_NO_SETUP=1 CLODEX_VERSION="$tag" \
    CLODEX_DOWNLOAD_BASE="file://$out" sh "$work/scripts/install.sh"
done
installed="$(HOME="$home" "$home/.local/bin/$cli" --version)"
[[ "$installed" == "clodex $version" ]] || die "the installed CLI reports \"$installed\", not $version"

if [[ -z "${GITHUB_ACTIONS:-}" ]]; then
  # A runner that turns up now must not publish a second build.
  for run in $(gh run list --repo "$repo" --workflow "$workflow" --branch "$tag" --json databaseId,status \
      --jq '.[] | select(.status != "completed") | .databaseId'); do
    say "cancelling the waiting GitHub Actions run $run"
    gh run cancel "$run" --repo "$repo" >/dev/null || true
    for _ in {1..60}; do
      [[ "$(gh run view "$run" --repo "$repo" --json status --jq .status)" != completed ]] || continue 2
      sleep 2
    done
    die "GitHub Actions run $run did not stop; nothing was published"
  done
fi
if published; then say "$tag got its Mac download in the meantime; nothing was replaced"; exit 0; fi
# Installers and updaters look the checksum up in the release's one SHA256SUMS. It goes first, so an
# archive that is there can always be installed; until then they stop without changing anything.
gh release download "$tag" --repo "$repo" --pattern SHA256SUMS --output "$temporary/SHA256SUMS"
{ grep -v "  $archive$" "$temporary/SHA256SUMS" || true; cat "$out/SHA256SUMS"; } >"$temporary/all"
mv "$temporary/all" "$out/SHA256SUMS"
gh release upload "$tag" "$out/SHA256SUMS" --repo "$repo" --clobber
gh release upload "$tag" "$out/$archive" --repo "$repo"

# GitHub can answer "not found" for a while after an upload. Finish when users can download it.
url="https://github.com/$repo/releases/download/$tag"
for _ in {1..40}; do
  if curl --proto '=https' -fsSL "$url/SHA256SUMS" 2>/dev/null | grep -Fxq "$checksum  $archive" &&
    [[ "$(curl --proto '=https' -fsSL "$url/$archive" 2>/dev/null | shasum -a 256 | awk '{ print $1 }')" == "$checksum" ]]; then
    say "published the Mac download of $tag"
    exit 0
  fi
  sleep 5
done
die "$archive is uploaded, but GitHub does not serve it with a matching checksum; check $url/$archive"
