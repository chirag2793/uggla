#!/usr/bin/env bash
# Starts the local backend (server-local, :8081) and the web dev server (Vite, :5173).
# Ctrl-C stops both.
#
# Settings come from the environment, or from an env file that is read if it exists:
#   ${UGGLA_ENV_FILE:-$HOME/.config/uggla/env}
# Keep secrets in that file (chmod 600) rather than in ~/.bashrc, which every process inherits.
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

ENV_FILE="${UGGLA_ENV_FILE:-$HOME/.config/uggla/env}"
if [[ -f "$ENV_FILE" ]]; then
  set -a
  # shellcheck disable=SC1090
  source "$ENV_FILE"
  set +a
  echo "==> Loaded settings from $ENV_FILE"
fi

missing=()
[[ -n "${UGGLA_LLM_PROVIDER:-}" ]] || missing+=(UGGLA_LLM_PROVIDER)
[[ -n "${UGGLA_LLM_API_KEY:-}" ]] || missing+=(UGGLA_LLM_API_KEY)
if ((${#missing[@]})); then
  echo "Missing: ${missing[*]}" >&2
  echo "Set them in the environment or in $ENV_FILE (see docs/running-the-server.md)." >&2
  exit 1
fi

if [[ "${UGGLA_LLM_API_KEY}" == *...* ]]; then
  echo "UGGLA_LLM_API_KEY still looks like a placeholder (contains \"...\"). Put your real key in $ENV_FILE." >&2
  exit 1
fi

# A fresh install token each start unless you set one. The sign-in page asks for it to create
# the first account, and accepts it if you are locked out.
if [[ -z "${UGGLA_API_TOKEN:-}" ]]; then
  UGGLA_API_TOKEN="$(openssl rand -hex 32)"
fi
export UGGLA_API_TOKEN
export UGGLA_ORG_RESIDENCY="${UGGLA_ORG_RESIDENCY:-other}"
export UGGLA_SANDBOX="${UGGLA_SANDBOX:-docker}"
BIND_ADDR="${UGGLA_BIND_ADDR:-127.0.0.1:8081}"
export UGGLA_BIND_ADDR="$BIND_ADDR"
WEB_PORT="${WEB_PORT:-5173}"

port_busy() { ss -ltn 2>/dev/null | awk '{print $4}' | grep -qE "[:.]$1\$"; }
for port in "${BIND_ADDR##*:}" "$WEB_PORT"; do
  if port_busy "$port"; then
    echo "Port $port is already in use. Stop whatever is using it, or set UGGLA_BIND_ADDR / WEB_PORT." >&2
    exit 1
  fi
done
# The web dev server runs on another origin than the API, so allow it for WebSockets.
export UGGLA_ALLOWED_ORIGINS="${UGGLA_ALLOWED_ORIGINS:-http://$BIND_ADDR,http://localhost:$WEB_PORT,http://127.0.0.1:$WEB_PORT}"

if [[ "$UGGLA_SANDBOX" == "docker" && "${UGGLA_SANDBOX_BROWSER:-1}" != "0" ]]; then
  image="${UGGLA_SANDBOX_IMAGE:-uggla/guest:013}"
  if ! docker image inspect "$image" >/dev/null 2>&1; then
    echo "==> Guest image $image not found; building it (first run only)"
    UGGLA_GUEST_IMAGE="$image" ./scripts/build-guest-image.sh
  elif [[ -z "${UGGLA_SANDBOX_IMAGE:-}" ]] &&
    [[ "$(docker image inspect --format '{{index .Config.Labels "org.uggla.protocol"}}' "$image")" != "$(./scripts/guest-protocol.sh)" ]]; then
    echo "==> Guest image $image is from another version of Uggla; building it again"
    UGGLA_GUEST_IMAGE="$image" ./scripts/build-guest-image.sh
  fi
fi

echo "==> Building the backend"
cargo build -p server-local

if [[ ! -d apps/web/node_modules ]]; then
  echo "==> Installing web dependencies"
  (cd apps/web && npx --yes pnpm@10 install)
fi

pids=()
cleanup() {
  trap '' INT TERM
  echo
  echo "==> Stopping backend and frontend"
  for pid in "${pids[@]}"; do
    # Each service runs in its own process group (setsid), so this takes its children too.
    kill -TERM -- "-$pid" 2>/dev/null || true
  done
  wait 2>/dev/null || true
}
trap cleanup INT TERM EXIT

setsid ./target/debug/server-local &
pids+=($!)
(cd apps/web && VITE_LOGIN_ENABLED=1 UGGLA_API_URL="http://$BIND_ADDR" exec setsid npx --yes pnpm@10 dev --port "$WEB_PORT" --strictPort) &
pids+=($!)

echo
echo "  Backend : http://$BIND_ADDR"
echo "  Frontend: http://localhost:$WEB_PORT"
echo "  Install token: $UGGLA_API_TOKEN  (first-run setup, or if you are locked out)"
echo "  Ctrl-C stops both."
echo

# If either service exits, stop the other too.
wait -n
