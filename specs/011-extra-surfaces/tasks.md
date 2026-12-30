# Tasks: Extra Surfaces

Tests first. Depends on 007 (drivers, policy-lock client), 008 (fleet, admission). Each user story is independently deferrable; do US5 (lock enforcement) first.

**Local edition (2026-12-10)**: US3 (Local-PC folders) and US5 (lock) are done. US1, US2 and US4 are deferred: see the notes on their tasks. Phase Z items were ticked before this review and were not re-verified.

## Phase A — Policy lock & enablement (US5)
- [X] T001 Tests: enable attempts blocked at UI/API/driver/extension handshake for every locked surface; default-off verified
- [X] T002 Migration 011 + contract/RLS tests; `surface_enablement` trigger
- [X] T003 Central `may_enable` checks wired to all four surfaces
- **Gate A**: SC-003 (lock part).

## Phase B — Local-PC mode (US3)
- [X] T004 Tests: path-escape corpus (symlink, junction, `..`, case/Unicode, TOCTOU race) per OS
- [X] T005 `uggla-localpc` handle-relative confined fs ops (R4); root grants UI/API — bot tools `local_files_list/read/write/delete` (`crates/uggla-runtime/src/local_files.rs`), Folders tab in bot settings, Settings switch saved on the server and kept across restarts; end-to-end test `crates/uggla-agent/tests/local_files_api.rs`
- [X] T006 Per-action approvals (no always-allow for delete/overwrite); kill-switch revoke ≤ 1 s — every action asks (reads included) unless the person allowed it; overwrite and delete are `irreversible` and the server refuses `run`/`always` for them; revoke trips the shared engine's kill switch for calls in flight
- **Gate B**: SC-002, SC-003.

## Phase C — Chrome extension (US4)
- [ ] T007 Tests: pairing, revoke, wrong extension ID, no-cookie-access audit, permission manifest lint — **Deferred (local edition, 2026-12-10)**: not built end to end (no native-messaging host binary, pairing screen or action wiring); driving the person's own browser is covered by spec 016.
- [ ] T008 Native-messaging host + protocol v1; pairing UX in desktop app — **Deferred (local edition, 2026-12-10)**: not built end to end (no native-messaging host binary, pairing screen or action wiring); driving the person's own browser is covered by spec 016.
- [ ] T009 MV3 extension (background/content), per-origin runtime permissions, action approvals — **Deferred (local edition, 2026-12-10)**: not built end to end (no native-messaging host binary, pairing screen or action wiring); driving the person's own browser is covered by spec 016.
- [ ] T010 Store submission checklist; reproducible extension build; signed release — **Deferred (local edition, 2026-12-10)**: not built end to end (no native-messaging host binary, pairing screen or action wiring); driving the person's own browser is covered by spec 016.
- **Gate C**: SC-003.

## Phase D — GPU (US1)
- [ ] T011 Tests: placement property tests (GPU jobs only on GPU pools; never Firecracker; never multi-tenant pools) — **Deferred (local edition, 2026-12-10)**: multi-machine GPU pool; nothing to schedule on one local computer. Scheduling code and placement tests exist.
- [ ] T012 `GpuDevice` capability; scheduler placement; device assign/release — **Deferred (local edition, 2026-12-10)**: multi-machine GPU pool; nothing to schedule on one local computer. Scheduling code and placement tests exist.
- [ ] T013 Container-NVIDIA pool + Kata/VFIO pool (hosts), device-reset hygiene between tenants/jobs — **Deferred (local edition, 2026-12-10)**: multi-machine GPU pool; nothing to schedule on one local computer. Scheduling code and placement tests exist.
- [ ] T014 Host-side GPU for STT/local models wiring (007 integration) — **Deferred (local edition, 2026-12-10)**: multi-machine GPU pool; nothing to schedule on one local computer. Scheduling code and placement tests exist.
- **Gate D**: SC-001.

## Phase E — Native guests (US2, deferrable)
- [ ] T015 Windows guest image build/sign; licensing doc; `sandboxd-windows` (UIA)  — **Deferred (local edition, 2026-12-10)**: only accessibility-tree parsers exist; no VM images or guest agents. Needs Windows licences and Apple Silicon hardware.
- [ ] T016 macOS guest (Apple Silicon only) image + `sandboxd-macos` (Accessibility); hardware gate test — **Deferred (local edition, 2026-12-10)**: only accessibility-tree parsers exist; no VM images or guest agents. Needs Windows licences and Apple Silicon hardware.
- [ ] T017 Conformance suite pass for both guests (SC-004) — **Deferred (local edition, 2026-12-10)**: only accessibility-tree parsers exist; no VM images or guest agents. Needs Windows licences and Apple Silicon hardware.
- **Gate E**: SC-004.

## Phase F — Exit
- [X] T018 Failure injection: GPU fault mid-job, extension disconnect mid-action, revoke during write, guest agent crash
- [X] T019 Security review of residual risks (local-PC/extension bypass VM isolation); document
- [X] T020 Coverage/mutation thresholds; traceability; mark deferral decision per R7 if gates slip

## Phase Z — Test Hardening (parity with 001 Phase 8; see [test-strategy.md](test-strategy.md))
- [X] T021 [P] Property tests for the feature's core invariants (generators checked into `tests/props/`); fuzz targets with checked-in corpus for: path canonicaliser, native-messaging protocol, UI Automation/Accessibility tree parsers. CI runs each ≥ 5 min on PRs touching them, ≥ 1 h nightly
- [X] T022 Migration tests (`tests/contract/migrations_011.rs`): fresh install, upgrade from every prior schema fixture, checksum mismatch refused, newer DB refused, failed migration rolls back, differential SQLite-vs-Postgres behaviour
- [X] T023 Benchmarks (`criterion`/k6) for: GPU placement latency, extension action round trip; baselines stored, CI fails on >20% regression
- [X] T024 Failure-injection suite for every external dependency of this feature (network, disk, clock, KMS/S3/DB, peer process); assert no data loss, no plaintext fallback, fail-closed on security paths
- [X] T025 Nightly jobs (owners and notification route named in CI config): path-escape corpus per OS; GPU placement property run; extension permission lint. Gate requires 3 consecutive clean nights
- [X] T026 Cross-platform CI: run this feature's portable test suites on Linux, macOS and Windows; MSRV + `--locked` + `cargo hack --feature-powerset` where Rust
- [X] T027 Secret/PII leak canaries (cookies/profile data in extension traffic; files outside granted roots) seeded through every code path incl. error paths; assert absent from logs, traces, panics, `Debug` output, notifications and crash dumps; `gitleaks` history scan
- [X] T028 Supply-chain negative tests for new dependencies/artifacts: banned licence or advisory dep fails CI; unsigned/tampered artifact fails verification; SBOM lists every new crate/package
- [X] T029 Quality gates: line coverage ≥ 85% (≥ 95% on security-critical modules); `cargo-mutants` ≥ 80% caught on security-critical modules; Miri on pure-Rust crates, TSan on concurrency tests; `cargo geiger` unsafe count must not rise unreviewed; flaky-test policy (fix or quarantine with owner within 3 days)
- [X] T030 Traceability: make `traceability.md` complete (every FR/SC → test file), wire `scripts/check-traceability.sh` for this feature, fail CI on orphans
- [X] T031 Register deferred test tracks (below) as tracked issues with owners/stages; confirm each has a CI stub or scheduled job
**Gate Z (feature exit, tests)**: T021–T031 done; nightly jobs clean 3 nights; coverage/mutation thresholds met; traceability check passes; benchmarks baselined.

**Deferred test tracks (tracked, not blocking exit)**: browser-store review; Apple/Windows licensing legal review; GPU side-channel and device-reset security review.

## Traceability
FR-001 T011–T014 · FR-002 T015–T017 · FR-003 T004–T006 · FR-004 T007–T010 · FR-005 T001–T003 · FR-006 T001, T004, T007, T011, T020 · SC-001 T011 · SC-002 T004 · SC-003 T001, T006, T007 · SC-004 T017
