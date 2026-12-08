#!/usr/bin/env bash
# Runs GPU test binaries in a loop on the CI's software Vulkan stack (Ubuntu 26.04:
# mesa-vulkan-drivers 26.x + Vulkan-Loader 1.4.x), inside docker, to reproduce driver- or
# loader-dependent crashes that a developer machine with older packages never shows.
#
# usage: tools/gpu-repro-lavapipe.sh [-n RUNS] [-g] [-v] [-i IMAGE] [-p PKG] TEST... [-- TEST_ARGS...]
#   -n RUNS   runs per test binary (default 20)
#   -g        run under gdb and stop at the first crash with `thread apply all bt`
#             (installs libvulkan1-dbgsym from ddebs.ubuntu.com for loader symbols)
#   -v        also install the Khronos validation layer (wgpu enables it in debug builds)
#   -i IMAGE  base image (default mirror.gcr.io/library/ubuntu:26.04; docker hub rate-limits)
#   -p PKG    cargo package of the tests (default lux-engine)
#   TEST      integration test target names, e.g. gpu_shader_textures gpu_texture_e2e
#
# The binaries are built on the host with `cargo test --no-run` and mounted read-only together
# with the repository at the same absolute path (tests resolve fixtures via CARGO_MANIFEST_DIR).
# LUX_REQUIRE_GPU=1 is set, as in CI. Exit status: number of failed runs (capped at 255).
set -euo pipefail

runs=20 gdb=0 validation=0 image=mirror.gcr.io/library/ubuntu:26.04 pkg=lux-engine
while getopts "n:gvi:p:" opt; do
  case $opt in
    n) runs=$OPTARG ;;
    g) gdb=1 ;;
    v) validation=1 ;;
    i) image=$OPTARG ;;
    p) pkg=$OPTARG ;;
    *) sed -n '2,20p' "$0"; exit 2 ;;
  esac
done
shift $((OPTIND - 1))
tests=() test_args=()
while [ $# -gt 0 ]; do
  if [ "$1" = "--" ]; then shift; test_args=("$@"); break; fi
  tests+=("$1"); shift
done
[ ${#tests[@]} -gt 0 ] || { sed -n '2,20p' "$0"; exit 2; }

repo=$(cd "$(dirname "$0")/.." && pwd)
target=${CARGO_TARGET_DIR:-$repo/target}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# Build and collect the binaries (copied, so a concurrent build cannot swap them mid-loop).
cargo_args=()
for t in "${tests[@]}"; do cargo_args+=(--test "$t"); done
(cd "$repo" && cargo test -p "$pkg" "${cargo_args[@]}" --no-run --locked --message-format=json) \
  | sed -n 's/.*"executable":"\([^"]*\)".*/\1/p' > "$work/exes"
mkdir "$work/bin"
while read -r exe; do cp "$exe" "$work/bin/"; done < "$work/exes"
manifest_dir="$repo/crates/$pkg"

pkgs="mesa-vulkan-drivers libvulkan1 ca-certificates"
[ $validation = 1 ] && pkgs="$pkgs vulkan-validationlayers"
[ $gdb = 1 ] && pkgs="$pkgs gdb ubuntu-dbgsym-keyring"
tag="luxgraph-lavapipe-repro:$(echo "$image $pkgs" | sha1sum | cut -c1-12)"
if ! docker image inspect "$tag" >/dev/null 2>&1; then
  dbg=""
  if [ $gdb = 1 ]; then
    dbg='&& . /etc/os-release && printf "deb http://ddebs.ubuntu.com %s main universe\ndeb http://ddebs.ubuntu.com %s-updates main universe\n" "$VERSION_CODENAME" "$VERSION_CODENAME" > /etc/apt/sources.list.d/ddebs.list && apt-get update && (apt-get install -y libvulkan1-dbgsym || true)'
  fi
  docker build -t "$tag" - <<EOF
FROM $image
RUN apt-get update && apt-get install -y --no-install-recommends $pkgs $dbg && rm -rf /var/lib/apt/lists/*
EOF
fi

cat > "$work/loop.sh" <<'EOF'
#!/bin/bash
# loop.sh RUNS GDB MANIFEST_DIR -- TEST_ARGS...
runs=$1 gdb=$2 dir=$3; shift 4
dpkg-query -W mesa-vulkan-drivers libvulkan1
total=0
for bin in /work/bin/*; do
  fails=0
  for i in $(seq 1 "$runs"); do
    if [ "$gdb" = 1 ]; then
      out=$(cd "$dir" && gdb -q -batch -ex 'set pagination off' -ex run -ex 'thread apply all bt 40' --args "$bin" "$@" 2>&1)
      if grep -q 'received signal SIG' <<<"$out"; then
        echo "== $(basename "$bin") run $i crashed:"; echo "$out" | sed -n '/received signal/,$p'
        exit 1
      fi
      continue
    fi
    out=$(cd "$dir" && "$bin" "$@" 2>&1); rc=$?
    if [ $rc -ne 0 ]; then
      fails=$((fails + 1)); echo "== $(basename "$bin") run $i: exit $rc"; echo "$out" | tail -20
    fi
  done
  echo "$(basename "$bin"): $fails failed / $runs runs"
  total=$((total + fails))
done
exit $((total > 255 ? 255 : total))
EOF
chmod +x "$work/loop.sh"

docker run --rm \
  -v "$work:/work:ro" -v "$repo:$repo:ro" \
  -e LUX_REQUIRE_GPU=1 -e RUST_BACKTRACE=1 \
  --cap-add=SYS_PTRACE --security-opt seccomp=unconfined \
  "$tag" /work/loop.sh "$runs" "$gdb" "$manifest_dir" -- "${test_args[@]}"
