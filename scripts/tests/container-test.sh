#!/usr/bin/env bash
# Tests for the pure helpers and the publish guard in scripts/container.sh. The real
# build and smoke run under `make container-check`.
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/../container.sh"
CONTAINER_SH=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)/container.sh

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
FAILS=0
fail() { echo "FAIL: $*" >&2; FAILS=$((FAILS + 1)); }

test_oci_arch_maps_rust_arches_and_refuses_others() {
  [[ $(oci_arch x86_64) == amd64 ]] || fail "x86_64: $(oci_arch x86_64)"
  [[ $(oci_arch aarch64) == arm64 ]] || fail "aarch64: $(oci_arch aarch64)"
  if oci_arch riscv64 >/dev/null 2>&1; then fail "riscv64 accepted"; fi
}

test_image_tags_adds_minor_and_latest_only_for_stable_versions() {
  [[ $(image_tags ghcr.io/PhongGuy/apinata 1.2.3 | tr '\n' ' ') == \
    "ghcr.io/phongguy/apinata:1.2.3 ghcr.io/phongguy/apinata:1.2 ghcr.io/phongguy/apinata:latest " ]] \
    || fail "stable: $(image_tags ghcr.io/PhongGuy/apinata 1.2.3 | tr '\n' ' ')"
  [[ $(image_tags ghcr.io/o/apinata 1.2.3-rc.1 | tr '\n' ' ') == "ghcr.io/o/apinata:1.2.3-rc.1 " ]] \
    || fail "prerelease: $(image_tags ghcr.io/o/apinata 1.2.3-rc.1 | tr '\n' ' ')"
  if image_tags ghcr.io/o/apinata 1.2 >/dev/null 2>&1; then fail "a two-part version accepted"; fi
  if image_tags ghcr.io/o/apinata v1.2.3 >/dev/null 2>&1; then fail "a v-prefixed version accepted"; fi
}

test_created_at_formats_the_epoch_as_utc() {
  [[ $(created_at 0) == 1970-01-01T00:00:00Z ]] || fail "epoch 0: $(created_at 0)"
  [[ $(created_at 1764633600) == 2025-12-02T00:00:00Z ]] || fail "2025: $(created_at 1764633600)"
}

# A fake container tool that logs each call and its stdin, and answers `manifest inspect`
# of a registry reference with the exit status and message the test sets.
fake_tool() {
  local dir=$WORK/fake-$1
  mkdir -p "$dir"
  cat >"$dir/tool" <<EOF
#!/usr/bin/env bash
echo "\$*" >>"$dir/calls"
if [[ \$1 == login ]]; then cat >"$dir/stdin"; fi
if [[ \$1 == manifest && \$2 == inspect && \$3 == docker://* ]]; then
  echo "$3" >&2
  exit $2
fi
if [[ \$1 == manifest && \$2 == push ]]; then
  for a in "\$@"; do [[ \$a == --digestfile=* ]] && printf 'sha256:%064d' 7 >"\${a#--digestfile=}"; done
fi
exit 0
EOF
  chmod +x "$dir/tool"
  echo "$dir"
}

publish_with() {
  local dir=$1 version=$2
  REGISTRY_USER=bot REGISTRY_PASSWORD=hunter2 CONTAINER_TOOL=$dir/tool \
    bash "$CONTAINER_SH" publish localhost/apinata:"$version" ghcr.io/PhongGuy/apinata "$version"
}

test_publish_pushes_every_tag_and_keeps_the_password_out_of_arguments() {
  local dir out
  dir=$(fake_tool new 125 "manifest unknown")
  out=$(publish_with "$dir" 1.2.3 2>"$dir/err") || { fail "publish failed: $(cat "$dir/err")"; return 0; }
  [[ $(cat "$dir/stdin") == hunter2 ]] || fail "password not on stdin"
  grep -q hunter2 "$dir/calls" && fail "password in arguments"
  grep -qx 'login --username bot --password-stdin ghcr.io' "$dir/calls" || fail "login: $(cat "$dir/calls")"
  local tag
  for tag in 1.2.3 1.2 latest; do
    grep -q "^manifest push --all .* localhost/apinata:1.2.3 docker://ghcr.io/phongguy/apinata:$tag\$" "$dir/calls" \
      || fail "no push of $tag: $(cat "$dir/calls")"
  done
  [[ $out == "digest=sha256:$(printf '%064d' 7)" ]] || fail "digest line: $out"
}

test_publish_refuses_a_version_already_in_the_registry() {
  local dir
  dir=$(fake_tool taken 0 "")
  if publish_with "$dir" 1.2.3 >/dev/null 2>&1; then fail "an existing version was published over"; fi
  grep -q '^manifest push' "$dir/calls" && fail "pushed after finding the version"
  return 0
}

test_publish_fails_closed_when_the_registry_cannot_be_asked() {
  local dir
  dir=$(fake_tool down 125 "connection refused")
  if publish_with "$dir" 1.2.3 >/dev/null 2>&1; then fail "published without knowing the registry state"; fi
  grep -q '^manifest push' "$dir/calls" && fail "pushed without knowing the registry state"
  return 0
}

test_publish_needs_the_registry_credentials() {
  local dir
  dir=$(fake_tool nocreds 125 "manifest unknown")
  if CONTAINER_TOOL=$dir/tool bash "$CONTAINER_SH" publish localhost/apinata:1.2.3 ghcr.io/o/apinata 1.2.3 >/dev/null 2>&1; then
    fail "published without credentials"
  fi
  [[ -e $dir/calls ]] && fail "ran the tool without credentials"
  return 0
}

for t in $(declare -F | awk '{print $3}' | grep '^test_'); do "$t"; done
if ((FAILS > 0)); then echo "$FAILS failure(s)" >&2; exit 1; fi
echo "container tests passed"
