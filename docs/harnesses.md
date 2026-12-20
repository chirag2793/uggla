# ACP harnesses (Antigravity and Claude Code)

Uggla can start a local agent program and talk to it over **ACP** (the Agent Client Protocol: JSON-RPC 2.0, one message per line on stdin and stdout). Antigravity is also in **Settings → Models → Model provider and key**, as "Antigravity (agy, your Google sign-in)": choosing it and clicking **Use Antigravity** signs in through `agy` if needed and makes chat answer with it. Saving any other provider there puts chat back on that provider. The **Harness** card above it shows the same state.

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
- Measured with agy 1.6.1 on one task (list, read, write, run a command): `strict` asked for all four; agy's default `request-review` asked only for the commands and wrote the file **without asking**. So Uggla keeps `strict`.
- Uggla answers some requests itself, so not every one becomes a card:
  - a `read` or `search` whose files all lie inside the harness workspace (paths resolved, so `..` or a link cannot step outside) is allowed, as Uggla's own loop reads freely;
  - after **Approve for this run**, later requests of the same kind (for example `edit`) in that turn are allowed. **Approve once** covers only that one.
  - Reads elsewhere, writes, deletes and commands otherwise ask.
- Each other `session/request_permission` becomes an Uggla approval: it shows what `agy` wants to do, the file and the start of what it would write. The person's decision goes back to `agy` as its own **allow once** or **reject** option, never "allow always". **Stop** while a request waits refuses the tool.

## Chat turns

- A new harness session is told which bot it answers as: the bot's name and its instructions (and role or group note). Instructions changed later reach it in its next new session.
- A chat message goes to the active harness whole: `agy` answers with its own models and tools. Uggla never uses a harness as a bare model inside Uggla's own agent loop.
- Each conversation keeps one `agy` session. A new session (after a restart, for example) is given the earlier messages so it can follow on.
- **Who the bot is.** The conversation's bot reaches the harness as a real system prompt, not as text in the person's message. `session/new` carries it in `_meta.antigravity.systemPrompt.append` (agy 1.6.1 accepts this; the person's message reaches agy unchanged). The text is built in `chat.rs` (`bot_system_text`): "You are answering as "{name}", a bot in Uggla", that its working folder is Uggla's harness workspace, that Uggla asks the person to approve risky tools, then the bot's own instructions (its system prompt, role and group note, from `bot_system_prompt`). It names no tool agy lacks, and it carries none of Uggla's model-loop prompt or tool schemas: agy keeps running its own loop and tools. With no prompt (`None`) no `_meta` is sent.
- **When the bot changes.** Each pooled session remembers a hash of the prompt it was opened with. If the bot is renamed or its instructions edited, the next turn opens a **new** `agy` session and stops the old one, and the earlier messages are sent again as for any new session (up to a size cap). agy's own memory of the old session (for example files it read) is **lost**. Whether agy supports `session/resume` or `session/load` with the same `_meta` is **not verified** (no `agy` was available when this was written), so Uggla does not rely on it. Prewarming a real conversation uses the same prompt, so the first turn reuses that session.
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
- **Against the installed `agy`:** set `UGGLA_TEST_REAL_AGY=1`. `real_agy_speaks_acp` runs only the handshake. `real_agy_answers_as_the_named_bot` opens one session with a "Pip the Owl … end every reply with HOOT" system prompt and checks the reply has both. **That second test was written without `agy` to hand and has not been run.**
- The mock agent returns, as its session id, the text it received in `_meta`, so the mock tests can see exactly what `session/new` carried (and that `None` sends no `_meta`). `a_changed_bot_prompt_opens_a_new_session_…` covers reuse and replacement.

## Design: Uggla's own tools for agy over MCP (proposal, not built)

**Status: the core is built (`harness/mcp_server.rs`); the rest is not.** Built and tested with a fake backend over an in-memory stream: per-run tokens (only a hash is kept; scoped to run, bot and conversation; expire; end with the run), the `rmcp` server (`tools/list`, `tools/call`), and the rule that a write tool runs only after an approval, asked again on every call. **Not built:** the real memory/notes/tasks/pages tools, the real approval gate (it will reuse `ApprovalService` like `chat::decide`), the stdio sub-command, and passing the server in `session/new`'s `mcpServers`. **Nothing has been run against `agy`.**

**Premise checked.** `grep -rn 'tools/list\|tools/call' crates/*/src` finds nothing: Uggla has no MCP *server*. `uggla-mcp` is a client for outside connectors; `uggla-mcp-kit` only has a mock server for tests. The workspace `rmcp` dependency already enables its `server` feature, so a server can be built on it.

**What to offer first** (thin wrappers over what Uggla already does, no new logic): remember/recall (`uggla-memory`), notes, tasks, pages. Each one calls the same repository or service function the native tool calls. Reads first; writes only after the approval path below is wired. The exact list is for the owner to pick.

**Transport.** Two options, **neither tested against agy 1.6.1** (in ACP, `mcpServers` entries are stdio (`command`, `args`, `env`) and optionally `http` or `sse`; which of these agy accepts is unknown until tried):
- *stdio sub-command* (`uggla mcp-serve --run <token>`): agy starts it. No open port; the token goes in `env`. Needs the Uggla binary on agy's machine, which is true for a local install.
- *loopback HTTP* on a random port, bound to `127.0.0.1`, bearer token in a header. Works if agy only accepts HTTP; needs the server running inside the Uggla process.
Recommendation: try stdio first, fall back to HTTP; decide by testing each against the real agy.

**Auth.** One token per harness run, minted when the turn starts, valid until the run ends or 30 minutes pass, bound to that run's person, bot and conversation. The server resolves the token to an `OrgScope` for that bot and nothing else. No long-lived or admin token is ever put in agy's environment.

**Policy.** Every `tools/call` goes through the path native tools use: policy engine, risk class, and `ApprovalService::request_approval` (as `chat::decide` does for agy's own tools), and the call blocks until a signed decision arrives. A refused or expired approval returns a tool error. agy cannot skip it because the tool body only runs after that check.

**Tests.** Mock: extend the mock agent to ask for `mcpServers`, run the real server in-process, call `tools/list` and `tools/call`, and assert a write without an approval is refused. Real agy (`UGGLA_TEST_REAL_AGY=1`): confirm agy lists and calls one read tool, per transport.
