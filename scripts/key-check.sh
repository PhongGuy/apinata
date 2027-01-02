#!/usr/bin/env bash
# Presses real keys in a small window of the app on real X servers, each alone in a container, and
# counts the presses the app got wrong. Your own screen, keyboard and settings are never touched.
#   scripts/key-check.sh [xvfb|xorg|xwayland]...   the servers to try; all three by default
# KEY_CHECK_PARTS picks the parts to run (default "held together map repeat typing stall"), HELD
# and TOGETHER set how many rounds those two take, and KEY_CHECK_BIN names an example built before.
# Fails when a held key answered a question or a fresh press was lost. `stall` only reports.
set -euo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
TOOL=${CONTAINER_TOOL:-podman}
IMAGE=localhost/apinata-key-check:1

for server in "$@"; do
  case $server in
    xvfb | xorg | xwayland) ;;
    *) echo "key-check: unknown server '$server'" >&2; exit 2 ;;
  esac
done
(($# > 0)) || set -- xvfb xorg xwayland

bin=${KEY_CHECK_BIN:-}
if [[ -z $bin ]]; then
  cargo build --manifest-path "$ROOT/Cargo.toml" --locked -p apinata-app --example key_check
  bin=${CARGO_TARGET_DIR:-$ROOT/target}/debug/examples/key_check
fi
bin=$(realpath "$bin")

"$TOOL" build --quiet -t "$IMAGE" -f "$ROOT/scripts/key-check/Containerfile" "$ROOT/scripts/key-check" >/dev/null

failed=0
for server in "$@"; do
  # No network and no display of the host: the container sees only the program and its driver.
  "$TOOL" run --rm --init --network=none --security-opt label=disable \
    -v "$bin:/check/key_check:ro" -v "$ROOT/scripts/key-check:/check/driver:ro" \
    -e HELD="${HELD:-60}" -e TOGETHER="${TOGETHER:-40}" \
    -e PARTS="${KEY_CHECK_PARTS:-held together map repeat typing stall}" \
    "$IMAGE" bash /check/driver/rounds.sh "$server" || failed=1
done
exit "$failed"
