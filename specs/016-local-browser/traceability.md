# Traceability: 016 Local browser

| Requirement | Verified by |
| --- | --- |
| FR-001 | `crates/uggla-computer/src/local_browser.rs` (grant off until enabled, time limit clamped), `apps/web/src/features/liveview/LocalBrowserControl.test.tsx` |
| FR-002 | `crates/uggla-computer/src/local_browser.rs` (revoke), `tests/integration/bot_computer_013.rs` (API: revoke when off is harmless), `tests/integration/local_browser_016.rs` |
| FR-003 | `crates/uggla-guest/src/browser/launch.rs` (local flags never disable the sandbox, loopback DevTools) |
| FR-004 | `crates/uggla-computer/src/local_browser.rs` (private destinations, DNS rebinding, credential disguise, schemes) |
| FR-005 | `crates/uggla-computer/src/local_browser.rs` (block list and allow list apply) |
| FR-006 | `crates/uggla-computer/src/local_browser.rs` (a page that ends somewhere private closes the window) |
| FR-007 | `crates/uggla-computer/src/local_browser.rs` (saved secrets are never typed) |
| FR-008 | `crates/uggla-computer/src/sandbox.rs` (snapshot rendering tests), `crates/uggla-guest/src/browser/chromium.rs` (content before chrome) |
| SC-001 | `tests/integration/local_browser_016.rs` |
| SC-002 | `crates/uggla-computer/src/local_browser.rs` |
