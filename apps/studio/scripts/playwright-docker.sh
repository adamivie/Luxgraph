#!/usr/bin/env bash
# Run the Playwright suites inside the pinned official Playwright image, the
# same image the CI `studio-e2e` job uses. Visual goldens are pixel-compared
# (07 §7.11: <= 0.1 % differing pixels), and font rasterisation, Skia and
# SwiftShader output differ between hosts, so goldens are only ever generated
# and checked inside this one image.
#
# Usage (from anywhere):
#   apps/studio/scripts/playwright-docker.sh                 # e2e + visual (not real)
#   apps/studio/scripts/playwright-docker.sh --project=visual --update-snapshots
# Extra arguments are passed to `playwright test`.
#
# The image tag is derived from the exact @playwright/test version pinned in
# apps/studio/package.json, so bumping Playwright moves the image with it
# (tests/node/playwright-image.test.ts keeps ci.yml in step).
set -euo pipefail

STUDIO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
REPO_DIR="$(cd "${STUDIO_DIR}/../.." && pwd)"

# Default: the suites that run against `vite preview` (the `real` project needs the engine
# binary built for the host and runs outside this image, `pnpm e2e:real`).
if [[ $# -eq 0 ]]; then
  set -- --project=e2e --project=visual --project=perf
fi

PW_VERSION="$(node -p "require('${STUDIO_DIR}/package.json').devDependencies['@playwright/test']")"
if [[ ! "${PW_VERSION}" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
  echo "error: @playwright/test must be pinned to an exact version (got '${PW_VERSION}')" >&2
  exit 1
fi
IMAGE="mcr.microsoft.com/playwright:v${PW_VERSION}-noble"
PNPM_VERSION="$(node -p "require('${REPO_DIR}/package.json').packageManager.split('@')[1]")"

docker_env=(-e CI=1 -e HOME=/root)
for v in HTTPS_PROXY HTTP_PROXY NO_PROXY https_proxy http_proxy no_proxy; do
  if [[ -n "${!v:-}" ]]; then docker_env+=(-e "${v}"); fi
done
# Pass a custom CA bundle through when the host uses one (e.g. an egress proxy).
ca_mount=()
if [[ -n "${NODE_EXTRA_CA_CERTS:-}" && -f "${NODE_EXTRA_CA_CERTS}" ]]; then
  ca_mount=(-v "${NODE_EXTRA_CA_CERTS}:/etc/ssl/extra-ca.crt:ro" -e NODE_EXTRA_CA_CERTS=/etc/ssl/extra-ca.crt)
elif [[ -f /root/.ccr/ca-bundle.crt ]]; then
  ca_mount=(-v /root/.ccr/ca-bundle.crt:/etc/ssl/extra-ca.crt:ro -e NODE_EXTRA_CA_CERTS=/etc/ssl/extra-ca.crt)
fi

# node_modules and the pnpm store inside the container live in named volumes,
# so the host's install (which may be for another OS) is never touched.
exec docker run --rm --init --ipc=host --network host \
  -e HOST_UID="$(id -u)" -e HOST_GID="$(id -g)" \
  "${docker_env[@]}" "${ca_mount[@]}" \
  -v "${REPO_DIR}:/work" \
  -v luxgraph-studio-pw-node-modules:/work/node_modules \
  -v luxgraph-studio-pw-app-node-modules:/work/apps/studio/node_modules \
  -v luxgraph-studio-pw-pnpm-store:/pnpm-store \
  -w /work \
  "${IMAGE}" \
  bash -euo pipefail -c '
    mkdir -p "$HOME/bin"
    corepack enable --install-directory "$HOME/bin"
    export PATH="$HOME/bin:$PATH"
    corepack prepare "pnpm@'"${PNPM_VERSION}"'" --activate
    pnpm install --frozen-lockfile --store-dir /pnpm-store --config.confirmModulesPurge=false --reporter=append-only
    cd apps/studio
    # The container runs as root; hand everything it wrote back to the host user.
    status=0
    pnpm exec playwright test "$@" || status=$?
    chown -R "$HOST_UID:$HOST_GID" tests test-results playwright-report dist 2>/dev/null || true
    exit "$status"
  ' playwright-docker "$@"
