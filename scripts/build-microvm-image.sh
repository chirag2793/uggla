#!/usr/bin/env bash
# Builds the root filesystem a Firecracker microVM guest boots: a small Alpine system with
# `sandboxd` and the init that starts it. Needs Docker and the musl Rust target; no root.
# The image has no browser yet.
#
# Usage: scripts/build-microvm-image.sh OUTPUT.ext4
set -euo pipefail
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT="${1:?usage: $0 OUTPUT.ext4}"
ALPINE="${UGGLA_MICROVM_ALPINE:-alpine:3.22}"
TARGET="$(uname -m)-unknown-linux-musl"

cd "$ROOT_DIR"
cargo build --locked --release -p uggla-guest --bin sandboxd --target "$TARGET"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
cp "${CARGO_TARGET_DIR:-target}/$TARGET/release/sandboxd" infra/microvm/uggla-init "$work/"

# Everything happens inside one container so that file owners in the image are correct.
docker run --rm -i -v "$work:/work" -e OWNER="$(id -u):$(id -g)" "$ALPINE" sh -s <<'IN'
set -eu
apk add --quiet --no-cache e2fsprogs
root=/tmp/root
mkdir -p "$root"
apk add --quiet --root "$root" --initdb --no-cache \
    --keys-dir /etc/apk/keys --repositories-file /etc/apk/repositories alpine-baselayout busybox busybox-binsh
chroot "$root" /bin/busybox --install -s
chroot "$root" adduser -D -H -u 1000 -h /workspace uggla
mkdir -p "$root/workspace" "$root/proc" "$root/sys" "$root/dev" "$root/tmp" "$root/run"
install -m 755 /work/sandboxd "$root/usr/local/bin/sandboxd"
install -m 755 /work/uggla-init "$root/sbin/uggla-init"
mke2fs -q -t ext4 -d "$root" -L uggla-root /work/rootfs.ext4 256M
chown "$OWNER" /work/rootfs.ext4
IN

install -m 644 "$work/rootfs.ext4" "$OUT"
sha256sum "$OUT"
