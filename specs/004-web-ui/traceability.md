# Traceability Matrix: Web UI

Read by `scripts/check-traceability.sh` (001 T069 pattern). Every FR/SC must list at least one task and a concrete test or verification file. Update in the same PR as the test.

## Functional requirements

| Req | Summary | Tasks | Test / verification location |
| --- | --- | --- | --- |
| FR-001 | UI MUST never render secret values; reveal flows are not in v0.1.0 web (mobile only with biometrics, if at all). | T017, T022, T033, T034 | `apps/web/src/features/vault/vault.test.tsx`, `apps/web/src/security/canary.test.ts`, `apps/web/src/components/__tests__/SafeMarkdown.test.tsx`, `apps/web/e2e/governance.spec.ts`, `apps/web/e2e/quality.spec.ts`, `apps/web/scripts/check-openapi-drift.mjs`, `tests/supplychain/web_gates.rs` |
| FR-002 | All state-changing actions MUST show clear confirmation for risky classes and surface audit references. | T012–T014 | `apps/web/src/features/approvals/approvals.test.tsx`, `apps/web/src/features/routines/routines.test.tsx`, `apps/web/src/features/vault/vault.test.tsx`, `apps/web/src/features/connectors/connectors.test.tsx`, `apps/web/e2e/approvals.spec.ts`, `apps/web/e2e/governance.spec.ts` |
| FR-003 | UI MUST handle reconnect and out-of-order events idempotently. | T003, T007, T023, T027, T030 | `apps/web/src/api/__tests__/eventReducer.test.ts`, `apps/web/src/api/__tests__/wsClient.test.ts`, `apps/web/e2e/chat.spec.ts`, `apps/web/e2e/liveview.spec.ts`, `apps/web/e2e/quality.spec.ts` |
| FR-004 | UI MUST not bypass server policy: disabled controls are courtesy; server enforces. | T014, T018 | `apps/web/src/features/settings/settings.test.tsx`, `apps/web/src/features/connectors/connectors.test.tsx`, `apps/web/src/features/vault/vault.test.tsx`, `apps/web/src/features/usage/usage.test.tsx`, `apps/web/src/features/liveview/liveview.test.tsx`, `apps/web/e2e/governance.spec.ts` |
| FR-005 | CSP, no inline scripts, strict origin/CSRF protection, no tokens in URLs/local storage when avoidable. | T004, T006, T034 | `apps/web/src/security/csp.test.ts`, `apps/web/src/security/canary.test.ts`, `apps/web/src/api/__tests__/client.test.ts`, `apps/web/src/features/auth/auth.test.tsx`, `apps/web/e2e/auth.spec.ts`, `crates/uggla-agent/assets/csp.json`, `tests/supplychain/web_gates.rs` |
| FR-006 | i18n-ready strings; time zones explicit. | T004, T037 | `apps/web/src/i18n/i18n.test.ts`, `apps/web/src/i18n/en.json`, `apps/web/src/features/approvals/approvals.test.tsx`, `apps/web/src/features/routines/routines.test.tsx` |
| FR-007 | Constitution X: Playwright E2E for every user story against the real API; accessibility checks (axe) in CI; visual regression; security headers tests. | T005, T007, T010, T012, T014, T019, T021–T023, T026, T031, T032, T035, T036 | `apps/web/e2e/auth.spec.ts`, `apps/web/e2e/chat.spec.ts`, `apps/web/e2e/liveview.spec.ts`, `apps/web/e2e/approvals.spec.ts`, `apps/web/e2e/governance.spec.ts`, `apps/web/e2e/quality.spec.ts`, `apps/web/src/components/__tests__/ui.test.tsx`, `apps/web/src/security/csp.test.ts`, `apps/web/vitest.config.ts`, `.github/workflows/ci.yml` |
| FR-008 | Home is the conversation workspace; grouped navigation; no sign-in destination when signed in. | T038, T040 | `apps/web/src/__tests__/redesign.test.tsx`, `apps/web/src/routes/router.test.tsx` |
| FR-009 | Inline approvals use the inbox signing path and expiry rules; "Always" only in the inbox. | T038, T042 | `apps/web/src/__tests__/redesign.test.tsx`, `apps/web/src/features/approvals/approvals.test.tsx` |
| FR-010 | Navigation closed below 48rem; always visible with no menu button above. | T038, T040 | `apps/web/src/__tests__/redesign.test.tsx`, `apps/web/e2e/quality.spec.ts` |
| FR-011 | Token text/background pairs meet 4.5:1 in every theme. | T038, T039 | `apps/web/src/__tests__/redesign.test.tsx` |
| FR-012 | Background tasks under the same governance; no nesting; three at once. | T057–T059 | `crates/uggla-agent/tests/tasks_api.rs`, `tests/contract/tasks_004.rs` |
| FR-013 | Tasks from untrusted content stay untrusted. | T057, T059 | `crates/uggla-agent/tests/tasks_api.rs` |
| FR-014 | Activity readable after reload, in order. | T059, T061 | `crates/uggla-agent/tests/tasks_api.rs`, `apps/web/src/features/chat/chat.test.tsx` |
| FR-015 | Step labels from structured data. | T060 | `apps/web/src/features/tasks/tasks.test.tsx` |
| FR-016 | Activity never shows restored private values. | T059, T062 | `crates/uggla-agent/tests/tasks_api.rs` |
| FR-017 | Outcome posted exactly once. | T057, T059 | `crates/uggla-agent/tests/tasks_api.rs`, `tests/contract/tasks_004.rs` |

## Success criteria

| Req | Summary | Tasks | Test / verification location |
| --- | --- | --- | --- |
| SC-001 | All user stories have passing Playwright journeys on Chromium, Firefox and WebKit. | T021, T031, T032 | `apps/web/playwright.config.ts`, `apps/web/e2e/auth.spec.ts`, `apps/web/e2e/chat.spec.ts`, `apps/web/e2e/liveview.spec.ts`, `apps/web/e2e/approvals.spec.ts`, `apps/web/e2e/governance.spec.ts`, `.github/workflows/ci.yml` |
| SC-002 | 0 critical/serious axe violations; manual screen-reader pass on core flows. | T019, T031, T037 | `apps/web/e2e/quality.spec.ts`, `apps/web/src/components/__tests__/ui.test.tsx`, `.github/workflows/nightly.yml` |
| SC-003 | First meaningful chat render < 2 s on a mid-range laptop (p75); streaming adds no jank (no frame > 100 ms during stream). | T023, T029 | `apps/web/e2e/quality.spec.ts`, `apps/web/lighthouserc.json`, `apps/web/scripts/bench-web.mjs`, `tests/bench/web_baselines.json` |
| SC-004 | Secret canary never appears in the DOM, network responses to the UI, or browser storage. | T022, T033 | `apps/web/src/security/canary.test.ts`, `apps/web/e2e/quality.spec.ts`, `apps/web/e2e/governance.spec.ts`, `apps/web/src/components/__tests__/SafeMarkdown.test.tsx` |
| SC-005 | A new user creates a bot and gets a first result in under 5 minutes. | T024, T025 | `apps/web/e2e/quality.spec.ts`, `apps/web/e2e/chat.spec.ts`, `apps/web/src/features/chat/chat.test.tsx`, `apps/web/src/platform.test.ts` |
| SC-006 | Composer and send visible at 1366x768 without page scroll. | T041, T044 | `apps/web/e2e/redesign.spec.ts` |
| SC-007 | At 360 px content starts in the first screenful. | T040, T044 | `apps/web/e2e/redesign.spec.ts` |
| SC-008 | Start, watch, cancel and read background work; accessible task window. | T060, T064 | `apps/web/e2e/chat.spec.ts`, `apps/web/src/features/tasks/tasks.test.tsx` |

## Added by Phase Z (test hardening)
Tasks T027–T037 apply cross-cutting to all rows:
- Property/fuzz (`T027`): `apps/web/src/components/__tests__/SafeMarkdown.test.tsx`, `apps/web/src/api/__tests__/eventReducer.test.ts`, `apps/web/src/security/csp.test.ts`, `apps/web/src/security/canary.test.ts`
- Migrations (`T028`): one table, `background_tasks` (`tests/contract/tasks_004.rs`, `tests/contract/migrations_004.rs`)
- Performance (`T029`): `apps/web/lighthouserc.json`, `apps/web/scripts/bench-web.mjs`, `tests/bench/web_baselines.json`
- Failure injection (`T030`): `apps/web/src/api/__tests__/wsClient.test.ts`, `apps/web/src/api/__tests__/client.test.ts`, `apps/web/e2e/quality.spec.ts`
- Nightly & cross-platform (`T031`, `T032`): `.github/workflows/ci.yml`, `.github/workflows/nightly.yml`, `apps/web/playwright.config.ts`
- Leak canaries (`T033`): `apps/web/src/security/canary.test.ts`, `apps/web/e2e/quality.spec.ts`, `apps/web/e2e/governance.spec.ts`
- Supply chain (`T034`): `tests/supplychain/web_gates.rs`, `apps/web/scripts/check-licenses.mjs`, `apps/web/scripts/check-openapi-drift.mjs`, `apps/web/pnpm-lock.yaml`
- Quality gates (`T035`): `apps/web/stryker.config.mjs`, `apps/web/vitest.config.ts`, `apps/web/lighthouserc.json`, `apps/web/eslint.config.js`
- Traceability (`T036`): `scripts/check-traceability.sh`, `specs/004-web-ui/traceability.md`
- Deferred tracks (`T037`): `.github/workflows/nightly.yml` (`web-deferred-tracks`), `specs/004-web-ui/test-strategy.md`
