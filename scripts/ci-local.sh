#!/usr/bin/env bash
# Runs the Linux jobs of .github/workflows/ci.yml on this machine, on the files as they are now
# (committed or not). macOS, Windows and CodeQL jobs still only run on GitHub.
#
#   scripts/ci-local.sh              the areas changed since origin/main, as CI chooses them
#   scripts/ci-local.sh --all        every area
#   scripts/ci-local.sh --full       --all, plus fuzz smoke and Lighthouse (much slower)
#   scripts/ci-local.sh web          only the named areas: web, rust, security, extension
#
# Logs are in target/ci-local/. Keep the commands in step with ci.yml.
set -uo pipefail
cd "$(git rev-parse --show-toplevel)" || exit 1
ROOT=$PWD
export PATH="$HOME/.cargo/bin:$HOME/go/bin:$HOME/.local/bin:$PATH"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}"

# A GitHub runner has none of your own settings. Tests that expect an unconfigured server (no
# provider key, say) fail if this shell exports UGGLA_* variables, so they are dropped here.
ambient=$(compgen -e | grep '^UGGLA_' || true)
if [[ -n $ambient ]]; then
  # shellcheck disable=SC2086
  unset $ambient
  echo "Ignoring variables from this shell, as CI has none: $(tr '\n' ' ' <<<"$ambient")"
fi

full=false
areas=()
all=false
for arg in "$@"; do
  case "$arg" in
    --all) all=true ;;
    --full) all=true full=true ;;
    web | rust | security | extension) areas+=("$arg") ;;
    *) sed -n '2,11p' "$0"; exit 2 ;;
  esac
done

if [[ ${#areas[@]} -eq 0 ]]; then
  if $all; then
    areas=(web rust security extension)
  else
    flags=$({
      git diff --name-only --no-renames "$(git merge-base origin/main HEAD)"
      git ls-files --others --exclude-standard
    } | ./scripts/ci-changed-areas.sh)
    for a in web rust extension; do
      grep -qx "$a=true" <<<"$flags" && areas+=("$a")
    done
    areas+=(security)
  fi
fi

LOGS="$ROOT/target/ci-local"
rm -rf "$LOGS"
mkdir -p "$LOGS"
results=()
failed=0

# step <name> <command...>: runs it, logs it, and carries on whatever happens.
step() {
  local name=$1 log start status
  shift
  log="$LOGS/${name//[^a-zA-Z0-9]/-}.log"
  printf '%-34s ' "$name"
  start=$SECONDS
  # Not written as `if (...)`: bash ignores set -e inside a condition, and a step would pass
  # with a failed command in the middle of it.
  (set -e; "$@") >"$log" 2>&1
  if [[ $? -eq 0 ]]; then
    status=pass
  else
    status=FAIL
    failed=1
  fi
  printf '%s  %ss\n' "$status" "$((SECONDS - start))"
  [[ $status == FAIL ]] && results+=("FAIL  $name  ($log)")
}
skip() {
  printf '%-34s skipped: %s\n' "$1" "$2"
  results+=("SKIP  $1  ($2)")
}

web() { pnpm --dir "$ROOT/apps/web" "$@"; }

web_static() {
  web install --frozen-lockfile
  web run typecheck
  web run lint
  web run format:check
  web run check:openapi-drift
  web run i18n:check
  web run check:licenses
  (cd apps/web && pnpm audit --audit-level=high)
}
web_unit() {
  # A newer Node than CI's has its own localStorage, which breaks the jsdom one the tests use.
  if node --no-experimental-webstorage -e 0 2>/dev/null; then
    export NODE_OPTIONS="${NODE_OPTIONS:-} --no-experimental-webstorage"
  fi
  web exec vitest run --coverage
  web exec vite build
  (cd apps/web && node scripts/bench-web.mjs)
}
web_e2e() {
  local projects=(--project=chromium --project=mobile-360) all_browsers=
  if compgen -G "$HOME/.cache/ms-playwright/firefox-*" >/dev/null; then
    projects+=(--project=firefox)
    all_browsers=1
  fi
  if compgen -G "$HOME/.cache/ms-playwright/webkit-*" >/dev/null && [[ -n $all_browsers ]]; then
    projects+=(--project=webkit)
  fi
  (cd apps/web && CI=1 PLAYWRIGHT_ALL_BROWSERS=$all_browsers pnpm exec playwright test "${projects[@]}")
}
lighthouse() { (cd apps/web && pnpm dlx @lhci/cli@0.14.x autorun --config=lighthouserc.json); }

rust_lint() {
  ./scripts/check-no-edition-cfg.sh
  cargo fmt --all -- --check
  cargo clippy --workspace --all-targets -- -D warnings
}
rust_editions() {
  cargo build --no-default-features --features edition-hosted -p server-hosted
  cargo build --no-default-features --features edition-hosted -p worker
  cargo build --no-default-features --features edition-local -p server-local
  cargo build -p uggla-guest --target x86_64-unknown-linux-musl
  cargo build --locked -p uggla-receipts --bin receipt-verify --target x86_64-unknown-linux-musl
  cargo check --locked --workspace
}
rust_features() {
  cargo hack check --locked --each-feature --exclude-all-features --skip tauri-native -p uggla-sandbox -p uggla-vault \
    -p uggla-approvals -p uggla-mcp -p uggla-mcp-first -p uggla-search -p uggla-mcp-kit \
    -p server-hosted -p server-local -p uggla-desktop -p uggla-stt -p uggla-import -p uggla-redactor
}
# The workspace run already covers the per-crate and conformance suites that CI repeats by name.
rust_tests() {
  local filter
  ./scripts/check-quarantine.sh check
  filter="$(./scripts/check-quarantine.sh exclude-filter)"
  if [[ "$filter" == "all()" ]]; then
    cargo nextest run --workspace --profile ci
  else
    cargo nextest run --workspace --profile ci --filter-expr "$filter"
  fi
  cargo test --workspace --doc
  ./scripts/vm-matrix.sh --verify-local
}
fuzz() {
  local dir targets t
  while read -r dir targets; do
    for t in $targets; do
      env -u CARGO_TARGET_DIR cargo +nightly fuzz run --fuzz-dir "$dir" \
        --target x86_64-unknown-linux-gnu "$t" -- -max_total_time=30
    done
  done <<'EOF'
crates/uggla-sandbox/fuzz frame_decoder path_confine telemetry_ingest cdp_msg element_ref cdp_ax_tree proxy_request_line download_filename host_guest_frame
crates/uggla-llm/fuzz sse_anthropic sse_openai sse_gemini sse_deepseek
crates/uggla-agent/fuzz ws_frame
crates/uggla-core/fuzz region_parse origin_match
crates/uggla-tools/fuzz pii_detect
crates/uggla-approvals/fuzz policy_rule approval_env
crates/uggla-mcp/fuzz manifest_parse oauth_redirect tool_desc mcp_message
crates/uggla-scheduler/fuzz webhook_payload cron_expr skill_bundle receipt_json app_event teach_recording
apps/desktop/fuzz update_manifest guest_catalog import_cli ipc_message
EOF
}

# Scanners see what a fresh checkout would hold plus new files: never ignored ones, so local
# secrets such as .config/uggla/env stay unread.
snapshot() {
  SNAP=$(mktemp -d)
  trap 'rm -rf "$SNAP"' EXIT
  git ls-files -z --cached --others --exclude-standard |
    while IFS= read -r -d '' f; do [[ -e $f ]] && printf '%s\0' "$f"; done |
    xargs -0 cp --parents -P -t "$SNAP"
}
gitleaks_scan() {
  gitleaks git --redact -c .gitleaks.toml --no-banner .
  (cd "$SNAP" && gitleaks dir --redact -c .gitleaks.toml --no-banner .)
}
semgrep_scan() {
  (cd "$SNAP" && semgrep scan --error --metrics=off --config p/rust --config p/security-audit --config p/secrets)
}
trivy_scan() { trivy fs --severity CRITICAL,HIGH --exit-code 1 "$SNAP"; }

wants() { [[ " ${areas[*]} " == *" $1 "* ]]; }

echo "Areas: ${areas[*]}"
step "Version and traceability" bash -c './scripts/check-version.sh && ./scripts/check-traceability.sh'

if wants web; then
  step "Web: types, lint, format, audit" web_static
  step "Web: unit tests, build, bench" web_unit
  step "Web: browser tests" web_e2e
  if $full; then step "Web: Lighthouse budgets" lighthouse; fi
fi
if wants extension; then
  step "Chrome extension build" bash -c 'node apps/chrome-extension/scripts/build-extension.mjs --lint-only && node apps/chrome-extension/scripts/build-extension.mjs'
fi
if wants rust; then
  step "Rust: format, clippy, editions" rust_lint
  step "Rust: build both editions" rust_editions
  if command -v cargo-hack >/dev/null; then
    step "Rust: feature powerset" rust_features
  else
    skip "Rust: feature powerset" "cargo install --locked cargo-hack"
  fi
  step "Rust: workspace tests" rust_tests
  step "Rust: benchmark regression" ./scripts/check-bench.sh
  if $full; then step "Fuzz smoke (30s a target)" fuzz; fi
fi
if wants security; then
  snapshot
  step "Secret scan (gitleaks)" gitleaks_scan
  step "SAST (semgrep)" semgrep_scan
  step "Trivy filesystem scan" trivy_scan
  step "cargo deny" cargo deny check
  step "cargo audit" cargo audit
fi

echo
if [[ ${#results[@]} -gt 0 ]]; then printf '%s\n' "${results[@]}"; fi
if [[ $failed -eq 0 ]]; then echo "All steps that ran passed."; else echo "Some steps failed."; fi
echo "Not run here: macOS, Windows and CodeQL jobs, and commit signature checks."
exit $failed
