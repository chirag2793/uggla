# Harnesses (Antigravity, Claude Code and Codex)

Uggla can start a local agent program and talk to it over **ACP** (the Agent Client Protocol: JSON-RPC 2.0, one message per line on stdin and stdout). Antigravity is also in **Settings → Models → Model provider and key**, as "Antigravity (agy, your Google sign-in)": choosing it and clicking **Use Antigravity** signs in through `agy` if needed and makes chat answer with it. Saving any other provider there puts chat back on that provider. The **Harness** card above it, also under **Settings → Models**, shows the same state.

> **Status:** With a harness chosen, chat turns go to it, and each tool it asks to run shows up in the chat for **Approve once** or **Deny**. Checked end to end with agy 1.6.1. The real Claude Code adapter (0.119.2) and the real Codex (0.180.0) have each started, spoken the protocol and opened a session inside the confinement below, but no model has answered through them yet: that needs an API key. Claude Code with your own sign-in has been tried only against a stand-in for Anthropic's API.

## What Uggla never does

- It never reads, stores, logs or forwards a Google or Anthropic sign-in token, cookie or keyring entry. The harness program signs in by itself.
- It never mixes anything into the protocol stream. `stdout` carries only JSON-RPC; `stderr` goes to debug logs.
- It never lets the agent use Uggla's own files or terminals through ACP: the handshake declares `fs` and `terminal` as unsupported, so `agy` uses its own tools here (each asking first). The bot's sandbox computer reaches it only through the MCP tools below, where [the level](#how-freely-a-bot-works-perch-glide-soar) decides what needs an approval.

## Shut in by the operating system

**Antigravity runs beside Uggla, not shut in.** So does Claude Code [with your own sign-in](#with-your-own-sign-in).
Antigravity uses your own sign-in, and it works on the bot's
computer through Uggla's tools (below), the way Uggla's own loop does. With `UGGLA_SANDBOX` set it is
told to do the bot's work there and to use its own shell only for something you want on your own
computer. Its own tools have your rights on this computer: a command you approve can read and change
what you can, Uggla's database included. The approval is the guard, so read the card. At **Soar** (below)
there is none.
`UGGLA_HARNESS_CONFINE=required` shuts it in like the others.

Claude Code with an API key and Codex are shut in. Asking before each tool is the first guard. The second is that the
whole harness program runs inside the operating system's own sandbox (`harness/confine.rs`), so a command that was approved
by mistake, or a tool that never asked, still cannot read your SSH keys or Uggla's database.

| Host | How | What the program sees |
|---|---|---|
| Linux | `bwrap` (install the `bubblewrap` package) | The system read-only, an empty home folder with only the harness's own folders put back, its own process list, no `/run` (so no Docker socket and no session bus) |
| macOS | `sandbox-exec` | The same rules for files. Written from the documentation and unit-tested as text; **not run on a Mac yet** |
| Windows | nothing | Only the environment is cleaned |

`UGGLA_HARNESS_CONFINE` is `required` (the default on Linux and macOS: a harness that cannot be shut
in is not started, and its card says why), `auto` (the default on Windows, which has nothing to use:
confine where the host can) or `off` (the default for Antigravity). A value you set counts for all of
them. Claude Code with your own sign-in can't be shut in, so there any value but `off` keeps it from starting. A shared server starts no harness at all. In every mode the server's own
keys and tokens are removed from the program's environment.

Uggla's database is hidden wherever `UGGLA_DB_PATH` puts it: its whole folder, or, where that folder
holds something the program needs, the database and every file beside it whose name begins with the
same word (`uggla.db-wal`, `uggla.credentials.json`, …). So give it a folder of its own.

What it does not do:

- **The network stays open.** The program must reach its model provider. A harness that was talked
  into it can still send out what it can read, which is the workspace and its own folders.
- With no session bus, a sign-in that `agy` keeps in a desktop keyring is not found. Letting it
  reach the bus would show it every password in the keyring, so on Linux an `agy` you shut in needs a
  sign-in of its own, once. **Sign in** in the app shows the command to run in a terminal; `agy` then
  prints a link and asks for the code.
- Codex on macOS applies its own Seatbelt profile to commands, which cannot be nested, so there the
  outer one is left off.

## How freely a bot works: Perch, Glide, Soar

For everyday use, [approvals.md](approvals.md) says what asks and what each answer covers.

Next to the harness's name in the message box. It is kept per bot and counts in every conversation, also when
a model answers instead of a harness (what it covers then is in [approvals.md](approvals.md#how-freely-a-bot-works)), and a change takes effect at once, also in the middle of a reply (a card already on screen
still waits).

| | Commands and files in the bot's computer | Commands and files on your computer |
|---|---|---|
| **Perch** | asks | asks |
| **Glide** (the default) | goes ahead, as in Uggla's own loop | asks |
| **Soar** (confirmed once when chosen) | goes ahead | goes ahead |

These keep their own rules at every level:

- saving a memory, making a bot or a group
- `tool_call`: connectors, and browser steps that submit, send, spend or delete
- a command that could reach a sign-in kept in the bot's computer
- a tool of another MCP server that `agy` or Claude Code has from your own settings, such as your browser

What goes ahead without a card is in the audit log as `approval.not_asked`; if that cannot be written, it
asks. A level that cannot be read counts as Perch. No tool of a bot changes the level.
(`uggla-runtime/src/flight.rs`, `harness/flight.rs`, `GET` and `PUT /v1/bots/{id}/flight`.)

## Antigravity (`agy`)

- **Install:** install the Antigravity CLI. Uggla looks for it in this order: `UGGLA_AGY_BIN`, `AGY_BIN`, `PATH`, `~/.local/bin/agy`. If one of the two variables names something that cannot be run, the card says so and nothing else is started in its place.
- **How Uggla starts it:** `agy acp --app-data-dir uggla-agy`.
  - ACP is a subcommand; `agy --acp` exits with "flags provided but not defined".
  - `--app-data-dir` takes a name under `~/.gemini` (an absolute path is refused). Uggla's conversations and settings are kept in `~/.gemini/uggla-agy`, apart from your own `agy` history. Your sign-in carries over.
- **Checking the card:** the card runs only the ACP `initialize` handshake. It never opens a session, because `agy` saves every session (about 400 KB) to the person's history, and it never starts a sign-in on its own. So **Ready** means "installed and speaks ACP", not "signed in".
- **Sign in:** this calls ACP `authenticate`, using a method `agy` advertises:
  - Locally it uses `oauth-personal`, your own Google account. When you are already signed in, `agy` answers at once with your plan (for example "Google AI Pro · Trial"), and the card shows it.
  - `ANTIGRAVITY_ACP_AUTH_METHOD` picks another way: `oauth-personal`, `oauth-business`, `gemini-api-key` or `agent-platform` (which also gets `GOOGLE_CLOUD_PROJECT` and `GOOGLE_CLOUD_LOCATION`). `agy` has to offer it. With `gemini-api-key` or `agent-platform`, Uggla signs in each time it starts `agy`, since nobody is needed for it. An answer that only says you are signed in already counts as signed in.
  - The flow for someone who is signed out has not been tested yet.
- **Sessions:** `session/new` needs an absolute `cwd`. Without one, Uggla uses its own folder, `~/.uggla/harness-workspace` (readable only by you), never the shared temp folder or the server's working directory. A session that fails with "authentication required" turns the card to **Signed out**.

### When Google refuses it

`agy` goes on asking by itself when Google refuses it, which can get an account blocked. So Uggla ends it at once when

- it reports `API error (attempt N)`, a 403 or `PERMISSION_DENIED`;
- it reports a limit (429, `RESOURCE_EXHAUSTED`) for the second time in a row without saying when it ends, or one that ends later than Uggla waits (see **Out of quota** below).

It is then not started for 60 seconds. That is kept in `~/.uggla/harness-state`, so restarting the server does not shorten it. A limit that is over soon is still waited for. Uggla looks for this in `agy`'s errors, its log and its own notices, not in what it answers; only an answer with a line that begins with `API error (attempt N)` is taken for the notice.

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
- Each conversation keeps one `agy` session. A new session (after a restart, for example) is given the earlier messages (about 16,000 characters) so it can follow on.
- **Who the bot is.** The conversation's bot reaches the harness as a real system prompt, not as text in the person's message. `session/new` carries it in `_meta.antigravity.systemPrompt.append` (agy 1.6.1 accepts this; the person's message reaches agy unchanged). The text is built in `chat.rs` (`bot_system_text`): "You are answering as "{name}", a bot in Uggla", that its working folder is Uggla's harness workspace, that Uggla asks the person to approve risky tools, then the bot's own instructions (its system prompt, role and group note, from `bot_system_prompt`). It names no tool agy lacks, and it carries none of Uggla's model-loop prompt or tool schemas: agy keeps running its own loop and tools. With no prompt (`None`) no `_meta` is sent.
- **When the bot changes.** Each pooled session remembers a hash of the prompt it was opened with. If the bot is renamed or its instructions edited, the next turn opens a **new** `agy` session and stops the old one, and the earlier messages are sent again as for any new session (up to a size cap). agy's own memory of the old session (for example files it read) is **lost**. Tested against agy 1.6.1: it does accept `session/resume` and `session/load` with the same `_meta`, but a resume **adds** the new text to the old one instead of replacing it (after changing "say MOO" to "say OINK" a reply carried both), so a changed prompt would pile up. Uggla therefore opens a new session. Prewarming a real conversation uses the same prompt, so the first turn reuses that session.
- **Stop** sends `session/cancel`, also while an approval card is open. If the harness has not stopped within 2.5 seconds, or something it started during the turn is still running then, Uggla ends the harness with every process it started: with the sandbox its whole process list ends, without it Uggla finds the processes by their group, their parents and a mark in their environment. On macOS without the sandbox, a command that left its group and lost its parent is not found; on Windows only the program itself is ended. The next message starts a new session with the conversation so far.
- **A request that was stopped or failed is not started again.** The next message goes to the harness as the only new one. The request before it is handed over as part of the conversation, marked as stopped or failed, so "try again" still works.
- **When the harness dies,** also when only the coding agent inside its adapter does, the turn fails and says so. The next message starts it again with the conversation so far. If it died between two turns, nothing is lost: the message gets a new one.
- **Idle programs** end after 5 minutes without a turn, and all of them end with the server. The harness's own memory of the conversation (files it read, for example) goes with them; the messages are given to it again.
- **Model.** Settings → Models → Harness offers the models and reasoning efforts the harness listed in its last session, for Antigravity and Claude Code; before the first message there is nothing to choose yet, except for Claude Code with your own sign-in, which lists them at once. A chosen effort is left out with a model that does not have it, and a model that is no longer offered gives way to the harness's own. Choosing one applies to every conversation from its next message, in a new session given the earlier messages. The list and the choice are kept in `~/.uggla/harness-state`, so they outlive a restart.
- **Pictures** attached to a message (PNG, JPEG, GIF, WebP; the newest eight) are sent with it, if the harness takes pictures. Other files are only named.
- Background tasks and routines still run on Uggla's own model: they rely on Uggla's tools.
- The composer shows the harness's name in place of the model. **Settings → Models → Harness → Stop using** puts chat back on Uggla's own model and stops `agy`.
- **A message sent while it is still answering** goes into the running turn when the harness can take it. If it refuses, the message gets a turn of its own afterwards, so none is lost.
- **Out of quota.** When the harness says its quota is used up and when it comes back ("Resets in 12m"), the turn waits and tries again, at most three times and at most `UGGLA_HARNESS_MAX_QUOTA_WAIT_SECS` each. A longer wait ends the turn and says when to come back.
- **Rate limits.** When a limit names no end, or is still there after three waits, the turn ends and says so.
- **Usage** is on **Usage & Limits**: input, output and cached tokens of each turn as the harness reports them, once per turn, also for a turn that failed or was stopped. Claude Code also reports a cost in dollars, which is left out when a plan pays. It is shown as reported, not converted, and **counts towards no budget in euros**. A turn the harness reports nothing for is not listed; Codex's usage is not read yet.

## Claude Code

There are two ways. Without a setting it is the first.

| | With an API key (the default) | With your own sign-in |
|---|---|---|
| Turned on by | `ANTHROPIC_API_KEY` for the Uggla server | `UGGLA_CLAUDE_OWN_LOGIN=1` for the Uggla server |
| What Uggla starts | the ACP adapter, which starts `claude` | the installed `claude` itself |
| Whose account | the key's | the one you signed in to `claude` with |
| Shut in | yes, on Linux and macOS | **no** |
| Your `claude` login | neither read nor used | used by `claude`, never read by Uggla |

### With an API key

- **No sign-in here:** there is no **Sign in** button, and a `claude` that is signed in on the same computer still needs a key. The adapter is built on Anthropic's Agent SDK, which is for API keys.
- **Setup:** set `ANTHROPIC_API_KEY` for the Uggla server, then install the `claude` CLI and the ACP adapter:
  ```bash
  npm install -g @anthropic-ai/claude-code @agentclientprotocol/claude-agent-acp
  ```
- **Where it looks:** for the adapter `UGGLA_CLAUDE_ACP_BIN`, `PATH`, `~/.local/bin/claude-agent-acp`; for the CLI `CLAUDE_CODE_EXECUTABLE`, `PATH`, `~/.local/bin/claude`, `~/.claude/local/claude`. The adapter needs Node.js, which is also looked for beside it and where nvm, Volta and Homebrew put it. If a variable names something that cannot be run, the card says so. When the adapter finds the CLI too old, its own message is shown.
- **It asks first:** before the first message Uggla makes sure the session is in the permission mode `default`, which asks before edits and commands, and ends the turn if it cannot be put there. The `auto` mode is turned off in the managed settings.
- **The key is refused:** the chat says to check `ANTHROPIC_API_KEY`. Set a valid one for the Uggla server and restart it.
- **Strictest settings:** each session is opened with managed settings, the layer nothing in a project or in your own Claude settings can undo. Only managed hooks run (`allowManagedHooksOnly`), only managed permission rules count, and skipping permissions is disabled. Your own Claude settings are not read; it uses a folder of Uggla's own, `~/.uggla/claude-config`.
- **Checked:** the real adapter 0.119.2 opens a session with these settings inside the confinement, and 0.118.1 lists its models and efforts there and takes a choice of both. Not checked: a real answer, or that a project hook is in fact refused.

### With your own sign-in

**Off by default, and it stays off until Anthropic has confirmed that it may be used this way.** That is an open question, not a settled one. Decide for yourself whether to turn it on.

1. Set `UGGLA_CLAUDE_OWN_LOGIN=1` for the Uggla server and restart it. Only `1`, `true`, `yes` and `on` count.
2. The card under **Settings → Models → Harness** shows three steps. **Install:** `npm install -g @anthropic-ai/claude-code`. The adapter is not needed.
3. **Sign in:** run `claude auth login` in your own terminal, as the same user that runs Uggla. Uggla never starts it, and has no button for it.
4. **Ready:** press **Check again**, then **Use**.

**What it costs.** It uses your own Claude account and its limits. If you signed in with Console or an API key, Anthropic bills you per use. Uggla refuses no kind of sign-in. With a plan, the dollars Claude Code names are only what the work would have cost with a key, so Uggla does not show them. It shows the tokens.

**What unconfined means.** Claude Code has to reach its own sign-in, so it runs beside Uggla, not shut in. Its tools have your full rights on this computer. A command you approve can read and change what you can: your SSH keys, your browser profile, Uggla's database. The approval is the only guard, and at **Soar** there is none for commands and files. If `UGGLA_HARNESS_CONFINE` is set to anything but `off`, Uggla does not start it, and the card says why. It never runs less shut in than you asked for.

**What Uggla does**

- **The program is not changed.** Uggla starts the `claude` you installed and exchanges JSON lines with it (`--input-format stream-json`). `harness/claude_cli.rs` translates them.
- **The sign-in is looked at, not touched.** `claude auth status --json` is asked, and only `loggedIn`, `authMethod`, `apiProvider` and `subscriptionType` are read. Email and organization are not kept, logged or returned, and are taken out of error texts.
- **No key of the server goes along.** Its environment is cleaned as for every harness. `ANTHROPIC_API_KEY` and the like are not passed on, so they can't replace your sign-in. Neither is `CLAUDE_CONFIG_DIR`: if you moved Claude's folder, the card says you are signed out.
- **Every tool asks Uggla.** Uggla registers a hook that answers "ask" for each tool, so neither Claude's own list of harmless commands nor an allow rule skips the question. A version that does not confirm the hook is not used. If a tool ran without a question, the turn fails and the program is ended. What Uggla can't read or doesn't know is refused.
- **Your own Claude setup does not count here.** Your and the project's settings, allow rules, hooks, MCP servers, slash commands and memory files are not loaded. Skipping permissions and the `auto` mode are switched off.
- **The token for Uggla's tools** goes over the pipe, not on the command line.
- **Uggla asks it to save no transcript.** What it leaves behind anyway is in [privacy.md](privacy.md#what-a-coding-agent-leaves-on-your-computer).

**Gaps to know about**

- Settings your organization manages on the computer still count. A hook command in them runs without asking Uggla.
- `@path` in a message does not attach the file. Claude reads it with a tool, which asks.
- Commands in the background are off, so a long command holds up the answer.

**Checked:** `claude` 2.1.358 on Linux, without network and against a stand-in for Anthropic's API: the handshake, the hook, a helper's own command, Uggla's tools, models and efforts, Stop, a message sent meanwhile, and a refused key. **Not checked:** a real answer, any real sign-in, a real plan's limit, and macOS or Windows. The shapes of the limit notice and of `subscriptionType` come from the types in `@anthropic-ai/claude-agent-sdk` 0.3.358.

## Codex

- **How Uggla talks to it:** `codex app-server`, which has a protocol of its own. `harness/codex.rs` translates it, so chat, approvals and Stop work the same as for the others.
- **Setup:** install the `codex` CLI, or set `UGGLA_CODEX_BIN`. Sign in with your own ChatGPT account through Codex's own page, or set `OPENAI_API_KEY`. A key is kept in memory only.
- **Asks first:** every conversation starts with approval policy `untrusted` and the `workspace-write` sandbox without network. Each request becomes a card and is only ever accepted once.
- **Its own home folder:** `~/.uggla/codex-home`, so your own Codex settings, rules and plugins do not apply here, and signing in there is separate.
- **Checked:** the real Codex 0.180.0 opens a thread inside the confinement. Not checked: a real answer.

## Shared server mode

On a hosted server (`Edition::Hosted`) harnesses are turned off, with or without an API key. A harness runs on the server itself, and its network stays open, so it could reach the cloud's metadata service and other internal services. They can come back there once a harness runs inside a bot's computer.

## Endpoints

- **`GET /v1/settings/harnesses`:** lists each harness with its status: `not_installed`, `unauthenticated`, `ready`, `in_use` or `error`. It also gives the plan from the last sign-in and the models from the last session. Listing changes nothing: it does not pick a harness.
- **`POST /v1/settings/harnesses/select`:** makes a ready harness the active one, and stops the sessions of the others.
- **`GET /v1/settings/harnesses/active`:** which harness answers chat, if any. Starts nothing.
- **`DELETE /v1/settings/harnesses/active`:** stops using the harness; chat goes back to Uggla's own model.
- **`POST /v1/settings/harnesses/{id}/login`:** signs in through ACP `authenticate`. Claude Code refuses. `sign_in_command` in the list is what the person runs instead.
- **`PUT /v1/settings/harnesses/{id}/model`:** `{"model","effort"}`, each optional; one left out goes back to the harness's own. For Antigravity and Claude Code.
- **`POST /v1/settings/harnesses/{id}/prewarm`:** starts a session for a conversation, or reuses its existing one.

The active harness is kept in memory for the whole server, like the model settings. It resets when the server restarts, and chat then goes back to Uggla's own model.

## Tests

- **Claude Code with your own sign-in:** `cargo test -p uggla-agent --test harness_own_login` runs the real adapter with a fake `claude`.
- **Lifecycle:** `cargo test -p uggla-agent --test harness_lifecycle` runs a fake agent that crashes, hangs, leaves processes behind, is refused by its provider and reports usage, as Claude Code and as Antigravity. The real programs were not run for these.
- **Everyday run:** `cargo test -p uggla-agent --test harness_acp` uses a mock agent that answers with the messages recorded from `agy acp`, including a permission request that is allowed, refused and left unanswered.
- **Against the installed `agy`:** set `UGGLA_TEST_REAL_AGY=1`. `real_agy_speaks_acp` runs only the handshake. `real_agy_answers_as_the_named_bot` opens one session with a "Pip the Owl … end every reply with HOOT" system prompt and checks the reply has both. Both pass against agy 1.6.1.
- The mock agent returns, as its session id, the text it received in `_meta`, so the mock tests can see exactly what `session/new` carried (and that `None` sends no `_meta`). `a_changed_bot_prompt_opens_a_new_session_…` covers reuse and replacement.

## Uggla's own tools for the harness, over MCP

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
| `computer_write_file`, `computer_shell` | write a file or run a command there | at **Perch**, and when it could reach a sign-in (a command is held to the `irreversible` class) |

The bot's computer is the sandbox Uggla's loop uses, with the bot's own limits on where it may connect. Its output is outside content: it comes back wrapped as untrusted and marks the run tainted. Where the server has no sandbox, the computer tools answer that it is not enabled. Nothing is offered for grants, policy, secrets or sign-in, and `agy` cannot change who may do what. Every action is done as the person the run is for. Notes, tasks and pages are **not** offered.

**Everything else is looked up.** The browser of the bot's computer and your connectors can come to a hundred tools. Listing them all would fill the harness's context, so three small tools find them:

| Tool | Does |
|---|---|
| `tool_search` | finds tools by what they do |
| `tool_describe` | the arguments of one tool |
| `tool_call` | runs it |

`tool_call` decides nothing new. The tool it names goes through the same policy, connector grants and approvals as when Uggla's own loop calls it, and its result is outside content. Browser screenshots come back as text only.

A write is checked before it asks: a group with a bot that does not exist, or a call without its required argument, is refused with no card.

**Tested against agy 1.6.1** (throwaway server and the real `agy`, not mocks):
- `mcpCapabilities.http` is true, and agy connects to an HTTP MCP server given in `session/new`'s `mcpServers` (`{"type":"http","name","url","headers":[{"name","value"}]}`).
- It sends the configured `Authorization` header on every request (`initialize`, `tools/list`, `tools/call`).
- `session/resume` with a different `mcpServers` list swaps the header: the next tool call carried the new token. agy also renames the server to `uggla_<hash>` after a resume.
- agy asks for permission before an MCP tool (kind `execute`, title "MCP Tool …").
- agy reads each tool's description from `~/.gemini/uggla-agy/mcp/<server>/<tool>.json` before using it; Uggla lets reads there through without a card (same path rules as the workspace: absolute, links and `..` resolved, no content).

**Per-run token.** A session lives across a conversation's turns, but each turn is a new run. At the start of every turn Uggla mints a token for that run (`RunTokens`: only a hash is kept; scoped to run, bot and conversation; 45 minutes at most), then `session/resume`s the agy session with the endpoint and that token. The token is revoked when the turn ends, however it ends, and is checked again on every call. The web app's token does not open this endpoint, and this endpoint's tokens open nothing else. If the resume fails the turn goes on without the tools.

**Approvals.** A write that needs a card is held in `mcp_server::dispatch` until a person approves it, asked again on every call, through the same signed-approval path `chat::decide` uses (`chat::request_decision`). The card shows exactly what would happen (the fact, the bot and its instructions, the group's members, the command, or the file path and content). agy's own permission request for these tools is let through without a second card, because the server enforces the rule itself; a request for any other server or tool still asks. A refused, expired or stopped approval returns a tool error and the tool never runs.

**Tests.** `tests/harness_mcp_http.rs` (real router, approvals answered through the real decide route): no token, a made-up token and the web token get 401; a run's token stops working when the run ends; `initialize`, `tools/list`, unknown tool; reads need no card; a bot is made only after approval and not when refused, owned by the person; a group is made from names after approval and a doomed one asks nothing; an allowed skill is listed and reading it taints the run; the computer is refused where there is no sandbox; a write opens an approval card, saves nothing while it is open, and is refused when the run is stopped. Unit tests cover which agy permission requests count as Uggla's own tools. `harness_acp.rs` covers `resume_session` against the mock. By hand on a scratch server with the real agy and a Docker computer: bots, groups and skills were listed with no card; two bots and a group were made with one card each; a command ran in the bot's sandbox (as `nobody`), a file was written and read back, with a card for the command and the write; a fact was saved only after approving its card; a denied fact was not saved and agy said so; a recall in a new conversation returned it with no card; changing the bot's instructions changed the next reply in the same conversation.

**Slow approvals.** A write waits for the person inside the tool call. Tried with the real agy: waits of 90 s and 150 s both completed and saved the fact (not tried beyond that; the card itself expires after 15 minutes). A harness turn keeps the run's lease (`api::keep_lease`, as Uggla's own loop does) for as long as it runs. Without it, a turn that ran more than 30 s could be taken over by the recovery pass and answered by Uggla's own model; a slow approval hit that once on the scratch server. If an approval arrives after the run has ended, the tool does not run.

**Not tested.** Waits longer than 150 s; a skill with real content through `agy` (skills are covered by the integration test only). The lookup tools are covered by the integration tests with a mock connector, not by a real harness.
