# 013-bot-computer Implementation Notes

This directory implements **Bot Computer** (browser runtime in an isolated network-less container, egress proxy tunnel, DevTools/AX snapshots & write-risk governance, live screen streaming & take-control lease pause, durable `ask_human`, encrypted per-bot profiles, file transfer limits, origin-bound Vault fills, schema migration v8, and Phase Z test/fuzz/prop/bench/CI gates).

## Key Implemented Modules & Tests

- **Database Migration v8 (`browser_profiles`, `help_requests`, `bot_files`, `bot_egress_rules`)**:
  - `crates/uggla-store/src/schema/{pg,sqlite}/013_bot_computer.sql` (PG forced RLS + grants)
  - `crates/uggla-store/src/models.rs`, `crates/uggla-store/src/lib.rs` (`ComputerRepo`)
  - `crates/uggla-store-pg/src/repo_013.rs`, `crates/uggla-store-sqlite/src/repo_013.rs`
  - `tests/contract/migrations_013.rs`
- **Container Hardening, Seccomp & Egress Proxy Tunnel**:
  - `infra/docker/guest/Dockerfile`, `infra/docker/guest/LICENSES.txt`, `scripts/build-guest-image.sh`
  - `crates/uggla-sandbox/src/seccomp_chromium.rs` & `ContainerDriver::build_browser_container_config`
  - `crates/uggla-guest/src/proxy_bridge.rs` & `crates/uggla-sandbox/src/egress.rs` (`domain_permitted`, redirect validation, rebinding + `peer_addr` checks, destination log)
  - `tests/security/egress_escape_013.rs`
- **Guest Browser Runtime, CDP & Agent Tools**:
  - `crates/uggla-guest/src/browser/{mod,launch,devtools,snapshot,input,screencast,files}.rs`
  - `crates/uggla-computer/src/sandbox.rs` (`classify_browser_tool_risk`, `browser_*`, `ask_human`, Vault fill, DEK profile seal/restore)
  - `crates/uggla-runtime/src/agent_loop.rs` (`ask_human` durable `NeedsAttention` pause & checkpointed resume)
  - `tests/security/browser_cdp_013.rs`, `tests/security/leak_canaries_013.rs`, `tests/security/failure_injection_013.rs`
- **Live Screen Stream, Control Lease, Help, Files, Egress & UI**:
  - `crates/uggla-sandbox/src/stream.rs` (`Scroll`, `StatusLine`, lease gating)
  - `crates/uggla-agent/src/computer_api.rs` & `api.rs` (`/v1/runs/{id}/help*`, `/v1/bots/{id}/files*`, `/v1/bots/{id}/profile`, `/v1/bots/{id}/egress*`, `/v1/sandboxes/{id}/stream`)
  - `apps/web/src/features/liveview/LiveViewPanel.tsx` & `apps/web/src/features/liveview/liveview.test.tsx`
  - `tests/integration/bot_computer_013.rs` (WS live stream, zero frame persistence, durable `ask_human` resume, DEK profile erasure, files, origin-bound Vault fill, 20-task test-site benchmark)
- **Phase Z Hardening**:
  - `docs/threat-models/013-bot-computer.md`, `docs/running-the-server.md`
  - `crates/uggla-sandbox/fuzz/fuzz_targets/{cdp_ax_tree,proxy_request_line,download_filename,host_guest_frame}.rs`
  - `tests/security/fuzz_013.rs`, `tests/props/bot_computer_013.rs`, `tests/supplychain/bot_computer_013_gates.rs`
  - `crates/uggla-agent/benches/bot_computer_013_bench.rs` + `tests/bench/baselines.json`
  - `.github/workflows/{ci,nightly}.yml`, `scripts/check-traceability.sh`

## What is real, and what is not (audit 2026-12-09)

An audit found that the first implementation was largely simulated: it never launched a browser, "fetched" pages by plain HTTP, drew a constant 1×1 image for the screen, and its guest container could not start (the seccomp profile had never been run). Nothing serviced the egress tunnel, and the server ran the terminal-only image. Those are now replaced and verified against a real Chromium.

**Real and verified live** (`tests/integration/browser_live_013.rs`, `#[ignore]`d; needs Docker, the guest image and internet):

- Chromium 136 in the hardened container (`cap_drop ALL`, `no-new-privileges`, read-only root, `network=none`), with its own sandbox on. Renderers run in their own user and pid namespaces under seccomp; no process has `--no-sandbox`.
- Real HTTPS browsing through the host egress tunnel; accessibility snapshots from the browser; true 1280×800 renders; validated click/type/back; take-control pointer, key and scroll.
- Egress policy: off-allowlist domains, loopback, and non-web schemes (`file:`, `view-source:`, `javascript:`) are refused; decisions are logged; a rule changed at runtime applies to the next connection; a computer is never created before its bot's rules are loaded.
- Origin-bound secret fill refuses the wrong origin and never echoes the secret; typed values never appear in snapshots.
- Profile seal as a real directory tree; crash dumps kept off the persistent workspace.
- SC-003 measured: input-to-screen p95 ≈ 135 ms (budget 300 ms).

**Defects found and fixed during the audit:** unstartable seccomp profile; tunnel never served; production server used the terminal-only image with no browser mode; egress rules (`bot_egress_rules`) were never applied to the sandbox; a connect failure on one address (e.g. unreachable IPv6) failed the whole destination and left no audit entry; request bodies buffered by the proxy bridge were dropped; fail-open fallback to a direct connection in the page fetcher; DevTools replies were read to end-of-stream and hung; typed values leaked into snapshots through `StaticText` children; profile archives skipped subdirectories and bloated 3.5× in JSON.

**Known limits, not defects hidden:**

- Profile size is capped at 3 MiB (one channel frame). Larger profiles are refused with an error; chunked transfer is not built.
- The bot opens, switches and closes its own tabs with `browser_tabs`, up to the 8-tab limit; tabs a page tries to open itself are still blocked. The viewport is fixed at 1280×800. Whether `Target.createTarget` works with `--block-new-web-contents` has not been seen live; `real_chromium_hovers_presses_waits_scrolls_shoots_uploads_and_uses_tabs_013` checks it and has not yet been run.
- The testing tools (`browser_hover`, `browser_key`, `browser_scroll`, `browser_wait`, `browser_screenshot`, `browser_upload`, `browser_tabs`; `crates/uggla-computer/src/browser_qa_tools.rs`, `crates/uggla-guest/src/browser/qa.rs`) are unit-tested; their live test needs Docker and has not been run. In the local browser on the user's machine, upload and screenshot are refused.
- HTTPS is tunnelled (`CONNECT`): policy is by host name, and page content is not inspected. Each new connection, including redirect targets, is re-validated.
- Chromium's network service runs outside its own sandbox (upstream default on Linux).
- DevTools runs over a private pipe (`--remote-debugging-pipe`), not a loopback port the bot's shell could reach. The live probe for it in `browser_live_013` was added with that change and has not yet been run.
- Playwright (`playwright-core`, pinned by lockfile hash) is in the image and drives the image's Chromium through `/usr/local/bin/uggla-chromium`, which drops `--no-sandbox` and the other sandbox-off flags and uses the egress proxy. Scripts pass `executablePath: process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH`; playwright-core does not read that variable itself. A script that starts `/usr/lib/chromium/chromium` directly can still turn the sandbox off for its own browser. Saved secrets are never used in a script-driven browser (`playwright-secrets.md`). `scripts/check-guest-playwright.sh` and `playwright_drives_the_image_chromium_with_its_sandbox_on_013` check this on a built image; neither has been run yet.
- The host kernel must allow unprivileged user namespaces; if not, the browser will not start and the guest reports why.
- The guest image is not pinned by digest (T002), and downloads are configured to land in `/workspace/downloads` but were not verified live.
- Cookie persistence across computers is not verified. Fill is verified against one public form only.
- The 20-task suite (SC-001) runs against `BrowserEngine::TestDouble`. It tests tool plumbing, not browsing.

## Unchecked / External CI & Hardware Environment Items

These items in [tasks.md](tasks.md) remain open:

- **T018**: walk-through through the web Live View with a model-driven bot (see the task note for what is done).
- **T021**: coverage and mutation thresholds were not re-measured after the rewrite of the guest browser, host tunnel and manager.
- **T026**: `live-browser-013` is now a real nightly job; the 8-hour 4-computer soak and the crash/restart loop are **not built** (`deferred-013-tracks` only prints), and three clean nights have not happened.
- **T027**: cross-platform and `cargo hack --feature-powerset` runs on GitHub-hosted runners have not run.
- **T030**: Miri, TSan and `cargo geiger` were not re-run. `cargo deny` flags yanked `serde`/`serde_core`/`serde_derive` `1.0.229`.
- **T032**: deferred tracks are not registered as tracked issues.
