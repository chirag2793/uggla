#!/usr/bin/env bash
# Reads changed file paths on stdin and prints which parts of CI they need, as key=value lines for
# $GITHUB_OUTPUT. With `--all`, every part is needed.
#
# A path this script does not recognise counts as Rust, so a new folder is tested, not skipped.
set -euo pipefail

rust=false web=false extension=false
js=false python=false actions=false

if [[ "${1:-}" == "--all" ]]; then
  rust=true web=true extension=true js=true python=true actions=true
else
  while IFS= read -r path; do
    case "$path" in
      *.rs) ;; # CodeQL for Rust follows the `rust` flag below.
      *.ts | *.tsx | *.js | *.jsx | *.mjs | *.cjs) js=true ;;
      *.py) python=true ;;
    esac
    case "$path" in
      # A change to the pipeline itself runs everything.
      .github/* | scripts/ci-changed-areas.sh)
        rust=true web=true extension=true js=true python=true actions=true
        ;;
      # Web files that Rust also reads (embedded CSP, supply chain tests).
      apps/web/csp.json | apps/web/openapi/* | apps/web/package.json | apps/web/pnpm-lock.yaml)
        web=true rust=true
        ;;
      apps/web/*) web=true ;;
      apps/chrome-extension/manifest.json) extension=true rust=true ;;
      apps/chrome-extension/*) extension=true ;;
      # The web app's OpenAPI drift check reads the server's routes.
      crates/uggla-agent/src/api.rs) rust=true web=true ;;
      # Documents that Rust tests read.
      docs/release-signing.md | specs/004-web-ui/data-model.md) rust=true ;;
      docs/* | specs/* | assets/* | .specify/* | .agents/* | *.md | LICENSE | NOTICE) ;;
      *) rust=true ;;
    esac
  done
fi

codeql=()
[[ $actions == true ]] && codeql+=('"actions"')
[[ $js == true ]] && codeql+=('"javascript-typescript"')
[[ $python == true ]] && codeql+=('"python"')
[[ $rust == true ]] && codeql+=('"rust"')

printf 'rust=%s\nweb=%s\nextension=%s\n' "$rust" "$web" "$extension"
(
  IFS=,
  printf 'codeql=[%s]\n' "${codeql[*]-}"
)
