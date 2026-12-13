#!/usr/bin/env bash
# Builds the `uggla` Debian/Ubuntu package: the headless server, the web app, a hardened systemd
# unit and maintainer scripts. Same contents as the tarball from dist/package.sh.
#
#   cargo build --release --locked -p server-local -p uggla-receipts
#   UGGLA_SIGN_KEY=release.key scripts/package-linux-deb.sh [OUT_DIR]
#
# Environment: UGGLA_VERSION (default: scripts/check-version.sh), UGGLA_BIN_SOURCE (default
# target/release), UGGLA_WEB_DIST (a built web app; built here with pnpm if unset), UGGLA_DEB_ARCH
# (default: dpkg --print-architecture). `--unsigned` skips the detached signature.
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT_DIR="$ROOT_DIR/target/dist"
UNSIGNED=0
for arg in "$@"; do
  case "$arg" in
    --unsigned) UNSIGNED=1 ;;
    -*) echo "Unknown argument: $arg" >&2; exit 2 ;;
    *) OUT_DIR="$arg" ;;
  esac
done
VERSION="${UGGLA_VERSION:-$(bash "$ROOT_DIR/scripts/check-version.sh")}"
BIN_SOURCE="${UGGLA_BIN_SOURCE:-$ROOT_DIR/target/release}"
WEB_SOURCE="${UGGLA_WEB_DIST:-}"
SIGN_KEY="${UGGLA_SIGN_KEY:-}"
ARCH="${UGGLA_DEB_ARCH:-$(dpkg --print-architecture)}"
# Debian sorts `~` before anything, so 0.1.0~beta.1 is older than 0.1.0, as SemVer intends.
DEB_VERSION="${VERSION/-/\~}"

if [[ "$UNSIGNED" != "1" && ! -f "$SIGN_KEY" ]]; then
  echo "ERROR: set UGGLA_SIGN_KEY to the release signing key, or pass --unsigned" >&2
  exit 1
fi
for bin in server-local receipt-verify; do
  [[ -x "$BIN_SOURCE/$bin" ]] || {
    echo "ERROR: $BIN_SOURCE/$bin not found; build the release binaries first" >&2
    exit 1
  }
done

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
PKG="$WORK/pkg"
mkdir -p "$PKG/DEBIAN" "$PKG/usr/bin" "$PKG/usr/share/uggla" "$PKG/usr/share/doc/uggla" \
  "$PKG/lib/systemd/system" "$PKG/etc/uggla" "$PKG/usr/share/applications" "$OUT_DIR"

install -m 0755 "$BIN_SOURCE/server-local" "$PKG/usr/bin/uggla-server"
install -m 0755 "$BIN_SOURCE/receipt-verify" "$PKG/usr/bin/receipt-verify"

# The entry in the applications menu, which opens the web app in a window of its own.
install -m 0755 "$ROOT_DIR/dist/linux/uggla-app" "$PKG/usr/bin/uggla-app"
install -m 0644 "$ROOT_DIR/dist/linux/uggla.desktop" "$PKG/usr/share/applications/uggla.desktop"
for icon in 32x32:32x32 128x128:128x128 128x128@2x:256x256; do
  dir="$PKG/usr/share/icons/hicolor/${icon#*:}/apps"
  mkdir -p "$dir"
  install -m 0644 "$ROOT_DIR/apps/desktop/src-tauri/icons/${icon%:*}.png" "$dir/uggla.png"
done

# The web app is built with sign-in on: a plain development build has it off.
if [[ -z "$WEB_SOURCE" ]] && command -v pnpm >/dev/null 2>&1; then
  WEB_SOURCE="$WORK/web-build"
  VITE_LOGIN_ENABLED=1 pnpm --dir "$ROOT_DIR/apps/web" exec vite build --outDir "$WEB_SOURCE" >&2
fi
[[ -f "$WEB_SOURCE/index.html" ]] || {
  echo "ERROR: no web build; install pnpm or set UGGLA_WEB_DIST" >&2
  exit 1
}
cp -R "$WEB_SOURCE" "$PKG/usr/share/uggla/web"
find "$PKG/usr/share/uggla/web" -name '*.map' -delete
chmod -R u=rwX,go=rX "$PKG/usr/share/uggla/web"

sed -e "s|/usr/local/bin/|/usr/bin/|g" \
  -e "s|^Environment=RUST_LOG=info$|&\nEnvironment=UGGLA_WEB_DIR=/usr/share/uggla/web|" \
  "$ROOT_DIR/dist/uggla.service" > "$PKG/lib/systemd/system/uggla.service"
chmod 0644 "$PKG/lib/systemd/system/uggla.service"
grep -q '^Environment=UGGLA_WEB_DIR=' "$PKG/lib/systemd/system/uggla.service" || {
  echo "ERROR: could not point the unit at the web app" >&2
  exit 1
}

cat > "$PKG/etc/uggla/uggla.env" <<'EOF'
# Uggla settings. Secrets are not kept here but in /etc/uggla/credentials (root only).
# After a change: sudo systemctl restart uggla
#
# The model provider and key can also be chosen in the app under Settings > Models.
#UGGLA_LLM_PROVIDER=anthropic
#UGGLA_LLM_BASE_URL=http://127.0.0.1:11434/v1
#
# Listen address. Keep it on 127.0.0.1 unless a TLS reverse proxy is in front.
#UGGLA_BIND_ADDR=127.0.0.1:8081
#
# Residency is EU unless set to other. With EU, runs stay blocked until an owner accepts the
# provider's unverified data retention under Settings > Models.
#UGGLA_ORG_RESIDENCY=eu
#
# Bot computers: docker (add the uggla user to the docker group) or podman.
#UGGLA_SANDBOX=docker
EOF
chmod 0644 "$PKG/etc/uggla/uggla.env"
echo "/etc/uggla/uggla.env" > "$PKG/DEBIAN/conffiles"

{
  echo "Uggla"
  echo "Source: https://github.com/chirag2793/uggla"
  echo "License: Apache-2.0"
  echo
  cat "$ROOT_DIR/NOTICE"
  echo
  cat "$ROOT_DIR/LICENSE"
} > "$PKG/usr/share/doc/uggla/copyright"
gzip -9 -n -c "$ROOT_DIR/CHANGELOG.md" > "$PKG/usr/share/doc/uggla/changelog.gz"

# The newest glibc symbol the binaries need, so apt refuses a system that is too old.
LIBC_DEP="libc6"
if command -v objdump >/dev/null 2>&1; then
  glibc="$(objdump -T "$PKG/usr/bin/uggla-server" "$PKG/usr/bin/receipt-verify" 2>/dev/null |
    grep -o 'GLIBC_[0-9.]*' | sed 's/GLIBC_//' | sort -uV | tail -n 1 || true)"
  [[ -n "$glibc" ]] && LIBC_DEP="libc6 (>= $glibc)"
fi
INSTALLED_KB="$(du -sk "$PKG" | cut -f1)"

cat > "$PKG/DEBIAN/control" <<EOF
Package: uggla
Version: ${DEB_VERSION}
Section: net
Priority: optional
Architecture: ${ARCH}
Maintainer: Uggla Authors <security@uggla.io>
Installed-Size: ${INSTALLED_KB}
Depends: ${LIBC_DEP}, passwd, systemd
Recommends: docker.io | podman
Homepage: https://github.com/chirag2793/uggla
Description: Uggla, AI teammates that work on their own computers (beta)
 Runs the Uggla server and web app on this machine as the uggla systemd service.
 Bots chat, plan, use tools and, with Docker or Podman, their own sandboxed
 computer. Anything with consequences waits for your approval.
 .
 Open Uggla from the applications menu, or http://127.0.0.1:8081 in a browser.
 This is a beta release.
EOF

cat > "$PKG/DEBIAN/postinst" <<'EOF'
#!/bin/sh
set -e

credential() {
  file="/etc/uggla/credentials/$1"
  [ -e "$file" ] && return 0
  (
    umask 077
    if [ "$2" -gt 0 ]; then
      od -An -tx1 -N"$2" /dev/urandom | tr -d ' \n' > "$file"
    else
      : > "$file"
    fi
  )
}

if [ "$1" = "configure" ]; then
  if ! getent passwd uggla >/dev/null; then
    useradd --system --user-group --home-dir /var/lib/uggla --no-create-home \
      --shell /usr/sbin/nologin --comment "Uggla server" uggla
  fi
  install -d -m 0700 -o uggla -g uggla /var/lib/uggla
  install -d -m 0700 -o root -g root /etc/uggla/credentials
  # The database passphrase is made once and never replaced: losing it loses the data.
  credential db-passphrase 32
  credential api-token 32
  credential llm-api-key 0

  if [ -d /run/systemd/system ]; then
    systemctl daemon-reload >/dev/null || true
    systemctl enable uggla.service >/dev/null 2>&1 || true
    if [ -n "$2" ]; then
      systemctl restart uggla.service || echo "uggla: the service did not restart; see: journalctl -u uggla" >&2
    else
      systemctl start uggla.service || echo "uggla: the service did not start; see: journalctl -u uggla" >&2
    fi
  fi

  if [ -z "$2" ]; then
    cat <<'MSG'

  Uggla is installed and running.
    Open        Uggla from the applications menu, or http://127.0.0.1:8081, and create
                your admin account. It asks for the install token:
                sudo cat /etc/uggla/credentials/api-token
    Bot computers are off. To turn them on (needs Docker):
                sudo usermod -aG docker uggla    (gives the service root-level access)
                echo 'UGGLA_SANDBOX=docker' | sudo tee -a /etc/uggla/uggla.env
                sudo systemctl restart uggla
    Settings    /etc/uggla/uggla.env, then: sudo systemctl restart uggla
    Logs        journalctl -u uggla -f
    Back up     /var/lib/uggla and /etc/uggla/credentials together.

MSG
  fi
fi
exit 0
EOF

cat > "$PKG/DEBIAN/prerm" <<'EOF'
#!/bin/sh
set -e
if [ -d /run/systemd/system ]; then
  case "$1" in
    remove|upgrade|deconfigure) systemctl stop uggla.service >/dev/null 2>&1 || true ;;
  esac
  if [ "$1" = "remove" ]; then
    systemctl disable uggla.service >/dev/null 2>&1 || true
  fi
fi
exit 0
EOF

cat > "$PKG/DEBIAN/postrm" <<'EOF'
#!/bin/sh
set -e
if [ -d /run/systemd/system ]; then
  systemctl daemon-reload >/dev/null 2>&1 || true
fi
# Purge deletes the data together with the key that unlocks it; a plain remove keeps both.
if [ "$1" = "purge" ]; then
  rm -rf /var/lib/uggla /etc/uggla/credentials
  rmdir /etc/uggla 2>/dev/null || true
  if getent passwd uggla >/dev/null; then
    userdel uggla >/dev/null 2>&1 || true
  fi
fi
exit 0
EOF
chmod 0755 "$PKG/DEBIAN/postinst" "$PKG/DEBIAN/prerm" "$PKG/DEBIAN/postrm"

# The file name keeps the SemVer "-": GitHub renames "~" in release assets, which breaks
# `sha256sum -c` because the .sha256 file still names the old one.
OUT_DEB="$OUT_DIR/uggla_${VERSION}_${ARCH}.deb"
dpkg-deb --build --root-owner-group -Zxz "$PKG" "$OUT_DEB" >&2
(cd "$OUT_DIR" && sha256sum "$(basename "$OUT_DEB")" > "$(basename "$OUT_DEB").sha256")
if [[ "$UNSIGNED" != "1" ]]; then
  openssl dgst -sha256 -sign "$SIGN_KEY" -out "$OUT_DEB.sig" "$OUT_DEB"
fi
echo "Built Debian package: $OUT_DEB"
