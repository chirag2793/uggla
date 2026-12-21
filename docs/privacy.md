# Privacy policy

_Last updated: 2026-12-21. Applies to Uggla 0.1.0-beta.3 and later._

Uggla is self-hosted software. You run it on your own computer or server. The Uggla project does
not run a service that your data passes through, has no user accounts, and cannot see what you do
in Uggla.

## What the Uggla project collects

Nothing. Uggla has no analytics, no usage tracking, no crash reporting and no telemetry sent to
the project. There is no "phone home" except the update check described below.

## Where your data is kept

Everything Uggla stores stays in its data folder on the machine that runs it:

- Windows app: `%LOCALAPPDATA%\Uggla` (folder access limited to your Windows user).
- Linux / server: the data directory you configure (see [running-the-server.md](running-the-server.md)).

This includes your chats, bots, memories, files, routines, settings, logs and the database.
Saved logins and API keys in the vault are encrypted (XChaCha20-Poly1305) before they are written
to disk.

You can delete your data at any time by deleting that folder. On Windows the uninstaller can do
this for you ("Delete the application data", or `msiexec /x … DELETEAPPDATA=1` for the MSI).

## When Uggla contacts other services

Uggla only sends data to a third party when you set that up, and then only to the service you
chose. Those services handle your data under their own privacy policies.

| What | Sent to | What is sent | When |
|---|---|---|---|
| AI model | The model provider you configure (for example OpenAI, Anthropic, Google Gemini, DeepSeek, NVIDIA, or your own OpenAI-compatible server) | Your messages, the bot's instructions and the content the bot works with | Every time a bot answers or acts |
| Harnesses (Antigravity, Claude Code) | Google or Anthropic, through their own tools signed in with your account | The chat turn and tool results | Only if you choose that harness |
| Web search | DuckDuckGo by default, or the search provider you configure (Brave, Tavily, Exa, You.com, Firecrawl) | The search query | When a bot searches the web |
| Bot computer browsing | The websites the bot visits | Normal web requests | When a bot browses; outbound access is filtered |
| Connectors (for example GitHub, Slack) | The service you connect | What the bot reads from or writes to it | Only for connectors you add and approve |
| Optional trace export | The OpenTelemetry endpoint you set in `UGGLA_OTLP_TRACES_ENDPOINT` | Run traces (metadata) | Only if you set it; off by default |
| Bot computer image | GitHub Container Registry (`ghcr.io`) | A normal image download | The first time a bot computer starts |
| Windows app update check | GitHub (`github.com/chirag2793/uggla` releases) | A normal download request (your IP address and a user agent are visible to GitHub, as with any download) | At start and every 6 hours |
| Server update notice | GitHub releases | Same as above | Only if you set `UGGLA_UPDATE_CHECK=on` |

The Windows app installs only updates that are signed by the project and match their published
checksum.

## Children

Uggla is not directed at children and the project collects no personal data from anyone.

## Changes

Changes to this policy are made in this file, and its history is public in the repository.

## Contact

Questions about privacy: open an issue at <https://github.com/chirag2793/uggla/issues>. For
security issues, follow [SECURITY.md](../SECURITY.md) and report them privately.
