# Traceability Matrix: Bot Computer (Browser, Live Screen, Take-Control)

Read by `scripts/check-traceability.sh` (001 T069 pattern). Every FR/SC must list at least one task and a verified test/implementation file.

## Functional requirements

| Req | Summary | Tasks | Verified test / implementation location |
| --- | --- | --- | --- |
| FR-001 | Each bot computer MUST run a real browser in its guest, with the browser's own process sandbox enabled (`--no-sandbox` forbidden). | T001, T002 | `tests/supplychain/bot_computer_013_gates.rs`, `tests/security/browser_cdp_013.rs`, `infra/docker/guest/Dockerfile`, `crates/uggla-sandbox/src/seccomp_chromium.rs`, `tests/integration/browser_live_013.rs` |
| FR-002 | The agent MUST drive the browser through filtered DevTools commands and accessibility element refs; Vault fill goes straight into the page on matching origin. | T006, T007, T016 | `tests/security/browser_cdp_013.rs`, `tests/integration/bot_computer_013.rs`, `crates/uggla-guest/src/browser/mod.rs`, `tests/integration/browser_live_013.rs` |
| FR-003 | Browser tools MUST carry risk classes; submit, send, post, spend, delete and credential changes MUST ask for approval; unknown clicks count as write. | T006, T008 | `tests/security/browser_cdp_013.rs`, `tests/props/bot_computer_013.rs`, `crates/uggla-computer/src/sandbox.rs` |
| FR-004 | All page content, downloads and screenshots MUST be tagged untrusted (taint). | T006, T008, T015 | `tests/security/browser_cdp_013.rs`, `tests/integration/bot_computer_013.rs`, `crates/uggla-agent/src/computer_api.rs` |
| FR-005 | A live screen MUST be streamed through the authenticated gateway in view-only and control modes; input is dropped unless the sender holds an active lease. | T010, T011 | `tests/integration/bot_computer_013.rs`, `tests/security/failure_injection_013.rs`, `crates/uggla-sandbox/src/stream.rs`, `apps/web/src/features/liveview/liveview.test.tsx` |
| FR-006 | The bot MUST be able to request human help as a durable run state that survives restarts. | T012 | `tests/integration/bot_computer_013.rs`, `crates/uggla-runtime/src/agent_loop.rs`, `crates/uggla-agent/src/computer_api.rs` |
| FR-007 | The guest MUST have no network interface of its own; all traffic MUST pass through the egress proxy, blocking private/metadata/rebind/redirect targets and supporting per-bot allow/block suffix rules. | T003, T004 | `tests/security/egress_escape_013.rs`, `tests/props/bot_computer_013.rs`, `crates/uggla-guest/src/proxy_bridge.rs`, `crates/uggla-sandbox/src/egress.rs`, `tests/integration/browser_live_013.rs` |
| FR-008 | Browser profiles MUST be per bot, encrypted at rest, clearable, and removed with the bot and on subject erasure. | T014 | `tests/integration/bot_computer_013.rs`, `tests/contract/migrations_013.rs`, `crates/uggla-computer/src/sandbox.rs`, `tests/integration/browser_live_013.rs` |
| FR-009 | Screen frames MUST NOT be stored by default; frames live only in transient stream/memory buffers. | T011 | `tests/integration/bot_computer_013.rs`, `crates/uggla-guest/src/browser/screencast.rs`, `crates/uggla-agent/src/api.rs` |
| FR-010 | Files in and out MUST be size-limited (10 MiB), confined to the bot's workspace, and recorded in the audit log. | T015 | `tests/integration/bot_computer_013.rs`, `tests/security/failure_injection_013.rs`, `tests/props/bot_computer_013.rs`, `crates/uggla-guest/src/browser/files.rs` |
| FR-011 | Tab, memory, CPU and computer-count caps and idle suspend MUST apply to browser computers. | T005 | `tests/security/egress_escape_013.rs`, `crates/uggla-computer/src/sandbox.rs`, `crates/uggla-guest/src/browser/mod.rs` |
| FR-012 | Take-control, hand-back, help requests, fills and file transfers MUST be audited with zero PII or secret content. | T013 | `tests/integration/bot_computer_013.rs`, `tests/security/leak_canaries_013.rs`, `crates/uggla-agent/src/computer_api.rs` |
| FR-013 | Vision input: browser via accessibility snapshots; desktop screenshots go to a model that can see only when the bot opts in, are not stored, and stop after a private value is used. | T009 | `specs/013-bot-computer/plan.md`, `tests/security/browser_cdp_013.rs`, `crates/uggla-computer/src/sandbox.rs`, `crates/uggla-agent/tests/screenshots.rs` |
| FR-014 | Constitution X: egress escape suite, injection pages corpus, stale-ref tests, lease race tests, failure injection, and leak canaries. | T003, T006, T010, T016 | `tests/security/egress_escape_013.rs`, `tests/security/browser_cdp_013.rs`, `tests/security/failure_injection_013.rs`, `tests/security/leak_canaries_013.rs` |

## Success criteria

| Req | Summary | Tasks | Verified test / artifact location |
| --- | --- | --- | --- |
| SC-001 | A bot completes at least 18 of 20 scripted tasks on a local test site. (Runs on the test double; real-browser scenarios are in `browser_live_013.rs`, two of them, not 20.) | T017 | `tests/integration/bot_computer_013.rs` |
| SC-002 | The egress escape suite reaches 0 forbidden destinations. | T003 | `tests/security/egress_escape_013.rs` |
| SC-003 | Input-to-screen / snapshot-processing latency within threshold and regression-guarded in benchmarks. | T011, T024 | `crates/uggla-agent/benches/bot_computer_013_bench.rs`, `tests/bench/baselines.json`, `tests/integration/browser_live_013.rs` |
| SC-004 | Taking control pauses the bot within 1 s, with 0 bot actions while a person holds the lease. | T010 | `tests/security/browser_cdp_013.rs`, `tests/integration/bot_computer_013.rs`, `tests/security/failure_injection_013.rs` |
| SC-005 | Canary secrets and typed input appear in 0 snapshots, traces, logs or model requests. | T016, T028 | `tests/security/leak_canaries_013.rs`, `tests/integration/bot_computer_013.rs`, `tests/integration/browser_live_013.rs` |
| SC-006 | A person watches a task, takes over for a sign-in and hands back, via the server API & Live View UI. | T018 | `tests/integration/bot_computer_013.rs`, `apps/web/src/features/liveview/liveview.test.tsx`, `docs/running-the-server.md`, `tests/integration/browser_live_013.rs` |

## Phase Z Verification Matrix (T022–T032)

| Track | Scope | Artifact / Test location |
| --- | --- | --- |
| Property & Fuzz | `cdp_ax_tree`, `proxy_request_line`, `download_filename`, `host_guest_frame` + proptests | `crates/uggla-sandbox/fuzz/Cargo.toml`, `tests/security/fuzz_013.rs`, `tests/props/bot_computer_013.rs` |
| Migrations & Threat Model | v013 SQLite & Postgres forced RLS, STRIDE threat model | `tests/contract/migrations_013.rs`, `docs/threat-models/013-bot-computer.md` |
| Supply-Chain & CI/Nightly | Guest Dockerfile licenses, zero `--no-sandbox`, zero unsafe, CI/nightly gates | `tests/supplychain/bot_computer_013_gates.rs`, `.github/workflows/ci.yml`, `.github/workflows/nightly.yml` |
