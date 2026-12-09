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

case $name in
  *.deb) install='export DEBIAN_FRONTEND=noninteractive; apt-get update -qq && apt-get install -y -qq --no-install-recommends "/pkg/$PKG"' ;;
  *.rpm) install='dnf install -y -q "/pkg/$PKG"' ;;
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
