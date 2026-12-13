<p align="center">
  <img src="assets/logo/uggla-logo-universal.svg" alt="Uggla" width="480">
</p>

# Uggla
<p align="center">
  <a href="https://www.rust-lang.org"><img alt="Built with Rust" src="https://img.shields.io/badge/built%20with-Rust%20%F0%9F%A6%80-dea584?logo=rust&logoColor=white"></a>
  <a href="https://github.com/chirag2793/uggla/releases/tag/v0.1.0-beta.1"><img alt="Release: v0.1.0-beta.1" src="https://img.shields.io/badge/release-v0.1.0--beta.1-orange"></a>
  <img alt="Platform: Linux" src="https://img.shields.io/badge/platform-Linux-blue">
</p>

**Built with Rust**: memory-safe, fast, and a good fit for a platform that has to keep secrets and sandboxes safe.

> [!WARNING]
> **Uggla is in beta.** The first public beta, [v0.1.0-beta.1](https://github.com/chirag2793/uggla/releases/tag/v0.1.0-beta.1), is for Linux. **Windows and macOS apps will come in a future release.** Interfaces and behaviour will change, there has been no independent security review, and it is not ready for production use.

## Get the beta

| System | Download | Status |
| --- | --- | --- |
| Debian 13+, Ubuntu 24.04+ (x86-64) | `.deb`, with an entry in the applications menu | Available now |
| Other Linux that new (x86-64) | `.tar.gz` | Available now |
| Windows | App and installer | Future release |
| macOS | App and installer | Future release |
| iOS, Android | Mobile apps | Future release |

Download from [GitHub Releases](https://github.com/chirag2793/uggla/releases), then follow the [beta guide](docs/beta.md) to install it, add your model provider's API key and give bots their own computers (needs Docker or Podman). The guide also lists what does not work yet and how to report a problem.

The rest of this page is the design and plan for the full v0.1.0. Much of it is not in the beta.

A Rust design for AI coworkers with their own sandboxed computers, shipped as a hosted multi-tenant service and as self-hosted native installers. Chirag decided that v0.1.0 is the full public release of every planned capability, with one confirmed exception: LLM provider subscription sign-in and partnerships stay after v0.1.0. iOS and Android apps are in v0.1.0 as well. Revised 4 Dec 2026 (Stockholm time).

## See Uggla in Action

A bot runs shell commands and browses the web on its own computer while you watch its terminal and screen.

<p align="center">
  <a href="docs/media/liveview-fix/liveview-fix-demo.mp4">
    <img alt="A bot running commands and browsing while its terminal and screen are shown live" src="docs/media/liveview-fix/liveview-fix-demo.gif" width="880">
  </a>
</p>

<p align="center"><a href="docs/media/liveview-fix/liveview-fix-demo.mp4">Watch the full video (1 minute)</a></p>

**Architecture & v0.1.0 Build Plan**

## Table of contents

- [Get the beta](#get-the-beta)
- [See Uggla in Action](#see-uggla-in-action)
- [Product & v0.1.0 scope](#product--v010-scope)
- [Recommendations at a glance](#recommendations-at-a-glance)
- [Two editions, one codebase](#two-editions-one-codebase)
- [System architecture](#system-architecture)
- [Tech choices](#tech-choices)
- [Sandbox isolation](#sandbox-isolation)
  - [Hosted runtimes](#hosted-runtimes)
  - [Self-host drivers per OS](#self-host-drivers-per-os)
  - [Default per OS and the bundled guest image](#default-per-os-and-the-bundled-guest-image)
- [Packaging & distribution](#packaging--distribution)
- [Voice dictation](#voice-dictation)
- [Credential vault](#credential-vault)
- [Connector framework & catalog](#connector-framework--catalog)
- [LLM Wiki & self-improvement (opt-in)](#llm-wiki--self-improvement-opt-in)
- [Feature pick-list: OpenBot and linger](#feature-pick-list-openbot-and-linger)
- [LLM providers & usage limits](#llm-providers--usage-limits)
- [Differentiators](#differentiators)
- [Additional v0.1.0 capabilities](#additional-v010-capabilities)
- [Mobile apps (iOS & Android)](#mobile-apps-ios--android)
- [Security model](#security-model)
  - [Top risks](#top-risks)
- [Data model](#data-model)
- [Build stages to v0.1.0](#build-stages-to-v010)
  - [Internal checkpoints and launch gates](#internal-checkpoints-and-launch-gates)
- [If we need to cut](#if-we-need-to-cut)
- [Open questions](#open-questions)
- [Related repos checked](#related-repos-checked)

## Product & v0.1.0 scope

> **Confirmed exception**
>
> v0.1.0 includes every capability that was previously staged after the first cut, with one exception Chirag already decided: LLM providers connect by API key only. The usage UI shows only usage tracked through Uggla plus provider-reported API limits. Subscription sign-in and provider partnerships stay after v0.1.0, and only where a provider officially allows them. Anthropic does not allow Claude subscription sign-in in third-party apps, so that remains out.

Uggla is an AI-coworker platform: each bot owns a persistent sandboxed computer (desktop and browser), talks to its human in chat or by voice, runs routines on a schedule or on events, remembers facts, maintains an opt-in wiki, loads reusable skills, calls external systems through MCP connectors, uses saved logins without ever showing them to the model, and must ask a human before doing anything risky. The backend is Rust. It ships two ways from one codebase: a hosted public multi-tenant service, and self-hosted native installers (.exe, .dmg, .deb, .tar.gz), plus iOS and Android apps in v0.1.0. Everything here is an original design; public projects were used only as general inspiration.

Chirag decided that v0.1.0 is one public release of the full product, not a thin MVP. The stages below are internal build stages and dogfood or alpha checkpoints, not public version numbers.

| Capability | Build stage | First internal checkpoint |
| --- | --- | --- |
| Foundations, CI, guest-image spikes on Linux, macOS and Windows | S0 | Engineering only |
| Agent loop, Linux sandbox, chat, live view, take-control, accessibility snapshots, API-key providers, usage metering | S1 | Engineering only |
| Tools, policy, approvals, vault, connector framework, first 7 connectors, budgets, hash-chained audit, usage UI | S2 | Engineering only |
| Routines, memory, skills, signed receipts, forecast, Linux self-host tarball, remaining first-wave search providers | S3 | Internal dogfood (staff, Linux hosted + headless Linux self-host) |
| Tauri desktop shell, Windows/macOS/Linux installers, auto-update, voice (in-app and global hotkey), 1Password/Bitwarden import, hosted-brain redactor | S4 | Private alpha (invited users; trusted tenants only) |
| iOS and Android apps: chat, approvals with push, live view and take-control, routines, usage, vault handles, dictation, self-host relay and QR pairing | S8 (starts after S4) | TestFlight / internal testing in private alpha; store submission at release candidate |
| Firecracker or Kata microVMs, RLS, billing hooks, backup, Hyper-V/WHPX option, external security review | S5 | Required launch gate for any untrusted tenant |
| LLM Wiki and self-improvement, connector batch 2, public connector marketplace, skill store, visual workflow builder | S6 | Private alpha → release candidate |
| Rewind, dry-run, receipt anchoring, bot-to-bot hiring, teach-once, trust scores, GPU workloads, Windows/macOS guest desktops, local-PC mode, Chrome-extension driver | S7 | Release candidate; ships in v0.1.0 |
| LLM subscription sign-in and provider partnerships | After v0.1.0 | Out of this release (confirmed exception) |

## Recommendations at a glance

> **Sandbox choice**
>
> Keep `SandboxDriver` as the seam and bundle one minimal Linux guest image (sandboxd + desktop + Chromium) as the default stack on every OS. Hosted dogfood can run on gVisor; public v0.1.0 for untrusted tenants must run Firecracker or Kata (hard gate). Self-host defaults: Linux rootless Podman/Docker, macOS a bundled Virtualization.framework VM, Windows a dedicated hardened WSL2 distro, with Hyper-V or QEMU/WHPX as a stronger option, and Docker Desktop, OrbStack and Colima as detected drivers, never bundled. Windows and macOS guest desktops are opt-in alternative images, not the default.

- Database: SQLite + `sqlite-vec` for self-host, Postgres + pgvector for hosted, behind repository traits and one shared contract test suite. No bundled Postgres.
- Desktop shell: Tauri wrapping the web UI, Rust server embedded in-process; headless server binary for Linux servers. Signed and notarized .exe, .dmg, .deb and .tar.gz with auto-update are a launch gate. Mobile: Tauri 2 iOS and Android, reusing the same web UI and a shared client crate, with a small Swift/Kotlin plugin layer for push, biometrics and the keystore.
- Voice: local-first `whisper-rs` behind an `SttEngine` trait, opt-in cloud fallback, push-to-talk landing in the chat box, not auto-sent, plus global hotkeys on all three OSes.
- Vault: XChaCha20-Poly1305 envelope encryption; KEK in KMS or the OS keychain. The model only ever sees secret handles. 1Password and Bitwarden import ship in v0.1.0 as external CLI processes, preferably in reference mode.
- LLM loop, policy and approvals stay in the control plane. Sandboxes get no LLM keys and no inbound ports.
- Break the prompt-injection trifecta: once a run has read untrusted content, any outward write or secret fill needs approval.
- Connectors: MCP first, full catalog in v0.1.0 (batch 1 and 2), plus a public marketplace of signed manifests. OAuth app verification for the hosted edition is a launch gate.
- LLM Wiki, skill store, visual workflow builder, multi-agent hiring, local-PC mode and the Chrome-extension driver all ship in v0.1.0. Wiki and self-improvement stay opt-in and approval-gated. Local-PC and the extension stay off by default and always ask.
- LLM providers in v0.1.0: API keys only, plus OpenAI-compatible and local endpoints. Usage UI shows Uggla-tracked usage and provider-reported API limits. Subscription sign-in stays after v0.1.0.
- Differentiators all ship: rewind and replay, dry-run, signed receipts, hiring contracts, teach-once, hosted-brain redactor, budget guardrails, trust-score suggestions that never auto-apply.
- Staffing: five engineers was estimated at 46–54 weeks before adding enterprise security and EU GDPR compliance; absorbing mTLS, SLSA L3/SBOMs, EU regional cells, GDPR crypto-shredding/ZDR, DR automation, and external audits/legal gates extends the full-scope 5-engineer calendar to **~75–90 weeks**.
- Encryption & compliance baseline: TLS 1.3 minimum (`rustls`) in transit, AES-256 at rest (RDS Postgres, S3/backups, and `bundled-sqlcipher` with Argon2id for self-host SQLite), mTLS at service network boundaries (intra-process calls remain direct Rust traits), `eu-central-1` GDPR regional isolation, fail-closed ZDR LLM routing (`PlatformManagedZdr` vs. `ByoKeyUnverified` waivers), and zero-PII HMAC-SHA256 hash-chained audit logs with per-org/per-subject KMS DEK crypto-shredding + out-of-band S3 Object Lock tombstones.

## Two editions, one codebase

Same domain crates, different wiring. Differences sit behind traits chosen in the binary's `main`, never as `#[cfg]` inside domain logic. Cargo features (`edition-hosted`, `edition-local`) only decide which dependencies get compiled in.

| Seam (trait) | Hosted edition | Self-host edition |
| --- | --- | --- |
| Store | Postgres + pgvector, row-level security | SQLite (WAL) + `sqlite-vec`, single org constant |
| Job queue | Postgres `SKIP LOCKED` claims, many workers | Same table in SQLite, one process claims in a transaction |
| Identity / AuthN | OIDC, orgs, roles, sessions | Local owner account; per-install token on loopback or named pipe |
| SecretsBackend | KMS-wrapped KEK per org | OS keychain KEK, Argon2id passphrase fallback |
| SandboxDriver | gVisor for dogfood; Firecracker or Kata required for untrusted tenants at v0.1.0 | Podman/Docker, Virtualization.framework, WSL2, KVM/Hyper-V; optional Windows or macOS guest images |
| Egress / network policy | Per-tenant proxy on sandbox hosts | Local proxy in the host agent, same policy engine |
| Quotas & billing | Per-org quotas, metering, billing hooks | No-op (user's own machine); budget caps still apply to LLM spend |
| Updates | Our deploys | Signed update manifest via Tauri updater; apt repo for .deb |
| Network boundary transport | TLS 1.3 (`rustls`) + mTLS between Edge/WAF, `server-hosted`/`worker`, `Stream gateway`, Postgres, and SIEM | TLS 1.3 / E2E relay (`eu-central-1`); OS-permissioned UDS / named pipes for local desktop IPC |
| EnterprisePolicyLock | Org-level enforcement across managed clients | Server-pushed lock can disable Local-PC, Chrome extension, unverified marketplace, and cloud STT |
| Telemetry | PII-scrubbed OTel + encrypted local buffer to `eu-central-1` S3 Object Lock WORM SIEM | Off by default, opt-in crash reports |

CI builds and tests both feature sets on every PR. A contract test suite runs the same repository tests against Postgres and SQLite so the two stores cannot drift.

## System architecture

[Open the standalone interactive Uggla Linux beta architecture](.archify/architecture-uggla-20261211-102743/uggla-architecture.html).
If GitHub shows its source, download the file and open it locally. This is a Linux-beta view
of the running local edition, not a promise that the hosted, desktop, or mobile surfaces are
all shipped.

| Component | Responsibility | Talks to | State |
| --- | --- | --- | --- |
| Control plane API | Auth, CRUD for bots/sessions/routines, WebSocket event fan-out | Client, store, agent runtime | Store |
| Agent runtime | Builds context (memory, skills, wiki, history), runs the LLM loop, checkpoints each step, hires other bots under contracts | LLM providers, tool layer, mailbox | Store (runs, messages, contracts) |
| Tool layer | Uniform `Tool` trait over built-ins and MCP; schema validation; policy check; output size limits, tagging and secret redaction | Sandbox manager, MCP, vault, approvals | None |
| MCP client + marketplace | Remote, builtin and sandboxed stdio servers; catalog and signed third-party manifests | MCP servers, vault | Connector and listing rows |
| Credential vault | Stores logins and tokens, enforces per-bot grants and origin binding, decrypts only for a single fill | Tool layer, sandboxd, approvals, KMS or keychain | Encrypted rows + audit |
| Sandbox manager | Lifecycle, quotas, health, network policy, snapshots, GPU assignment, guest OS image selection | Drivers, guest channel | Store + per-bot volume |
| Host agent (self-host) | Manages the guest VM or container, downloads and verifies images, owns the local proxy, optional local-PC and Chrome-extension drivers | Sandbox manager, OS | Local app data dir |
| sandboxd (in guest) | Static binary: exec, files, screenshot, input, CDP, fill-secret, GPU device checks | Sandbox manager over vsock / unix socket | Guest disk |
| Stream gateway | Authenticated proxy to the VNC/WebRTC endpoint; view-only vs control mode | Client, sandbox | None |
| Scheduler + workflows | Cron, webhooks, and compiled workflow graphs; retries and concurrency | Agent runtime | Job and workflow tables |
| Memory, skills, wiki, skill store | Facts, versioned skills, wiki revisions, published skill listings | Agent runtime | Store + object store or local files |
| Voice (STT) | Audio capture, VAD, local transcription, optional cloud fallback | Client, `SttEngine` backends | Model files on disk |
| Approvals service | Policy evaluation, pending queue, decisions, expiry, notifications | Tool layer, client, Slack/email | Store |

### Approval flow for a sensitive action

1. The agent asks the tool layer to perform the action, for example `browser.fill_secret`.
2. The tool layer checks the tool, secret grant, origin, taint, and policy; risky work is
   checkpointed and suspended without holding a worker.
3. Approvals asks the person to allow it once, allow it for this run, or deny it.
4. The tool receives a signed decision. Only then can the vault release the value to
   `sandboxd` for that fill.
5. The agent gets the result (`filled`, `denied`, and so on), never the secret value.

Sandboxes never accept connections from the network. Hosted: the guest agent dials out to sandboxd. Self-host: the host agent reaches the guest over vsock or a local unix socket and nothing is exposed on a LAN interface.

## Tech choices

| Area | Choice | Why |
| --- | --- | --- |
| HTTP / async | `axum`, `tokio`, `tower-http` | Standard, well supported; WebSocket and SSE built in |
| Database | `sqlx` with Postgres (hosted) and SQLite (self-host) behind repository traits; `pgvector` / `sqlite-vec` | One domain layer, two stores |
| Job queue | Table-based; `SKIP LOCKED` on Postgres, transactional claim on SQLite; `croner` for cron | No extra infra in either edition |
| LLM clients | `LlmProvider` trait over `reqwest` + SSE; versioned price table | Providers differ in auth, limits and reporting |
| MCP | Official `rmcp` SDK behind our own `Connector` trait (confirm its licence file before depending on it) | Saves protocol work; trait shields us from API churn |
| OAuth | `oauth2` crate for PKCE; RFC 9728 discovery and Client ID Metadata Documents in `uggla-mcp` | Matches the current MCP authorization spec; tokens go to the vault |
| Web search | `SearchProvider` trait; DuckDuckGo default plus Tavily, Brave, Exa and others | Swappable providers; results always labelled untrusted |
| Wiki / workflows | `pulldown-cmark`, `similar`, FTS5 / `tsvector`; workflows as a typed graph compiled to runs | Small, no extra services |
| Policy | Own structured rules first (deny-first, fail-closed, dry-run); evaluate the `cedar-policy` crate later | Ships in S2; keeps a path to a standard policy language |
| Snapshots | In-guest overlayfs layers on the data volume; driver-level memory snapshots where supported | Portable base; memory is an optional extra |
| Receipts | `sha2` hash chain, `ed25519-dalek`, keys in KMS or the OS keychain; optional cosign-compatible bundle | Small primitives; Sigstore-style export is optional |
| Sandbox drivers | `bollard`, `objc2-virtualization` or a Swift helper, WSL2 via `wsl.exe`, Firecracker REST, Hyper-V/WHPX, optional Windows/macOS guest agents | One trait, per-platform implementations |
| GPU | Host-side devices for STT and local models; guest GPU via NVIDIA Container Toolkit or Kata/QEMU VFIO on a dedicated pool, never on Firecracker tenants | Firecracker has no GPU path; keep untrusted compute on microVMs without devices |
| Desktop app shell | Tauri 2 around the same React UI; server embedded as a library | Small installers, native webview |
| Speech-to-text | `whisper-rs` (whisper.cpp), `cpal`, `rubato`, Silero VAD via `ort` | Local-first, permissive licenses, GPU backends on all OSes |
| Secrets | `chacha20poly1305`, `argon2`, `keyring`, `zeroize`, `secrecy`; `age` for exports; cloud KMS in hosted | Audited primitives; secrets zeroed in memory |
| AuthN | `openidconnect` (hosted); local token + Origin checks (self-host) | Right tool per edition |
| Observability | `tracing` + OpenTelemetry; zero-PII HMAC-SHA256 audit table + `eu-central-1` S3 Object Lock WORM SIEM | One trace id from message to tool call to sandbox action; `sandboxd` telemetry scrubbed/rate-limited at host `sbm` |
| Privacy & PII Tokenization | `uggla-vault` (per-org/per-subject KMS DEKs, O(1) crypto-shredding, out-of-band S3 tombstones); `uggla-llm`/`uggla-tools` (reversible PII tokenization); `uggla-scheduler` (async compaction & TTL reaper) | Enforces EU GDPR Art. 17 erasure, `eu-central-1` residency, and fail-closed ZDR routing |
| Desktop and mobile clients | TypeScript/React UI in Tauri 2 on desktop, iOS and Android; Swift/Kotlin plugins for push, biometrics and keystore | One UI and one Rust client crate; native only where the webview cannot do the job |

```text
uggla/
  crates/
    uggla-core         # ids, errors, config, domain types, Edition
    uggla-store        # repository traits + contract tests
    uggla-store-pg     # sqlx Postgres + pgvector (hosted)
    uggla-store-sqlite # sqlx SQLite + sqlite-vec (self-host)
    uggla-agent        # LLM loop, checkpointing, hiring
    uggla-llm          # provider trait + implementations
    uggla-tools        # Tool trait, built-ins, policy hook, redaction
    uggla-mcp          # Connector trait, rmcp adapter, marketplace
    uggla-sandbox      # SandboxDriver + drivers (container, vz, wsl2, firecracker, hyperv, gpu)
    uggla-guest        # sandboxd (Linux); sibling agents for Windows/macOS guests
    uggla-vault        # envelope encryption, grants, fill protocol
    uggla-approvals    # policy engine, approval queue
    uggla-scheduler    # routines, triggers, workflow compiler
    uggla-memory       # facts, embeddings, search
    uggla-skills       # skill bundles, store, loader
    uggla-wiki         # pages, revisions, ingest/lint/retro
    uggla-stt          # SttEngine trait, whisper-rs, VAD, model manager
  bins/
    server-hosted/  server-local/  worker/  sandboxd-host/
  apps/
    desktop/             # Tauri shell
    web/                 # React UI
    chrome-extension/    # optional driver, our own design
    mobile/              # Tauri 2 iOS + Android, same UI
```

## Sandbox isolation

### Hosted runtimes

| Option | Isolation strength | Startup | Ops complexity | Desktop / GPU | Verdict |
| --- | --- | --- | --- | --- | --- |
| Docker (runc) | Weak: shared host kernel | ~1 s | Low | Desktop easy; GPU via NVIDIA toolkit | Dev and dedicated GPU pool only |
| gVisor (runsc) | Medium: user-space kernel, not a hypervisor boundary | ~1–2 s | Low–medium: some syscall gaps, I/O overhead | Desktop and Chromium work (test early); limited GPU | Internal dogfood only |
| Kata Containers | Strong: each pod in a lightweight VM | ~1–3 s | Medium–high: KVM, k8s or containerd integration | Desktop fine; GPU passthrough possible but fiddly | Option for GPU tenants and k8s |
| Firecracker microVM | Strong: KVM boundary, minimal device model | ~150–500 ms; faster from snapshot | High: images, networking, storage, snapshots are ours | Software-rendered desktop fine; no GPU | v0.1.0 default for untrusted tenants (hard gate) |

Whatever the runtime: non-root inside, dropped capabilities, read-only base image with a writable per-bot volume, CPU/memory/pid/disk quotas, no host mounts, no Docker socket, and sandbox hosts that hold no other workloads or credentials. Untrusted public tenants do not land on gVisor.

### Self-host drivers per OS

| Driver | Isolation | Install friction | Licensing | Desktop / browser | Role |
| --- | --- | --- | --- | --- | --- |
| Linux: rootless Podman | Medium: user namespaces, no root daemon | Low: package manager | Apache-2.0; free | Works; same OCI image as hosted | Linux default |
| Linux: Docker Engine | Weak–medium: `docker` group is root-equivalent | Low | Apache-2.0 engine; free | Works | Linux alternative |
| Linux: + gVisor `runsc` | Medium+: adds user-space kernel | Medium: install and register runtime | Apache-2.0 | Works; test Chromium | Optional hardening |
| Linux: KVM microVM (QEMU or Cloud Hypervisor) | Strong | Medium: needs `/dev/kvm` access | GPL-2.0 (QEMU, ship as separate process) / Apache-2.0 | Works with software rendering; VFIO GPU optional | Advanced / GPU |
| macOS: Virtualization.framework VM (bundled) | Strong: hypervisor boundary, our own kernel | Low: no extra install; image download on first run | Apple API, free; needs the virtualization entitlement and signing | Linux guest default; optional macOS guest on Apple Silicon only | macOS default |
| macOS: Colima / Lima, Docker Desktop, OrbStack | Strong (VM) | Low if present | MIT / Apache-2.0, or commercial / proprietary — never bundled | Works | Detected alternatives |
| Windows: dedicated WSL2 distro (our rootfs) | Medium: shares Microsoft's WSL2 utility VM and kernel | Medium: enable WSL2, maybe a reboot | WSL2 free; our rootfs is ours | Linux guest with our own Xvfb + VNC | Windows default, especially Home |
| Windows: Hyper-V VM | Strong: own VM and kernel | High: Pro/Enterprise only, admin to enable | Included in those editions | Linux or Windows guest | Stronger option on Pro |
| Windows: QEMU on WHPX | Strong | Medium: works on Home; bundle ~100 MB+ | GPL-2.0, separate process with source offer | Works, slower | Home users who want a VM boundary |

### Default per OS and the bundled guest image

| Platform | v0.1.0 default | Also in v0.1.0 | Why |
| --- | --- | --- | --- |
| Hosted (Linux) | Firecracker or Kata for untrusted tenants | gVisor only for staff dogfood and trusted internal tenants | Hardware isolation is a launch gate |
| Self-host Linux | Rootless Podman, else Docker; gVisor optional | KVM microVM when `/dev/kvm` is usable, including GPU VFIO | Same OCI image as hosted |
| macOS | Bundled Linux VM on Virtualization.framework | Optional macOS guest image; detect Colima/OrbStack/Docker Desktop | Hypervisor boundary with no third-party licence |
| Windows | Dedicated, hardened WSL2 distro (Linux guest) | Hyper-V or WHPX VM; optional Windows guest | Lowest friction default; honest weaker isolation on WSL2 |

> **Recommendation: one bundled Linux guest image as the default**
>
> Build one minimal Linux image in CI containing sandboxd, Xvfb, a light window manager, VNC, and Chromium. Publish it as an OCI image, a WSL2 rootfs, and a kernel plus disk image. It downloads on first run (roughly 0.8–1.5 GB), is signed, and is verified by hash and signature. Windows and macOS guest images are additional, opt-in artefacts with their own agents.

**Why bundle a Linux guest**

- Identical behaviour and tests on every OS and in hosted.
- No dependence on a user's Docker licence, version, or configuration.
- VM boundary on macOS, and on Windows when Hyper-V or WHPX is used, protects the user's machine.

**Cost**

- We own VM lifecycle, image builds, disk growth, and kernel updates.
- First-run download is large; offline installs need a side-loaded image.
- Windows WSL2, macOS entitlements, and optional native guests add support surface.

## Packaging & distribution

> **Linux beta (`0.1.0-beta.1`)**: install the signed `uggla` `.deb` or tarball from GitHub
> Releases and follow the [beta guide](docs/beta.md). Changes are in [CHANGELOG.md](CHANGELOG.md).
> The desktop shell, Windows/macOS installers and auto-update below are not built yet.

SQLite + `sqlite-vec` for self-host and Postgres + pgvector for hosted remain the recommendation (see earlier rationale). Dual-backend contract tests stay in S1. The desktop shell, installer toolchains, signing, notarization, auto-update and CI matrix are unchanged in design, and signed notarized installers are now a hard launch gate for v0.1.0.

| Piece | Choice | Notes |
| --- | --- | --- |
| Desktop app | Tauri 2 shell around the web UI; Rust server embedded in-process | Unix socket or named pipe where possible, else loopback with a per-launch token |
| Headless server | `uggla-server` binary + systemd unit | Linux servers and the .tar.gz |
| Windows .exe / macOS .dmg / Linux .deb and .tar.gz | Tauri bundler (NSIS or WiX, create-dmg) plus `cargo-dist` for tarballs | Code signing and notarization required at launch |
| Auto-update | Tauri updater, signed manifest, stable and beta channels, signed guest images | Downgrade and replay protection; guest image versioned independently |

## Voice dictation

Local-first speech-to-text behind an `SttEngine` trait, with an opt-in cloud fallback. Licenses were checked on GitHub on 4 Dec 2026. Use these as dependencies or for ideas only; no code or UI is copied. v0.1.0 includes in-app push-to-talk and global hotkeys on Windows, macOS and Linux (with a Wayland compositor-shortcut fallback).

| Option | License | Embeddable in Rust / Tauri? | Models and size (approx.) | Verdict |
| --- | --- | --- | --- | --- |
| OpenWhispr | MIT | No: an Electron/Node app, not a library | Whisper and Parakeet locally, cloud with your own keys | Idea reference only |
| whisper.cpp via `whisper-rs` | MIT (whisper.cpp), Unlicense (binding); Whisper models MIT | Yes; Metal, CUDA, Vulkan options | tiny.en ~75 MB, base.en ~140 MB, small.en ~470 MB, large-v3-turbo ~1.5 GB | Default engine |
| faster-whisper | MIT | Not directly: Python sidecar | Same Whisper models, faster on GPU | Possible hosted option |
| Vosk | Apache-2.0 | Yes: C API and a Rust crate | Small models ~40–50 MB, true streaming | Optional lite tier |
| Moonshine | MIT, except some legacy non-English models under a non-commercial licence | Via ONNX Runtime (`ort`) or sherpa-onnx | Tens of MB to low hundreds | Benchmark in S0; check per-language licence |
| sherpa-onnx | Apache-2.0 | Yes: C API; community Rust bindings | Parakeet-class models ~0.6 GB (CC-BY-4.0) | Alternative multi-model runtime |

- UX: hold to talk, tap to toggle, a level-meter overlay, VAD to trim silence. The transcript lands in the chat box and is never auto-sent.
- Models: downloaded on demand from a pinned URL, SHA-256 verified. Suggest base.en by default, with size warnings.
- Privacy: audio stays in memory by default. Cloud fallback is off by default and shows a visible indicator. Hosted web client uses `getUserMedia` and a configured provider; audio is not retained.

## Credential vault

The model sees names and handles like `secret://github/login`, never values. Values are released to sandboxd for one fill, after an origin check and, by default, a human approval. Encryption, KEK handling, grants, redaction and audit are unchanged. v0.1.0 includes 1Password import through the `op` CLI or a service account, and Bitwarden through the `bw` CLI (GPL-3.0, so call it as an external process, never link it). Prefer reference mode (fetch at use time, user unlocks) over copying everything into our vault.

Residual risk to accept and state: a fill puts the real password into a page inside the sandbox. A malicious page, or a compromised sandbox during that moment, can read it. Origin binding, approvals, short lifetime and per-bot grants limit this, but do not remove it.

## Connector framework & catalog

Everything is an MCP server: vendor-hosted remote servers where they exist, our own first-party servers for the gaps (in the control plane), and third-party stdio servers only inside a sandbox. One framework handles auth, grants, policy, rate limits and audit. The catalog UI is our own design. All listed services ship in v0.1.0, plus a public marketplace of signed manifests.

| Category | Service | Official MCP server (checked 4 Dec 2026) | Auth | v0.1.0 plan |
| --- | --- | --- | --- | --- |
| Mail & Calendar | Gmail | Yes: `https://gmailmcp.googleapis.com/mcp/v1` | OAuth 2.0 | S2; hosted launch gated on Google verification |
| Mail & Calendar | Google Calendar | Yes: `https://calendarmcp.googleapis.com/mcp/v1` | OAuth 2.0 | S2; same gate |
| Mail & Calendar | Outlook Mail and Calendar | Partly: Agent 365 servers are preview/legacy; Microsoft points new projects to Work IQ MCP | Entra ID OAuth | S6: first-party Graph connector or Work IQ |
| Mail & Calendar | Calendly | Yes: `https://mcp.calendly.com` | OAuth | S6 |
| Meetings | Granola | Yes: `https://mcp.granola.ai/mcp` | OAuth | S6 |
| Meetings | Google Meet | No official MCP server found | Google OAuth (Meet REST API) | S6: thin first-party connector, or Calendar |
| Productivity | GitHub | Yes: remote at `https://api.githubcopilot.com/mcp/` (MIT server) | OAuth or token | S2 |
| Productivity | Notion | Yes: `https://mcp.notion.com/mcp` | OAuth | S2 |
| Productivity | Linear | Yes: `https://mcp.linear.app/mcp` plus read-only | OAuth or API key | S2 |
| Messaging | Slack | Yes: `https://mcp.slack.com/mcp` | OAuth with our app's client ID | S2 |
| Messaging | Discord | No official MCP server found | Bot token | S6: first-party REST connector |
| Design | Figma | Yes: `https://mcp.figma.com/mcp` | OAuth | S6 |
| Design | Canva | Yes: `https://api.canva.com/connect/v1/mcp` | OAuth | S6 |
| Multimodal | Image and video generation APIs | No common server; first-party `MediaGen` adapters | API keys in vault | S6; spend risk class |
| Web search | DuckDuckGo (free default), Tavily, Brave, Exa, Firecrawl, You.com | Official MCP for Tavily, Exa, Firecrawl, You.com; Brave is a local server; DuckDuckGo has no official API | None or API key | S2–S3; swappable `SearchProvider` |

Framework design is unchanged: OAuth 2.1 with PKCE, tokens in the vault, per-bot grants, per-tool risk classes (reads allow, writes and sends ask), rate limits, and the original `connector.toml` manifest. Unsigned manifests install as unverified and read-only. Hosted OAuth verification is a hard launch gate; until it clears, self-host users can bring their own OAuth app, but the public hosted edition does not launch without it.

References:

- [Gmail MCP server](https://developers.google.com/workspace/gmail/api/guides/configure-mcp-server) — developers.google.com
- [Slack MCP server](https://docs.slack.dev/ai/slack-mcp-server/) — docs.slack.dev
- [GitHub MCP server](https://github.com/github/github-mcp-server) — github.com
- [MCP authorization specification](https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization) — modelcontextprotocol.io
- [Linear MCP server](https://linear.app/docs/mcp) — linear.app

## LLM Wiki & self-improvement (opt-in)

This is our original take on Karpathy's LLM wiki pattern (idea file: https://gist.github.com/karpathy/442a6bf555914893e9891c11519de94f), with ingest, query, lint and an approval-gated self-improvement loop. It is opt-in, off by default, per bot, and ships in v0.1.0 at stage S6. Design, poisoning mitigations and sources are unchanged: pages are never instructions, every edit is a versioned diff you approve, and untrusted sources stay quarantined.

## Feature pick-list: OpenBot and linger

Licenses, checked in the local clones: OpenBot is MIT. Linger is a modified Apache 2.0 that forbids offering it as a hosted service, so none of its code could go into our hosted edition. We copy no code, names, UI or assets. Priorities below now target v0.1.0 build stages. Agent-framework adapters, Kubernetes-first deployment and a built-in local inference engine remain skipped.

| Feature | Source | Our original take | v0.1.0 stage |
| --- | --- | --- | --- |
| Take-control handoff | OpenBot | `ControlLease` on the input channel; durable `request_help`; human hands back | S1–S2 |
| Accessibility snapshots with element refs | OpenBot, linger | CDP accessibility tree with re-validated refs; desktop-app trees in native guests | S1; S7 for native guests |
| Policy rules plus audit log | OpenBot | Own deny-first, fail-closed rules; initiator kind on every row | S2 |
| Action-kind approvals | OpenBot | Risk classes with once / this run / always; credential changes handed to the human | S2 |
| Idle suspend and browser caps | OpenBot | Layered idle timers and host admission control | S1–S2 |
| Terminal over WebSocket | OpenBot | PTY in sandboxd; typing needs the control lease | S1–S2 |
| Rule checks, then LLM review | linger, OpenBot | Optional reviewer that can only escalate, never relax a rule | S6 |
| Chrome-extension driver | linger, OpenBot | Optional 'use my Chrome' driver, off by default, always asks, instant revoke | S7 |
| Local-PC mode | linger, OpenBot desktop | Opt-in, off by default, chosen folders only, every action asks | S7 |
| Teach by recording / skill proposals | OpenBot | Record in live view; proposal inbox with evidence | S6–S7 |
| Memory pipeline and app-written change log | linger | Extract, consolidate, recall as a hidden note; app writes the wiki log | S3, S6 |

## LLM providers & usage limits

> **Confirmed: API keys only in v0.1.0**
>
> v0.1.0 connects Anthropic Claude, OpenAI, Google Gemini, DeepSeek, and any OpenAI-compatible or local endpoint by API key only. The usage UI shows only usage tracked through Uggla and provider-reported API limits (rate-limit headers, balance, admin usage APIs). Every number is labelled provider-reported, computed or estimated. Subscription sign-in and partnerships stay after v0.1.0. We never scrape consumer web sessions or use unofficial endpoints.

| Provider | v0.1.0 connection | Usage and limits shown | After v0.1.0 |
| --- | --- | --- | --- |
| Anthropic Claude | API key in the vault | `anthropic-ratelimit-*` headers; Admin API usage and cost if an Admin key is provided | No Claude subscription sign-in (Anthropic forbids it in third-party apps) |
| OpenAI / ChatGPT | API key in the vault | `x-ratelimit-*` headers; Admin API usage and costs if an admin key is provided | Sign in with ChatGPT only if OpenAI approves a partnership |
| Google Gemini | Gemini API key | AI Studio dashboard is not in-product; we show our metering. No remaining-quota headers found | Vertex via Google Cloud identity; Antigravity subscription quota is not an official third-party API |
| DeepSeek | API key | `GET /user/balance`; concurrency 429s; cost estimated with peak/off-peak prices | Unchanged unless they add a usage API |
| OpenAI-compatible and local | Base URL plus optional key | Tokens from each response's `usage` field | Unchanged |

Limit-reached behaviour is unchanged: a clear state and cause, fallback routing along a user-approved chain, no mid-call switches, and stop / ask / degrade on our own budgets. Plan quotas for ChatGPT, Claude and Antigravity subscriptions are not shown in v0.1.0.

References:

- [Anthropic: legal and compliance](https://code.claude.com/docs/en/legal-and-compliance) — code.claude.com
- [OpenAI: Sign in with ChatGPT](https://developers.openai.com/siwc/quickstart) — developers.openai.com
- [Google Antigravity: plans](https://antigravity.google/docs/plans/) — antigravity.google
- [DeepSeek: get user balance](https://api-docs.deepseek.com/api/get-user-balance.md) — api-docs.deepseek.com

## Differentiators

All eight ship in v0.1.0. The first three remain the implementation priority inside stage S7, because later items depend on snapshots, receipts and budgets.

| # | Feature | Priority | Build stage | Leans on |
| --- | --- | --- | --- | --- |
| 1 | Rewind and replay | Priority pick | S7 (files on all drivers); memory snapshots with Firecracker in S5 and on macOS 14+ | Sandbox snapshots, run steps, receipts |
| 2 | Dry-run mode | Priority pick | S7 | Snapshots, tool layer, egress proxy, approvals |
| 3 | Signed receipts | Priority pick | Hash chain S2, signed export S3, anchoring S7 | Audit log, vault keys |
| 4 | Bot-to-bot hiring | In v0.1.0 | S7 | Async mailbox, policy, vault, budgets |
| 5 | Teach once, run anywhere | In v0.1.0 | S7 | Accessibility refs (S1), proposal flow (S6), vault |
| 6 | Self-host with a hosted brain | In v0.1.0 | S4 | Provider trait, vault, desktop edition |
| 7 | Budget guardrails | In v0.1.0 | Caps S2, forecast S3 | Provider trait, tool layer, routines |
| 8 | Trust scores per action | In v0.1.0 | S7 | Approvals history, policy engine |

Design, risks and per-driver snapshot feasibility are unchanged from the previous revision: portable overlayfs file-and-profile checkpoints first; memory restore is optional and fragile; dry-run captures writes as intents; receipts are hash-chained and ed25519-signed; hiring contracts inherit the caller's policy as an upper bound; teach-once binds to accessibility refs; the hosted-brain redactor keeps data local; budgets reserve-then-settle; trust-score suggestions never auto-apply and have a hard ceiling for destructive and send actions.

## Additional v0.1.0 capabilities

These were previously out of scope and now ship in v0.1.0. Designs are original.

| Capability | Design note | Key risks | Effort | Stage |
| --- | --- | --- | --- | --- |
| GPU workloads | A `GpuDevice` capability on the sandbox driver. Host-side GPU is used for STT and local models (CUDA, Metal, Vulkan) without entering the guest. Guest GPU is an opt-in pool: NVIDIA Container Toolkit on a dedicated, non-multi-tenant host, or Kata/QEMU VFIO. Firecracker tenants never get a GPU. Jobs declare a GPU class; the scheduler places them only on eligible hosts. | Device escapes and side channels; driver and license matrix; Firecracker cannot cover this path, so GPU tenants need a different isolation story | 6–8 engineer-weeks | S7 |
| Windows and macOS guest desktops | Linux guests stay the default on every host OS. Opt-in images: a Windows guest under Hyper-V or QEMU (sandboxd-windows using UI Automation and Win32), and a macOS guest only on Apple Silicon via Virtualization.framework (sandboxd-macos using the Accessibility APIs). Same `SandboxDriver` and control-plane protocol; different guest agent. No macOS guests on non-Apple hardware. | Two extra desktop stacks, licensing (Windows images, Apple's virtualization terms), weaker test coverage, larger support burden | 8–12 engineer-weeks | S7 |
| Visual workflow builder | A typed graph (trigger, model step, tool step, approval gate, branch, hire-bot, wait). The editor is our own canvas in the web and Tauri apps. Saving validates the graph and compiles it to the existing routine and run model, so execution, policy, receipts and rewind do not fork. No hidden side effects: every node has a risk class. | Users invent unsafe graphs; versioning and migration; scope creep in the editor | 6–8 engineer-weeks | S6 |
| Skill store | Publish a versioned skill to a workspace or to a public listing. Listings are signed, reviewed, and pinned by digest. Install copies an immutable version into the bot; updates are proposals, not silent pulls. Public listings cannot grant tools or secrets; the installer shows requested permissions. Private workspace sharing can skip public review but still signs and pins. | Instruction poisoning through a popular skill; supply chain of updates | 4–6 engineer-weeks | S6 |
| Public connector marketplace | A catalog of first-party and third-party connectors using our `connector.toml` manifest. Verified publishers sign manifests; we countersign after review. Install is scoped to an org, then granted per bot. Unsigned or unverified listings are read-only or blocked in hosted. Hosted marketplace traffic still originates in the control plane, with declared egress domains enforced. | Malicious publishers, review load, legal exposure, OAuth app confusion for third-party servers | 5–7 engineer-weeks plus ongoing review ops | S6 |
| Multi-agent teams | A workspace roster plus hiring contracts on the async mailbox (scope, budget, deadline, secret grants, deliverable schema). The effective policy is the intersection of caller, callee and contract. Cross-tenant hiring is denied. | Confused deputy, injection in returned work, approval routing | Included in S7 hiring work, about 3–4 of those engineer-weeks | S7 |

## Mobile apps (iOS & Android)

Chirag added iOS and Android, and they are in v0.1.0 along with the rest of the full-scope release. The apps are companions: the bot's computer still runs on a hosted or self-hosted machine, and the phone is for chat, approvals, live view and take-control, not for running the sandbox.

| Stack | Reuse with web and desktop | Maturity | Live screen streaming | Push and background | Verdict |
| --- | --- | --- | --- | --- | --- |
| Tauri 2 mobile | Highest: the same React UI and a shared Rust client crate; Swift and Kotlin only in plugins | Officially in the Tauri 2.0 stable release (October 2024). Current docs (updated into late 2026) cover `tauri ios/android dev\|build\|run`, App Store and Play distribution, and mobile plugins. Tauri's own 2.0 notes still apply: mobile developer experience is behind desktop, not every official plugin supports mobile, and CI for mobile was incomplete at 2.0 | WebView (WKWebView / Android System WebView) can run our existing stream (noVNC or WebRTC). Fine for watch-and-tap; not as smooth as a native video view under lossy cellular, so we should prefer WebRTC on mobile and spike this early | Official notification plugin covers local notifications. Remote APNs/FCM and notification actions need a dedicated plugin (official or our own). Background work is limited on iOS and needs native code (notification service extension, background fetch) | Recommended for v0.1.0 |
| React Native / Expo | Partial: some React, but a second navigation and native-module stack beside Tauri desktop | Very mature; Expo Push and background stories are well trodden | Good: WebView or native WebRTC modules | Excellent: Expo Notifications, background tasks, biometric APIs | Fallback if the Tauri spike fails on push, streaming or store tooling |
| Flutter | Low: a second UI toolkit beside React | Mature, strong rendering performance | Strong custom rendering for a remote-desktop view | Solid plugins, still a separate ecosystem | Not worth a second UI in this release |
| Native Swift and Kotlin plus a shared Rust core (UniFFI) | Core logic only; two native UIs to design and keep in sync | Best platform fit, highest cost | Best: native video/input views, touch-to-mouse in platform code | Best: APNs, FCM, Notification Content extensions, Secure Enclave and Keystore first-class | Too slow for a packed v0.1.0; keep UniFFI in mind if we later extract a client crate for a native rewrite |

> **Recommendation: Tauri 2 mobile**
>
> It is the only stack that reuses the web and desktop UI and the Rust core we are already building, which is what makes mobile feasible inside this release. Treat official mobile support as production-capable but younger than desktop: spike push, biometric unlock, and live streaming on real devices in S4, and fall back to Expo if those cannot be made reliable. Do not embed the server on the phone.

| Area | v0.1.0 scope |
| --- | --- |
| Chat | Streaming replies and tool-call trace, same sessions as web and desktop, sized for a phone column. |
| Approvals inbox | Full inbox in the app. Actionable push (APNs and FCM): the notification shows the bot, a short action summary and no secrets. Approve or deny from the notification is allowed only after biometric or device-credential unlock, then a signed request from the device key. Destructive, spend and new-origin secret fills always open the app, never complete from the shade. |
| Live view and take-control | Watch the bot's screen; take the control lease with touch-to-mouse mapping (tap = click, pinch = scroll, two-finger = right-click, on-screen keyboard for keys). One finger moving the pointer should not fight the page scroll. Prefer WebRTC on mobile; fall back to the existing WebSocket stream. Taking control is an audited, explicit action and pauses the agent, as on desktop. |
| Routines and run history | List, enable or disable, and inspect runs. Creating a visual workflow stays on web and desktop; the phone can trigger or stop a routine. |
| Usage panel | Same Uggla-tracked usage and provider-reported API limits, labelled as on the web. |
| Vault | Browse secret handles and approve fills. Secret values are never shown in a list, notification or screenshot-prone view. Revealing a value, if we offer it at all, requires biometric re-auth and a short on-screen reveal that is blocked from screen capture where the OS allows. |
| Dictation | Default to the platform on-device recogniser (Apple Speech, Android SpeechRecognizer / on-device). whisper-rs is optional on high-memory devices: the binary and thermal cost is high, and App Store size matters. Transcripts land in the chat box and are never auto-sent. Cloud STT stays off by default. |
| Offline and poor network | Cached session list and recent messages, a send queue, and a banner when offline. Approvals and vault reveals need a network. Live view is unavailable or degrades to a last screenshot. Queued approval decisions sync when the device is back, and are rejected if the approval expired. |

| Connectivity | Design |
| --- | --- |
| Hosted edition | The app talks to our API and stream gateway over TLS, the same as the web client, with device-bound credentials after sign-in. |
| Self-host edition | The phone must not require a public inbound port on the user's network. Default: our relay, end-to-end encrypted (device key and host key; the relay sees opaque packets and routing metadata only). Alternative: the user points the app at an existing Tailscale or WireGuard overlay and we do not run a relay. Local LAN discovery is a bonus when the phone is at home. |
| Device pairing | From the desktop or web app, show a short-lived QR code (or a typed pairing phrase) that carries a host identifier, a one-time secret and relay or address hints. The phone generates a device key in the Secure Enclave or Android Keystore, registers the public key, and the host must confirm. Each device has a name, last-seen time and a revoke button. Revocation is immediate and is audited. |
| Per-device keys | Hardware-backed keys where available; a software key only if the hardware store is missing, and then flagged in the device list. Tokens are not copied between devices. |

| Security topic | Stance |
| --- | --- |
| Device binding | Every API and stream session is tied to a registered device key. A stolen session cookie is not enough. Lost-device revoke from the web or desktop app. |
| Certificate pinning | Pinning the API and relay helps against hostile networks, but it breaks enterprise TLS inspection and makes certificate rotation dangerous. If we pin, use a backup pin, a short-lived app-config override, and a plan for emergency unpin. Do not pin third-party endpoints (LLM or connector hosts). |
| Secure Enclave / Keystore | Device keys, session wrapping keys and any locally cached vault metadata live in the hardware-backed store. The app does not hold raw vault values at rest. |
| Jailbreak / root | Detect and warn. For vault reveal and notification-based approve, refuse on a compromised device. Do not pretend this is a complete defence; it is a speed bump. |
| Push payloads | No secret values, no message bodies, no email content, no URLs that grant access. The payload is a category, an approval or run id, and a short non-sensitive title. The app fetches the details after unlock. |

| Store rule (checked 4 Dec 2026) | What it means for us | Check further? |
| --- | --- | --- |
| Apple 4.2.7 Remote Desktop Clients (official guidelines, last updated 16 Oct 2026) | If Apple treats our live view as a remote-desktop client of a specific service, 4.2.7(a) requires a user-owned PC or console on a local or LAN network. That would block hosted-sandbox live view and self-host take-control over a relay. 4.2.7(d) says the client UI must not look like a store. Secondary sources also quote 4.2.7(e) as banning thin clients for cloud-based apps; re-read the full current clause. Our argument is that this is a coworker app (chat, approvals, routines) with an optional window into the bot, not a generic remote-desktop product, and we should not market it as one. | Yes — this is the top store risk. Seek a pre-review or legal read before we bet the mobile live-view design on it. Fallback: live view only on the LAN for self-host, or screenshots only on the hosted phone app, with full take-control on web and desktop. |
| Apple 4.2 Minimum Functionality | The app must be more than a wrapped website. Chat, push approvals, biometrics, pairing and touch-to-mouse help, but a thin WebView shell is a rejection risk if we do not use native capabilities. | Yes, at TestFlight time |
| Apple 3.1.1 and 3.1.3(b) Payments | Unlocking paid hosted features in the iOS app requires In-App Purchase. Multiplatform services may honour subscriptions bought on the web, but those items must also be offered as IAP in the app. Do not steer users to web checkout in the app, except where 3.1.1(a) allows it (notably the United States storefront, and entitlement regions). 3.1.1 lists QR codes as a forbidden unlock mechanism: our pairing QR must be device pairing only, never a licence or plan unlock. | Yes — confirm with counsel how usage-based API spend and team seats map to IAP, and implement StoreKit for any hosted plan sold or managed in the app. |
| Apple 2.5.2 self-contained bundles; 2.5.4 background | The app must not download code that changes its own features. Skills, connectors and wiki content must stay server-side data, not executable delivered into the app. Background modes only for their intended purpose (notifications, short task completion). | Yes, if we ever ship a plugin that runs code on the phone |
| Apple 4.7 and AI or chatbot features | Streaming or in-app software, including chatbots, must still follow the other guidelines. Be prepared to disclose AI-generated content and how the agent acts for the user. | Yes — wording changes; review the current 4.7 and safety sections at submission |
| Google Play Payments policy | Digital subscriptions and in-app features of a paid cloud service generally must use Google Play Billing, unless an exception applies. A consumption-only app can show content paid for elsewhere if users cannot buy in the app. You may not steer users to another payment method inside the app. A 29 Oct 2026 Play policy update adds guidance for digital purchases through AI or agentic experiences; that may affect a bot that buys digital goods on the user's behalf. | Yes — read the October 2026 payments guidance in full, and decide IAP/Play Billing vs a consumption-only mobile app. |

Effort is about 22–30 engineer-weeks, including a 4–6 week secure relay, push and biometric plugins, TestFlight and Play testing, and IAP work if we sell hosted plans in the app. Stage S8 starts once the S4 web and desktop UI exists, and runs in parallel with S5–S7. Private alpha uses TestFlight and internal Android builds against the hosted edition; self-host pairing follows. Store review is a gate for the mobile apps, not automatically a gate for hosted and desktop if we decide mobile should slip.

References:

- [Tauri 2.0 stable release (mobile support)](https://v2.tauri.app/blog/tauri-20/) — v2.tauri.app
- [Tauri: developing for mobile](https://v2.tauri.app/develop/) — v2.tauri.app
- [Tauri: distribute to App Store and Google Play](https://v2.tauri.app/distribute/) — v2.tauri.app
- [Tauri notification plugin](https://v2.tauri.app/plugin/notification/) — v2.tauri.app
- [App Store Review Guidelines](https://developer.apple.com/app-store/review/guidelines/) — developer.apple.com
- [Google Play Payments policy](https://support.google.com/googleplay/android-developer/answer/10281818) — support.google.com
- [Google Play policy announcement, 29 Oct 2026 (agentic purchases)](https://support.google.com/googleplay/android-developer/answer/18100766) — support.google.com

## Security model

| Area | Design | When |
| --- | --- | --- |
| Secrets | Vault as above. LLM keys and connector tokens never enter a sandbox; login credentials enter only at fill time. | S2; import in S4 |
| Egress control | All sandbox traffic through a proxy: deny private ranges and cloud metadata, per-bot allowlists, DNS logged, rate limits. | S2–S3 |
| Approval gating | Risk class × bot × taint → allow / ask / deny. External writes, spend, secret use and anything irreversible ask by default. | S2 |
| Prompt-injection containment | Tool output is untrusted data. Tainted runs need approval for external writes and secret fills. Wiki pages are never instructions. | S2; wiki in S6 |
| Multi-tenant boundaries | `org_id` plus Postgres RLS, per-tenant sandbox pools, no shared volumes. Public untrusted tenants require microVMs and an external review. | RLS in S2; microVMs and review in S5, launch gate |
| Local-PC and Chrome extension | Off by default, explicit opt-in, every action asks, instant revoke, no silent access to the user's signed-in profile or whole disk. | S7 |
| Mobile devices | Device-bound keys, QR pairing, instant revoke, push without sensitive payloads, biometric gate for notification actions and vault reveal, optional jailbreak or root warning. | S8 |
| Audit and receipts | Zero-PII append-only log (opaque UUIDs + keyed HMAC-SHA256 payload hashes), hash-chained per run, signed exportable receipts, buffered to `eu-central-1` S3 Object Lock WORM SIEM. | S2–S3; anchoring S7 |

### Enterprise Security & EU GDPR Architecture

To meet applicable controls in [enterprise_sw_ai_security.md](enterprise_sw_ai_security.md) and EU GDPR requirements:

1. **Zero-Trust Network & IAM Boundaries:**
   * **Network-Boundary TLS 1.3 / mTLS:** Intra-process calls (`API <-> agent <-> vault <-> sbm`) remain direct Rust trait/function calls. TLS 1.3 (`rustls`) and mTLS are enforced at real network boundaries (`Edge/WAF <-> server-hosted`, `server-hosted/worker <-> Postgres`, `Stream gateway`, and `audit shipper <-> S3 WORM SIEM`). `sandboxd` remains outbound-only over `vsock` / UDS.
   * **Environment & Network Isolation:** `dev`, `staging`, and `prod` run in separate AWS accounts, VPCs, and KMS key rings in `eu-central-1`. Production isolates public edge/stream gateways, `server-hosted`/`worker`, RDS/S3, and Firecracker/Kata pools into separate security groups.
   * **JIT Operator Access & Policy Locks:** Zero standing production credentials; elevated access uses AWS IAM Identity Center time-bound JIT grants logged to CloudTrail and WORM SIEM (not stored in the app DB). Managed orgs can enforce `EnterprisePolicyLock` to disable Local-PC mode, the Chrome-extension driver, and unverified marketplace listings.
2. **Software Supply Chain:**
   * **S0 CI Gates:** Ephemeral GitHub Actions runners with `actions/attest-build-provenance`, signed git commits, signed containers/guest images/Tauri installers, automated CycloneDX/SPDX SBOMs (`cargo-sbom`, `Syft`), and merge-blocking CVE gates (`cargo-audit`, `cargo-deny`, `Trivy`).
3. **Encryption & Hardware Security:**
   * **In Transit & At Rest:** TLS 1.3 minimum (`rustls`) everywhere (mobile includes backup SPKI SHA-256 pins + enterprise TLS-inspection override); AES-256 at rest for RDS Postgres, S3, and backups; `sqlx` + `bundled-sqlcipher` (AES-256) with Argon2id (`m=65536, t=3, p=4`, `cipher_page_size=4096`, `kdf_iter=256000`) for self-host SQLite.
   * **Confidential Computing (TEEs):** Nitro Enclaves / Nvidia Confidential Computing are deferred to v0.2 Enterprise Dedicated; v0.1.0 documents plaintext control-plane memory processing as a known residual risk.
4. **AI & Model-Specific Security:**
   * **Reversible PII Tokenization & Structural Taint:** `uggla-llm` / `uggla-tools` replace PII/secrets with session-scoped placeholder tokens (`[PERSON_1]`, `[EMAIL_1]`) before non-local LLM egress and re-hydrate them at policy-approved tool execution. Prompt injection is contained via structural taint tracking + fail-closed approval gates; Edge/WAF enforces rate limits alongside budget caps. Model training/weight IP controls are N/A for v0.1.0.
5. **EU GDPR by Design:**
   * **Single EU Cell (`eu-central-1`) & ZDR Routing:** Hosted v0.1.0 runs in AWS `eu-central-1` (Frankfurt). `ProviderZdrMetadata` distinguishes `PlatformManagedZdr` from `ByoKeyUnverified` (custom/BYO API keys); EU orgs are fail-closed blocked from `ByoKeyUnverified` or non-EU endpoints unless an admin signs a waiver in `provider_zdr_policies`. APNs/FCM push payloads are opaque wake-ups (zero PII, zero secret names/origins).
   * **Separated Org vs. Subject Crypto-Shredding & Async Compaction (Art. 17):** `uggla-vault` manages per-org DEKs for shared org data (wiki, shared bot volumes) and per-subject DEKs for user-owned PII (messages, personal `pgvector` memories). Synchronous erasure destroys the subject's KMS DEK and audit-salting key and writes `key_id` to an out-of-band S3 Object Lock `shredded_key_tombstones` bucket; an async `uggla-scheduler` reaper hard-deletes rows, purges/reindexes `pgvector` and FTS, and deletes S3 prefixes. DR PITR restores replay the S3 tombstones before opening traffic.
   * **Retention TTLs:** Automated reaper purges ephemeral screenshots, live-view frames, and voice buffers on configurable TTLs (default 7 days).
6. **Reliability, SIEM & Disaster Recovery:**
   * **Buffered Regional WORM SIEM & Continuous Testing:** PII-scrubbed OTel traces (with `sandboxd` telemetry scrubbed/rate-limited at `sbm`) and HMAC-SHA256 audit hashes flow through an AES-256-encrypted local write-ahead buffer to `eu-central-1` S3 Object Lock (failing closed on `vault` fills at 95% buffer). Continuous SAST (`clippy`, `semgrep`), API DAST, and adversarial prompt-injection/SSRF suites run on every PR, alongside the S5 external pentest.
   * **DR Targets:** Hosted `eu-central-1` targets **RTO <= 4 hours** and **RPO <= 15 minutes**, verified by automated staging PITR restore drills confirming all `shredded_key_tombstones` DEKs remain unrecoverable.

### Top risks

| Risk | Impact | Mitigation |
| --- | --- | --- |
| Opening untrusted tenants before microVM isolation and review are solid | Cross-tenant compromise | Hard launch gate: Firecracker or Kata plus an external security review; gVisor stays dogfood-only |
| Schedule and integration failure of a single full release | Slipped launch, half-finished surfaces, burned team | Internal dogfood and private alpha; parallel tracks; a written cut list if the gates slip (recommendation only) |
| Three-OS installers plus optional native guests and GPU passthrough | Support matrix explosion, missed launch gate on signing | Linux guest as the default; native guests and guest GPU opt-in; start signing and notarization in S0 |
| OAuth verification delay (Google especially) | Hosted mail and calendar missing, or launch blocked by the gate | Start registrations in S0; self-host BYO OAuth meanwhile |
| App Store 4.2.7 or Play review blocking hosted or relay live view | Mobile take-control delayed or limited; possible rejection | Do not market the app as remote desktop; spike a pre-review; have a LAN- or screenshot-only fallback; allow mobile to slip to v0.1.x rather than hold the whole release |
| IAP and Play Billing gaps for hosted plans | Store rejection or retroactive fee exposure | Offer equivalent IAP/Play products for any digital plan unlocked in the app; honour web purchases under Apple 3.1.3(b); no in-app steering to web checkout outside allowed storefronts |
| Local-PC mode or Chrome-extension driver acting as the user | Access to the user's real machine and signed-in browser | Off by default, always ask, pairing and instant revoke, no silent cookie access |
| Prompt injection, wiki or skill-store poisoning, marketplace connectors | Lasting behaviour change or exfiltration | Quarantine, approval, signed listings, unverified read-only, taint on all tool output |
| Sandbox escape, secret fill, SSRF, malicious updates, approval fatigue, delegation escalation | As in the previous revision | Same mitigations: microVMs, origin binding, egress proxy, signed updates, tight risk classes, contract policy bounds |

## Data model

The previous tables still apply (orgs, bots, sandboxes, sessions, messages, routines, runs, memory, skills, wiki, vault, connectors, approvals, usage, budgets, snapshots, intents, receipts, contracts, trust suggestions). Additions for the expanded v0.1.0 scope:

| Table | Key fields | Notes |
| --- | --- | --- |
| workflows, workflow_versions | id, org_id, graph (jsonb), compiled_routine_id, created_by | Editor saves a graph; runtime executes the compiled routine |
| skill_listings | id, publisher, skill_version_id, visibility (workspace, public), digest, signature, review_status, permissions_declared | Install pins a digest |
| connector_listings | id, manifest_digest, publisher, signature, countersignature, review_status, visibility | Marketplace catalog |
| gpu_pools, sandbox_devices | pool: host, class, isolation_kind; devices: sandbox_id, device_ref | GPU tenants stay off Firecracker hosts |
| guest_images | id, os (linux, windows, macos), version, digest, signature, capabilities | Linux is default; others opt-in |
| devices | id, owner, name, platform, public_key, last_seen, revoked_at | Paired phones; revocation is immediate |
| relay_sessions | id, device_id, host_id, created_at, expires_at | Routing metadata only; payload is end-to-end encrypted |
| subject_keys | subject_id, org_id, kms_key_ref, audit_salt_enc, rotated_at | Per-subject DEK & audit-salting key envelope for GDPR crypto-shredding (out-of-band tombstones live in S3 Object Lock) |
| provider_zdr_policies | org_id, provider_id, region, zdr_status, waiver_signed_by, waiver_signed_at | Enforces fail-closed `eu-central-1` residency and `PlatformManagedZdr` vs. `ByoKeyUnverified` waivers |
| retention_policies | org_id, resource_kind, ttl_days | Automated purge schedules for screenshots, audio, and logs |

## Build stages to v0.1.0

There is one public release: v0.1.0. S0–S7 are internal build stages. Internal dogfood and private alpha are checkpoints, not product versions. Calendar time is dominated by a serial core (S0–S3), then by the longest of several parallel tracks, then by launch gates that have external latency (security review, OAuth verification, notarization).

Team-size calendar estimates:

| Team size | Calendar time | Notes |
| --- | --- | --- |
| 3 engineers | 70–80 wks | Was 62–70; +8–10 for mobile. About 16–18 months; not recommended |
| 5 engineers | 75–90 wks | Extended from 46–54 wks to absorb enterprise security (mTLS, SLSA L3, DR, SIEM) and EU GDPR (+25–40 eng-wks + 8–16 wks external compliance/audit latency) |
| 8 engineers | 36–42 wks | Was 34–38; +2–4. Still limited by the core path, store review and other gates |

| Team | Internal dogfood (S0–S3) | Private alpha (S4; S5 underway) | v0.1.0 public (all stages + gates) |
| --- | --- | --- | --- |
| 3 engineers | ~25 weeks | ~40 weeks | ~70–80 weeks |
| 5 engineers | ~20 weeks | ~29–32 weeks (TestFlight can start here) | ~46–54 weeks |
| 8 engineers | ~18 weeks | ~25–27 weeks (TestFlight can start here) | ~36–42 weeks |

Stage effort from the canvas bar chart (the relative bar value is the chart length, not a second unit of calendar time):

| Stage | Relative bar value | Effort (as labelled) |
| --- | --- | --- |
| S2 Tools, connectors, vault, providers | 9 | 8–9 wks / 3 eng |
| S4 Desktop, installers, voice | 9 | 8–9 wks / 3 eng |
| S7 Differentiators, GPU, guests, local-PC | 8 | 14–20 eng-wks |
| S1 Core loop + Linux sandbox | 7 | 7 wks / 3 eng |
| S6 Wiki, connectors, marketplace, workflows | 7 | 16–22 eng-wks |
| S3 Routines, memory, skills, receipts | 6 | 5–6 wks / 3 eng |
| S5 MicroVMs + security review | 6 | 5–6 wks + review latency |
| S8 Mobile iOS and Android | 5 | 22–30 eng-wks, parallel |
| S0 Foundations + spikes | 3 | 3 wks |

| Stage | Deliverables | Exit test | Effort |
| --- | --- | --- | --- |
| S0 Foundations + spikes | Workspace, CI on three OSes, migrations, auth. Spikes: Linux guest under gVisor, Virtualization.framework and WSL2; Tauri + axum; whisper-rs; sqlite-vec; rmcp; CDP snapshots; start OAuth registrations and signing certs | Desktop visible from a gVisor container; same image boots on macOS and Windows | 3 calendar weeks *(S0-a/b/c workspace, CI/release workflows, and `infra/terraform` implemented; remote CI/cloud apply pending)* |
| S1 Core loop + Linux sandbox | Both databases (`uggla-store`, `uggla-store-pg`, `uggla-store-sqlite`), `uggla-core` policy/ZDR traits, `uggla-sandbox`/`uggla-guest` (`sandboxd`) outbound channel + egress proxy, container driver, provider trait with API keys, metering, streaming loop, chat, live view, take-control, accessibility refs, filtered CDP, terminal view, derived credentials, idle suspend | Bot opens a site and summarises it; run resumes after a worker kill; human takes control and hands back; local and hosted models both work | ~21 engineer-weeks (about 7 calendar weeks with 3 people) *(S1-a/b/c trust foundation crates, contract/security suites, and server/S1-exit skeletons implemented)* |
| S2 Tools, policy, vault, connectors, providers | Policy engine, approvals, MCP framework, first 7 connectors, search trait, egress modes, browser caps, hash-chained audit, budget caps, usage UI and fallback routing, vault v1 | Secret fill never reaches the model; Slack send asks; provider limit triggers fallback or ask | ~25 engineer-weeks (about 8–9 calendar weeks with 3 people) |
| S3 Routines, memory, skills, receipts | Scheduler, memory, skills CRUD, taint, allowlists, signed receipts and verifier, cost forecast, Linux tarball, remaining search providers | Internal dogfood: daily routine, memory and skills on hosted Linux and a headless Linux install; a receipt verifies offline | ~16 engineer-weeks (about 5–6 calendar weeks with 3 people) |
| S4 Desktop, installers, voice, hosted brain | Tauri app, macOS and Windows drivers, guest-image pipeline, signed .exe/.dmg/.deb/.tar.gz, updater, voice with global hotkeys, password-manager import, context redactor and local-model switch | Clean install on fresh Windows 11, macOS and Ubuntu reaches a working bot in under 15 minutes; update rolls back; offline dictation works | ~25 engineer-weeks (about 8–9 calendar weeks with 3, ~6–7 with 5+) |
| S5 Multi-tenant hardening | Firecracker or Kata, snapshot hibernate, RLS suite, pools, billing hooks, backup, Hyper-V/WHPX option, external security review | Red-team pass: no cross-tenant access, no metadata reachability, escape review accepted | ~16 engineer-weeks plus 3–6 weeks of review latency, overlapping late work |
| S6 Wiki, batch-2 connectors, marketplace, skill store, workflows | Wiki loops and proposal inbox, Outlook/Calendly/Granola/Figma/Canva/Meet/Discord/MediaGen, marketplace, skill store, visual workflow builder, optional escalate-only reviewer | Opt-in wiki survives a planted instruction without a silent apply; a third-party connector installs only if signed; a workflow compiles and runs under policy | ~16–22 engineer-weeks |
| S7 Differentiators and remaining surfaces | Rewind and dry-run, receipt anchoring, hiring contracts, teach-once, trust scores, GPU pool, Windows/macOS guest images, local-PC mode, Chrome-extension driver | Rewind and dry-run work on Linux guests; a hired bot cannot exceed the caller; GPU job lands only on the GPU pool; local-PC and the extension stay off until opted in | ~14–20 engineer-weeks |
| S8 Mobile (iOS and Android) | Tauri 2 apps reusing the web UI; APNs/FCM with biometric-gated approve or deny; live view and take-control; QR pairing; E2E relay for self-host; usage and vault-handle views; platform on-device dictation; TestFlight and Play testing; StoreKit and Play Billing if we sell hosted plans in the app | Install from TestFlight, pair a hosted bot, approve from a locked-phone notification only after biometrics, take control of a live screen with touch, revoke the device from the desktop app; a self-host pair works through the relay without opening a port | ~22–30 engineer-weeks, in parallel with S5–S7 after S4; store review adds external latency |

### Internal checkpoints and launch gates

| Checkpoint | When | Who can use it | Not a public release? |
| --- | --- | --- | --- |
| Internal dogfood | After S3 | Staff only, on Linux hosted (gVisor) and headless Linux self-host | Yes |
| Private alpha | After S4, with S5–S8 in flight | Invited users; trusted tenants only; signed installers may be beta-channel; TestFlight and internal Android builds | Yes |
| Release candidate | S0–S8 feature-complete | Same invited group, plus security reviewers; store submissions in flight | Yes |
| v0.1.0 public | All hard gates green | Public hosted (untrusted tenants on microVMs), public installers, and App Store / Play apps if those reviews have cleared | This is the only public release in the plan |

| Hard launch gate | Why it is hard | Blocks |
| --- | --- | --- |
| MicroVM isolation (Firecracker or Kata) plus an external security review, accepted | Untrusted public multi-tenant is in v0.1.0; a shared kernel is not an acceptable boundary | Any untrusted tenant, and therefore the public hosted edition |
| Signed and notarized installers with a working auto-update channel | v0.1.0 includes Windows, macOS and Linux desktop distribution | Public desktop and self-host installers |
| OAuth app verification complete for the hosted edition (Google especially, also Slack, GitHub, Microsoft and the rest of the catalog) | Hosted mail, calendar and other official MCP servers need verified apps; this has external lead time | Public hosted connectors that require those apps; by policy, the public hosted edition does not launch with this gate open |
| App Store and Google Play approval, including a defensible live-view design and IAP or Play Billing if hosted plans are sold in the app | Mobile is in v0.1.0, but review is external and 4.2.7 is uncertain | The mobile apps. It should not hold the hosted and desktop launch if we slip mobile to v0.1.x |

> **Honest risk on the bigger scope**
>
> Folding every later stage into one public release, now including two mobile apps and a self-host relay, is a very large surface. Five engineers in 46–54 weeks is ambitious; a sixth person for mobile is more realistic. Three engineers will almost certainly slip well past a year and a half. Eight engineers help the parallel tracks, but cannot shrink S0–S3 much, and cannot shrink a security review, Google's OAuth verification or App Store review. Integration, store compliance (especially Apple 4.2.7) and three-OS support are more likely to move the date than the agent loop is.

### Feature build order (revised 8 Dec 2026)

Specs are built in this order, which differs from their numbers. Stages, launch gates and the cut list are unchanged.

| Order | Spec | What it adds |
| --- | --- | --- |
| 1 | [013 Bot computer](specs/013-bot-computer/spec.md) | Browser, live screen, take-control |
| 2 | [014 Teammate experience](specs/014-teammate-experience/spec.md) | Web app reworked around the bot as a coworker |
| 3 | [006 Routines, memory, skills](specs/006-routines-memory-skills/spec.md) | Also acting on events and teaching by showing |
| 4 | [015 Reach](specs/015-reach-teams-own-tools/spec.md) | Slack and Teams, group chats, your own MCP servers |
| 5 | [012 Mobile](specs/012-mobile-apps/spec.md) | Phone approvals first |
| 6 | [009](specs/009-wiki-skillstore-workflows/spec.md), [010](specs/010-differentiators/spec.md), [007](specs/007-desktop-installers-voice/spec.md) | Wiki and workflows, differentiators, desktop installers |
| Gate | [008 Multi-tenant hardening](specs/008-multitenant-hardening/spec.md) | Required before any untrusted tenant, whatever the order |
| Last | [011 Extra surfaces](specs/011-extra-surfaces/spec.md) | Optional; first to cut |

## If we need to cut

This is a recommendation only. It does not change Chirag's decision that v0.1.0 includes the full scope (except subscription sign-in). If the hard gates or the calendar are at risk, these items could slip to a v0.1.x with the least damage to the core product, in this order:

1. Windows and macOS guest desktops — the Linux guest already runs on all three host OSes; native guests are a large extra support surface.
2. Guest GPU passthrough — keep host-side GPU for STT and local models; defer in-sandbox GPUs.
3. Public connector marketplace and a public skill store — keep the first-party catalog, signed third-party manifests installed by URL, and workspace-private skill sharing.
4. Visual workflow builder — cron, webhooks, skills and chat already cover unattended work.
5. Trust-score suggestions and public receipt anchoring — keep manual allow rules and signed receipts.
6. Chrome-extension driver and local-PC mode — highest end-user blast radius; sandbox-only is the safer launch posture.
7. iOS and Android apps — web and desktop already cover chat, approvals and live view; email or Slack can carry approvals for a while. Mobile is in v0.1.0 by decision, but it is a reasonable v0.1.x slip if App Store or Play review (especially guideline 4.2.7) or IAP work would hold the hosted and desktop launch.

## Open questions

| # | Question | Status |
| --- | --- | --- |
| Q1 | Self-host or hosted first? | Answered: both, in one v0.1.0 |
| Q2 | Which LLM providers, and local models? | Partly answered: API-key connections for Claude, OpenAI, Gemini, DeepSeek, plus OpenAI-compatible and local endpoints. Vision and default model still open. |
| Q3 | Who are the first target users? | Open; now also shapes private-alpha invitations and when untrusted tenants are actually admitted |
| Q4 | Which client first? | Answered for v0.1.0: web, the Tauri desktop app, and iOS and Android apps. |
| Q5 | Infra and distribution budget? | Open, and larger now: microVM hosts, GPU pool, signing, CDN, security review, OAuth verification, Apple and Google developer accounts, a self-host relay, and store commission on IAP |
| Q6 | Default routine autonomy? | Open. Proposed and currently built: `supervised` (risky steps ask). |
| Q7 | API-key only vs subscription sign-in? | Answered: API keys only in v0.1.0; subscription sign-in stays after |

Open questions that most change the v0.1.0 plan, most important first:

1. Will Apple accept live view and take-control of a hosted sandbox, and of a self-hosted machine over a relay, or will guideline 4.2.7 force LAN-only or no mobile take-control? This is the single decision that most changes the mobile design. Seek a pre-review before S8 is far along.
2. Which legal entity registers and verifies the hosted OAuth apps, and can that work start immediately? This is a hard launch gate with weeks to months of external latency, especially for Google mail and calendar.
3. For hosted paid plans, will we implement Apple IAP and Google Play Billing in the apps (recommended if we sell in-app), or ship the mobile apps as consumption-only with no purchase UI?
4. Is the recommended team of five engineers available, or should we plan to the 3- or 8-engineer calendar? The full-scope date is not realistic for three people without slipping well past a year.
5. Bot-to-bot messaging: confirm the mailbox (who may message whom, same owner only or across users, how approvals route). Hiring contracts depend on it.
6. Windows Home support and Windows guest images: confirm WSL2 as the default on Home, Hyper-V on Pro, and whether a Windows guest is required at launch or can be the first cut candidate if we have to slip something.
7. Trust-score ceiling: agree that destructive actions, sends, posts, spend, credential changes and new-origin secret use are never eligible for auto-approve suggestions.
8. Wiki scope (per bot vs shared), self-improvement auto-apply (I recommend none in v0.1.0), web-search default, and self-host licence terms remain open and still affect design.

## Related repos checked

No Uggla repo found. The token (scoped to `chirag2793/infrauggla`) can list your repos and none is named Uggla. Nothing was written or changed.

| Repo | What it is | Relation to Uggla |
| --- | --- | --- |
| chirag2793/infrauggla | Private. Top level has only a README titled "terranexis" | Sibling product shell; no code to reuse here |
| chirag2793/infrauggla-web | Private. Vite marketing and docs site for InfraUggla | Same approval-gate idea and Uggla branding; a different product |
| chirag2793/infrauggla-sandbox | Public. Tiny Azure Terraform test repo | Unrelated to the bot sandbox |

## Detailed Implementation Plan

All code, CI, IaC, and test files below are **`Create`** (greenfield repository), organized into sequential buildable phases.

### Phase S0: Workspace Scaffolding, CI/Supply Chain & AWS Foundation

1. **`Cargo.toml` (Create):** Root workspace manifest for all `crates/*` and `bins/*`.
2. **`.github/workflows/ci.yml` & `.github/workflows/release.yml` (Create):** Ephemeral GitHub Actions runners enforcing signed commits, `cargo clippy -- -D warnings`, `cargo-audit`, `cargo-deny`, `Trivy`, `semgrep`, CycloneDX/SPDX SBOMs (`cargo-sbom`, `Syft`), and `actions/attest-build-provenance`.
3. **`infra/terraform/envs/{dev,staging,prod}/main.tf` & `infra/terraform/modules/{vpc,rds,kms,siem_worm,iam_jit}/main.tf` (Create):** Isolated `dev`/`staging`/`prod` AWS accounts in `eu-central-1`, VPC security groups, RDS Postgres (AES-256 KMS + PITR for RTO <= 4h, RPO <= 15m), S3 Object Lock WORM SIEM & `shredded_key_tombstones` buckets, AWS KMS CMKs, and AWS IAM Identity Center JIT roles.

### Phase S1: Core Traits, Encrypted Dual-Store & Sandbox Channel

4. **`crates/uggla-core/Cargo.toml`, `src/lib.rs`, `src/policy.rs`, `src/zdr.rs` (Create):** `EnterprisePolicyLock` and `ProviderZdrMetadata` (`PlatformManagedZdr | ByoKeyUnverified`).
5. **`crates/uggla-store/Cargo.toml`, `src/lib.rs`, `src/schema/001_privacy_audit.sql` (Create):** SQL DDL for `subject_keys`, `provider_zdr_policies`, `retention_policies`, and zero-PII HMAC-SHA256 `audit`/`receipts`.
6. **`crates/uggla-store-pg/Cargo.toml`, `src/lib.rs` & `crates/uggla-store-sqlite/Cargo.toml`, `src/lib.rs` (Create):** `sqlx` TLS 1.3 (`rustls`) + Postgres RLS; `sqlx` + `bundled-sqlcipher` (AES-256) with Argon2id (`m=65536, t=3, p=4`, `cipher_page_size=4096`, `kdf_iter=256000`).
7. **`crates/uggla-sandbox/Cargo.toml`, `src/lib.rs` & `crates/uggla-guest/Cargo.toml`, `src/lib.rs` & `bins/sandboxd-host/Cargo.toml`, `src/main.rs` (Create):** Outbound-only `vsock`/UDS channel, TLS 1.3 egress proxy, and `sbm`-boundary OTel scrubbing/rate-limiting.

### Phase S2: Vault DEKs, Reversible PII Tokenization, ZDR Policy & Erasure

8. **`crates/uggla-vault/Cargo.toml`, `src/lib.rs`, `src/dek.rs`, `src/erasure.rs` (Create):** Per-org and per-subject KMS DEKs (XChaCha20-Poly1305) and O(1) GDPR Art. 17 erasure writing to S3 Object Lock `shredded_key_tombstones`.
9. **`crates/uggla-llm/Cargo.toml`, `src/lib.rs`, `src/tokenizer.rs` & `crates/uggla-tools/Cargo.toml`, `src/lib.rs` & `crates/uggla-approvals/Cargo.toml`, `src/lib.rs` (Create):** Reversible session-scoped PII tokenization (`[PERSON_1]`, `[EMAIL_1]`) in `uggla-llm`/`uggla-tools` and fail-closed `ProviderZdrMetadata` checks in `uggla-approvals`.
10. **`crates/uggla-scheduler/Cargo.toml`, `src/lib.rs`, `src/reaper.rs` (Create):** Async GDPR physical compaction (`pgvector`/FTS/S3 cleanup) and media TTL purging (default 7 days).

### Phase S3–S8: Binaries, Buffered WORM SIEM, Clients & Verification

11. **`bins/server-hosted/Cargo.toml`, `src/main.rs`, `src/siem_shipper.rs`, `src/stream_gateway.rs` & `bins/worker/Cargo.toml`, `src/main.rs` & `bins/server-local/Cargo.toml`, `src/main.rs` (Create):** `rustls` TLS 1.3 listeners, mTLS to Postgres/Edge/Stream Gateway, and AES-256-encrypted local write-ahead buffer shipping to `eu-central-1` S3 Object Lock.
12. **`apps/desktop/src-tauri/Cargo.toml`, `apps/web/package.json`, `apps/mobile/src-tauri/Cargo.toml`, `apps/chrome-extension/manifest.json` (Create):** `EnterprisePolicyLock` enforcement, opaque wake-up APNs/FCM push notifications, and backup SPKI SHA-256 pins with enterprise TLS-inspection override.
13. **`tests/security/mod.rs` & `tests/gdpr/mod.rs` (Create):** Dual-store crypto-shredding + HMAC-SHA256 tests, staging PITR tombstone replay drill, `ByoKeyUnverified` waiver tests, `sandboxd` OTel scrubbing tests, and CI adversarial prompt-injection/SSRF suite.

### Verification Plan

* **Build & Supply Chain:** `cargo build --no-default-features --features edition-hosted` and `cargo build --no-default-features --features edition-local` separately in GitHub Actions, plus `cargo-audit`, `cargo-deny`, `Trivy`, and SBOM/provenance verification.
* **Unit & Contract Tests:** `cargo test --workspace` covering `tests/security/` and `tests/gdpr/`.
* **Static Analysis & Continuous Security:** `cargo clippy -- -D warnings`, `semgrep` SAST, staging API DAST, and CI adversarial prompt-injection/SSRF suite.
* **DR & External Pentest (S5):** Automated staging restore drill verifying **RTO <= 4h** and **RPO <= 15m** with all `shredded_key_tombstones` DEKs remaining unrecoverable, plus external microVM/crypto/GDPR pentest with all critical and high findings remediated.

## License

Uggla is licensed under the [Apache License 2.0](LICENSE). See [NOTICE](NOTICE) and [CONTRIBUTING.md](CONTRIBUTING.md). The Uggla name and logo are not covered by the licence.
