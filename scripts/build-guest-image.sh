#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

echo "==> Building static musl sandboxd binary"
cargo build --release -p uggla-guest --target x86_64-unknown-linux-musl

if command -v docker >/dev/null 2>&1; then
  IMAGE_TAG="${UGGLA_GUEST_IMAGE:-uggla/guest:013}"
  echo "==> Building guest OCI image $IMAGE_TAG"
  CONTEXT="$(mktemp -d)"
  trap 'rm -rf "$CONTEXT"' EXIT
  cp "${CARGO_TARGET_DIR:-target}/x86_64-unknown-linux-musl/release/sandboxd" "$CONTEXT/"
  cp infra/docker/guest/LICENSES.txt "$CONTEXT/"
  cp infra/docker/guest/requirements.txt "$CONTEXT/"
  cp infra/docker/guest/uggla-chromium "$CONTEXT/"
  cp infra/docker/guest/pwritefix.c "$CONTEXT/"
  cp -R infra/docker/guest/playwright/ "$CONTEXT/playwright/"
  # scripts/start.sh reads the label to see whether an image is too old for the server.
  docker build -f infra/docker/guest/Dockerfile -t "$IMAGE_TAG" \
    --label "org.uggla.protocol=$(./scripts/guest-protocol.sh)" "$CONTEXT"
  docker image inspect --format '{{index .RepoDigests 0}}' "$IMAGE_TAG" 2>/dev/null || true
else
  echo "WARN: docker not found; skipped OCI image build."
fi
