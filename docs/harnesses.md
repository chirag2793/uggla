# ACP harnesses (Antigravity and Claude Code)

Uggla can start a local agent program and talk to it over **ACP** (the Agent Client Protocol: JSON-RPC 2.0, one message per line on stdin and stdout). The cards are in **Settings → Models → Harness**.

> **Status:** Settings, sign-in and sessions work. Bot turns do **not** run through a harness yet: choosing one changes the card, not where chats go.

## What Uggla never does

- It never reads, stores, logs or forwards a Google or Anthropic sign-in token, cookie or keyring entry. The harness program signs in by itself.
- It never mixes anything into the protocol stream. `stdout` carries only JSON-RPC; `stderr` goes to debug logs.
- It never lets the agent use Uggla's files or terminals. The handshake declares `fs` and `terminal` as unsupported.

## Antigravity (`agy`)

- **Install:** install the Antigravity CLI and put `agy` on `PATH`, or set `UGGLA_AGY_BIN`.
- **How Uggla starts it:** `agy acp`. ACP is a subcommand; `agy --acp` exits with "flags provided but not defined".
- **Checking the card:** the card runs only the ACP `initialize` handshake. It never opens a session, because `agy` saves every session (about 400 KB) to the person's history, and it never starts a sign-in on its own. So **Ready** means "installed and speaks ACP", not "signed in".
- **Sign in:** this calls ACP `authenticate`, using a method `agy` advertises:
  - Locally it uses `oauth-personal`, your own Google account. When you are already signed in, `agy` answers at once with your plan (for example "Google AI Pro · Trial"), and the card shows it.
  - On a shared server it uses `gemini-api-key`.
  - The flow for someone who is signed out has not been tested yet.
- **Sessions:** `session/new` needs an absolute `cwd`. Without one, Uggla uses its own empty folder, `$TMPDIR/uggla-harness-workspace`, never the server's working directory. A session that fails with "authentication required" turns the card to **Signed out**.

### Tool permission: read this before wiring harnesses into chats

- Uggla answers every `session/request_permission` with `cancelled`, so the agent is never allowed to act unseen.
- But `agy` only asks when its own settings tell it to. With `"toolPermission": "always-proceed"` in `~/.gemini/antigravity-cli/settings.json`, `agy` runs tools such as writing files **without asking Uggla at all**. This was observed with agy 1.6.1.
- Before bot turns go through a harness, Uggla must either make `agy` ask, or refuse to run while it is set to always proceed.

## Claude Code

- **API key only:** Claude Code runs here with an Anthropic API key, and there is no **Sign in** button. Anthropic does not allow Claude subscription sign-in in third-party apps (see `docs/roadmap.md`).
- **Setup:** set `ANTHROPIC_API_KEY` for the Uggla server, then install the `claude` CLI and the ACP adapter:
  ```bash
  npm install -g @anthropic-ai/claude-code @agentclientprotocol/claude-agent-acp
  ```
- **Overrides:** `UGGLA_CLAUDE_ACP_BIN` and `CLAUDE_CODE_EXECUTABLE`.
- **Not yet verified:** this adapter has not been run against the real `claude-agent-acp`.

## Shared server mode

On a hosted server (`Edition::Hosted`), nobody's personal account may be shared with coworkers, so a harness can be made active only when its API key is set:

- **Antigravity:** `GEMINI_API_KEY` or `GOOGLE_APPLICATION_CREDENTIALS`
- **Claude Code:** `ANTHROPIC_API_KEY`

## Endpoints

- **`GET /v1/settings/harnesses`:** lists each harness with its status: `not_installed`, `unauthenticated`, `ready`, `in_use` or `error`. It also gives the plan from the last sign-in and the models from the last session. Listing changes nothing: it does not pick a harness.
- **`POST /v1/settings/harnesses/select`:** makes a ready harness the active one, and stops the sessions of the others.
- **`POST /v1/settings/harnesses/{id}/login`:** signs in through ACP `authenticate`. Claude Code refuses.
- **`POST /v1/settings/harnesses/{id}/prewarm`:** starts a session for a conversation, or reuses its existing one.

The active harness is kept in memory for the whole server, like the model settings. It resets when the server restarts.

## Tests

- **Everyday run:** `cargo test -p uggla-agent --test harness_acp` uses a mock agent that answers with the messages recorded from `agy acp`.
- **Against the installed `agy`:** set `UGGLA_TEST_REAL_AGY=1`. This runs only the handshake: no session and no sign-in.
