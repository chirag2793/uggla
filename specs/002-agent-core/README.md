# 002-agent-core — Feature Status & Open Items

## Wiring update 2026-12-07

- **Item 1 fixed.** The provider comes from `UGGLA_LLM_*` and the bot's system prompt is sent. Ran against a local OpenAI-compatible mock; no real vendor has been called.
- **Item 2 fixed.** A failed run is marked `failed`.
- **Runs survive restarts** (FR-006). A run holds a lease its executor renews; abandoned runs are picked up again. Ran: killed the server mid-reply and the run completed after restart.
- **Item 3 partly fixed.** With `UGGLA_SANDBOX=docker` the terminal is real, typing needs the control lease, and the agent pauses meanwhile. Ran in a browser. **There is still no screen view:** the guest has no display and returns a placeholder image.
- **Item 4 fixed.** The server installs the crypto provider.
- **Item 5 partly fixed.** Idle shutdown and the sandbox cap are enforced; derived credentials are unused (the sandbox has no network).
- **Items 6 to 8 open.**
- **Found:** some store-backed tests occasionally crash on exit with `double free or corruption` after passing. It also happens without these changes (7 of 1,920 parallel runs of `lease_props`). Not investigated.

The validation table below describes commit `9b7e685`, before this work. Setup: [docs/running-the-server.md](../../docs/running-the-server.md).

## Validation 2026-12-07 (commit `9b7e685`)

**Not usable end to end.** The agent loop and provider adapters pass their tests with fakes, but the shipped servers are not connected to any model or tool.

"Ran" means observed by running the code. "Code" means read in the source and not exercised.

| # | Severity | Missing or broken | Evidence |
| --- | --- | --- | --- |
| 1 | Blocker | **No model is ever called.** Both servers are built with `FailClosedProvider` and `NoopToolExecutor`; no real provider adapter is constructed (FR-003, SC-001). | Code: `build_default_server_router` |
| 2 | High | **A sent message gets no reply and no error.** The run still shows `running` after 10 seconds and the session holds only the user message. | Ran against `server-local` |
| 3 | High | **Live view and terminal are placeholders.** The stream handler echoes terminal input back as output and is not connected to a sandbox (FR-009, FR-011). | Code: `handle_sandbox_stream` |
| 4 | High | No shipped code installs a rustls crypto provider, while HTTP clients are built with `rustls-no-provider`. Provider calls are expected to panic once wired in. | Code: only tests call `install_default` |
| 5 | Medium | Idle suspend, resource caps (FR-012) and derived credentials (FR-013) exist as types that no binary uses. | Code: `LayeredIdleController`, `DerivedCredentialAuthority` |
| 6 | Medium | FR-016 (default model and vision) is still `NEEDS CLARIFICATION` (T031). | `spec.md` |
| 7 | Low | The SC-005 latency test is flaky under load: p95 1530 ms in the full run, passing 3 of 3 when run alone. | Ran: `s1_agent_exit` |
| 8 | Low | 3 consecutive clean nights (T075) not achieved. | `tasks.md`; nightly failing |

---

## Earlier status notes

Implementation status: Pre-Phase, Phases **A–G** (`T001–T030`, `T032`), and Phase **Z** (`T070–T074`, `T076–T081`) are implemented and verified on `002-agent-core` (commit `dbbf9e8`).

The items below remain open and must be resolved to close `002-agent-core` exit gates completely:

## 1. `T031` / `CHK009` (`RR-002-05`) — R6 Default Model & Vision Decision (`FR-016`)

- **Current behavior**:
  - **No hardcoded default model**: `CompletionRequest::validate` (`crates/uggla-llm/src/types.rs`) and `start_session_run` (`crates/uggla-agent/src/api.rs`) require an explicit non-empty `model`.
  - **Non-default model catalog**: `crates/uggla-llm/config/recommended_models.json` lists suggested provider models for configuration tooling only (no code loads it yet). Refreshed 2026-12-14; a test checks every listed model has a price in the embedded table.
  - **Vision off unless a bot opts in**: the Anthropic and OpenAI adapters report `supports_vision`; the others don't. `CompletionRequest::enable_vision` defaults to `false`, and enabling it on a provider without vision still returns `LlmError::VisionNotEnabled`. The agent loop sends desktop screenshots only for a bot with `"screenshots_to_model": true` (see FR-013 in spec 013). This is proposed in the PR that added it and still needs the owner decision below.
- **Action needed to close**:
  1. Owner decision (`@chirag2793`, target review date `2026-12-20`) confirming whether:
     - `supports_vision` remains disabled for `v0.1.0` (recommended unless screenshot-to-LLM flows are enabled now), and
     - `crates/uggla-llm/config/recommended_models.json` reflects the approved initial provider/model list.
  2. Update `specs/002-agent-core/plan.md` (decision R6 & `RR-002-05`) and tick `T031` in `specs/002-agent-core/tasks.md` and `CHK009` in `specs/002-agent-core/checklists/security.md`.
  3. If vision is enabled later, add the deferred vision/screenshot accuracy evaluation suite (`T081` / `.github/workflows/nightly.yml` `deferred-002-tracks`).

## 2. `T075` — Nightly CI 3-Consecutive-Clean-Nights Gate

- **Current behavior**:
  - Nightly jobs `soak-and-chaos-002` (`UGGLA_CHAOS_RUNS=10000` + `UGGLA_SOAK_SECS=3600 soak_50`) and `fuzz-002` (`sse_anthropic`, `sse_openai`, `sse_gemini`, `sse_deepseek`, `ws_frame`, `cdp_msg`, `element_ref` over a 1h total budget) are configured in `.github/workflows/nightly.yml` with owner `@chirag2793` and failure issue route `nightly-failure`.
  - Locally, both `chaos_worker_kill_over_1000_runs_zero_duplicate_side_effects_and_high_resume` (1,000 runs) and `soak_50_concurrent_runs_on_fake_provider_completes_without_leaks` pass in `tests/chaos/worker_kill.rs`.
- **Action needed to close**:
  1. Observe **3 consecutive clean scheduled runs** of `.github/workflows/nightly.yml` (specifically `coverage-and-mutation`, `soak-and-chaos-002`, and `fuzz-002`) in GitHub Actions with zero `nightly-failure` issues.
  2. Tick `T075` `[X]` in `specs/002-agent-core/tasks.md` once the 3-night streak is recorded.
