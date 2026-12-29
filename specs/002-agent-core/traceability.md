# Traceability Matrix: Agent Core

Read by `scripts/check-traceability.sh` (001 T069 pattern). Every FR/SC must list at least one task and, once written, a concrete test file. Update in the same PR as the test. Rows with "see tasks.md" need their task IDs filled in during planning review.

## Functional requirements

| Req | Summary | Tasks | Planned test location |
| --- | --- | --- | --- |
| FR-001 | Bots MUST support create, read, update, archive and delete with org scoping and audit. | T007–T009, T017 | `crates/uggla-store/src/contract/mod.rs`, `tests/contract/{pg,sqlite}.rs`, `crates/uggla-agent/tests/api_ws.rs` |
| FR-002 | Sessions and messages MUST be persisted per bot and org (subject-keyed for later erasure) and fetchable with p | T007–T009 | `crates/uggla-store/src/contract/mod.rs`, `tests/contract/migrations_002.rs` |
| FR-003 | An `LlmProvider` trait MUST support streaming, tool calls, usage extraction and cancellation for Anthropic, Op | T001–T003 | `crates/uggla-llm/tests/provider_contract.rs`, `crates/uggla-llm/tests/adapter_fixtures.rs` |
| FR-004 | Provider selection MUST apply 001 `decide_provider` before any request; blocked providers MUST fail closed wit | T006 | `crates/uggla-llm/tests/residency_guard.rs` |
| FR-005 | Every usage figure MUST carry a label: provider-reported, computed or estimated; price tables MUST be versione | T005 | `crates/uggla-llm/tests/pricing_usage.rs` |
| FR-006 | The agent loop MUST checkpoint after every step and resume from the last checkpoint on another worker; complet | T011–T015 | `crates/uggla-runtime/tests/checkpoint_props.rs`, `tests/chaos/worker_kill.rs` |
| FR-007 | Chat MUST be available over REST and WebSocket with streaming, cancellation and reconnect-with-replay. | T016–T018 | `crates/uggla-agent/tests/api_ws.rs` |
| FR-008 | A `ControlLease` MUST ensure at most one controller per sandbox; taking it pauses the agent; all grants, relea | T020, T021 | `crates/uggla-runtime/tests/lease_props.rs`, `tests/contract/{pg,sqlite}.rs` |
| FR-009 | Live view MUST be available in view-only and control modes through an authenticated stream proxy; control requ | T022 | `crates/uggla-sandbox/tests/live_pty.rs`, `crates/uggla-runtime/tests/lease_props.rs` |
| FR-010 | CDP accessibility snapshots MUST expose element refs that are validated for page/frame/version before each act | T024, T025 | `crates/uggla-sandbox/tests/cdp_refs.rs` |
| FR-011 | The sandbox terminal MUST be viewable; typing requires the lease. | T023 | `crates/uggla-sandbox/tests/live_pty.rs`, `crates/uggla-runtime/tests/lease_props.rs` |
| FR-012 | Idle suspend (layered timers), browser/tab caps and host admission control MUST be configurable and enforced. | T026 | `crates/uggla-agent/tests/resource_caps.rs` |
| FR-013 | Derived credentials MUST scope per-bot access to platform services without exposing LLM keys to sandboxes. | T027 | `crates/uggla-sandbox/tests/cdp_refs.rs` |
| FR-014 | LLM calls MUST run only in the control plane; sandboxes receive no provider keys (001 FR-028). | T010, T029 | `tests/security/store_security.rs`, `tests/security/sandbox_no_keys_002.rs` |
| FR-015 | All tool output MUST be tagged untrusted (taint metadata recorded now; enforcement arrives in 003). | T019 | `crates/uggla-agent/tests/api_ws.rs`, `crates/uggla-runtime/tests/checkpoint_props.rs` |
| FR-016 | Default model and vision support: [NEEDS CLARIFICATION: default model per provider and whether screenshot/visi | T031 | `crates/uggla-llm/tests/provider_contract.rs`, `crates/uggla-llm/config/recommended_models.json` |
| FR-017 | Tests MUST be written first and map to this spec in a traceability matrix (Constitution X); parsers of provide | T004, T032 | `crates/uggla-llm/fuzz/fuzz_targets/`, `crates/uggla-agent/fuzz/fuzz_targets/ws_frame.rs`, `crates/uggla-sandbox/fuzz/fuzz_targets/cdp_msg.rs`, `crates/uggla-sandbox/fuzz/fuzz_targets/element_ref.rs`, `tests/props/mod.rs`, `crates/uggla-agent/tests/api_ws.rs` |

## Success criteria

| Req | Summary | Tasks | Planned test location |
| --- | --- | --- | --- |
| SC-001 | S1 exit scenario passes on hosted and local models: bot opens a site and returns a summary. | T028, T015, T020, T005, T004/T016, T024, T029 | `tests/integration/s1_agent_exit.rs` |
| SC-002 | Killing a worker at any step (property/chaos test over 1,000 runs) never duplicates a completed side effect an | T011–T015 | `tests/chaos/worker_kill.rs`, `crates/uggla-runtime/tests/checkpoint_props.rs` |
| SC-003 | Lease exclusivity holds under 100 concurrent contenders with zero double grants. | T020, T021 | `crates/uggla-runtime/tests/lease_props.rs` |
| SC-004 | 100% of usage figures in API responses carry a label. | T005 | `crates/uggla-llm/tests/pricing_usage.rs` |
| SC-005 | Streaming first token reaches the client ≤ 500 ms after provider first token (p95, excluding provider latency) | T016, T018, T028 | `tests/integration/s1_agent_exit.rs` |
| SC-006 | Stale or foreign element refs are rejected in 100% of test cases. | T024, T025 | `crates/uggla-sandbox/tests/cdp_refs.rs` |
| SC-007 | Zero provider keys present in any sandbox filesystem/environment (scan test). | T010, T029 | `tests/security/sandbox_no_keys_002.rs`, `tests/security/store_security.rs` |

## Added by Phase Z (test hardening)
Tasks T071–T081 apply cross-cutting to all rows: fuzz/property (`tests/props/mod.rs`, `crates/uggla-sandbox/fuzz/fuzz_targets/`), migrations (`tests/contract/migrations_002.rs`), performance (`crates/uggla-agent/benches/agent_core_bench.rs`, `tests/bench/baselines.json`, `scripts/check-bench.sh`), failure injection (`tests/security/failure_injection_002.rs`), nightly (`.github/workflows/nightly.yml`), cross-platform (`.github/workflows/ci.yml`), leak canaries (`tests/security/leak_canaries_002.rs`), supply chain (`deny.toml`), quality gates, traceability (`scripts/check-traceability.sh`), deferred tracks (T081).
