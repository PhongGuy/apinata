#!/usr/bin/env bash
# Tests for the functions in scripts/release.sh.
set -euo pipefail
source "$(dirname "${BASH_SOURCE[0]}")/../release.sh"
RELEASE_SH=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)/release.sh

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
FAILS=0
fail() { echo "FAIL: $*" >&2; FAILS=$((FAILS + 1)); }

test_check_ref_accepts_only_the_matching_tag() {
  check_ref tag v1.2.3 1.2.3 false || fail "matching tag refused"
  if check_ref tag v1.2.4 1.2.3 false 2>/dev/null; then fail "mismatched tag accepted"; fi
  if check_ref tag 1.2.3 1.2.3 false 2>/dev/null; then fail "tag without v accepted"; fi
  check_ref tag v1.2.3 1.2.3 true || fail "matching tag refused on a dry run"
  if check_ref tag v0.0.0-test 1.2.3 true 2>/dev/null; then fail "mismatched tag accepted on a dry run"; fi
  local msg; msg=$(check_ref tag v9.9.9 1.2.3 false 2>&1) || true
  [[ $msg == *"v9.9.9"*"1.2.3"* ]] || fail "mismatch message: $msg"
}

test_check_ref_allows_a_branch_only_on_a_dry_run() {
  check_ref branch main 1.2.3 true || fail "dry run from a branch refused"
  if check_ref branch main 1.2.3 false 2>/dev/null; then fail "release from a branch accepted"; fi
  if check_ref branch main 1.2.3 "" 2>/dev/null; then fail "empty dry_run treated as a dry run"; fi
  if check_ref pull 1 1.2.3 true 2>/dev/null; then fail "unknown ref type accepted"; fi
}

test_select_targets_builds_the_matrix_in_a_fixed_order() {
  local linux='{"os":"ubuntu-24.04","target":"x86_64-unknown-linux-gnu"},{"os":"ubuntu-24.04-arm","target":"aarch64-unknown-linux-gnu"}'
  local windows='{"os":"windows-2025","target":"x86_64-pc-windows-msvc"}'
  local macos='{"os":"macos-15","target":"aarch64-apple-darwin"},{"os":"macos-15","target":"x86_64-apple-darwin"}'
  [[ $(select_targets "" false) == "{\"include\":[$linux,$windows,$macos]}" ]] || fail "empty: $(select_targets "" false)"
  [[ $(select_targets "macos, linux" true) == "{\"include\":[$linux,$macos]}" ]] || fail "subset: $(select_targets "macos, linux" true)"
  [[ $(select_targets windows true) == "{\"include\":[$windows]}" ]] || fail "windows: $(select_targets windows true)"
  local arm='{"os":"macos-15","target":"aarch64-apple-darwin"}'
  [[ $(select_targets macos-arm64 true) == "{\"include\":[$arm]}" ]] || fail "macos-arm64: $(select_targets macos-arm64 true)"
  [[ $(select_targets macos-arm64,macos true) == "{\"include\":[$macos]}" ]] || fail "macos-arm64 with macos: $(select_targets macos-arm64,macos true)"
}

test_select_targets_refuses_unknown_and_partial_releases() {
  if select_targets "linux,beos" true 2>/dev/null; then fail "unknown platform accepted"; fi
  if select_targets "linux" false 2>/dev/null; then fail "a release without every platform accepted"; fi
  if select_targets "linux,windows,macos-arm64" false 2>/dev/null; then fail "a release with one macOS leg accepted"; fi
  select_targets "windows,macos,linux" false >/dev/null || fail "a full release refused"
}

test_guard_prints_the_version_and_matrix() {
  local out
  out=$(bash "$RELEASE_SH" guard branch main true windows) || { fail "guard failed: $out"; return 0; }
  [[ $(sed -n 1p <<<"$out") =~ ^version=[0-9]+\.[0-9]+\.[0-9]+$ ]] || fail "guard version line: $out"
  [[ $(sed -n 2p <<<"$out") == 'matrix={"include":[{"os":"windows-2025","target":"x86_64-pc-windows-msvc"}]}' ]] \
    || fail "guard matrix line: $out"
  if bash "$RELEASE_SH" guard tag v0.0.0-test false "" >/dev/null 2>&1; then fail "a mismatched tag passed the guard"; fi
}

test_sums_writes_checksums_for_a_directory() {
  mkdir -p "$WORK/s"
  printf a >"$WORK/s/apinata-1-x.tar.gz"
  bash "$RELEASE_SH" sums "$WORK/s" || fail "sums failed"
  (cd "$WORK/s" && sha256sum -c --quiet SHA256SUMS) || fail "SHA256SUMS does not verify"
}

# The layout a per-platform artifact download leaves: files one level down.
test_sums_hashes_files_in_platform_subdirectories() {
  local d=$WORK/nested
  mkdir -p "$d/linux" "$d/macos"
  printf a >"$d/linux/apinata-1-x86_64-unknown-linux-gnu"; printf b >"$d/linux/apinata-app_1_amd64.deb"
  printf c >"$d/macos/Apinata_1_aarch64.dmg"; printf d >"$d/linux/notes.txt"
  bash "$RELEASE_SH" sums "$d" || fail "sums failed on a nested tree"
  [[ $(cut -d' ' -f3 "$d/SHA256SUMS" | tr '\n' ' ') == "linux/apinata-1-x86_64-unknown-linux-gnu linux/apinata-app_1_amd64.deb macos/Apinata_1_aarch64.dmg " ]] \
    || fail "nested SHA256SUMS names: $(cut -d' ' -f3 "$d/SHA256SUMS" | tr '\n' ' ')"
  (cd "$d" && sha256sum -c --quiet SHA256SUMS) || fail "nested SHA256SUMS does not verify"
}

test_sums_fails_when_nothing_is_hashed() {
  mkdir -p "$WORK/none"
  touch "$WORK/none/notes.txt"
  if bash "$RELEASE_SH" sums "$WORK/none" 2>/dev/null; then fail "sums passed with no artifacts"; fi
}

test_sums_list_the_updater_notes() {
  local d=$WORK/sums-notes
  mkdir -p "$d"
  printf a >"$d/apinata-1-x.tar.gz"; printf '{}' >"$d/notes.json"
  bash "$RELEASE_SH" sums "$d" || fail "sums failed"
  grep -q '  notes.json$' "$d/SHA256SUMS" || fail "notes.json not summed: $(cat "$d/SHA256SUMS")"
}

# Windows has no trusted certificate, so the build neither signs nor renames its files.
test_windows_is_never_signed_or_renamed() {
  if grep -nE 'WINDOWS_CERTIFICATE|signtool|-unsigned' "$RELEASE_SH"; then
    fail "release.sh still handles Windows signing"
  fi
}

test_macos_dmg_ad_hoc_signs_then_wraps_the_app() {
  local out=$WORK/mac
  mkdir -p "$out/Apinata.app/Contents"
  printf '#!/usr/bin/env bash\necho "codesign $*" >>"%s/mac.log"\n' "$WORK" >"$WORK/codesign"
  printf '#!/usr/bin/env bash\necho "hdiutil $*" >>"%s/mac.log"\ntouch "${@: -1}"\n' "$WORK" >"$WORK/hdiutil"
  chmod +x "$WORK/codesign" "$WORK/hdiutil"
  CODESIGN=$WORK/codesign HDIUTIL=$WORK/hdiutil macos_dmg "$out" 1.2.3 aarch64 || fail "macos_dmg failed"
  local want="codesign --force --deep --sign - $out/Apinata.app
codesign --verify --deep --strict $out/Apinata.app
hdiutil create -volname Apinata -srcfolder $out/Apinata.app -ov -format UDZO $out/Apinata_1.2.3_aarch64.dmg"
  [[ $(cat "$WORK/mac.log") == "$want" ]] || fail "macOS commands: $(cat "$WORK/mac.log")"
  [[ -f $out/Apinata_1.2.3_aarch64.dmg && ! -e $out/Apinata.app ]] || fail "dmg missing or app left: $(ls "$out")"
}

test_cli_zip_holds_the_exe_and_files() {
  printf 'MZ' >"$WORK/apinata.exe"; printf 'mit\n' >"$WORK/LICENSE-MIT"; printf 'readme\n' >"$WORK/README.md"
  mkdir -p "$WORK/licenses"; printf 'chai\n' >"$WORK/licenses/chai-MIT.txt"
  cli_zip "$WORK/apinata.exe" 9.9.9 x86_64-pc-windows-msvc "$WORK/zout" "$WORK/LICENSE-MIT" "$WORK/README.md" "$WORK/licenses"
  local z=$WORK/zout/apinata-9.9.9-x86_64-pc-windows-msvc.zip
  [[ -f $z ]] || { fail "zip not written"; return 0; }
  local listing; listing=$(unzip -Z1 "$z" | LC_ALL=C sort | tr '\n' ' ')
  local want="apinata-9.9.9-x86_64-pc-windows-msvc/ apinata-9.9.9-x86_64-pc-windows-msvc/LICENSE-MIT apinata-9.9.9-x86_64-pc-windows-msvc/README.md apinata-9.9.9-x86_64-pc-windows-msvc/apinata.exe apinata-9.9.9-x86_64-pc-windows-msvc/licenses/ apinata-9.9.9-x86_64-pc-windows-msvc/licenses/chai-MIT.txt "
  [[ $listing == "$want" ]] || fail "zip listing: $listing"
}

test_portable_realpath_matches_gnu_realpath() {
  local p
  for p in / "$WORK" "$WORK/a/../b" "$WORK/missing/x" "relative/../y"; do
    [[ $(portable_realpath -m -- "$p") == $(realpath -m -- "$p") ]] || fail "portable_realpath $p: $(portable_realpath -m -- "$p")"
  done
}

test_package_refuses_linux() {
  local msg
  if msg=$(package_main 2>&1); then fail "package ran on Linux"; fi
  [[ $msg == *"make package"* ]] || fail "Linux refusal message: $msg"
}

test_package_stops_at_the_first_failed_step() {
  # A fake macOS host whose release build fails: nothing after cargo build may run.
  local fake=$WORK/fail-bin root out
  root=$(cd "$(dirname "$RELEASE_SH")/.." && pwd)
  out=$root/target/release-test-$$
  mkdir -p "$fake"
  printf '#!/usr/bin/env bash\necho Darwin\n' >"$fake/uname"
  printf '#!/usr/bin/env bash\nif [[ $1 == pkgid ]]; then echo "x#apinata-cli@1.2.3"; exit 0; fi\nif [[ $1 == about ]]; then [[ $2 == --version ]] && echo cargo-about 0.9.3; exit 0; fi\necho "cargo $*" >>"%s/fail.log"\nexit 1\n' "$WORK" >"$fake/cargo"
  local t
  for t in codesign hdiutil gtar; do
    printf '#!/usr/bin/env bash\necho "%s $*" >>"%s/fail.log"\n' "$t" "$WORK" >"$fake/$t"
  done
  chmod +x "$fake"/*
  if PATH=$fake:$PATH OUT_DIR=$out env -u RELEASE_TARGET bash "$RELEASE_SH" package >/dev/null 2>&1; then fail "package exited 0 after a failed build"; fi
  rm -rf -- "$out"
  [[ $(cat "$WORK/fail.log") == "cargo build --release --locked -p apinata-cli -p apinata-app" ]] \
    || fail "steps ran after the failed build: $(tr '\n' '|' <"$WORK/fail.log")"
}

# A fake macOS host in DIR whose tools log to DIR/log: the build succeeds, the config step
# fails with its --output path logged as CONFIG, and lipo reports ARCHS for every file.
fake_macos_host() {
  local dir=$1 archs=$2 t
  mkdir -p "$dir"
  printf '#!/usr/bin/env bash\necho Darwin\n' >"$dir/uname"
  cat >"$dir/cargo" <<'FAKE'
#!/usr/bin/env bash
log=$(dirname "$0")/log
case $1 in
  pkgid) echo "x#apinata-cli@1.2.3" ;;
  about) if [[ $2 == --version ]]; then echo cargo-about 0.9.3; fi ;;
  xtask-lite)
    line=cargo
    while [[ $# -gt 0 ]]; do
      if [[ $1 == --output ]]; then line+=" --output CONFIG"; shift 2; else line+=" $1"; shift; fi
    done
    echo "$line" >>"$log"
    exit 1 ;;
  *) echo "cargo $*" >>"$log" ;;
esac
FAKE
  printf '#!/usr/bin/env bash\necho "lipo $*" >>"%s/log"\necho "%s"\n' "$dir" "$archs" >"$dir/lipo"
  for t in codesign hdiutil gtar; do
    printf '#!/usr/bin/env bash\necho "%s $*" >>"%s/log"\n' "$t" "$dir" >"$dir/$t"
  done
  chmod +x "$dir"/*
}

test_package_cross_compiles_for_the_release_target() {
  local fake=$WORK/cross-bin root out
  root=$(cd "$(dirname "$RELEASE_SH")/.." && pwd)
  out=$root/target/release-test-cross-$$
  fake_macos_host "$fake" x86_64
  if PATH=$fake:$PATH OUT_DIR=$out CARGO_TARGET_DIR=$WORK/ct RELEASE_TARGET=x86_64-apple-darwin \
    bash "$RELEASE_SH" package >/dev/null 2>&1; then fail "package exited 0 after a failed config step"; fi
  rm -rf -- "$out"
  local bin=$WORK/ct/x86_64-apple-darwin/release
  local want="cargo build --release --locked -p apinata-cli -p apinata-app --target x86_64-apple-darwin
lipo -archs $bin/apinata
lipo -archs $bin/apinata-app
cargo xtask-lite packager-config --out-dir $out --output CONFIG --target x86_64-apple-darwin"
  [[ $(cat "$fake/log") == "$want" ]] || fail "cross steps: $(cat "$fake/log")"
}

test_package_without_a_release_target_builds_for_the_host() {
  local fake=$WORK/host-bin root out
  root=$(cd "$(dirname "$RELEASE_SH")/.." && pwd)
  out=$root/target/release-test-host-$$
  fake_macos_host "$fake" x86_64
  if PATH=$fake:$PATH OUT_DIR=$out RELEASE_TARGET='' bash "$RELEASE_SH" package >/dev/null 2>&1; then
    fail "package exited 0 after a failed config step"
  fi
  rm -rf -- "$out"
  local want="cargo build --release --locked -p apinata-cli -p apinata-app
cargo xtask-lite packager-config --out-dir $out --output CONFIG"
  [[ $(cat "$fake/log") == "$want" ]] || fail "host steps: $(cat "$fake/log")"
}

test_package_stops_at_a_binary_of_the_wrong_architecture() {
  local fake=$WORK/arch-bin root out msg
  root=$(cd "$(dirname "$RELEASE_SH")/.." && pwd)
  out=$root/target/release-test-arch-$$
  fake_macos_host "$fake" arm64
  if msg=$(PATH=$fake:$PATH OUT_DIR=$out CARGO_TARGET_DIR=$WORK/ct RELEASE_TARGET=x86_64-apple-darwin \
    bash "$RELEASE_SH" package 2>&1 >/dev/null); then fail "package accepted an arm64 binary for x86_64"; fi
  rm -rf -- "$out"
  [[ $msg == *"arm64"*"x86_64"* ]] || fail "wrong-architecture message: $msg"
  if grep -q 'xtask-lite' "$fake/log"; then fail "packaging ran after the architecture check failed"; fi
}

test_check_archs_fails_closed() {
  local d=$WORK/lipo
  mkdir -p "$d"
  printf '#!/usr/bin/env bash\necho "${LIPO_SAYS-}"\nexit "${LIPO_EXIT:-0}"\n' >"$d/lipo"
  chmod +x "$d/lipo"
  LIPO=$d/lipo LIPO_SAYS=x86_64 check_archs x86_64-apple-darwin a b || fail "x86_64 refused"
  LIPO=$d/lipo LIPO_SAYS=arm64 check_archs aarch64-apple-darwin a || fail "arm64 refused for aarch64"
  if LIPO=$d/lipo LIPO_SAYS=arm64 check_archs x86_64-apple-darwin a 2>/dev/null; then fail "arm64 accepted for x86_64"; fi
  if LIPO=$d/lipo LIPO_SAYS="x86_64 arm64" check_archs x86_64-apple-darwin a 2>/dev/null; then fail "a universal binary accepted"; fi
  if LIPO=$d/lipo LIPO_SAYS="" check_archs x86_64-apple-darwin a 2>/dev/null; then fail "empty lipo output accepted"; fi
  if LIPO=$d/lipo LIPO_SAYS=x86_64 LIPO_EXIT=1 check_archs x86_64-apple-darwin a 2>/dev/null; then fail "a failed lipo accepted"; fi
  if LIPO=$d/missing check_archs x86_64-apple-darwin a 2>/dev/null; then fail "a missing lipo accepted"; fi
  if LIPO=$d/lipo LIPO_SAYS=x86_64 check_archs x86_64-pc-windows-msvc a 2>/dev/null; then fail "a non-macOS target accepted"; fi
  if LIPO=$d/lipo LIPO_SAYS=x86_64 check_archs x86_64-apple-darwin 2>/dev/null; then fail "no files accepted"; fi
}

test_macos_code_paths_avoid_bash4_only_syntax() {
  local bash4='mapfile|readarray|declare -A|local -A|\|&|;;&|\$\{[A-Za-z_]+(,,|\^\^|@[A-Za-z])'
  if grep -nE "$bash4" "$RELEASE_SH" | grep -vE '^[0-9]+:[[:space:]]*#'; then fail "release.sh uses bash 4 syntax"; fi
  if declare -f prepare_out_dir package_app cli_archive check_archs | grep -nE "$bash4"; then
    fail "a package-linux.sh function used on macOS uses bash 4 syntax"
  fi
}

test_macos_update_tarball_holds_only_the_bundle() {
  local out=$WORK/tarball
  mkdir -p "$out/Apinata.app/Contents/MacOS"
  printf exe >"$out/Apinata.app/Contents/MacOS/apinata-app"
  macos_update_tarball "$out" 1.2.3 aarch64 || fail "macos_update_tarball failed"
  local names
  names=$(tar -tzf "$out/Apinata_1.2.3_aarch64.app.tar.gz" | cut -d/ -f1 | sort -u)
  [[ $names == Apinata.app ]] || fail "top-level entries: $names"
  [[ -d $out/Apinata.app ]] || fail "the bundle was removed"
}

test_macos_dmg_also_writes_the_update_tarball() {
  local out=$WORK/mac2
  mkdir -p "$out/Apinata.app/Contents"
  printf '#!/usr/bin/env bash\n' >"$WORK/codesign2"
  printf '#!/usr/bin/env bash\ntouch "${@: -1}"\n' >"$WORK/hdiutil2"
  chmod +x "$WORK/codesign2" "$WORK/hdiutil2"
  CODESIGN=$WORK/codesign2 HDIUTIL=$WORK/hdiutil2 macos_dmg "$out" 1.2.3 x86_64 || fail "macos_dmg failed"
  [[ -f $out/Apinata_1.2.3_x86_64.app.tar.gz ]] || fail "no update tarball: $(ls "$out")"
}

test_update_map_lists_present_artifacts_by_target() {
  local d=$WORK/map
  mkdir -p "$d"
  touch "$d/apinata-app_1.2.3_x86_64.AppImage" "$d/Apinata_1.2.3_aarch64.app.tar.gz" \
    "$d/apinata-app_1.2.3_x64-setup.exe" "$d/apinata-1.2.3-x86_64-unknown-linux-gnu" \
    "$d/apinata-1.2.3-x86_64-pc-windows-msvc.exe" "$d/apinata-1.2.3-x86_64-unknown-linux-gnu.tar.gz"
  local want="app-linux-x86_64 apinata-app_1.2.3_x86_64.AppImage
app-macos-aarch64 Apinata_1.2.3_aarch64.app.tar.gz
app-windows-x86_64 apinata-app_1.2.3_x64-setup.exe
cli-linux-x86_64 apinata-1.2.3-x86_64-unknown-linux-gnu
cli-windows-x86_64 apinata-1.2.3-x86_64-pc-windows-msvc.exe"
  [[ $(update_map "$d" 1.2.3 | LC_ALL=C sort) == "$want" ]] || fail "map: $(update_map "$d" 1.2.3)"
}

test_update_manifest_strips_base_slashes_and_moves_the_manifest_out() {
  local d=$WORK/man out=$WORK/man-out
  mkdir -p "$d"
  touch "$d/apinata-1.2.3-x86_64-unknown-linux-gnu"
  printf '#!/usr/bin/env bash\necho "$*" >"%s/cargo.log"\nprintf "{}" >"${@: -1}/latest.json"\n' \
    "$WORK" >"$WORK/cargo-stub"
  chmod +x "$WORK/cargo-stub"
  CARGO=$WORK/cargo-stub update_manifest "$d" 1.2.3 https://h/dl// v1.2.3 "$out" || fail "update_manifest failed"
  [[ -f $out/latest.json && ! -e $d/latest.json ]] || fail "manifest not moved: $(ls "$d" "$out")"
  grep -q -- '^xtask update-manifest --version 1.2.3 --base-url https://h/dl/v1.2.3 --notes ' "$WORK/cargo.log" \
    || fail "cargo args: $(cat "$WORK/cargo.log")"
  CARGO=$WORK/cargo-stub update_manifest "$WORK/empty-$$" 1.2.3 https://h v1.2.3 "$out" 2>/dev/null \
    && fail "an empty directory must fail"
  return 0
}

test_update_manifest_lists_the_notes_only_when_built() {
  local d=$WORK/man-notes out=$WORK/man-notes-out
  mkdir -p "$d"
  touch "$d/apinata-1.2.3-x86_64-unknown-linux-gnu"
  printf '#!/usr/bin/env bash\necho "$*" >"%s/cargo.log"\nprintf "{}" >"${@: -1}/latest.json"\n' \
    "$WORK" >"$WORK/cargo-stub"
  chmod +x "$WORK/cargo-stub"
  CARGO=$WORK/cargo-stub update_manifest "$d" 1.2.3 https://h v1.2.3 "$out" || fail "update_manifest failed"
  if grep -q -- '--notes-asset' "$WORK/cargo.log"; then fail "notes listed without notes.json"; fi
  printf '{}' >"$d/notes.json"
  CARGO=$WORK/cargo-stub update_manifest "$d" 1.2.3 https://h v1.2.3 "$out" || fail "update_manifest failed"
  grep -q -- '--notes-asset notes.json ' "$WORK/cargo.log" || fail "cargo args: $(cat "$WORK/cargo.log")"
}

# A repository with an annotated v1.0.0, an unpublished v1.0.5 and an annotated
# v1.1.0 that the working copy holds only as a lightweight tag, as a tag-push
# checkout can leave it; origin holds the annotated tags. The gh stub logs its
# arguments, answers generate-notes, and runs the --jq filter over a releases
# page holding a draft and a pre-release.
notes_inputs_fixture() {
  local repo=$WORK/inputs-repo
  [[ -d $repo ]] && { echo "$repo"; return 0; }
  mkdir -p "$repo"
  (
    cd "$repo"
    git init -q
    git config user.email t@example.com
    git config user.name t
    git config core.hooksPath /dev/null
    git commit -q --allow-empty -m 'feat: first'
    git tag -a v1.0.0 -m 'Open collections from disk.' -m 'And send requests.'
    git commit -q --allow-empty -m 'feat: second'
    git tag v1.0.5
    git commit -q --allow-empty -m 'fix: third'
    git tag -a v1.1.0 -m 'Apinata 1.1.0' -m 'Mend a thing.'
    git clone -q --bare . "$WORK/inputs-origin.git"
    git remote add origin "$WORK/inputs-origin.git"
    git tag -f v1.1.0 HEAD >/dev/null
  )
  cat >"$WORK/gh-releases.json" <<'JSON'
[{"tag_name":"v1.1.0","draft":true,"prerelease":false,"body":"secret draft","published_at":null,"author":{"login":"o"}},
 {"tag_name":"v1.1.0-rc.1","draft":false,"prerelease":true,"body":"rc","published_at":"2026-11-02T00:00:00Z"},
 {"tag_name":"v1.0.0","draft":false,"prerelease":false,"body":"one","published_at":"2026-11-01T00:00:00Z","assets":[]}]
JSON
  cat >"$WORK/gh-inputs" <<STUB
#!/usr/bin/env bash
printf '%s\n' "\$@" >>"$WORK/gh-inputs.log"
all="\$*" filter=
while ((\$#)); do [[ \$1 == --jq ]] && filter=\$2; shift; done
case \$all in
  *generate-notes*) echo "## What's Changed" ;;
  *) jq -c "\$filter" "$WORK/gh-releases.json" ;;
esac
STUB
  chmod +x "$WORK/gh-inputs"
  echo "$repo"
}

# Run notes_inputs for v1.1.0 into OUT with a fresh gh log.
run_notes_inputs() {
  local repo
  repo=$(notes_inputs_fixture)
  rm -f "$WORK/gh-inputs.log"
  (cd "$repo" && GH=$WORK/gh-inputs GH_TOKEN=t notes_inputs v1.1.0 o/r "$1")
}

test_notes_inputs_keep_only_published_releases_and_their_text() {
  local out=$WORK/inputs-pub
  run_notes_inputs "$out" || { fail "notes_inputs failed"; return 0; }
  [[ $(cat "$out/generated.md") == "## What's Changed" ]] || fail "generated: $(cat "$out/generated.md")"
  [[ $(cat "$out/published/releases.json") == '[{"tag_name":"v1.0.0","body":"one","published_at":"2026-11-01T00:00:00Z"}]' ]] \
    || fail "published: $(cat "$out/published/releases.json")"
  grep -qx -- '--paginate' "$WORK/gh-inputs.log" || fail "releases are not paged"
}

test_notes_inputs_start_the_generated_notes_at_the_last_published_release() {
  # v1.0.5 is tagged but never published, so the notes and previous both skip it.
  local out=$WORK/inputs-prev
  run_notes_inputs "$out" || { fail "notes_inputs failed"; return 0; }
  grep -qx 'previous_tag_name=v1.0.0' "$WORK/gh-inputs.log" || fail "previous tag: $(cat "$WORK/gh-inputs.log")"
}

test_notes_inputs_carry_the_annotation_a_lightweight_checkout_lost() {
  local out=$WORK/inputs-note
  run_notes_inputs "$out" || { fail "notes_inputs failed"; return 0; }
  [[ $(cat "$out/annotation.txt") == $'Apinata 1.1.0\n\nMend a thing.' ]] \
    || fail "annotation: $(cat "$out/annotation.txt")"
}

test_tag_annotation_reads_only_annotated_tags() {
  local repo
  repo=$(notes_inputs_fixture)
  [[ $(cd "$repo" && tag_annotation v1.0.0) == $'Open collections from disk.\n\nAnd send requests.' ]] \
    || fail "annotation: $(cd "$repo" && tag_annotation v1.0.0)"
  [[ -z $(cd "$repo" && tag_annotation v1.0.5) ]] || fail "a lightweight tag has no annotation"
}

test_notes_json_passes_the_inputs_to_xtask() {
  local dist=$WORK/nj-dist
  mkdir -p "$dist"
  printf '#!/usr/bin/env bash\necho "$*" >"%s/nj.log"\n' "$WORK" >"$WORK/nj-cargo"
  chmod +x "$WORK/nj-cargo"
  CARGO=$WORK/nj-cargo notes_json "$dist" 1.0.0 /in || fail "notes_json failed"
  grep -qE -- "^xtask notes-json --version 1.0.0 --date [0-9]{4}-[0-9]{2}-[0-9]{2} --generated /in/generated.md --published /in/published --intro /in/annotation.txt --output $dist/notes.json\$" "$WORK/nj.log" \
    || fail "cargo args: $(cat "$WORK/nj.log")"
}

test_stable_copies_names_each_platform_without_the_version() {
  local d=$WORK/st-dist out=$WORK/st-out
  mkdir -p "$d"
  local f
  for f in apinata-app_1.2.3_x86_64.AppImage apinata-app_1.2.3_aarch64.AppImage \
    apinata-app_1.2.3_amd64.deb apinata-app_1.2.3_arm64.deb \
    Apinata_1.2.3_aarch64.dmg Apinata_1.2.3_x86_64.dmg Apinata_1.2.3_x86_64.app.tar.gz \
    apinata-app_1.2.3_x64-setup.exe apinata-1.2.3-x86_64-pc-windows-msvc.exe \
    apinata-1.2.3-x86_64-unknown-linux-gnu.tar.gz SHA256SUMS; do
    printf '%s' "$f" >"$d/$f"
  done
  stable_copies "$d" "$out" || { fail "stable_copies failed"; return 0; }
  local want="apinata-linux-aarch64.AppImage
apinata-linux-amd64.deb
apinata-linux-arm64.deb
apinata-linux-x86_64.AppImage
apinata-macos-aarch64.dmg
apinata-macos-x86_64.dmg
apinata-windows-setup.exe"
  [[ $(ls "$out" | LC_ALL=C sort) == "$want" ]] || fail "names: $(ls "$out")"
  cmp -s "$out/apinata-windows-setup.exe" "$d/apinata-app_1.2.3_x64-setup.exe" || fail "bytes differ"
  [[ $(ls "$d" | wc -l) -eq 11 ]] || fail "dist was changed"
  # An absent platform is skipped.
  rm -rf "$out" "$d"; mkdir -p "$d"
  touch "$d/apinata-app_1.2.3_x64-setup.exe"
  stable_copies "$d" "$out" || fail "windows-only failed"
  [[ $(ls "$out") == apinata-windows-setup.exe ]] || fail "windows-only: $(ls "$out")"
}

test_stable_copies_refuses_ambiguous_or_empty_input() {
  local d=$WORK/st2-dist
  mkdir -p "$d"
  touch "$d/apinata-app_1.2.3_amd64.deb" "$d/apinata-app_1.2.4_amd64.deb"
  if stable_copies "$d" "$WORK/st2-out" 2>/dev/null; then fail "two matches accepted"; fi
  rm -rf "$d"; mkdir -p "$d"; touch "$d/SHA256SUMS"
  if stable_copies "$d" "$WORK/st2-out2" 2>/dev/null; then fail "no installers accepted"; fi
  return 0
}

# A repository with v1.0.0 and v1.1.0 tags and a gh stub, so release_notes runs offline.
notes_fixture() {
  local repo=$WORK/notes-repo
  [[ -d $repo ]] && { echo "$repo"; return 0; }
  mkdir -p "$repo"
  (
    cd "$repo"
    git init -q
    git config user.email t@example.com
    git config user.name t
    # A throwaway repository: the machine's own commit hooks have no say over it.
    git config core.hooksPath /dev/null
    git commit -q --allow-empty -m 'feat: first'
    git tag v1.0.0
    git commit -q --allow-empty -m 'feat: add a thing'
    # A rules crate release between app releases must never become the notes' base.
    git tag apinata-rules-v0.1.0
    git commit -q --allow-empty -m 'fix: mend a thing'
    git tag v1.1.0
  )
  printf '#!/usr/bin/env bash\nprintf "## What'"'"'s Changed\\n\\n* Add a thing by @o in https://x/1\\n\\n**Full Changelog**: https://x\\n"\n' >"$WORK/gh-notes"
  chmod +x "$WORK/gh-notes"
  echo "$repo"
}

# The notes for v1.1.0 of o/r, written by release_notes in the fixture repository.
render_notes() {
  local repo
  repo=$(notes_fixture)
  (cd "$repo" && GH=$WORK/gh-notes release_notes v1.1.0 o/r "$WORK/notes.md") || return 1
  cat "$WORK/notes.md"
}

# The lines of section HEADING, up to the next "## " heading.
notes_section() {
  awk -v h="## $2" '$0 == h { on = 1; next } on && /^## / { exit } on' <<<"$1"
}

test_release_notes_sections_come_in_order() {
  local notes
  notes=$(render_notes) || { fail "release_notes failed"; return 0; }
  local headings
  headings=$(grep '^## ' <<<"$notes" | tr '\n' '|')
  [[ $headings == "## What's Changed|## Downloads|## Before you install|## Updates|" ]] || fail "headings: $headings"
  [[ $(sed -n 1p <<<"$notes") == "This release adds 1 feature and fixes 1 bug." ]] || fail "intro: $(sed -n 1p <<<"$notes")"
  grep -qxF '**Full Changelog**: https://github.com/o/r/compare/v1.0.0...v1.1.0' <<<"$notes" || fail "no changelog link"
  if grep -n -i -e bruno -e ' -- ' <<<"$notes"; then fail "notes break the user text rules"; fi
  if LC_ALL=C grep -n '[^ -~]' <<<"$notes"; then fail "notes hold non-ASCII text"; fi
}

test_release_notes_skip_a_rules_crate_tag() {
  local notes
  notes=$(render_notes) || { fail "release_notes failed"; return 0; }
  grep -qxF '**Full Changelog**: https://github.com/o/r/compare/v1.0.0...v1.1.0' <<<"$notes" || fail "a rules tag became the base"
  [[ $(sed -n 1p <<<"$notes") == "This release adds 1 feature and fixes 1 bug." ]] || fail "intro: $(sed -n 1p <<<"$notes")"
}

test_release_notes_link_every_download() {
  local notes downloads f url=https://github.com/o/r/releases/download/v1.1.0
  notes=$(render_notes) || { fail "release_notes failed"; return 0; }
  downloads=$(notes_section "$notes" Downloads)
  for f in apinata-app_1.1.0_amd64.deb apinata-app_1.1.0_x86_64.AppImage apinata-1.1.0-x86_64-unknown-linux-gnu.tar.gz \
    apinata-app_1.1.0_arm64.deb apinata-app_1.1.0_aarch64.AppImage apinata-1.1.0-aarch64-unknown-linux-gnu.tar.gz \
    Apinata_1.1.0_aarch64.dmg apinata-1.1.0-aarch64-apple-darwin.tar.gz \
    Apinata_1.1.0_x86_64.dmg apinata-1.1.0-x86_64-apple-darwin.tar.gz \
    apinata-app_1.1.0_x64-setup.exe apinata-1.1.0-x86_64-pc-windows-msvc.zip; do
    grep -qF "[$f]($url/$f)" <<<"$downloads" || fail "no link for $f"
  done
  if grep -n '`[^`]*1\.1\.0[^`]*`' <<<"$downloads"; then fail "a download is named without a link"; fi
  # Under the table: the version-free copies, then checksums, then attestations.
  [[ $downloads == *"no version in its name"*'sha256sum -c SHA256SUMS'*'gh attestation verify <file> --repo o/r'* ]] \
    || fail "lines under the table missing or out of order"
  grep -q 'always point at the latest release' <<<"$downloads" || fail "copies line does not say what they are for"
}

test_release_notes_explain_each_install_warning() {
  local notes before
  notes=$(render_notes) || { fail "release_notes failed"; return 0; }
  before=$(notes_section "$notes" "Before you install")
  local bullet
  for bullet in '- **Windows:**' '- **macOS:**' '- **Linux AppImage:**' '- **Linux .deb:**'; do
    grep -qF -- "$bullet" <<<"$before" || fail "no bullet $bullet"
  done
  local line
  line=$(grep -F -- '- **Windows:**' <<<"$before")
  [[ $line == *'not code-signed'*SmartScreen*'More info'*'Run anyway'* ]] || fail "Windows steps"
  line=$(grep -F -- '- **macOS:**' <<<"$before")
  [[ $line == *'Privacy & Security'*'Open Anyway'* ]] || fail "macOS steps"
  [[ $line == *xattr* ]] || fail "macOS terminal alternative"
  line=$(grep -F -- '- **Linux AppImage:**' <<<"$before")
  [[ $line == *Properties*'chmod +x'* ]] || fail "AppImage steps"
  line=$(grep -F -- '- **Linux .deb:**' <<<"$before")
  [[ $line == *'software installer'*Install* ]] || fail ".deb steps"
}

test_release_notes_say_per_package_how_it_updates() {
  local notes updates
  notes=$(render_notes) || { fail "release_notes failed"; return 0; }
  updates=$(notes_section "$notes" Updates)
  local releases='[Releases page](https://github.com/o/r/releases)'
  local line
  line=$(grep -F -- '- **Linux .deb:**' <<<"$updates")
  [[ $line == *'does not update itself'* ]] || fail ".deb update line"
  [[ $line == *"$releases"* ]] || fail ".deb Releases link"
  line=$(grep -F -- '- **Desktop app' <<<"$updates")
  [[ $line == *AppImage* ]] || fail "app update line"
  line=$(grep -F -- '- **Command line:**' <<<"$updates")
  [[ $line == *'apinata update'* ]] || fail "CLI update line"
  grep -q 'keychain' <<<"$updates" || fail "keychain note"
}

# A gh, found as GH and on the PATH alike, whose generated notes name two pull requests:
# 7 closed two issues and names a third that 3 closed; 8 closed one. ISSUES_FAIL breaks the lookup of the issues.
issues_gh() {
  local bin=$WORK/issues-bin
  mkdir -p "$bin"
  cat >"$bin/gh" <<'STUB'
#!/usr/bin/env bash
case "$*" in
  *generate-notes*)
    printf '%s\n' "## What's Changed" '### Fixes' \
      '* Two fixes by @o in https://github.com/o/r/pull/7' \
      '* One fix by @o in https://github.com/o/r/pull/8' '' '**Full Changelog**: https://x'
    ;;
  *graphql*)
    [[ -z ${ISSUES_FAIL:-} ]] || { echo 'gh: HTTP 502' >&2; exit 1; }
    [[ ${GH_REPO:-} == o/r ]] || { echo "gh: asked about '${GH_REPO:-}'" >&2; exit 1; }
    jq -n 'def issue($n; $t; $closer): {number: $n, title: $t, state: "CLOSED", stateReason: "COMPLETED",
        repository: {nameWithOwner: "o/r"}, labels: {nodes: [{name: "bug"}]},
        timelineItems: {nodes: [{closer: $closer}]}};
      def closed($b; $i): {body: $b, closingIssuesReferences: {totalCount: ($i | length), nodes: $i}};
      {data: {repository: {
        p7: closed("## Search never hangs (#5)"; [issue(4; "A <b>row</b> is missed"; {}), issue(5; "It hangs"; {number: 7}),
          issue(9; "Closed by another"; {number: 3})]),
        p8: closed(""; [issue(6; "Alone"; {number: 8})])}}}'
    ;;
  *per_page=100*)
    # Newest first, one array per page, as GitHub answers.
    echo '[{"tag_name":"v1.0.0","body":"one","published_at":"2026-11-01T00:00:00Z"}]'
    echo '[{"tag_name":"v0.9.0","body":"old","published_at":"2026-10-01T00:00:00Z"}]'
    ;;
  *) echo "gh: unexpected $*" >&2; exit 1 ;;
esac
STUB
  chmod +x "$bin/gh"
  echo "$bin"
}

# Names come from the heading, then the title; a pull request with one issue has no list.
ISSUE_LINES='* Two fixes by @o in https://github.com/o/r/pull/7
  - Search never hangs #5
  - A \<b\>row\<\/b\> is missed #4
* One fix by @o in https://github.com/o/r/pull/8'

test_the_notes_inputs_list_the_issues_under_their_pull_request() {
  local repo bin out=$WORK/issues-inputs
  repo=$(notes_inputs_fixture) bin=$(issues_gh)
  (cd "$repo" && PATH=$bin:$PATH GH=gh GH_TOKEN=t notes_inputs v1.1.0 o/r "$out") || { fail "notes_inputs failed"; return 0; }
  [[ $(cat "$out/generated.md") == *"$ISSUE_LINES"* ]] || fail "generated: $(cat "$out/generated.md")"
}

test_notes_inputs_work_before_the_tag_exists() {
  # A dry run from a branch: the notes for the commit, no annotation, and nothing tagged.
  local repo out=$WORK/inputs-untagged
  repo=$(notes_inputs_fixture)
  rm -f "$WORK/gh-inputs.log"
  (cd "$repo" && GH=$WORK/gh-inputs GH_TOKEN=t bash "$RELEASE_SH" notes-inputs v1.2.0 o/r "$out" abc123) || { fail "notes_inputs failed"; return 0; }
  grep -qx 'tag_name=v1.2.0' "$WORK/gh-inputs.log" || fail "tag: $(cat "$WORK/gh-inputs.log")"
  grep -qx 'target_commitish=abc123' "$WORK/gh-inputs.log" || fail "commit: $(cat "$WORK/gh-inputs.log")"
  [[ -s $out/generated.md && -f $out/annotation.txt && ! -s $out/annotation.txt ]] || fail "inputs: $(head "$out"/*.*)"
}

test_a_failed_issue_lookup_stops_the_inputs_and_a_preview() {
  local repo bin err out=$WORK/issues-failed
  bin=$(issues_gh)
  repo=$(notes_inputs_fixture)
  if err=$(cd "$repo" && ISSUES_FAIL=1 PATH=$bin:$PATH GH=gh GH_TOKEN=t bash "$RELEASE_SH" notes-inputs v1.1.0 o/r "$out" 2>&1); then
    fail "inputs without their lists passed"
  fi
  [[ ! -s $out/generated.md ]] || fail "partial notes were kept: $(cat "$out/generated.md")"
  [[ $err == *"issues"*"v1.1.0"* ]] || fail "message: $err"
  if (cd "$repo" && ISSUES_FAIL=1 PATH=$bin:$PATH GH=gh bash "$RELEASE_SH" notes v1.1.0 o/r "$out.md") 2>/dev/null; then
    fail "a preview without its lists passed"
  fi
  [[ ! -e $out.md ]] || fail "a preview was written: $(cat "$out.md")"
}

test_the_draft_uses_the_text_the_signed_notes_were_built_from() {
  # v1.0.5 is tagged but never published, so the inputs start at v1.0.0 and the draft follows.
  local repo bin in=$WORK/issues-same out=$WORK/issues-same.md
  repo=$(notes_inputs_fixture) bin=$(issues_gh)
  (cd "$repo" && PATH=$bin:$PATH GH=gh GH_TOKEN=t notes_inputs v1.1.0 o/r "$in") || { fail "notes_inputs failed"; return 0; }
  # No gh at all: the draft asks GitHub nothing.
  (cd "$repo" && GH=$WORK/no-such-gh bash "$RELEASE_SH" notes v1.1.0 o/r "$out" "$in") || { fail "the draft failed"; return 0; }
  [[ $(cat "$out") == *"$ISSUE_LINES"* ]] || fail "draft: $(sed -n 1,12p "$out")"
  [[ $(sed -n 1p "$out") == "This release adds 1 feature and fixes 1 bug." ]] || fail "intro: $(sed -n 1p "$out")"
  grep -qxF '**Full Changelog**: https://github.com/o/r/compare/v1.0.0...v1.1.0' "$out" || fail "changelog link: $(grep Changelog "$out")"
  : >"$in/generated.md"
  if (cd "$repo" && bash "$RELEASE_SH" notes v1.1.0 o/r "$out.empty" "$in") 2>/dev/null; then fail "empty inputs passed"; fi
}

for t in $(declare -F | awk '{print $3}' | grep '^test_'); do "$t"; done
if ((FAILS > 0)); then echo "$FAILS failure(s)" >&2; exit 1; fi
echo "release tests passed"
