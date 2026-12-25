#!/usr/bin/env bash
# Builds the root filesystem a Firecracker microVM guest boots: `sandboxd`, the init that starts
# it, and a system around them. Needs Docker and the musl Rust target; no root.
#
# Usage: scripts/build-microvm-image.sh OUTPUT.ext4 [--from IMAGE]
#
# Without --from the system is a small Alpine: shell and files, no browser and no desktop.
# With --from it is the bot computer image (build it first with scripts/build-guest-image.sh),
# so the microVM has the same browser, desktop and tools as a container:
#
#   scripts/build-microvm-image.sh /srv/images/rootfs.ext4 --from uggla/guest:013
#
# The image must be Alpine-based: `apk` adds `doas`, which stays switched off unless the host
# lets the bot be root (UGGLA_FC_BOT_ROOT=1).
set -euo pipefail
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
USAGE="usage: $0 OUTPUT.ext4 [--from IMAGE]"
OUT="${1:?$USAGE}"
FROM=
case "${2:-}" in
"") ;;
--from) FROM="${3:?$USAGE}" ;;
*)
    echo "$USAGE" >&2
    exit 2
    ;;
esac
ALPINE="${UGGLA_MICROVM_ALPINE:-alpine:3.22}"
TARGET="$(uname -m)-unknown-linux-musl"
OUT="$(cd "$(dirname "$OUT")" && pwd)/$(basename "$OUT")"

cd "$ROOT_DIR"
cargo build --locked --release -p uggla-guest --bin sandboxd --target "$TARGET"

tag="uggla-microvm-build:$$"
work="$(mktemp -d)"
cid=
cleanup() {
    [ -z "$cid" ] || docker rm -f "$cid" >/dev/null 2>&1 || true
    docker image rm -f "$tag" >/dev/null 2>&1 || true
    rm -rf "$work"
}
trap cleanup EXIT
cp "${CARGO_TARGET_DIR:-target}/$TARGET/release/sandboxd" infra/microvm/uggla-init "$work/"

# The image's own environment, which `docker export` leaves behind. Empty for plain Alpine.
: >"$work/guest.env"
if [ -n "$FROM" ]; then
    docker image inspect --format '{{range .Config.Env}}{{println .}}{{end}}' "$FROM" |
        sed '/^$/d' >"$work/guest.env"
fi

cat >"$work/Dockerfile" <<'IN'
ARG BASE
FROM ${BASE}
USER 0:0
RUN apk add --no-cache doas ca-certificates-bundle \
    && chmod 0755 /usr/bin/doas \
    && { id uggla >/dev/null 2>&1 || adduser -D -H -u 1000 -h /workspace uggla; } \
    && mkdir -p /etc/uggla /workspace /usr/local/bin
COPY sandboxd /usr/local/bin/sandboxd
COPY uggla-init /sbin/uggla-init
COPY guest.env /etc/uggla/guest.env
RUN chmod 0755 /usr/local/bin/sandboxd /sbin/uggla-init && chmod 0644 /etc/uggla/guest.env
IN
# shellcheck disable=SC2086 # UGGLA_MICROVM_BUILD_ARGS is a list of `docker build` options.
docker build --quiet ${UGGLA_MICROVM_BUILD_ARGS:-} --build-arg "BASE=${FROM:-$ALPINE}" \
    -t "$tag" "$work" >/dev/null

cid="$(docker create "$tag" /bin/true)"
docker export "$cid" >"$work/root.tar"
docker rm "$cid" >/dev/null
cid=

# Unpacked and packed inside one container, so that file owners in the image are correct. The
# base image already has what mke2fs needs except mke2fs itself.
cat >"$work/pack.sh" <<'IN'
set -eu
root=/tmp/root
mkdir -p "$root"
tar -xf /work/root.tar -C "$root"
# Left by Docker; the guest has no network and gets no host names.
rm -f "$root/.dockerenv"
: >"$root/etc/resolv.conf"
echo "127.0.0.1 localhost" >"$root/etc/hosts"
used=$(du -sm "$root" | cut -f1)
mke2fs -q -t ext4 -d "$root" -L uggla-root /work/rootfs.ext4 "$((used * 5 / 4 + 64))M"
chown "$OWNER" /work/rootfs.ext4
IN
cat >"$work/Dockerfile.pack" <<'IN'
ARG BASE
FROM ${BASE}
RUN apk add --no-cache e2fsprogs
IN
# shellcheck disable=SC2086
docker build --quiet ${UGGLA_MICROVM_BUILD_ARGS:-} --build-arg "BASE=$ALPINE" \
    -t "$tag" - <"$work/Dockerfile.pack" >/dev/null
docker run --rm --network none -v "$work:/work" -e OWNER="$(id -u):$(id -g)" "$tag" \
    sh /work/pack.sh

install -m 644 "$work/rootfs.ext4" "$OUT"
sha256sum "$OUT"
