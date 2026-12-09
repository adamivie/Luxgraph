#!/usr/bin/env bash
# Installs a Linux package on a clean distribution in a container and checks that its
# dependencies resolve there (docs/dev/PACKAGING.md "Verification"): the package manager
# installs the .deb / .rpm with the dependencies it declares, then every shared library of
# the app and the bundled lux-engine must be found (ldd), the engine must run
# (`lux-engine --version`), and the desktop entry must be installed. No display is needed:
# the launch itself is checked on the build host by bundle-check.mjs.
#
#   scripts/distro-check.sh <image> <package.deb|package.rpm>
#   e.g. scripts/distro-check.sh debian:12 'target/release/bundle/deb/LuxGraph Studio_0.1.0_amd64.deb'
#        scripts/distro-check.sh fedora:41 'target/release/bundle/rpm/LuxGraph Studio-0.1.0-1.x86_64.rpm'
#
# Needs docker. Owner: desktop agent.
set -euo pipefail

image=${1:?usage: distro-check.sh <image> <package>}
package=${2:?usage: distro-check.sh <image> <package>}
[[ -f $package ]] || { echo "no package at $package" >&2; exit 1; }
dir=$(cd "$(dirname "$package")" && pwd)
name=$(basename "$package")

# .deb: a mirror caught mid-publish (index and pool out of sync) answers 404 for a package the
# fresh index names. Fetch errors, and only those, are retried: up to 3 attempts, 30 s apart,
# each after a fresh `apt-get update`. Anything else (a dependency that does not resolve) fails
# at once.
# shellcheck disable=SC2016 # expanded in the container
deb_install='
  export DEBIAN_FRONTEND=noninteractive
  for attempt in 1 2 3; do
    echo "distro-check: apt attempt $attempt of 3"
    if apt-get -o Acquire::Retries=5 update -qq 2>&1 | tee /tmp/apt.log &&
      apt-get -o Acquire::Retries=5 install -y -qq --no-install-recommends "/pkg/$PKG" 2>&1 | tee /tmp/apt.log; then
      break
    fi
    if ! grep -qE "Failed to fetch|Unable to fetch some archives|Hash Sum mismatch|Temporary failure resolving|Could not connect" /tmp/apt.log; then
      echo "distro-check: apt-get install failed (not a fetch error)" >&2; exit 1
    fi
    if [[ $attempt == 3 ]]; then
      echo "distro-check: apt-get install failed to fetch 3 times" >&2; exit 1
    fi
    echo "distro-check: fetch error on attempt $attempt; retrying in 30 s" >&2
    sleep 30
  done'

# shellcheck disable=SC2016 # expanded in the container
case $name in
  *.deb) install=$deb_install ;;
  *.rpm) install='dnf install -y -q --setopt=retries=5 "/pkg/$PKG"' ;;
  *) echo "not a .deb or .rpm: $name" >&2; exit 1 ;;
esac

echo "distro-check: $name on $image"
docker run --rm -e PKG="$name" -v "$dir:/pkg:ro" "$image" bash -euo pipefail -c "
  $install
  for bin in /usr/bin/lux-studio /usr/bin/lux-engine; do
    [[ -x \$bin ]] || { echo \"missing \$bin\" >&2; exit 1; }
    if ldd \$bin 2>&1 | grep -E 'not found|version .* not found'; then
      echo \"\$bin: unresolved libraries on $image\" >&2; exit 1
    fi
  done
  /usr/bin/lux-engine --version
  ls /usr/share/applications/*.desktop
  echo 'distro-check: ok'
"
