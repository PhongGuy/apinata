#!/usr/bin/env bash
# Replaces vendor/gpui_platform_linux with a release of that crate from crates.io, applies our fix,
# vendor/gpui_platform_linux.patch, and rewrites its record, UPSTREAM.toml, and its THIRD-PARTY.md
# row. Everything changes or nothing does: a release the patch no longer fits stops it, and the
# patch then has to be redone for that release first.
#   scripts/vendor-gpui-linux.sh VERSION
# VENDOR_CRATE=<file> with VENDOR_SHA256 reads a local archive instead of downloading, and
# VENDOR_ROOT=<dir> works on another tree, so the tests never reach the network.
set -euo pipefail

ROOT=${VENDOR_ROOT:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)}
NAME=gpui_platform_linux
DEST=$ROOT/vendor/$NAME
NOTICES=$ROOT/THIRD-PARTY.md
version=${1:-}

die() { echo "vendor-gpui-linux: $*" >&2; exit 1; }
[[ $version =~ ^[0-9A-Za-z.+-]+$ ]] || die "usage: scripts/vendor-gpui-linux.sh VERSION"

work=$(mktemp -d "$ROOT/vendor/.new.XXXXXX")
trap 'rm -rf "$work"' EXIT
fetch() {
  curl --fail --silent --show-error --location --retry 3 --proto '=https' --proto-redir '=https' \
    --user-agent crate-vendor -o "$1" "$2"
}

url=https://static.crates.io/crates/$NAME/$NAME-$version.crate
if [[ -n ${VENDOR_CRATE:-} ]]; then
  cp "$VENDOR_CRATE" "$work/crate"
  sha=${VENDOR_SHA256:?the SHA-256 of VENDOR_CRATE}
else
  fetch "$work/crate" "$url"
  # The index is another host than the archive's, and the one cargo checks downloads against.
  fetch "$work/index" "https://index.crates.io/gp/ui/$NAME"
  sha=$(jq -r --arg version "$version" 'select(.vers == $version) | .cksum' "$work/index")
fi
[[ $(sha256sum "$work/crate" | cut -d' ' -f1) == "$sha" ]] ||
  die "the archive is not the one crates.io lists for $version"
tar -xzf "$work/crate" -C "$work"
new=$work/$NAME-$version
[[ -f $new/Cargo.toml ]] || die "the archive holds no $NAME-$version/Cargo.toml"

# `"path" = "sha256"` for every file under the copy, in one order everywhere.
hashes() {
  (cd "$new" && find . -type f -printf '%P\0' | LC_ALL=C sort -z | xargs -0 sha256sum) |
    sed -E 's/^([0-9a-f]{64})  (.*)$/"\2" = "\1"/'
}
hashes > "$work/released"

# The workspace's own lock decides the versions; this one would only go stale.
rm -f "$new/Cargo.lock"
{
  echo "# Modified by the Apinata project; UPSTREAM.toml lists the changed files."
  cat "$new/Cargo.toml"
  printf '\n# Its own workspace, so cargo never walks up into an enclosing checkout.\n[workspace]\n'
} > "$work/manifest"
mv "$work/manifest" "$new/Cargo.toml"

patch --directory="$new" --strip=1 --fuzz=0 --no-backup-if-mismatch --input="$DEST.patch" ||
  die "vendor/$NAME.patch does not fit $version; nothing was changed"

hashes > "$work/ours"
# The record keeps its own introduction and gets everything below it anew.
{
  sed '/^version = /,$d' "$DEST/UPSTREAM.toml"
  printf 'version = "%s"\ncrate_sha256 = "%s"\nleft_out = ["Cargo.lock"]\n' "$version" "$sha"
  printf '\n[changed]\n'
  grep -vxFf "$work/released" "$work/ours" || true
  printf '\n[added]\n\n[files]\n'
  cat "$work/released"
} > "$work/record"
mv "$work/record" "$new/UPSTREAM.toml"

# Rewrite the one row that starts with the copy's path; any other count leaves everything.
start="| \`vendor/$NAME/\` |"
awk -v start="$start" -v name="$NAME" -v version="$version" -v sha="$sha" '
  index($0, start) == 1 {
    rows++
    ok = sub(name " [0-9][^ ]* [|]", name " " version " |") \
      && sub(name "-[0-9][^ ]*[.]crate", name "-" version ".crate") \
      && sub(/SHA-256 `[0-9a-f]+`/, "SHA-256 `" sha "`")
    if (!ok) bad = 1
  }
  { print }
  END { exit rows != 1 || bad }
' "$NOTICES" > "$work/notices" || die "THIRD-PARTY.md has no single row for vendor/$NAME/ as expected"

mv "$DEST" "$work/old"
mv "$new" "$DEST"
cat "$work/notices" > "$NOTICES"
echo "vendor/$NAME is $version now. Raise it in both lock files:"
echo "  cargo update -p $NAME && cargo update --manifest-path tools/apinata-pilot/Cargo.toml -p $NAME"
echo "then run scripts/key-check.sh and make check."
