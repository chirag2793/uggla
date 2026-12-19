# ACP Harnesses (Antigravity & Claude Code)

Uggla supports pluggable local agent runtimes over **ACP (Agent Client Protocol)** stdin/stdout JSON-RPC 2.0 via **Settings -> Models -> Harness**.

## Zero Token Handling

- Uggla **never** reads, stores, logs, or proxies Google or Anthropic OAuth tokens, cookies, or OS keyring files.
- Each local CLI or ACP adapter owns its own authentication and model routing.
- `stdout` is strictly reserved for JSON-RPC frames; `stderr` is drained to debug diagnostics only.

## Local Mode (Default: 1 Human = 1 Login)

1. **Antigravity (`agy`)**
   - Install `agy` and ensure it is on `PATH` (or override via `UGGLA_AGY_BIN`).
   - Uggla spawns `agy --acp` directly over stdio, prewarms a process per active session, reuses it across turns, and shuts it down on idle timeout, harness switch, or exit.
   - Clicking **Sign in** triggers `agy`'s built-in OAuth/device-code login flow.

2. **Claude Code**
   - Install both `claude` CLI and the official ACP adapter:
     ```bash
     npm install -g @anthropic-ai/claude-code @agentclientprotocol/claude-agent-acp
     ```
   - Optional overrides: `UGGLA_CLAUDE_ACP_BIN` and `CLAUDE_CODE_EXECUTABLE`.
   - Clicking **Sign in** triggers Claude Code's built-in login flow (`/login` or CLI auth).
   - Lightweight tool-free background calls can invoke `claude -p --output-format json`.

## Shared / Hosted Server Mode

When running in shared server mode (`Edition::Hosted`), personal subscriptions must **not** be shared across coworkers. The UI displays a warning banner and the backend requires explicit API-key environment variables before activating a harness:

- **Antigravity (`agy`):** `GEMINI_API_KEY` or `GOOGLE_APPLICATION_CREDENTIALS` (ADC)
- **Claude Code:** `ANTHROPIC_API_KEY`

## API Endpoints

- `GET /v1/settings/harnesses` — discover harnesses, live status (`not_installed | unauthenticated | ready | in_use | error`), and dynamic models.
- `POST /v1/settings/harnesses/select` — switch active harness and clean up previous session subprocesses.
- `POST /v1/settings/harnesses/{id}/login` — trigger the harness's built-in login flow.
- `POST /v1/settings/harnesses/{id}/prewarm` — prewarm/reuse an ACP subprocess for a conversation.
