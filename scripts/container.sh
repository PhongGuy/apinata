#!/usr/bin/env bash
# The CLI container image: assemble its build context, build it, smoke-test it, publish it.
#   container.sh context DIR ARCH=BINARY...  write the build context (ARCH is x86_64 or aarch64)
#   container.sh build IMAGE DIR             build IMAGE-ARCH per arch in DIR, and IMAGE as a
#                                            manifest list of them when DIR holds two arches
#   container.sh smoke IMAGE                 check an image built for this host's arch
#   container.sh publish IMAGE REPO VERSION  push IMAGE to REPO:VERSION (and X.Y, latest when
#                                            stable); needs REGISTRY_USER and REGISTRY_PASSWORD
# CONTAINER_TOOL picks podman (the default) or docker; a two-arch build needs podman.
# Publish checks the registry with skopeo (SKOPEO overrides the path).
# Sourcing this file only defines functions; running it dispatches a subcommand.
set -euo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
TOOL=${CONTAINER_TOOL:-podman}

# The OCI architecture name for a Rust target arch.
oci_arch() {
  case $1 in
    x86_64) echo amd64 ;;
    aarch64) echo arm64 ;;
    *) echo "container: unsupported arch '$1'" >&2; return 1 ;;
  esac
}

# The registry tags VERSION is published under, one per line. A prerelease gets only its
# own tag, so X.Y and latest always name a stable release. Registries want lowercase names.
image_tags() {
  local repo version=$2
  repo=$(tr '[:upper:]' '[:lower:]' <<<"$1")
  if [[ ! $version =~ ^([0-9]+)\.([0-9]+)\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]]; then
    echo "container: '$version' is not a release version" >&2
    return 1
  fi
  echo "$repo:$version"
  if [[ -z ${BASH_REMATCH[3]} ]]; then
    echo "$repo:${BASH_REMATCH[1]}.${BASH_REMATCH[2]}"
    echo "$repo:latest"
  fi
}

# An epoch second as the RFC 3339 UTC time OCI's created label wants.
created_at() {
  date -u -d "@$1" +%Y-%m-%dT%H:%M:%SZ
}

# Copy the binaries, CA bundle, licence texts and Containerfile into DIR, with the version,
# commit and commit time the labels need, so a later rebuild from DIR alone matches.
cmd_context() {
  local dir=${1:?container: context needs a directory} spec arch bin
  shift
  (($# > 0)) || { echo "container: context needs at least one ARCH=BINARY" >&2; return 2; }
  rm -rf "$dir"
  mkdir -p "$dir/rootfs/etc/ssl/certs" "$dir/rootfs/usr/share/licenses/apinata" "$dir/rootfs/tmp" "$dir/rootfs/home/apinata"
  for spec in "$@"; do
    arch=$(oci_arch "${spec%%=*}")
    bin=${spec#*=}
    [[ -f $bin ]] || { echo "container: no binary at $bin" >&2; return 1; }
    mkdir -p "$dir/bin/$arch"
    cp -f "$bin" "$dir/bin/$arch/apinata"
  done
  (cd "$ROOT" && cargo xtask ca-bundle "$dir/rootfs/etc/ssl/certs/ca-certificates.crt")
  local lic=$dir/rootfs/usr/share/licenses/apinata
  bash "$ROOT/scripts/licenses.sh" generate "$lic/THIRD-PARTY-CRATES.md"
  cp -f "$ROOT/LICENSE-MIT" "$ROOT/LICENSE-APACHE" "$ROOT"/assets/container/* "$lic/"
  cp -f "$ROOT/Containerfile" "$dir/Containerfile"
  local version
  version=$(cd "$ROOT" && cargo pkgid -p apinata-cli)
  {
    echo "VERSION=${version##*[#@]}"
    echo "REVISION=$(git -C "$ROOT" rev-parse HEAD)"
    echo "SOURCE_DATE_EPOCH=$(git -C "$ROOT" log -1 --format=%ct)"
  } >"$dir/context.env"
}

# The value of KEY in a context's context.env.
context_value() {
  sed -n "s/^$2=//p" "$1/context.env"
}

cmd_build() {
  local image=$1 dir=$2 version revision epoch arch arches=()
  version=$(context_value "$dir" VERSION)
  revision=$(context_value "$dir" REVISION)
  epoch=$(context_value "$dir" SOURCE_DATE_EPOCH)
  # An artifact download loses file modes and empty directories, so restore both every time.
  mkdir -p "$dir/rootfs/tmp" "$dir/rootfs/home/apinata"
  chmod 1777 "$dir/rootfs/tmp" "$dir/rootfs/home/apinata"
  find "$dir/rootfs" -type f -exec chmod 0644 {} +
  chmod 0755 "$dir"/bin/*/apinata
  for arch in "$dir"/bin/*/; do arches+=("$(basename "$arch")"); done
  if ((${#arches[@]} > 1)) && [[ $(basename "$TOOL") != podman ]]; then
    echo "container: a multi-arch build needs podman" >&2
    return 1
  fi
  local args=(--build-arg "VERSION=$version" --build-arg "REVISION=$revision"
    --build-arg "CREATED=$(created_at "$epoch")")
  # Every layer and the config carry the commit time, so equal inputs give equal digests.
  if [[ $(basename "$TOOL") == podman ]]; then
    args+=(--timestamp "$epoch")
  else
    args+=(--build-arg "SOURCE_DATE_EPOCH=$epoch")
  fi
  for arch in "${arches[@]}"; do
    "$TOOL" build --platform "linux/$arch" "${args[@]}" -t "$image-$arch" -f "$dir/Containerfile" "$dir"
  done
  if [[ $(basename "$TOOL") == podman ]]; then
    "$TOOL" manifest rm "$image" >/dev/null 2>&1 || true
    "$TOOL" manifest create "$image"
    for arch in "${arches[@]}"; do "$TOOL" manifest add "$image" "containers-storage:$image-$arch"; done
  fi
}

smoke_fail() {
  echo "container smoke: $*" >&2
  return 1
}

# A local server for the smoke requests: plain HTTP and HTTPS on 127.0.0.1, each answering
# every GET with a small JSON body. It prints its two ports once both listen.
SMOKE_SERVER='
import http.server, json, ssl, sys, threading
class H(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        body = json.dumps({"ok": True}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)
    def log_message(self, *a):
        pass
plain = http.server.ThreadingHTTPServer(("127.0.0.1", 0), H)
tls = http.server.ThreadingHTTPServer(("127.0.0.1", 0), H)
ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
ctx.load_cert_chain(sys.argv[1], sys.argv[2])
tls.socket = ctx.wrap_socket(tls.socket, server_side=True)
for s in (plain, tls):
    threading.Thread(target=s.serve_forever, daemon=True).start()
print(plain.server_address[1], tls.server_address[1], flush=True)
threading.Event().wait()
'

# A test CA and a 127.0.0.1 server certificate it signed, made offline in DIR.
make_test_pki() {
  local d=$1
  openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 1 \
    -subj "/CN=apinata smoke CA" -keyout "$d/ca.key" -out "$d/ca.pem" 2>/dev/null
  openssl req -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes \
    -subj "/CN=127.0.0.1" -keyout "$d/server.key" -out "$d/server.csr" 2>/dev/null
  printf 'subjectAltName=IP:127.0.0.1\nbasicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\n' >"$d/ext.cnf"
  openssl x509 -req -in "$d/server.csr" -CA "$d/ca.pem" -CAkey "$d/ca.key" -CAcreateserial \
    -days 1 -extfile "$d/ext.cnf" -out "$d/server.pem" 2>/dev/null
}

# A collection with one request per smoke case, all aimed at the local server.
make_smoke_collection() {
  local d=$1 http=$2 https=$3
  mkdir -p "$d/environments"
  printf 'opencollection: "1.0.0"\ninfo:\n  name: smoke\n' >"$d/opencollection.yml"
  printf 'name: local\nvariables:\n  - name: http\n    value: http://127.0.0.1:%s\n  - name: https\n    value: https://127.0.0.1:%s\n  - secret: true\n    name: apiKey\n' \
    "$http" "$https" >"$d/environments/local.yml"
  local name url
  for name in plain tls secret; do
    case $name in
      plain) url='{{http}}/ping' ;;
      tls) url='{{https}}/ping' ;;
      secret) url='{{http}}/ping?key={{apiKey}}' ;;
    esac
    printf 'info:\n  name: %s\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: "%s"\nruntime:\n  assertions:\n    - expression: res.status\n      operator: eq\n      value: "200"\n    - expression: res.body.ok\n      operator: eq\n      value: "true"\n' \
      "$name" "$url" >"$d/$name.yml"
  done
  # Bind mounts keep host modes, and the image's users are not the file owner.
  chmod -R a+rX "$d"
}

# Check IMAGE on this host's arch: static binary, version, file modes, labels, and real
# runs as the image user and as an arbitrary one, over HTTP, HTTPS and with a missing secret.
cmd_smoke() {
  # A subshell keeps errexit live in the cases and runs the cleanup however they end. The
  # server and container it stops are the ones it started; nothing else is touched.
  (
    SMOKE_TMP=$(mktemp -d)
    SMOKE_SERVER_PID=
    SMOKE_NAME=apinata-smoke-$BASHPID
    trap 'smoke_cleanup' EXIT
    smoke_cases "$1" "$SMOKE_TMP"
  )
}

smoke_cleanup() {
  if [[ -n ${SMOKE_SERVER_PID:-} ]]; then kill "$SMOKE_SERVER_PID" 2>/dev/null || true; fi
  "$TOOL" rm -f "$SMOKE_NAME" >/dev/null 2>&1 || true
  if [[ -d ${SMOKE_TMP:-} ]]; then rm -rf -- "$SMOKE_TMP"; fi
}

smoke_cases() {
  local image=$1 tmp=$2 want got
  want=$(cd "$ROOT" && cargo pkgid -p apinata-cli)
  want=${want##*[#@]}

  got=$("$TOOL" run --rm "$image" --version) || smoke_fail "--version failed" || return 1
  [[ $got == "apinata $want" ]] || smoke_fail "--version printed '$got', want 'apinata $want'" || return 1

  # The filesystem as shipped: a static binary, writable /tmp and HOME, the licence texts.
  "$TOOL" create --name "$SMOKE_NAME" "$image" >/dev/null
  "$TOOL" export "$SMOKE_NAME" >"$tmp/rootfs.tar"
  "$TOOL" rm "$SMOKE_NAME" >/dev/null
  mkdir "$tmp/rootfs"
  tar -xf "$tmp/rootfs.tar" -C "$tmp/rootfs" usr/local/bin/apinata etc/passwd
  local headers
  headers=$(readelf -l "$tmp/rootfs/usr/local/bin/apinata")
  [[ $headers != *INTERP* ]] || smoke_fail "the binary asks for a dynamic loader" || return 1
  grep -q '^nonroot:x:65532:65532:' "$tmp/rootfs/etc/passwd" || smoke_fail "no nonroot user" || return 1
  local listing path
  listing=$(tar -tvf "$tmp/rootfs.tar")
  for path in tmp home/apinata; do
    grep -Eq "^drwxrwxrwt .* $path/?\$" <<<"$listing" || smoke_fail "/$path is not mode 1777" || return 1
  done
  for path in LICENSE-MIT LICENSE-APACHE THIRD-PARTY-CRATES.md musl-COPYRIGHT webpki-root-certs-LICENSE; do
    grep -q " usr/share/licenses/apinata/$path\$" <<<"$listing" || smoke_fail "no licence file $path" || return 1
  done
  grep -q " etc/ssl/certs/ca-certificates.crt\$" <<<"$listing" || smoke_fail "no CA bundle" || return 1

  local labels
  labels=$("$TOOL" image inspect --format '{{json .Config.Labels}}' "$image")
  for path in "\"org.opencontainers.image.version\":\"$want\"" \
    '"org.opencontainers.image.source":"https://github.com/PhongGuy/apinata"' \
    '"org.opencontainers.image.licenses":"MIT OR Apache-2.0"'; do
    [[ $labels == *"$path"* ]] || smoke_fail "label $path missing from $labels" || return 1
  done
  [[ $("$TOOL" image inspect --format '{{.Config.User}}' "$image") == 65532:65532 ]] \
    || smoke_fail "the image does not run as 65532" || return 1

  # Real requests against a server on the host's loopback.
  make_test_pki "$tmp"
  python3 -c "$SMOKE_SERVER" "$tmp/server.pem" "$tmp/server.key" >"$tmp/ports" &
  SMOKE_SERVER_PID=$!
  timeout 10 sh -c "until [ -s '$tmp/ports' ]; do sleep 0.1; done" || smoke_fail "the server did not start" || return 1
  local http https
  read -r http https <"$tmp/ports"
  make_smoke_collection "$tmp/coll" "$http" "$https"
  local run=("$TOOL" run --rm --network host -v "$tmp/coll:/work:ro")

  "${run[@]}" "$image" run plain.yml --env local >"$tmp/out" 2>&1 \
    || smoke_fail "run as the image user failed: $(cat "$tmp/out")" || return 1
  "${run[@]}" --user 1000 "$image" run plain.yml --env local >"$tmp/out" 2>&1 \
    || smoke_fail "run as uid 1000 failed: $(cat "$tmp/out")" || return 1

  # The shipped bundle cannot know the test CA; mounted over it, the same request passes.
  if "${run[@]}" "$image" run tls.yml --env local >"$tmp/out" 2>&1; then
    smoke_fail "HTTPS to a test-CA server passed with the shipped bundle" || return 1
  fi
  "${run[@]}" -v "$tmp/ca.pem:/etc/ssl/certs/ca-certificates.crt:ro" "$image" run tls.yml --env local \
    >"$tmp/out" 2>&1 || smoke_fail "HTTPS with the test CA failed: $(cat "$tmp/out")" || return 1

  # No keychain in a container: a secret with no value fails fast and names the variable.
  local status=0
  timeout 3 "${run[@]}" "$image" run secret.yml --env local >"$tmp/out" 2>&1 || status=$?
  ((status != 124)) || smoke_fail "a missing secret hung the run" || return 1
  ((status != 0)) || smoke_fail "a missing secret passed" || return 1
  grep -q 'variable `apiKey` is not defined' "$tmp/out" \
    || smoke_fail "a missing secret did not say so: $(cat "$tmp/out")" || return 1
  # The documented way in: the value rides in the container's environment, not its arguments.
  apiKey=k "${run[@]}" -e apiKey "$image" run secret.yml --env local --env-var apiKey \
    >"$tmp/out" 2>&1 || smoke_fail "a secret from the environment failed: $(cat "$tmp/out")" || return 1
  echo "container smoke: all cases passed"
}

# Exit 0 when REF is absent from the registry, 1 when it exists, 2 when the registry could
# not say. skopeo reads the credentials podman login stored. Only the registry's own
# not-found codes, which skopeo prints as "manifest unknown" or "name unknown", count as
# absent; anything else, a denial included, fails closed.
registry_state() {
  local err
  if err=$("${SKOPEO:-skopeo}" inspect --raw "docker://$1" 2>&1 >/dev/null); then return 1; fi
  case $err in
    *"manifest unknown"* | *"MANIFEST_UNKNOWN"* | *"name unknown"* | *"NAME_UNKNOWN"*) return 0 ;;
    *) echo "container: cannot tell whether $1 exists: $err" >&2; return 2 ;;
  esac
}

# Stdout carries only the final digest line, since the workflow appends it to
# GITHUB_OUTPUT; every tool's own output goes to stderr.
cmd_publish() {
  local image=$1 repo=$2 version=$3 tags tag registry dir digest=""
  : "${REGISTRY_USER:?container: REGISTRY_USER is not set}"
  : "${REGISTRY_PASSWORD:?container: REGISTRY_PASSWORD is not set}"
  tags=$(image_tags "$repo" "$version")
  registry=${repo%%/*}
  printf '%s' "$REGISTRY_PASSWORD" | "$TOOL" login --username "$REGISTRY_USER" --password-stdin "$registry" >&2
  local state=0
  registry_state "$(head -n1 <<<"$tags")" || state=$?
  case $state in
    0) ;;
    1) echo "container: $(head -n1 <<<"$tags") already exists; a release never replaces an image" >&2; return 1 ;;
    *) return 1 ;;
  esac
  # Every tag must name the one manifest list that gets attested.
  dir=$(mktemp -d)
  for tag in $tags; do
    "$TOOL" manifest push --all "--digestfile=$dir/digest" "$image" "docker://$tag" >&2
    if [[ -z $digest ]]; then
      digest=$(cat "$dir/digest")
    elif [[ $(cat "$dir/digest") != "$digest" ]]; then
      echo "container: $tag got digest $(cat "$dir/digest"), not $digest" >&2
      rm -rf -- "$dir"
      return 1
    fi
  done
  rm -rf -- "$dir"
  [[ $digest == sha256:* ]] || { echo "container: no digest from the push" >&2; return 1; }
  echo "digest=$digest"
}

main() {
  local cmd=${1:-}
  shift || true
  case $cmd in
    context) cmd_context "$@" ;;
    build) cmd_build "$@" ;;
    smoke) cmd_smoke "$@" ;;
    publish) cmd_publish "$@" ;;
    *) echo "usage: container.sh context|build|smoke|publish ..." >&2; return 2 ;;
  esac
}

if [[ ${BASH_SOURCE[0]} == "$0" ]]; then main "$@"; fi
