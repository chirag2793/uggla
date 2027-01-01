<p align="center"><img src="assets/logo/uggla-logo-universal.svg" alt="Uggla" width="480"></p>

<p align="center"><b>AI coworkers, each with a computer of its own.</b></p>

<p align="center">
  <a href="https://www.rust-lang.org"><img alt="Built with Rust" src="https://img.shields.io/badge/built%20with-Rust%20%F0%9F%A6%80-dea584?logo=rust&logoColor=white"></a>
  <a href="https://github.com/chirag2793/uggla/releases/tag/v0.1.0-beta.4"><img alt="Release: v0.1.0-beta.4" src="https://img.shields.io/badge/release-v0.1.0--beta.4-orange"></a>
  <img alt="Platform: Linux" src="https://img.shields.io/badge/platform-Linux-blue">
  <a href="LICENSE"><img alt="License: Apache-2.0" src="https://img.shields.io/badge/license-Apache--2.0-blue"></a>
</p>

## What is Uggla?

**Uggla** (Swedish for "owl", pronounced *OOG-la*) is an open-source platform for AI coworkers, written in Rust. You create bots, talk to them in chat, and give each one a job. A bot can have its own **sandboxed computer** with a shell, a graphical desktop and a web browser, so it can run commands, work with files and browse the web without touching your machine or your accounts. You can watch what it does on its screen and terminal, and it asks you before doing anything with consequences outside its computer.

Most chat assistants only answer. Uggla is built for assistants that *do* work: longer tasks on a schedule, with access to your tools, and with a person still in charge of anything risky. It is meant for individuals and teams who want to run AI agents on their own hardware first, and later as a hosted service.

What Uggla gives each bot:

- **Its own computer.** An optional sandboxed Linux container per bot, with a terminal, a desktop and Chromium. Its internet access goes through a filtered proxy that blocks private and internal addresses.
- **Chat and live view.** Talk to a bot, send it a message while it is working, and watch its terminal and screen live. You can take control when it pauses at a sign-in or CAPTCHA.
- **Routines.** Work that runs on a schedule, from a webhook, or when something happens in a connected app.
- **Memory and skills.** Bots can remember facts and reuse skills, including skills taught by demonstration. Changes that matter wait for your approval.
- **Connectors.** Bots reach outside tools through MCP servers, from the built-in catalog or your own server. Saved logins stay in an encrypted vault and are never shown to the model.
- **Looks.** Light and dark glass that follows your system, switched from the account menu, and a high-contrast mode in Settings that also turns on when your system asks for more contrast.
- **From your phone.** Connect Telegram, Slack or Discord to talk to a bot and approve its actions, or install the web app on your home screen. See [docs/chat-apps.md](docs/chat-apps.md).
- **Your own coding agent, if you want it.** Chat can be answered by Google's Antigravity (`agy`) under your own Google sign-in, by Claude Code with an API key, or by Codex. Uggla asks you before it writes a file or runs a command. Claude Code with a key and Codex are shut in by the operating system on Linux and macOS (not tried on a real Mac yet); Antigravity, and everything on Windows, runs with your own rights. Uggla lends it the bot's memory and skills, lets it list your bots and groups, and, each time you approve, create a bot or a group or use the bot's computer. See [docs/harnesses.md](docs/harnesses.md).
- **Human approvals.** When a bot sends, posts, spends, deletes or uses a secret through its browser, a connector or Uggla itself, it stops and asks you first. Commands in the shell of its own computer run without asking, and they can reach the internet through the filtered proxy; site rules limit where to. Once someone has signed in to a site on that computer, a bot that has read untrusted content asks before it uses the shell too.

Uggla is planned in two editions from one codebase: a **self-hosted** edition that runs on your own machine, and a **hosted** multi-tenant service. Created by [Chirag Panchal](https://github.com/chirag2793).

## Status

> [!WARNING]
> **Uggla is in beta.** The latest public beta, [v0.1.0-beta.4](https://github.com/chirag2793/uggla/releases/tag/v0.1.0-beta.4), is for Linux and Windows. The Windows app (installer, desktop window, bot computers through Docker Desktop) is new and described in [docs/windows.md](docs/windows.md). **A macOS app will come in a future release.** Interfaces and behaviour will change, there has been no independent security review, and it is not ready for production use.

- **Linux x86-64 is the supported platform** (Debian 13+, Ubuntu 24.04+, or another distribution that new). Windows x86-64 is in beta, with installers that are not code-signed yet. There are no ARM or macOS builds.
- **The self-hosted (local) edition is what the beta ships.** It has one owner account. The hosted edition exists in the code but has not been run against real cloud infrastructure.
- **Bot computers run in containers** (Docker or Podman). Containers are fine for your own use, but they share the host kernel and are **not** suitable for untrusted users.
- **Stronger isolation with Firecracker microVMs** can be tried on your own Linux server with KVM. It is new, not in the release builds, and has been run end to end on one Linux machine, with a stand-in model. An outside security review comes before any untrusted tenant is allowed. See [docs/running-the-server.md](docs/running-the-server.md#bot-computers-in-microvms).
- Model providers connect with **API keys** (or a local OpenAI-compatible server). **Antigravity** can answer chat through your own Google sign-in; it is checked against `agy` 1.6.1 on Linux. Claude Code and Codex adapters exist; both real programs start and open a session, but no answer from either has been checked yet. Claude Code with your own sign-in is an option that is [off by default](docs/harnesses.md#with-your-own-sign-in).

Uggla sends nothing to the project: no analytics or telemetry. Your data stays on your machine except what goes to the services you configure; see the [privacy policy](docs/privacy.md).

The [beta guide](docs/beta.md) lists the known limitations, and the [roadmap](docs/roadmap.md) describes the full v0.1.0 plan, much of which is not in the beta yet.

## Get the beta

| System | Download | Status |
| --- | --- | --- |
| Debian 13+, Ubuntu 24.04+ (x86-64) | `.deb`, with an entry in the applications menu | Available now |
| Other Linux that new (x86-64) | `.tar.gz` | Available now |
| Windows (x86-64) | `.exe` or `.msi` installer, not code-signed yet | Beta; see [docs/windows.md](docs/windows.md) |
| macOS | App and installer | Future release |
| iOS, Android | Mobile apps | Future release |

Download from [GitHub Releases](https://github.com/chirag2793/uggla/releases), then follow the [beta guide](docs/beta.md) to install it, create your admin account, add your model provider's API key and, optionally, give bots their own computers (needs Docker or Podman). Changes between releases are in [CHANGELOG.md](CHANGELOG.md).

## See Uggla in Action

A bot runs shell commands and browses the web on its own computer while you watch its terminal and screen.

<p align="center">
  <a href="docs/media/liveview-fix/liveview-fix-demo.mp4">
    <img alt="A bot running commands and browsing while its terminal and screen are shown live" src="docs/media/liveview-fix/liveview-fix-demo.gif" width="880">
  </a>
</p>

<p align="center"><a href="docs/media/liveview-fix/liveview-fix-demo.mp4">Watch the full video (1 minute)</a></p>

## Quick start (from source)

You need the Rust toolchain pinned in [rust-toolchain.toml](rust-toolchain.toml), Node.js with `npx` for building the web app, and, for bot computers, Linux with Docker or Podman. Clone the repository, then from its root:

```sh
# 1. Build the web app with the sign-in page switched on
(cd apps/web && npx --yes pnpm@10 install && VITE_LOGIN_ENABLED=1 npx --yes pnpm@10 build)

# 2. Configure the local server
export UGGLA_WEB_DIR=apps/web/dist
export UGGLA_LLM_PROVIDER=anthropic      # anthropic, openai, gemini, deepseek, nvidia or openai-compat
export UGGLA_LLM_API_KEY=...             # your own key
export UGGLA_ORG_RESIDENCY=other         # skip the EU data-residency block; see "Residency" in the docs

# 3. Optional: give each bot its own computer (development builds need the image built once)
rustup target add x86_64-unknown-linux-musl
./scripts/build-guest-image.sh
export UGGLA_SANDBOX=docker              # or podman

# 4. Start
cargo run -p server-local
```

Open <http://127.0.0.1:8081> and create your admin account. On first run the server prints a one-time setup token, which you need to create that account.

For day-to-day development, `./scripts/start.sh` builds the backend and runs it with the Vite dev server, reading settings from `~/.config/uggla/env`. Every setting is listed in [docs/running-the-server.md](docs/running-the-server.md).

## How it works

Uggla's agent harness is built in-house in Rust; it does not sit on a third-party agent framework.

```mermaid
flowchart LR
    UI["Web app"] <--> API["server-local<br/>control plane API"]
    API --> RT["Agent runtime<br/>checkpointed loop"]
    RT <--> LLM["Model providers<br/>uggla-llm"]
    RT --> TOOLS["Tool layer<br/>policy, approvals, taint"]
    TOOLS --> APPR["Approvals<br/>human decides"]
    TOOLS --> VAULT["Vault<br/>encrypted secrets"]
    TOOLS --> MCP["MCP connectors<br/>rmcp"]
    TOOLS --> SBX["Sandbox driver<br/>Docker / Podman"]
    SBX --> GUEST["Bot computer<br/>sandboxd, desktop, Chromium"]
    SCHED["Scheduler<br/>routines"] --> RT
    RT --> STORE["Store<br/>SQLite / Postgres"]
```

- **Agent loop.** `crates/uggla-runtime` runs the model step by step until it stops calling tools, or hits a step limit, a budget or a cancel. Each step is checkpointed, so a run that was interrupted continues from its last step after a restart.
- **Models.** `crates/uggla-llm` calls Anthropic, OpenAI, Gemini, DeepSeek, NVIDIA and OpenAI-compatible endpoints directly over HTTP, with fallback, usage metering, budgets and data-residency checks.
- **Tools and approvals.** Every tool call passes through policy and approval checks. Content a bot reads from outside is tracked as untrusted, and secrets are kept out of tool output.
- **Sandbox.** `crates/uggla-sandbox` runs each bot computer as a container with a non-root user, all Linux capabilities dropped and a read-only root filesystem. The container has no network interface of its own; `sandboxd` inside it talks to the host over a local channel, and internet traffic goes through the egress proxy. Docker itself often runs as root; Uggla warns when it does, and rootless Podman or Docker is safer. Chromium is driven over the DevTools protocol, and the desktop uses a virtual X display.
- **Connectors.** `crates/uggla-mcp` uses the official `rmcp` MCP SDK behind Uggla's own connector interface.
- **Harnesses.** `crates/uggla-harness` starts an outside agent such as `agy` over ACP and gives it Uggla's tools over MCP, from the server Uggla already runs. Each write it asks for needs your approval, and it never changes who may do what.
- **Routines, memory and skills.** `uggla-scheduler`, `uggla-memory` and `uggla-skills` handle scheduled and triggered work, remembered facts and reusable skills.

### Repository layout

| Path | What it is |
| --- | --- |
| [`bins/server-local`](bins/server-local) | Self-hosted server and control plane API; installed as `uggla-server` |
| [`bins/server-hosted`](bins/server-hosted) | Hosted server. One organisation only so far: every token belongs to the same one, so it is not multi-tenant yet. Not yet run against real cloud infrastructure |
| [`bins/worker`](bins/worker) | Optional hosted worker that takes over runs left by a stopped server |
| [`bins/sandboxd-host`](bins/sandboxd-host) | Serves the guest channel and the egress proxy for one computer, by hand. The server does this itself and never starts it |
| [`crates/uggla-agent`](crates/uggla-agent) | The web API: chat, live view, groups, pages, routines, approvals, and putting the crates below together |
| [`crates/uggla-runtime`](crates/uggla-runtime) | The agent loop: context, tool registry, who approves what, checkpoints, goals |
| [`crates/uggla-computer`](crates/uggla-computer) | A bot's computer as tools: files, commands, desktop and browser |
| [`crates/uggla-harness`](crates/uggla-harness) | Coding agents that answer chat: finding them, shutting them in, their sessions |
| [`crates/uggla-agent-types`](crates/uggla-agent-types) | What those four agree on: how a tool is described and run, and how a run fails |
| [`crates/uggla-llm`](crates/uggla-llm) | Model provider adapters, budgets, pricing, residency |
| [`crates/uggla-tools`](crates/uggla-tools) | Taint tracking, redaction and policy-gated rehydration of tool data |
| [`crates/uggla-approvals`](crates/uggla-approvals) | Deny-first policy engine and approvals queue |
| [`crates/uggla-vault`](crates/uggla-vault) | Encrypted credential vault, per-bot grants, origin-bound secret fill |
| [`crates/uggla-sandbox`](crates/uggla-sandbox) | Sandbox drivers, container driver, egress proxy, browser control |
| [`crates/uggla-guest`](crates/uggla-guest) | `sandboxd`, the daemon that runs inside each bot computer |
| [`crates/uggla-mcp`](crates/uggla-mcp), [`uggla-mcp-first`](crates/uggla-mcp-first), [`uggla-mcp-kit`](crates/uggla-mcp-kit) | MCP connector framework, connector catalog, connector test kit |
| [`crates/uggla-scheduler`](crates/uggla-scheduler) | Routines: cron, webhooks, events, catch-up and retries |
| [`crates/uggla-memory`](crates/uggla-memory), [`uggla-skills`](crates/uggla-skills), [`uggla-teach`](crates/uggla-teach) | Memory, skills, and skills taught by demonstration |
| [`crates/uggla-store`](crates/uggla-store), [`uggla-store-sqlite`](crates/uggla-store-sqlite), [`uggla-store-pg`](crates/uggla-store-pg) | Storage traits and audit hash chain; SQLite (self-hosted) and Postgres (hosted) |
| [`crates/uggla-receipts`](crates/uggla-receipts) | Signed run receipts and the `receipt-verify` tool |
| [`crates/uggla-search`](crates/uggla-search), [`uggla-redactor`](crates/uggla-redactor), [`uggla-stt`](crates/uggla-stt) | Web search providers, privacy redaction, speech-to-text |
| [`crates/uggla-core`](crates/uggla-core) | Shared domain types, residency and policy settings |
| [`apps/web`](apps/web) | Web app (TypeScript/React) |
| [`apps/desktop`](apps/desktop), [`apps/chrome-extension`](apps/chrome-extension) | Desktop shell (Tauri) and browser extension, in progress |
| [`images/`](images) | Guest images for bot computers |
| [`dist/`](dist) | Linux packaging and the systemd service |

## Documentation

| Document | What it covers |
| --- | --- |
| [Beta guide](docs/beta.md) | Installing, upgrading, backing up and troubleshooting the Linux beta; known limitations |
| [Running the server](docs/running-the-server.md) | Every setting, signing in, bot computers, routines, connectors and more |
| [Roadmap and design plan](docs/roadmap.md) | The full v0.1.0 design, architecture, build stages and open questions |
| [Architecture notes (S0–S1)](docs/architecture-s0-s1.md) | Two-edition wiring, stores, sandbox channel, AWS foundation |
| [Interactive architecture view](.archify/architecture-uggla-20261211-102743/uggla-architecture.html) | Linux-beta architecture diagram (download and open locally if GitHub shows the source) |
| [Chat apps](docs/chat-apps.md) | Connecting Telegram, Slack or Discord step by step, and approving from your phone |
| [Approvals](docs/approvals.md) | What a bot asks you first, what each answer covers, and what an approval does not protect you from |
| [Privacy](docs/privacy.md) | What is stored where, what is sent to whom, and how to delete it |
| [Harnesses](docs/harnesses.md) | Answering chat with Antigravity, how its tool requests become approvals, and the Uggla tools it can use |
| [Loops](docs/loops.md) | The verification, policy and evaluation loops around the agent loop |
| [Threat model](docs/threat-model.md) and [per-feature threat models](docs/threat-models) | Trust boundaries, STRIDE analysis and open controls |
| [Release signing](docs/release-signing.md) | How releases, packages and the guest image are signed and verified |
| [Infrastructure runbook](docs/infra-runbook.md) | Hosted infrastructure checks |
| [Changelog](CHANGELOG.md) | Changes in each release |
| [Specs](specs) | One folder per feature ([001](specs/001-core-platform-foundation/spec.md) to [017](specs/017-long-running-work/spec.md)) with spec, plan, tasks and test strategy |
| [Project constitution](.specify/memory/constitution.md) | Binding principles for security, privacy, editions and testing |
| [Design reviews](docs/reviews) | Design and readiness reviews |
| [Avatars](assets/avatars/README.md) and [logo files](assets/logo) | Bot avatars and brand assets |

## Roadmap

The plan for v0.1.0 is to ship the full product as both a hosted service and self-hosted installers, including Windows, macOS and mobile apps. The main milestones on the way:

- Finish the Linux beta and the self-hosted experience.
- Desktop app and installers for Windows and macOS, and voice input.
- MicroVM isolation (Firecracker or Kata) plus an external security review, required before any untrusted tenant.
- Hosted multi-tenant service, mobile apps, wiki, skill store and workflows.

The detailed plan, stages and open questions are in [docs/roadmap.md](docs/roadmap.md).

## Contributing

Contributions are welcome. Please read [CONTRIBUTING.md](CONTRIBUTING.md) first: open an issue before larger changes, write tests first, and sign your commits.

## Security

Please do not report vulnerabilities in a public issue. Use GitHub's private vulnerability reporting, or see [SECURITY.md](SECURITY.md).

## License

Uggla is licensed under the [Apache License 2.0](LICENSE). See [NOTICE](NOTICE). The Uggla name and logo are not covered by the licence.
