# Tasks: Connector Framework & Catalog

Tests first. Depends on 003 (vault, policy, approvals) and 001 egress proxy.

## Phase A — Foundations
- [x] T001 Verify `rmcp` licence/maintenance; record in research; pin version (blocks T004) (verified 2026-12-10: R1 in plan.md; `rmcp` 3.12.1 pinned in Cargo.toml)
- [x] T002 Tests: manifest schema + signature verify (valid, tampered, wrong root, downgrade, replay) (verified 2026-12-10: `manifest_signatures_and_trust_root_rotation`, `invalid_manifests_are_rejected_fail_closed` in `crates/uggla-mcp/tests/core_005.rs`)
- [x] T003 [P] Manifest parser/canonicaliser/verifier (`uggla-mcp/manifest`), fuzz target (verified 2026-12-10: `uggla-mcp/src/manifest`; fuzz target `manifest_parse`)
- [x] T004 `Connector` trait + rmcp adapter; mock MCP server in `uggla-mcp-kit` (verified 2026-12-10: `Connector` trait, `rmcp_adapter.rs`, `uggla-mcp-kit/src/mock_mcp.rs`; `rmcp_adapter_duplex_roundtrip_…`)
- [x] T005 [P] Risk classification (R4) incl. annotation mismatch tests; tool-description sanitiser + injection corpus (verified 2026-12-10: `risk.rs`, `sanitize.rs`; `risk_classification_handles_unknown_and_annotation_mismatch`, `sanitizer_neutralizes_injection_corpus_and_caps_outputs`)
- **Gate A**: manifest/fuzz/sig tests green.

## Phase B — Auth & policy integration
- [x] T006 Tests with mock IdP: PKCE, state, redirect mismatch, refresh failure ⇒ needs_reauth (verified 2026-12-10: `oauth_pkce_discovery_cimd_vault_storage_and_needs_reauth` against `mock_idp.rs`)
- [x] T007 OAuth 2.1 flow, RFC 9728 discovery, CIMD; token storage in vault (003) (verified 2026-12-10: `uggla-mcp/src/oauth` (PKCE, discovery, CIMD); tokens in the vault)
- [x] T008 Per-bot grants; policy hook (reads allow, writes ask); audit entries (verified 2026-12-10: `per_bot_grants_immediate_revocation_and_policy_audit`; dispatch in `uggla-runtime/src/connector_dispatch.rs`)
- [x] T009 [P] Rate limiter + breaker; honour 429 (verified 2026-12-10: `ratelimit.rs`; `rate_limiter_429_and_circuit_breaker_work`)
- [x] T010 Egress allow-lists per connector via proxy; stdio server sandbox runner (verified 2026-12-10: `egress.rs`, `stdio_sandbox.rs`; `egress_guard_blocks_undeclared_domains_and_ssrf_ips`, `stdio_sandbox_runner_enforces_isolation_and_blocks_secret_env`, `tests/security/egress_005.rs`)
- [x] T011 Migration 005 (pg/sqlite) + contract/RLS tests (verified 2026-12-10: `tests/contract/migrations_005.rs`)
- **Gate B**: no token outside vault (scan); undeclared egress blocked 100% (SC-002, SC-004).

## Phase C — First wave (US1, US2)
- [x] T012 Conformance kit (`ConformanceCase`s) and CI wiring (verified 2026-12-10: `uggla-mcp-kit/src/conformance.rs`; `connector-conformance` step in ci.yml)
- [x] T013 [P] GitHub; [P] Slack; [P] Notion; [P] Linear (remote MCP) (verified 2026-12-10: GitHub, Slack, Notion and Linear manifests in the catalog; checked on mocks by `all_catalog_manifests_parse_and_validate`. No live call made yet)
- [x] T014 [P] Gmail; [P] Google Calendar (OAuth app config; BYO app path) (verified 2026-12-10: Gmail and Google Calendar manifests in the catalog; checked on mocks. No live call made yet)
- [x] T015 `SearchProvider` trait + DuckDuckGo default + Tavily/Brave/Exa/Firecrawl/You.com; results labelled untrusted (verified 2026-12-10: `uggla-search` with DuckDuckGo default plus Tavily, Brave, Exa, Firecrawl and You.com; results sanitised)
- [ ] T016 Install-to-first-call usability test (SC-005) — Open: needs a person to time install-to-first-call (SC-005).
- **Gate C**: all first-wave connectors pass conformance on mocks; weekly live job configured.

## Phase D — Marketplace & batch 2 (US3, US4, US5)
- [x] T017 Listing store, install pinning, update-as-proposal, org-scoped install, `EnterprisePolicyLock` check (verified 2026-12-10: `uggla-mcp/src/marketplace`; `marketplace_policy_lock_edition_and_update_proposals`)
- [x] T018 Countersignature review tooling (CLI) and trust-root rotation procedure (verified 2026-12-10: `sign_manifest` CLI; `rotate_trust_root` with tests in `core_005.rs`)
- [x] T019 [P] Batch 2: Outlook (Graph/Work IQ), Calendly, Granola, Figma, Canva (verified 2026-12-10: Outlook, Calendly, Granola, Figma and Canva manifests in the catalog; checked on mocks)
- [ ] T020 [P] First-party: Discord, Meet, MediaGen (spend class + budget integration) — Open: Discord, Meet and MediaGen exist, but no test covers MediaGen's budget reserve/settle (README item 9).
- [x] T021 Adversarial marketplace suite: unsigned, tampered, downgrade, replay, malicious tool descriptions (SC-003) (verified 2026-12-10: `tests/security/fuzz_005.rs` corpus and mutations, plus tampered, downgrade and replay cases in `core_005.rs`)
- **Gate D**: SC-003 100%; batch 2 conformance green.

## Phase E — Launch gates & polish
- [ ] T022 OAuth app verification tracking (legal entity, Google/Slack/GitHub/Microsoft) with owners and dates — Open: not code; needs a legal entity and provider applications.
- [x] T023 Failure injection: upstream outage, schema drift, token revoked upstream, giant outputs (verified 2026-12-10: `tests/security/failure_injection_005.rs`)
- [ ] T024 Coverage/mutation thresholds; traceability — Open: thresholds not measured.

## Phase Z — Test Hardening (parity with 001 Phase 8; see [test-strategy.md](test-strategy.md))
- [ ] T025 [P] Property tests for the feature's core invariants (generators checked into `tests/props/`); fuzz targets with checked-in corpus for: manifest parser, OAuth callback/redirect handler, tool-description sanitiser, MCP message decoder. CI runs each ≥ 5 min on PRs touching them, ≥ 1 h nightly — Open: property tests and four fuzz targets exist, but CI runs each for 30 s on PRs and has no nightly 1 h run.
- [x] T026 Migration tests (`tests/contract/migrations_005.rs`): fresh install, upgrade from every prior schema fixture, checksum mismatch refused, newer DB refused, failed migration rolls back, differential SQLite-vs-Postgres behaviour (verified 2026-12-10: `tests/contract/migrations_005.rs`)
- [ ] T027 Benchmarks (`criterion`/k6) for: connector call overhead, rate limiter throughput; baselines stored, CI fails on >20% regression — Open: `crates/uggla-mcp/benches/connector_bench.rs` exists; no baseline stored in `tests/bench/baselines.json`.
- [x] T028 Failure-injection suite for every external dependency of this feature (network, disk, clock, KMS/S3/DB, peer process); assert no data loss, no plaintext fallback, fail-closed on security paths (verified 2026-12-10: `tests/security/failure_injection_005.rs`)
- [ ] T029 Nightly jobs (owners and notification route named in CI config): weekly live-sandbox contract runs for first-wave services; upstream schema-drift detection; trust-root revocation drill. Gate requires 3 consecutive clean nights — Open: needs CI nights and live sandbox accounts.
- [ ] T030 Cross-platform CI: run this feature's portable test suites on Linux, macOS and Windows; MSRV + `--locked` + `cargo hack --feature-powerset` where Rust — Open: needs macOS and Windows runners.
- [x] T031 Secret/PII leak canaries (OAuth access/refresh tokens, client secrets) seeded through every code path incl. error paths; assert absent from logs, traces, panics, `Debug` output, notifications and crash dumps; `gitleaks` history scan (verified 2026-12-10: `tests/security/leak_canaries_005.rs`)
- [x] T032 Supply-chain negative tests for new dependencies/artifacts: banned licence or advisory dep fails CI; unsigned/tampered artifact fails verification; SBOM lists every new crate/package (verified 2026-12-10: `tests/supplychain/connector_gates.rs`)
- [ ] T033 Quality gates: line coverage ≥ 85% (≥ 95% on security-critical modules); `cargo-mutants` ≥ 80% caught on security-critical modules; Miri on pure-Rust crates, TSan on concurrency tests; `cargo geiger` unsafe count must not rise unreviewed; flaky-test policy (fix or quarantine with owner within 3 days) — Open: not measured.
- [x] T034 Traceability: make `traceability.md` complete (every FR/SC → test file), wire `scripts/check-traceability.sh` for this feature, fail CI on orphans (verified 2026-12-10: `scripts/check-traceability.sh` covers 005 and passes)
- [ ] T035 Register deferred test tracks (below) as tracked issues with owners/stages; confirm each has a CI stub or scheduled job — Open: issues not registered.
**Gate Z (feature exit, tests)**: T025–T035 done; nightly jobs clean 3 nights; coverage/mutation thresholds met; traceability check passes; benchmarks baselined.

**Deferred test tracks (tracked, not blocking exit)**: OAuth app verification evidence per provider; marketplace abuse red-team once public.

## Traceability
FR-001 T001, T004 · FR-002 T010 · FR-003 T006, T007 · FR-004 T002, T003 · FR-005 T008, T009 · FR-006 T004, T005 · FR-007 T017 · FR-008 T002, T017, T018 · FR-009 T010 · FR-010 T015 · FR-011 T020 · FR-012 T022 · FR-013 T005, T021 · FR-014 T003, T012, T021, T024 · SC-001 T013–T015 · SC-002 T007, T008 · SC-003 T021 · SC-004 T010 · SC-005 T016
