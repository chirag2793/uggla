# Privacy policy

_Last updated: 2027-01-01. Describes this version of the repository; coding agents and chat apps work
differently in older releases._

Uggla is self-hosted software. You run it on your own computer or server. The Uggla project does
not run a service that your data passes through, has no user accounts, and cannot see what you do
in Uggla.

## What the Uggla project collects

Nothing. Uggla has no analytics, no usage tracking, no crash reporting and no telemetry sent to
the project. There is no "phone home" except the update check described below.

## Where your data is kept

What Uggla stores stays on the machine that runs it. Most of it is in the data folder:

- Windows app: `%LOCALAPPDATA%\Uggla` (folder access limited to your Windows user).
- Linux / server: the data directory you configure (see [running-the-server.md](running-the-server.md)).

| What | Encrypted on disk by Uggla |
|---|---|
| The database: chats, bots, memories, routines, runs, approvals, audit log | Yes (SQLCipher) |
| Saved logins and API keys in the vault | Yes (XChaCha20-Poly1305, inside the database) |
| The files in each bot's computer | **No** |
| The coding agents' folders in `~/.uggla` (next section) | **No** |

The audit log notes what kind of thing was done, by whom and when, with a fingerprint of the details. It does
not hold the text of your messages.

### What a coding agent leaves on your computer

Only if you let Antigravity, Claude Code or Codex answer chats. `~` is your home folder. Uggla's folders are open
only to your own user on Linux and macOS.

| Folder | What is in it |
|---|---|
| `~/.uggla/harness-state` | The models an agent offers, the one you chose, and until when Antigravity is paused. No messages and no account details. |
| `~/.uggla/harness-workspace` | Files an agent wrote while it worked. |
| `~/.uggla/claude-config` | Claude Code with an API key: its own settings and records. They can include the text of your chats. |
| `~/.uggla/codex-home` | Codex: its own settings, sign-in and records. They can include the text of your chats. |
| `~/.gemini/uggla-agy` | Antigravity: its settings and its record of each conversation. |
| `~/.claude`, `~/.claude.json`, and Claude's cache folder | Claude Code with your own sign-in. Uggla starts it so that it saves **no transcript**. It still keeps small files of its own there, for example about its sessions and its connections. |

Claude Code can save transcripts as plain text. By its own documentation it deletes them after 30 days unless
you change `cleanupPeriodDays`. How long the other agents keep their records is up to them.

## How long it is kept, and how to delete it

Uggla does not delete chats by age.

- **A chat:** deleting it in the app removes it from view. Its encrypted rows stay in the database.
- **Everything in Uggla:** delete the data folder. On Windows the uninstaller can do this for you ("Delete the
  application data", or `msiexec /x … DELETEAPPDATA=1` for the MSI).
- **What coding agents left:** delete `~/.uggla` and `~/.gemini/uggla-agy`. The uninstaller does not do this.
  Uggla makes the folders again when it needs them.
- **Claude Code's own files in `~/.claude`** also belong to your own use of Claude. Uggla never deletes them.
- **What a provider keeps** is deleted with that provider, not in Uggla.

## When Uggla contacts other services

Uggla sends data to a third party when a feature you set up or use needs it. Those services handle your data
under their own privacy policies.

| What | Sent to | What is sent | When |
|---|---|---|---|
| AI model | The model provider you configure (for example OpenAI, Anthropic, Google Gemini, DeepSeek, NVIDIA, or your own OpenAI-compatible server) | Your messages, the bot's instructions and the content the bot works with | Every time a bot answers or acts |
| Coding agents (Antigravity, Claude Code, Codex) | Google, Anthropic or OpenAI; see the next table | See the next table | Only if you choose that agent |
| Chat apps (Telegram, Slack, Discord) | The service you connect | What you and the bot write there, and approval cards if you switched them on (known keys are masked) | Only if you connect one; the server then also asks the service for new messages every few seconds |
| Web search | DuckDuckGo by default, or the search provider you configure (Brave, Tavily, Exa, You.com, Firecrawl) | The search query | When a bot searches the web |
| Bot computer browsing | The websites the bot visits | Normal web requests | When a bot browses; outbound access is filtered |
| Connectors (for example GitHub, Slack) | The service you connect | What the bot reads from or writes to it | Only for connectors you add and approve |
| Optional trace export | The OpenTelemetry endpoint you set in `UGGLA_OTLP_TRACES_ENDPOINT` | Run traces (metadata) | Only if you set it; off by default |
| Bot computer image | GitHub Container Registry (`ghcr.io`) | A normal image download | The first time a bot computer starts |
| Windows app update check | GitHub (`github.com/chirag2793/uggla` releases) | A normal download request (your IP address and a user agent are visible to GitHub, as with any download) | At start and every 6 hours |
| Server update notice | GitHub releases | Same as above | Only if you set `UGGLA_UPDATE_CHECK=on` |

### Coding agents

A coding agent is a program of its own that Uggla starts. It talks to its provider itself. Uggla gives it
your message, attached pictures, the bot's name and instructions and, in a new session, up to about 16,000
characters of the earlier chat. The agent also sends what its tools read and what they answer, such as files,
command output and the results of Uggla's tools.

| Agent | Goes to | Whose account |
|---|---|---|
| Antigravity | Google | Your own Google sign-in in `agy`, or the key or cloud project you set for it |
| Claude Code, API key | Anthropic | The Anthropic API key set for the server |
| Claude Code, your own sign-in (off by default) | Anthropic, or the cloud provider your `claude` is signed in to | The account you signed in to `claude` with |
| Codex | OpenAI | Your ChatGPT sign-in in Codex, or the OpenAI API key set for the server |

- **Your sign-in stays with the agent.** Uggla does not read, copy or store its tokens. The agent program
  itself reads them.
- **Claude Code with your own sign-in:** Uggla asks the program whether you are signed in. The answer also
  names your email and organization. Uggla does not store, log or show those. It keeps the kind of plan in
  memory, to show it on the card.
- **The program may send more by itself,** such as usage and error reports. That is between you and its maker.
  For Claude Code see [Anthropic's page on data usage](https://code.claude.com/docs/en/data-usage), which also
  says how long Anthropic keeps what it gets and whether it is used for training. That depends on your account.
- **An agent that is not shut in can read what you can** on your computer. [approvals.md](approvals.md) says
  when it asks first.

## On your own computer or on a shared server

- **Your own computer:** you run Uggla, and nobody else holds your data.
- **A server somebody else runs:** whoever runs it has the machine, its database and its keys. They can
  technically reach what you store there. Ask them how they handle it. Coding agents and chat apps are turned
  off in the hosted edition.

The Windows app installs only updates that are signed by the project and match their published
checksum.

## Children

Uggla is not directed at children and the project collects no personal data from anyone.

## Changes

Changes to this policy are made in this file, and its history is public in the repository.

## Contact

Questions about privacy: open an issue at <https://github.com/chirag2793/uggla/issues>. For
security issues, follow [SECURITY.md](../SECURITY.md) and report them privately.
