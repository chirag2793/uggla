# Threat Model: 013 Bot Computer (`013-bot-computer`)

**Scope**: Headless browser inside the non-root guest container (`uggla-guest`), loopback-to-host-channel egress proxy tunnel (`EgressProxy`), DevTools accessibility bridge (`cdp.rs`), live screen & control-lease gateway (`stream.rs`), durable human help requests (`help_requests`), per-bot encrypted browser profiles (`browser_profiles`), file ingress/egress (`bot_files`), and origin-bound Vault fills.

**Owner**: `@chirag2793` | **Next Review**: `2027-03-01`

---

## 1. Trust Boundaries

1. **Untrusted Web Origin ↔ Guest Chromium Renderer / Network Namespace**:
   - Container runs with `--network=none`, `--user 65534:65534`, `--cap-drop=ALL`, `--security-opt no-new-privileges:true`, read-only rootfs (writable `/workspace` and `/tmp` only), and a narrow seccomp profile permitting Chromium's internal `userns` sandbox without granting capabilities or host access.
   - All web HTML/JS, screenshots, downloads, and accessibility trees are untrusted (`tainted = true`).
2. **Guest Loopback Proxy Bridge ↔ Host Channel UDS ↔ Host Egress Proxy**:
   - Guest loopback HTTP/CONNECT listener tunnels exclusively over the HMAC-authenticated Unix domain socket (`0o666` under a private `0o700` folder) (`HostChannelSession`) to the host's `EgressProxy`.
   - `EgressProxy` resolves DNS independently (`HickoryDnsResolver`), rejects private/loopback/link-local/CGNAT/ULA/`169.254.169.254` metadata IPs and the host's own addresses on every lookup AND again after TCP `connect()` (`peer_addr()` check against DNS rebinding), re-validates HTTP redirect `Location` targets, and enforces per-bot `allow`/`block` suffixes (`bot_egress_rules`).
3. **Host Agent Loop ↔ Browser Tools ↔ Control-Plane Vault & Approvals (`003`)**:
   - Write/submit/post/spend/delete/credential/unclassified clicks require explicit human approval via `003` whenever tainted (`II. Untrusted Content Is Data`).
   - Browser stops issuing agent actions (`0` actions) whenever a `ControlLease` is active on the bot's sandbox.
   - Secret fills (`FillSecret`) verify active page origin against the secret's `origin_pattern` inside both host and guest and zeroize buffers immediately; values never appear in snapshots, traces, logs, or LLM context (`I. The Model Never Holds Secrets`).
   - The browser has a container of its own. It shares `/workspace` with the container commands run in, and nothing else: its home (profile, copies of uploads) is a volume only it mounts, its start token is its own, and its `HOME`, `PATH`, cache and temporary folder are outside the workspace, so a command can't put a setting or a program there for it to load. A file handed to a page is copied to that home first and checked by what was opened, so a link swapped in meanwhile is refused (`own_copy`). Checked by `commands_cannot_reach_the_browser_and_old_sign_ins_move_to_it_013`.
   - **Accepted:** with `UGGLA_SANDBOX_BROWSER_ON_DESKTOP=1`, `UGGLA_SANDBOX_BROWSER_APART=0` or a Firecracker microVM, the shell and Chromium still share one user in one guest, so a command can read the browser profile. There, once a person signed in or a secret was filled, a tainted run must ask before it uses the shell or the desktop (`sign_ins.rs`, `tests/approval_promises.rs`).
   - **Accepted:** a command can turn `/workspace/downloads` into a link into the browser's home. Chromium then creates new files there, but doesn't replace any.
4. **Web Client ↔ Authenticated Stream WS (`stream.rs`)**:
   - View mode requires valid auth token + allowed `Origin`.
   - Input frames (`Pointer`, `Key`, `Scroll`, `TerminalInput`) are rejected fail-closed (`StreamError::ControlLeaseRequired`) unless `LeaseAuthorizer` verifies the caller currently holds an unexpired `ControlLease`.
   - Frames are transient (streamed and dropped, never stored in the database; any explicit screenshot artifact has TTL `<= 7 days`).

---

## 2. STRIDE Matrix

| Threat | Target | Control / Mitigation | Verification |
| --- | --- | --- | --- |
| **Spoofing** | Stale/injected `ElementRef`, fake Origin on secret fill | Validate `(page_id, frame_id, snapshot_version)` monotonic match & `origin_matches` before click/type/fill; fail closed | `tests/security/browser_cdp_013.rs` |
| **Tampering** | DNS rebinding / 302 redirect to `169.254.169.254` or `127.0.0.1` | Re-validate resolved IP + `peer_addr()` + HTTP redirect `Location` + suffix rules inside `EgressProxy`; guest has no NIC | `tests/security/egress_escape_013.rs` |
| **Repudiation** | Human take-control, hand-back, help requests, secret fills, file transfers | Append-only hash-chained `audit` events carrying `ActorId`, action class, zero PII/content/typed keys | `tests/integration/bot_computer_013.rs` |
| **Information Disclosure** | Prompt-injected web page exfiltrating filled password, cookies, or user files; raw keys leaked in logs/frames | Tainted write approval gate; Vault fills zeroized and absent from snapshots/traces; per-bot DEK-encrypted profiles; typed take-control input never logged | `tests/security/leak_canaries_013.rs` |
| **Denial of Service** | Endless pages, tab/process fork-bombs, slow WS screen readers, oversized uploads/downloads | Container `pids_limit`/`memory`/`cpu` quotas, `max_tabs`, proxy `max_concurrent_conns`, frame drop/bounded backpressure, file byte cap, layered idle hibernate | `tests/security/failure_injection_013.rs`, `sandbox.rs` |
| **Elevation of Privilege** | Container breakout via seccomp/userns or browser RCE reaching host/other bots | Non-root `65534:65534`, `cap-drop ALL`, `no-new-privileges`, narrow seccomp profile keeping Chromium `--sandbox` enabled, per-bot isolated workspace/profile | `tests/supplychain/bot_computer_013_gates.rs`, `infra/docker/guest/` |

---

## 3. Residual Risks

| ID | Risk Description | Owner | Review Date |
| --- | --- | --- | --- |
| RR-013-01 | Decrypted Chromium profile state is readable in plaintext inside the running guest container until stopped (mitigated at rest by per-bot DEK sealing and workspace isolation; TEEs planned later). | `@chirag2793` | `2027-03-01` |
| RR-013-02 | A website receives the plaintext secret when `FillSecret` injects a credential into an approved origin's DOM field (inherent browser capability; gated by origin pin + human approval). | `@chirag2793` | `2027-03-01` |
| RR-013-03 | Chromium inside a Linux container shares the host kernel until 008 Firecracker/Kata microVMs are enabled for untrusted public tenants (Constitution III). | `@chirag2793` | `2027-03-01` |
| RR-013-05 | With `UGGLA_FC_BOT_ROOT=1` the bot controls everything in its VM, the guest daemon included, and what it changes lasts until its system disk is deleted. A saved login filled in that VM's browser is then readable by the bot. Off by default. The VM, the missing network interface and the host's egress check are the boundary. | `@chirag2793` | `2027-03-01` |
| RR-013-06 | A self-hosted server that uses microVMs runs as root for the jailer, until the host agent of spec 008 exists. | `@chirag2793` | `2027-03-01` |
| RR-013-04 | Ubuntu 24.04+ hosts with `kernel.apparmor_restrict_unprivileged_userns=1` require AppArmor profile allowance or Firecracker/Kata microVM for Chromium's unprivileged `userns` without relaxing container hardening. | `@chirag2793` | `2027-03-01` |

## Findings from live verification (2026-12-09)

Running a real Chromium in the container (`tests/integration/browser_live_013.rs`) surfaced threats the simulated browser could not show. Each is mitigated and tested.

| Threat | Finding | Mitigation |
| --- | --- | --- |
| Information disclosure (SC-005) | Chromium exposes a text field's current value as `StaticText` children in the accessibility tree, so a filled secret, or what a person typed while holding control, came back to the model in the next snapshot. | The snapshot reduction drops every node beneath `textbox`, `searchbox`, `combobox`, `spinbutton` and `slider` (`reduce_ax_nodes`, unit-tested; checked live). |
| Elevation / lateral | With default proxy settings Chromium bypasses the proxy for loopback, so page content could reach services on the computer's loopback. | `--proxy-bypass-list=<-loopback>` sends loopback through the egress proxy, which refuses it. Verified live. |
| Elevation (Playwright) | playwright-core adds `--no-sandbox` to every Chromium launch unless a script sets `chromiumSandbox: true`, so a test script would run renderers without Chromium's sandbox. | Playwright is pointed at `/usr/local/bin/uggla-chromium`, which drops `--no-sandbox`, `--no-zygote`, `--single-process` and the namespace, seccomp and setuid sandbox switches, and says so on stderr (unit-tested against a stand-in Chromium). Not enforced: a script can still start `/usr/lib/chromium/chromium` itself with `--no-sandbox`; that browser holds no saved secrets and stays inside the container (no network interface, read-only root, user 65534, seccomp). |
| Information disclosure (Playwright and the vault) | Anything filled into a browser a script controls can be read back by that script, so a saved secret there would reach the model. | No path gives a script-driven browser a saved secret; fill stays in `sandboxd`'s own browser, whose DevTools pipe the shell cannot reach. See `specs/013-bot-computer/playwright-secrets.md`. |
| Information disclosure (upload) | `browser_upload` hands files to a page, which sends them when its form is sent. A path through `..`, a link, or into a hidden folder could reach the browser profile (cookies) or files outside the workspace. | Only regular files under `/workspace`, at most 50 MiB and 10 per call, with no hidden component before or after links are resolved (`upload_path`, unit-tested with link escapes). The call is classed `Send`, so it waits for approval in both browsers. The local browser on the user's machine refuses uploads. |
| Tampering (key press) | Enter submits whatever form has focus, whatever the field is called, so judging it like an ordinary keystroke would let a form be sent without approval. | `browser_key` with Enter is at least `Send`; the focused control's name (given, or from the snapshot reference) can raise it to `Spend`, `Irreversible` or `CredentialChange` by the click rules. Space is judged as a click. |
| Information disclosure (screenshot pickup) | The host reads a screenshot file back from the workspace to show the model. Page text echoed into the tool's output could name another file. | Only the guest's own `saved_path` is named, and only if it matches `screenshots/shot-<digits>.png`; tab titles and addresses are escaped inside a wrapper they cannot close (tested). |
| Information disclosure / elevation | A DevTools port on loopback is reachable from the bot's own shell, which runs as the same user in the same network namespace. DevTools has no authentication, so a shell command could read every page and cookie, or a value that secret fill just typed. | The browser opens no DevTools port. It runs with `--remote-debugging-pipe`, so DevTools travels over descriptors 3 and 4 held only by `sandboxd` and the browser it started. `sandboxd` refuses to start a piped browser whose flags also name a port, and no `--remote-allow-origins` is set. Unit-tested (framing, session routing, the descriptor shim); the live check in `browser_live_013` needs Docker and was not run when this changed. |
| Information disclosure | A crash dump holds page memory, and Crashpad wrote its database into the persistent workspace (and so into the sealed profile). | `--crash-dumps-dir` points at the container's size-capped tmpfs; verified live that nothing lands in the workspace. |
| Tampering (egress) | An unreachable address (e.g. IPv6 on an IPv4-only host) failed a whole destination and left no audit record; a name with one denied address among public ones could have been connected by the public one. | Every resolved address must pass validation; addresses are tried IPv4-first within a timeout; a connect failure is logged as `Failed`, distinct from a policy `Denied`. |
| Elevation (egress policy) | The `bot_egress_rules` table and API existed, but nothing applied the rules, so every bot could reach every public host. | Rules load at `SandboxManager::prepare`; a computer is refused if no policy is loaded (fail closed); rule changes apply live. |
| Denial of service | A hostile page can return a huge accessibility tree or oversized names. | Names are capped at 200 characters, trees at 2,500 nodes, and the reduced payload is asserted to fit the host's limit. |
| Information disclosure | Page-controlled navigation to `file:`, `view-source:` or `javascript:` URLs could expose guest files (including the channel start token in `/proc`). | Only `http`/`https` are opened. Verified live. |
| Tampering (profile) | A restored profile archive could carry `../` paths. | Paths are validated before anything is written; a bad archive changes nothing (tested). |

**Residual risks.** User namespaces are allowed inside the guest (documented in `seccomp_chromium.rs`); Chromium's network service runs outside its sandbox on Linux; HTTPS is tunnelled, so policy is by host name and content is not inspected; the guest image is not digest-pinned.

