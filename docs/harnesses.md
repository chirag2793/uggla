# ACP harnesses (Antigravity and Claude Code)

Uggla can start a local agent program and talk to it over **ACP** (the Agent Client Protocol: JSON-RPC 2.0, one message per line on stdin and stdout). The cards are in **Settings → Models → Harness**.

> **Status:** With a harness chosen, chat turns go to it, and each tool it asks to run shows up in the chat for **Approve once** or **Deny**. Checked end to end with agy 1.6.1. Claude Code has not been run yet.

## What Uggla never does

- It never reads, stores, logs or forwards a Google or Anthropic sign-in token, cookie or keyring entry. The harness program signs in by itself.
- It never mixes anything into the protocol stream. `stdout` carries only JSON-RPC; `stderr` goes to debug logs.
- It never lets the agent use Uggla's files or terminals. The handshake declares `fs` and `terminal` as unsupported.

## Antigravity (`agy`)

- **Install:** install the Antigravity CLI and put `agy` on `PATH`, or set `UGGLA_AGY_BIN`.
- **How Uggla starts it:** `agy acp --app-data-dir uggla-agy`.
  - ACP is a subcommand; `agy --acp` exits with "flags provided but not defined".
  - `--app-data-dir` takes a name under `~/.gemini` (an absolute path is refused). Uggla's conversations and settings are kept in `~/.gemini/uggla-agy`, apart from your own `agy` history. Your sign-in carries over.
- **Checking the card:** the card runs only the ACP `initialize` handshake. It never opens a session, because `agy` saves every session (about 400 KB) to the person's history, and it never starts a sign-in on its own. So **Ready** means "installed and speaks ACP", not "signed in".
- **Sign in:** this calls ACP `authenticate`, using a method `agy` advertises:
  - Locally it uses `oauth-personal`, your own Google account. When you are already signed in, `agy` answers at once with your plan (for example "Google AI Pro · Trial"), and the card shows it.
  - On a shared server it uses `gemini-api-key`.
  - The flow for someone who is signed out has not been tested yet.
- **Sessions:** `session/new` needs an absolute `cwd`. Without one, Uggla uses its own folder, `~/.uggla/harness-workspace` (readable only by you), never the shared temp folder or the server's working directory. A session that fails with "authentication required" turns the card to **Signed out**.

### Tool permission

- `agy` asks before a tool only when its settings say so. With `"toolPermission": "always-proceed"` (in `~/.gemini/antigravity-cli/settings.json`, for example) it writes files **without asking at all**.
- So before each start Uggla makes sure its own `~/.gemini/uggla-agy/settings.json` has `"toolPermission": "strict"`, keeping any other setting there. Your own `agy` settings are not touched. If that file is not a JSON object or cannot be written, Uggla does not start `agy`.
- Each `session/request_permission` becomes an Uggla approval: it shows what `agy` wants to do, the file and the start of what it would write. The person's decision goes back to `agy` as its own **allow once** or **reject** option, never "allow always". **Stop** while a request waits refuses the tool.

## Chat turns

- A chat message goes to the active harness whole: `agy` answers with its own models and tools. Uggla never uses a harness as a bare model inside Uggla's own agent loop.
- Each conversation keeps one `agy` session. A new session (after a restart, for example) is given the earlier messages so it can follow on.
- **Stop** sends `session/cancel`.
- Background tasks and routines still run on Uggla's own model: they rely on Uggla's tools.
- The composer shows the harness's name in place of the model. **Settings → Harness → Stop using** puts chat back on Uggla's own model and stops `agy`.
- Not done yet: a message sent while `agy` is still answering is not passed into that turn; it gets a turn of its own afterwards. Token usage is not recorded.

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
- **`GET /v1/settings/harnesses/active`:** which harness answers chat, if any. Starts nothing.
- **`DELETE /v1/settings/harnesses/active`:** stops using the harness; chat goes back to Uggla's own model.
- **`POST /v1/settings/harnesses/{id}/login`:** signs in through ACP `authenticate`. Claude Code refuses.
- **`POST /v1/settings/harnesses/{id}/prewarm`:** starts a session for a conversation, or reuses its existing one.

The active harness is kept in memory for the whole server, like the model settings. It resets when the server restarts, and chat then goes back to Uggla's own model.

## Tests

- **Everyday run:** `cargo test -p uggla-agent --test harness_acp` uses a mock agent that answers with the messages recorded from `agy acp`, including a permission request that is allowed, refused and left unanswered.
- **Against the installed `agy`:** set `UGGLA_TEST_REAL_AGY=1`. This runs only the handshake: no session and no sign-in.
