# Implementation Plan: Bot Computer (Browser, Live Screen, Take-Control)

**Branch**: `013-bot-computer` | **Date**: 2026-12-08 | **Spec**: [spec.md](spec.md) | **Depends on**: 002, 003, 004
Research, contracts, quickstart, test strategy: §3–§6.

## Summary
Put a browser in the guest image, give it a filtered route to the network, connect the existing snapshot and egress code to the shipped servers, and stream the screen with take-control input.

## What already exists (checked 2026-12-08)
- `crates/uggla-sandbox/src/cdp.rs`: accessibility tree parsing, element refs, ref validation, origin-checked secret fill. Not driving a browser.
- `crates/uggla-sandbox/src/egress.rs`: filtering proxy with DNS checks. Containers run with `network_mode: none`, so nothing can reach it.
- `crates/uggla-sandbox/src/stream.rs`: stream gateway with lease-checked input.
- `crates/uggla-computer/src/sandbox.rs`: computer lifecycle and terminal tools.
- `infra/docker/guest/Dockerfile`: no browser.

## Technical Context
**Deps**: Chromium in the guest image (record licence and update path before adding), existing DevTools bridge. **Perf**: snapshot ≤ 500 ms p95; first screen ≤ 3 s after a warm start.

## Constitution Check
I Pass (fills only, values never in model context). II Pass (taint, writes ask). III Pass for local single owner; hosted untrusted tenants wait for 008. VII Pass (no frame storage by default). VIII Pass (audit without content). IX: guest image pinned by digest and signed. X Pass.

## Project Structure
```text
infra/docker/guest/            # browser, fonts, non-root profile dir
crates/uggla-guest/src/      # browser/{launch,devtools,snapshot,input,screencast,files}.rs, proxy_bridge.rs
crates/uggla-sandbox/src/    # cdp.rs, egress.rs, stream.rs (extend), protocol.rs (new frames)
crates/uggla-agent/src/      # sandbox.rs (browser tools, help requests), api.rs (stream, files)
apps/web/src/                  # computer panel: screen canvas, take-control (UI polish in 014)
```

## 3. Research Decisions
- **R1 Screen source**: headless Chromium with DevTools screencast, sent over the existing host-guest channel. No X server or VNC. Full desktop streaming is left to 011.
- **R2 Network**: the container keeps `network_mode: none`. A small bridge in the guest listens on loopback and tunnels proxy connections over the host channel to the egress proxy, so there is no second route out.
- **R3 Browser sandbox [resolved and re-verified live — 2026-12-09]**: Probed on this Linux Docker Engine (`cap_drop: ALL`, `no-new-privileges:true`, `--user 65534:65534`, read-only rootfs). Findings: (1) Docker's default seccomp profile blocks the user-namespace calls Chromium's own sandbox needs, so the browser aborts at start ("Failed to move to new namespace ... Operation not permitted"). (2) With seccomp lifted, Chromium's sandbox runs. (3) The first hand-written allowlist profile was wrong: it lacked `bind`/`listen`/`accept4` and more, so even the guest daemon died at start-up with `EPERM`; it had never been run. It is replaced by Docker's maintained default profile plus exactly `clone`, `unshare`, `setns`, `chroot`, minus the default's unconditional `ptrace` (`crates/uggla-sandbox/src/seccomp_chromium.json`, derivation in `seccomp_chromium.rs`). Verified live (`tests/integration/browser_live_013.rs`): renderers run in their own user and pid namespaces under `Seccomp: 2`, and no process carries `--no-sandbox`. **Host requirement**: the host kernel must permit unprivileged user namespaces (on Ubuntu 24.04+ set `kernel.apparmor_restrict_unprivileged_userns=0`); otherwise the browser cannot start and the guest reports why. The residual risk of allowing user namespaces in the guest is documented in `seccomp_chromium.rs`.
- **R4 Classifying clicks**: form submits, non-GET navigations and elements with action-like roles are writes. Unknown is write.
- **R5 Help request**: a run state like the approval wait, with no model calls while waiting.
- **R6 Profile encryption**: profile directory encrypted when the computer is stopped, key from the vault; running state is plaintext inside the guest, stated as residual risk `RR-013-01`.
- **FR-013 Vision input [resolved — T009]**: Accessibility snapshots + plain text only by default; screenshots are NOT forwarded into LLM prompts (streaming only, keeping compatibility with text-only/ZDR models).

## Residual Risks (Owner: `@chirag2793`, Review: `2027-03-01`)
See [docs/threat-models/013-bot-computer.md](../../docs/threat-models/013-bot-computer.md) for `RR-013-01` through `RR-013-04`:
- `RR-013-01` (`@chirag2793`, `2027-03-01`): Unlocked browser profile state is plaintext in memory/workspace while container runs; sealed with per-bot DEK on stop.
- `RR-013-02` (`@chirag2793`, `2027-03-01`): Filled login password is visible to the approved origin's DOM/JS; mitigated by origin check + default approval.
- `RR-013-03` (`@chirag2793`, `2027-03-01`): Container runtime shares Linux kernel in local single-owner mode; untrusted hosted tenants require 008 Firecracker/Kata.
- `RR-013-04` (`@chirag2793`, `2027-03-01`): Hosts enforcing `apparmor_restrict_unprivileged_userns=1` require AppArmor exception or microVM driver.

## 4. Contracts
Tools `browser_open`, `browser_snapshot`, `browser_click`, `browser_type`, `browser_back`, `ask_human`; host-guest frames for screen, input, files and proxy tunnel; REST `/v1/bots/{id}/files`; stream messages `screen_frame`, `pointer`, `key`, `scroll`.

## 5. Quickstart
`./scripts/build-guest-image.sh`, then `UGGLA_SANDBOX=docker cargo run -p server-local` and ask a bot to open a website.

## 6. Test Strategy (delta)
A local test site served inside the test network; egress escape and DNS-rebinding suite; injection pages; lease races; browser crash and restart.

## Risks
Chromium inside a container is a large attack surface and needs regular image updates. Sites may block automated browsers; the answer is to ask the person, not to disguise the bot.

## Complexity Tracking
No new service. The guest proxy bridge is needed to keep the no-network-interface rule.
