#!/usr/bin/env bash
# Proves a guest image can run its Chromium with the sandbox on: through Playwright, and over the
# DevTools pipe the way sandboxd drives it.
#
# Runs the image's smoke test (/usr/local/share/uggla/playwright-smoke.mjs) in a container
# hardened as a bot computer is: user 65534, read-only root, all capabilities dropped,
# no-new-privileges, the Chromium seccomp profile, no network, and tmpfs for /tmp and
# /workspace. The smoke test fails if any Chromium process runs with --no-sandbox.
#
# Usage: scripts/check-guest-playwright.sh IMAGE   (the image's entrypoint is bypassed)
set -euo pipefail

image="${1:?usage: check-guest-playwright.sh IMAGE}"
runtime="${CONTAINER_RUNTIME:-docker}"
root="$(cd "$(dirname "$0")/.." && pwd)"
profile="$root/crates/uggla-sandbox/src/seccomp_chromium.json"

"$runtime" run --rm --entrypoint /bin/sh \
  --user 65534:65534 \
  --read-only \
  --cap-drop ALL \
  --security-opt no-new-privileges \
  --security-opt "seccomp=$profile" \
  --network none \
  --shm-size 256m \
  --tmpfs /tmp:rw,noexec,nosuid,nodev,size=256m,mode=1777 \
  --tmpfs /workspace:rw,nosuid,nodev,size=512m,uid=65534,gid=65534,mode=0700 \
  -e TMPDIR=/workspace/.tmp \
  "$image" -c '
set -eu
mkdir -p /workspace/.tmp
cd /workspace
node -e "require(\"playwright-core\"); console.log(\"require ok\")"
node /usr/local/share/uggla/playwright-smoke.mjs
node /usr/local/share/uggla/devtools-pipe-smoke.mjs
'
echo "guest Playwright check passed for $image"
