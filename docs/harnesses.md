# ACP harnesses (Antigravity and Claude Code)

Uggla can start a local agent program and talk to it over **ACP** (the Agent Client Protocol: JSON-RPC 2.0, one message per line on stdin and stdout). Antigravity is also in **Settings → Models → Model provider and key**, as "Antigravity (agy, your Google sign-in)": choosing it and clicking **Use Antigravity** signs in through `agy` if needed and makes chat answer with it. Saving any other provider there puts chat back on that provider. The **Harness** card above it shows the same state.

> **Status:** With a harness chosen, chat turns go to it, and each tool it asks to run shows up in the chat for **Approve once** or **Deny**. Checked end to end with agy 1.6.1. Claude Code has not been run yet.

## What Uggla never does

- It never reads, stores, logs or forwards a Google or Anthropic sign-in token, cookie or keyring entry. The harness program signs in by itself.
- It never mixes anything into the protocol stream. `stdout` carries only JSON-RPC; `stderr` goes to debug logs.
- It never lets the agent use Uggla's own files or terminals through ACP: the handshake declares `fs` and `terminal` as unsupported, so `agy` uses its own tools here (each asking first). The bot's sandbox computer reaches it only through the MCP tools below, each write needing an approval.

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
- **When the bot changes.** Each pooled session remembers a hash of the prompt it was opened with. If the bot is renamed or its instructions edited, the next turn opens a **new** `agy` session and stops the old one, and the earlier messages are sent again as for any new session (up to a size cap). agy's own memory of the old session (for example files it read) is **lost**. Tested against agy 1.6.1: it does accept `session/resume` and `session/load` with the same `_meta`, but a resume **adds** the new text to the old one instead of replacing it (after changing "say MOO" to "say OINK" a reply carried both), so a changed prompt would pile up. Uggla therefore opens a new session. Prewarming a real conversation uses the same prompt, so the first turn reuses that session.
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
- **Against the installed `agy`:** set `UGGLA_TEST_REAL_AGY=1`. `real_agy_speaks_acp` runs only the handshake. `real_agy_answers_as_the_named_bot` opens one session with a "Pip the Owl … end every reply with HOOT" system prompt and checks the reply has both. Both pass against agy 1.6.1.
- The mock agent returns, as its session id, the text it received in `_meta`, so the mock tests can see exactly what `session/new` carried (and that `None` sends no `_meta`). `a_changed_bot_prompt_opens_a_new_session_…` covers reuse and replacement.

## Uggla's own tools for agy, over MCP

agy runs its own loop and tools. Uggla only offers it extra tools, served from the Uggla server itself over HTTP (`harness/mcp_http.rs`, route `POST /v1/harness/mcp`). No second process, so there is nothing to call back into.

**What is offered** (`harness/mcp_tools.rs`). Each tool calls what Uggla already does (the same functions the web API and Uggla's own loop use):

| Tool | Does | Needs a card |
|---|---|---|
| `bots_list`, `groups_list` | what bots and groups exist | no |
| `skills_list`, `skill_read` | the skills the owner allowed for this bot (checked against their pinned digest). The text is outside content, so reading it marks the run tainted | no |
| `memory_recall` | what the bot remembers | no |
| `memory_remember` | saves a fact (a fact from a tainted run still waits for the owner) | **yes** |
| `bot_create` | a new bot owned by the person | **yes** |
| `group_create` | a group of existing bots (by name or id, lead first) | **yes** |
| `computer_read_file` | a file in the bot's own computer | no |
| `computer_write_file`, `computer_shell` | write a file or run a command there | **yes** (a command is held to the `irreversible` class) |

The bot's computer is the sandbox Uggla's loop uses, with the bot's own limits on where it may connect. Its output is outside content: it comes back wrapped as untrusted and marks the run tainted. Where the server has no sandbox, the computer tools answer that it is not enabled. Nothing is offered for grants, policy, secrets or sign-in, and `agy` cannot change who may do what. Every action is done as the person the run is for. Notes, tasks and pages are **not** offered.

A write is checked before it asks: a group with a bot that does not exist, or a call without its required argument, is refused with no card.

**Tested against agy 1.6.1** (throwaway server and the real `agy`, not mocks):
- `mcpCapabilities.http` is true, and agy connects to an HTTP MCP server given in `session/new`'s `mcpServers` (`{"type":"http","name","url","headers":[{"name","value"}]}`).
- It sends the configured `Authorization` header on every request (`initialize`, `tools/list`, `tools/call`).
- `session/resume` with a different `mcpServers` list swaps the header: the next tool call carried the new token. agy also renames the server to `uggla_<hash>` after a resume.
- agy asks for permission before an MCP tool (kind `execute`, title "MCP Tool …").
- agy reads each tool's description from `~/.gemini/uggla-agy/mcp/<server>/<tool>.json` before using it; Uggla lets reads there through without a card (same path rules as the workspace: absolute, links and `..` resolved, no content).

**Per-run token.** A session lives across a conversation's turns, but each turn is a new run. At the start of every turn Uggla mints a token for that run (`RunTokens`: only a hash is kept; scoped to run, bot and conversation; 45 minutes at most), then `session/resume`s the agy session with the endpoint and that token. The token is revoked when the turn ends, however it ends, and is checked again on every call. The web app's token does not open this endpoint, and this endpoint's tokens open nothing else. If the resume fails the turn goes on without the tools.

**Approvals.** A write is held in `mcp_server::dispatch` until a person approves it, asked again on every call, through the same signed-approval path `chat::decide` uses (`chat::request_decision`). The card shows exactly what would happen (the fact, the bot and its instructions, the group's members, the command, or the file path and content). agy's own permission request for these tools is let through without a second card, because the server enforces the rule itself; a request for any other server or tool still asks. A refused, expired or stopped approval returns a tool error and the tool never runs.

**Tests.** `tests/harness_mcp_http.rs` (real router, approvals answered through the real decide route): no token, a made-up token and the web token get 401; a run's token stops working when the run ends; `initialize`, `tools/list`, unknown tool; reads need no card; a bot is made only after approval and not when refused, owned by the person; a group is made from names after approval and a doomed one asks nothing; an allowed skill is listed and reading it taints the run; the computer is refused where there is no sandbox; a write opens an approval card, saves nothing while it is open, and is refused when the run is stopped. Unit tests cover which agy permission requests count as Uggla's own tools. `harness_acp.rs` covers `resume_session` against the mock. By hand on a scratch server with the real agy and a Docker computer: bots, groups and skills were listed with no card; two bots and a group were made with one card each; a command ran in the bot's sandbox (as `nobody`), a file was written and read back, with a card for the command and the write; a fact was saved only after approving its card; a denied fact was not saved and agy said so; a recall in a new conversation returned it with no card; changing the bot's instructions changed the next reply in the same conversation.

**Slow approvals.** A write waits for the person inside the tool call. Tried with the real agy: waits of 90 s and 150 s both completed and saved the fact (not tried beyond that; the card itself expires after 15 minutes). A harness turn keeps the run's lease (`api::keep_lease`, as Uggla's own loop does) for as long as it runs. Without it, a turn that ran more than 30 s could be taken over by the recovery pass and answered by Uggla's own model; a slow approval hit that once on the scratch server. If an approval arrives after the run has ended, the tool does not run.

**Not tested.** Waits longer than 150 s; a skill with real content through `agy` (skills are covered by the integration test only); the Claude Code harness is not given these tools.
