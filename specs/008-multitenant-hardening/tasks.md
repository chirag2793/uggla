# Tasks: Multi-Tenant Hardening (launch gate)

Tests first. Depends on 001 (infra, store), 002 (sandbox lifecycle), 003 (DEKs, vault flag). Pentest scheduling starts early (long lead time).

## Phase A — Admission & scheduling (US1)
- [ ] T001 Tests: admission exhaustive/property tests; DB trigger test (untrusted ⇒ microvm/kata only)
- [ ] T002 Migration 008 + contract/RLS tests; `trust_class` default untrusted
- [ ] T003 `admission.rs` (R1) and scheduler integration (fail closed on unknown)
- **Gate A**: no code path creates an untrusted sandbox on a non-microVM host (test + static check).

## Phase B — Firecracker driver (US1)
- [ ] T004 Spike: Firecracker+jailer on nested-virt dev host; networking/storage design validated
- [ ] T005 Driver + host-agent (R2, R3); image signing/verification for rootfs/kernel
  - [x] T005a Driver slice (2026-12-14): `drivers/firecracker/` behind the `firecracker` feature: jailer (uid/gid per VM, cgroup v2 limits, new pid ns, default seccomp), read-only rootfs and kernel re-hashed against pinned SHA-256 before each boot, persistent workspace volume hard-linked into the jail, read-only boot config drive, no NIC, vsock control channel and egress tunnels through the existing host channel, fail-closed preflight. Unit and mocked-Firecracker tests; KVM boot tests (jailed and unjailed) pass on a KVM host with the `scripts/build-microvm-image.sh` guest, and skip elsewhere. See [isolation-status.md](isolation-status.md).
  - [ ] T005b Host agent (vsock ↔ outbound mTLS), signed (not just pinned) images, a browser in the guest image, bot-computer wiring (terminal, browser, files)
- [ ] T006 Encrypted per-bot volumes (LUKS/dm-crypt via KMS data keys)
- [ ] T007 Run 001 driver conformance suite against Firecracker driver
- [ ] T008 Snapshot/hibernate/restore with per-tenant encryption (R4); restore-time secret refresh tests
- **Gate B**: conformance green; restore p95 < 1 s (SC-004).

## Phase C — Tenancy proof (US2)
- [ ] T009 Full RLS suite generator (every tenant-scoped relation × operations × roles), views/functions/jobs
- [ ] T010 Cross-tenant fuzzing of API + SQL paths (SC-001)
- [ ] T011 Pool isolation: separate netns/volumes/keys; noisy-neighbour limits; tests
- **Gate C**: 0 cross-tenant findings.

## Phase D — Audit durability (US3)
- [ ] T012 Tests: WAL crash recovery, replay, duplicate dedupe, thresholds 70%/95%, vault fail-closed integration
- [ ] T013 `uggla-audit-ship` WAL + shipper + backpressure (R6)
- [ ] T014 Terraform: SIEM bucket policies, shipper IAM, alerts
- [ ] T015 6-hour SIEM outage chaos test (SC-003)
- **Gate D**: SC-003.

## Phase E — Edge, quotas, billing hooks (US5)
- [ ] T016 Terraform WAF rules + app-level org limits; abuse tests
- [ ] T017 `uggla-quota` limits/metering; `usage_outbox` + signed events + idempotent consumer test
- **Gate E**: limit enforcement tests green.

## Phase F — DR & backup (US4)
- [ ] T018 Terraform backup/PITR/replication; restore automation
- [ ] T019 DR drill pipeline: restore, replay tombstones, smoke tests, RTO/RPO measurement, report to WORM
- [ ] T020 Three consecutive monthly drills pass (SC-002)

## Phase G — External validation (US6)
- [ ] T021 Select vendor; scope/RoE docs; schedule early
- [ ] T022 Internal red-team: escape attempts, metadata reachability, DoS, kernel interface fuzzing; fix findings
- [ ] T023 External pentest + retest; track in `pentest_findings` (SC-005)
- [ ] T024 Load tests at target tenant counts; chaos days (AZ loss, KMS throttling, host drain)
- [ ] T025 Coverage/mutation thresholds; traceability; launch-gate checklist sign-off

## Phase Z — Test Hardening (parity with 001 Phase 8; see [test-strategy.md](test-strategy.md))
- [ ] T026 [P] Property tests for the feature's core invariants (generators checked into `tests/props/`); fuzz targets with checked-in corpus for: host-agent API, snapshot metadata, WAL records, metering events. CI runs each ≥ 5 min on PRs touching them, ≥ 1 h nightly
- [ ] T027 Migration tests (`tests/contract/migrations_008.rs`): fresh install, upgrade from every prior schema fixture, checksum mismatch refused, newer DB refused, failed migration rolls back, differential SQLite-vs-Postgres behaviour
- [ ] T028 Benchmarks (`criterion`/k6) for: microVM cold start/restore, shipper throughput, RLS query overhead; baselines stored, CI fails on >20% regression
- [ ] T029 Failure-injection suite for every external dependency of this feature (network, disk, clock, KMS/S3/DB, peer process); assert no data loss, no plaintext fallback, fail-closed on security paths
- [ ] T030 Nightly jobs (owners and notification route named in CI config): full RLS suite; red-team smoke; SIEM outage chaos; DR drill automation (monthly full drill). Gate requires 3 consecutive clean nights
- [ ] T031 Cross-platform CI: run this feature's portable test suites on Linux, macOS and Windows; MSRV + `--locked` + `cargo hack --feature-powerset` where Rust
- [ ] T032 Secret/PII leak canaries (tenant canary data across pools and snapshots; PII scan of audit/telemetry) seeded through every code path incl. error paths; assert absent from logs, traces, panics, `Debug` output, notifications and crash dumps; `gitleaks` history scan
- [ ] T033 Supply-chain negative tests for new dependencies/artifacts: banned licence or advisory dep fails CI; unsigned/tampered artifact fails verification; SBOM lists every new crate/package
- [ ] T034 Quality gates: line coverage ≥ 85% (≥ 95% on security-critical modules); `cargo-mutants` ≥ 80% caught on security-critical modules; Miri on pure-Rust crates, TSan on concurrency tests; `cargo geiger` unsafe count must not rise unreviewed; flaky-test policy (fix or quarantine with owner within 3 days)
- [ ] T035 Traceability: make `traceability.md` complete (every FR/SC → test file), wire `scripts/check-traceability.sh` for this feature, fail CI on orphans
- [ ] T036 Register deferred test tracks (below) as tracked issues with owners/stages; confirm each has a CI stub or scheduled job
**Gate Z (feature exit, tests)**: T026–T036 done; nightly jobs clean 3 nights; coverage/mutation thresholds met; traceability check passes; benchmarks baselined.

**Deferred test tracks (tracked, not blocking exit)**: external pentest and retest (launch gate); load test at target tenant counts; quarterly chaos game-days.

## Traceability
FR-001 T001–T003 · FR-002 T004–T008 · FR-003 deferred to 011 (tested via T003 admission) · FR-004 T006, T011 · FR-005 T009, T010 · FR-006 T012–T015 · FR-007 T016 · FR-008 T018–T020 · FR-009 T017 · FR-010 T021–T023 · FR-011 T001, T007, T009, T012, T022, T024, T025 · SC-001 T010, T022 · SC-002 T020 · SC-003 T015 · SC-004 T008 · SC-005 T023
