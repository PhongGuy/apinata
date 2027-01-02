#!/usr/bin/env bash
# Tests for scripts/vendor-gpui-linux.sh that never reach the network: VENDOR_CRATE feeds a small
# made-up release, VENDOR_ROOT points at a scratch tree, and a curl on PATH records any call.
set -euo pipefail
SCRIPT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)/vendor-gpui-linux.sh"
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
FAILS=0
fail() { echo "FAIL: $*" >&2; FAILS=$((FAILS + 1)); }
NAME=gpui_platform_linux
CLIENT=src/linux/x11/client.rs

mkdir -p "$WORK/bin"
printf '#!/bin/sh\ntouch "%s/curl-called"\nexit 1\n' "$WORK" > "$WORK/bin/curl"
chmod +x "$WORK/bin/curl"

# release VERSION CLIENT-TEXT: an archive named VERSION.crate, and its hash in VERSION.sha.
release() {
  local dir=$WORK/release/$NAME-$1
  mkdir -p "$dir/src/linux/x11"
  printf '[package]\nname = "%s"\nversion = "%s"\n' "$NAME" "$1" > "$dir/Cargo.toml"
  echo 'version = 4' > "$dir/Cargo.lock"
  printf '%s\n' "$2" > "$dir/$CLIENT"
  tar -czf "$WORK/$1.crate" -C "$WORK/release" "$NAME-$1"
  sha256sum "$WORK/$1.crate" | cut -d' ' -f1 > "$WORK/$1.sha"
}

# tree NAME: a scratch checkout holding an older copy.
tree() {
  mkdir -p "$WORK/$1/vendor/$NAME"
  printf '# Why this copy exists.\nversion = "0.1.0"\n[changed]\n' > "$WORK/$1/vendor/$NAME/UPSTREAM.toml"
  echo old > "$WORK/$1/vendor/$NAME/gone-in-the-new-release"
  printf 'before\n| `vendor/%s/` | %s 0.1.0 | https://x/%s-0.1.0.crate (SHA-256 `00`), changed | per file |\nafter\n' \
    "$NAME" "$NAME" "$NAME" > "$WORK/$1/THIRD-PARTY.md"
  cat > "$WORK/$1/vendor/$NAME.patch" <<'P'
--- a/src/linux/x11/client.rs
+++ b/src/linux/x11/client.rs
@@ -1 +1,2 @@
-fn keys() {}
+// Modified by the Apinata project.
+fn keys() { /* fixed */ }
P
  cp -r "$WORK/$1" "$WORK/$1.before"
}

# run TREE VERSION [SHA]
run() {
  PATH="$WORK/bin:$PATH" VENDOR_ROOT="$WORK/$1" VENDOR_CRATE="$WORK/$2.crate" \
    VENDOR_SHA256="${3:-$(cat "$WORK/$2.sha")}" bash "$SCRIPT" "$2"
}

# refused TREE VERSION WHY [SHA]
refused() {
  if run "$1" "$2" "${4:-}" > "$WORK/out" 2>&1; then fail "$3: accepted"; fi
  diff -r "$WORK/$1.before" "$WORK/$1" > /dev/null || fail "$3: the tree changed"
}

hash_of() { sha256sum "$1" | cut -d' ' -f1; }

test_a_release_replaces_the_copy_and_its_record() {
  tree ok
  release 0.9.0 'fn keys() {}'
  run ok 0.9.0 > "$WORK/out" 2>&1 || fail "the update failed: $(cat "$WORK/out")"
  local copy=$WORK/ok/vendor/$NAME record
  [[ ! -e $copy/gone-in-the-new-release && ! -e $copy/Cargo.lock ]] || fail "a file was left behind"
  [[ $(head -n 1 "$copy/Cargo.toml") == *"Modified by the Apinata project"* ]] || fail "no notice"
  grep -qx '\[workspace\]' "$copy/Cargo.toml" || fail "no workspace table"
  record=$(cat "$copy/UPSTREAM.toml")
  [[ $record == "# Why this copy exists."* ]] || fail "the introduction is gone"
  [[ $record == *"version = \"0.9.0\""*"crate_sha256 = \"$(cat "$WORK/0.9.0.sha")\""* ]] || fail "$record"
  local changed=${record#*\[changed\]} files=${record#*\[files\]}
  changed=${changed%%\[added\]*}
  [[ $changed == *"\"Cargo.toml\" = \"$(hash_of "$copy/Cargo.toml")\""* ]] || fail "changed: $changed"
  grep -q fixed "$copy/$CLIENT" || fail "the patch was not applied"
  [[ $changed == *"\"$CLIENT\" = \"$(hash_of "$copy/$CLIENT")\""* ]] || fail "changed: $changed"
  for name in Cargo.toml Cargo.lock "$CLIENT"; do
    [[ $files == *"\"$name\" = \"$(hash_of "$WORK/release/$NAME-0.9.0/$name")\""* ]] || fail "files: $name"
  done
  [[ $(sed -n 2p "$WORK/ok/THIRD-PARTY.md") == *"$NAME 0.9.0 |"*"$NAME-0.9.0.crate (SHA-256 \`$(cat "$WORK/0.9.0.sha")\`)"* ]] ||
    fail "$(cat "$WORK/ok/THIRD-PARTY.md")"
  [[ $(ls -A "$WORK/ok/vendor" | wc -l) == $(ls -A "$WORK/ok.before/vendor" | wc -l) ]] || fail "scratch files stayed"
}

test_another_archive_than_the_index_lists_changes_nothing() {
  tree tampered
  release 0.9.1 'fn keys() {}'
  refused tampered 0.9.1 "a wrong hash" "$(printf '0%.0s' {1..64})"
}

test_an_unexpected_notice_row_changes_nothing() {
  release 0.9.2 'fn keys() {}'
  tree norow
  echo 'no row' | tee "$WORK/norow/THIRD-PARTY.md" > "$WORK/norow.before/THIRD-PARTY.md"
  refused norow 0.9.2 "no row"
}

test_a_release_the_patch_does_not_fit_changes_nothing() {
  tree moved
  release 0.9.3 'fn other() {}'
  refused moved 0.9.3 "a patch that does not fit"
  grep -q "$NAME.patch" "$WORK/out" || fail "the message does not name the patch: $(cat "$WORK/out")"
}

test_a_missing_patch_changes_nothing() {
  tree nopatch
  rm "$WORK/nopatch/vendor/$NAME.patch" "$WORK/nopatch.before/vendor/$NAME.patch"
  release 0.9.4 'fn keys() {}'
  refused nopatch 0.9.4 "no patch"
}

test_a_missing_version_is_refused() {
  tree usage
  if PATH="$WORK/bin:$PATH" VENDOR_ROOT="$WORK/usage" bash "$SCRIPT" > /dev/null 2>&1; then fail "no version"; fi
  diff -r "$WORK/usage.before" "$WORK/usage" > /dev/null || fail "no version: the tree changed"
}

for t in $(declare -F | awk '{print $3}' | grep '^test_'); do "$t"; done
[[ ! -e $WORK/curl-called ]] || fail "the script reached for the network"
((FAILS == 0)) || { echo "$FAILS failed" >&2; exit 1; }
echo "vendor-gpui-linux: all passed"
