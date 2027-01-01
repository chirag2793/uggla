# Threat model: chat apps and coding agents

Covers the Telegram, Slack and Discord relays (`crates/uggla-agent/src/automation/relay/`) and the
coding agents that answer chat (`crates/uggla-harness/` and `crates/uggla-agent/src/harness/`).

## Chat apps

The chat service, everyone who can write to the bot there, and whoever holds the owner's phone are
outside the trust boundary.

| Threat | Mitigation | Evidence |
| --- | --- | --- |
| Somebody else writes to the bot | Only the person who sent the one-time code, in that direct chat, is answered. The code has 10 characters, works once and for 15 minutes. Slack and Discord also need the owner's member id. | `crates/uggla-agent/tests/chat_relay.rs` |
| A forwarded message carries instructions | It is stored as tainted, wrapped as untrusted, and starts nothing by itself. Writes in a tainted run ask first, and a new run in a conversation that has untrusted content starts tainted. | same, `tests/approval_promises.rs` |
| A stolen, unlocked phone approves things | Approving from chat is off by default, is for one action once, and never covers spending, secrets or deleting. | same |
| The saved token is sent to another server | A changed API address needs the token again. Addresses must be `https`, or `http` on this computer. | same |
| The token shows up in an error | Errors are shown without it. | same |
| Keys in a card reach the chat service | Card summaries are masked. | same |

**Accepted:** the chat service sees what the owner and the bot write there. A message can be lost if the
server stops between reading and storing it.

## Coding agents

The program is trusted to speak its protocol, not to behave: it runs a model that reads untrusted text.

| Threat | Mitigation | Evidence |
| --- | --- | --- |
| It reads SSH keys, the browser profile or Uggla's database | Claude Code with an API key and Codex start in the operating system's sandbox with an empty home folder. Claude Code with the owner's own sign-in does not (see below). Antigravity does not by default: `agy` is set to ask before every tool, and each request becomes an approval. | tests in `crates/uggla-harness/src/confine.rs` |
| It takes the server's keys from its environment | They are removed in every mode. | same |
| It starts something outside its sandbox through a system service | In that sandbox there is no `/run`: no Docker socket, no session bus. | same |
| A hook or saved rule in a project skips the approval (Claude Code) | Managed settings allow only managed hooks and rules. | `crates/uggla-harness/src/claude_code.rs` |
| Claude Code with the owner's sign-in runs a tool without asking | A hook makes every tool ask, and a version that does not confirm it is not used. Settings, hooks and MCP servers of the owner or a project are not loaded. Unknown tools are refused. A tool that ran unasked ends the program. | `crates/uggla-harness/src/claude_cli.rs`, `crates/uggla-agent/tests/harness_own_login.rs` |
| The owner's Claude account leaks through Uggla | Uggla never opens the credential files or starts the sign-in. Of `claude auth status` it reads four fields; email and organization are not kept, returned or logged. | same |
| Another program reads the run's token from the command line | The token and the bot's instructions go over the pipe. | same |
| It reaches a tool it should not through `tool_call` | The named tool goes through the same policy, grants and approvals as in Uggla's own loop. | `crates/uggla-agent/tests/harness_mcp_http.rs` |

**Accepted:** the network is open to it, so it can send out what it can read. On Windows only
the environment is cleaned, unless `UGGLA_HARNESS_CONFINE=required` turns coding agents off there. On
Linux and macOS one that cannot be shut in is not started, unless the person sets it to `auto` or
`off`. A shared server starts none.

**Accepted:** Antigravity runs beside Uggla with the owner's rights, because it needs the owner's own
sign-in and works on the bot's computer through Uggla's tools. A command the owner approves, or a tool
`agy` runs without asking, can reach what the owner can, Uggla's database included.
`UGGLA_HARNESS_CONFINE=required` shuts it in.

**Accepted, only with `UGGLA_CLAUDE_OWN_LOGIN` (off by default):** Claude Code runs beside Uggla with the
owner's rights, because it has to reach the owner's own sign-in. A command the owner approves can reach what
the owner can, Uggla's database included. It does not start when `UGGLA_HARNESS_CONFINE` asks for shutting it
in, nor on a shared server. A hook command in settings that an organization manages on the computer runs
without asking Uggla. Uggla trusts the program's word that the hook is in place; its check for a tool that ran
unasked comes after the tool.

**Accepted, by the owner's choice per bot (Soar):** its coding agent runs commands and changes files on
the owner's computer without asking, also after it read untrusted content. Something it reads can then
make it do harm with the owner's rights. It is off
by default, needs a confirmation that says so, and each such step is in the audit log. Sends, spending,
connector writes and other MCP servers' tools still ask, but a command can reach the network by itself.
When a model answers instead, the same level lets it read, change and delete files without asking only in the
folders the owner shared with the bot.
Evidence: `crates/uggla-runtime/src/flight.rs`, `crates/uggla-agent/src/harness/flight.rs`,
`crates/uggla-agent/tests/harness_turn.rs`, `crates/uggla-agent/tests/approval_promises.rs`.

**Exception to principle II of the constitution (Soar)**

- **What:** a run that read untrusted content may run commands and change files on the owner's computer
  without asking.
- **Owner:** Chirag Panchal
- **Rationale:** the owner chooses it for each bot, after a warning, to work without a card for every
  command. No other level does this.
- **Expiry:** none. The owner decided on 2027-01-01 that this is a standing exception.
