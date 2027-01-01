# Approvals: when a bot asks you first

A bot works by itself until it wants to do something with consequences. Then it stops and shows a card.
This page says what asks, what does not, and where the limits are.

**The most important limit:** an approval is a question, not a wall. A command you approve on your own
computer runs with your full rights. It can read, change and delete what you can, and it can use the
internet. Uggla cannot take back what it did. If you don't understand a command, deny it.

## Who is working

It depends on who answers the chat:

- **Uggla's own loop**, with the model provider you configured. It works in the bot's own computer.
- **A coding agent**: Antigravity, Claude Code or Codex. It runs on your computer and has its own tools.
  Uggla also lends it tools for the bot's computer.

"The bot's computer" is the sandbox that `UGGLA_SANDBOX` turns on. "Your computer" is the one Uggla runs on.

## How freely a bot works

You choose a level per bot, in the message box. It counts whoever answers, a model or a coding agent:

| Level | In the bot's computer | On your computer |
| --- | --- | --- |
| **Perch** | asks before commands and file changes | asks |
| **Glide** (the default) | goes ahead | asks |
| **Soar** | goes ahead | **goes ahead**: with a model, in the folders you shared; with a coding agent, **everywhere, with your full rights** |

The level belongs to the bot. A bot that soars with a model also soars when a coding agent answers later.
A change counts at once, also in the middle of an answer. A card that is already open stays open.

The level covers commands and files only. Sending, spending, secrets, connectors, making bots and your visible
browser ask at every level. So does a command that could reach a sign-in kept in the bot's computer, once the
bot has read something from outside.

## Uggla's own loop

At Glide:

| Goes ahead | Asks | Never done |
| --- | --- | --- |
| Searching the web, reading pages and files | Sending or posting | Changing credentials |
| Commands, files, desktop and browser in the bot's computer | Spending money | A tool Uggla has no entry for |
| Recalling memories | Deleting, and anything else that can't be undone | |
| Connector tools that only read, once you allowed the connector | Using a stored secret | |
| | Connector tools that write | |
| | Making or deleting a bot, or lending its computer | |
| | Anything in the visible browser on your computer | |
| | Reading or changing files in a folder you shared | |

- At **Perch** it also asks before a command, the desktop's mouse and keyboard, and writing, editing or
  downloading a file in the bot's computer. Reading and its browser go ahead as above.
- At **Soar** it reads, changes and deletes files in the folders you shared without asking. It has no other
  way to your computer. Uggla keeps what it last replaced there (files up to 1 MB), so a recent change can be
  undone.

After a bot has read something from outside (a web page, a file, a forwarded message), the conversation
counts as **untrusted** from then on. More things ask then. [Running the server](running-the-server.md#when-a-bot-asks-first)
has the details.

## Coding agents

The [level](#how-freely-a-bot-works) decides about commands and files. Some things are the same at every level:

- **Goes ahead:** reading and searching inside Uggla's own workspace, `~/.uggla/harness-workspace`, and
  looking up bots, groups, skills and memories.
- **Asks:** saving a memory, making a bot or a group, a command that could reach a sign-in kept in the bot's
  computer, tools of other MCP servers. For connectors and the bot's browser the rules of Uggla's own loop
  count.

What each agent adds:

| | How it asks | Is it shut in? |
| --- | --- | --- |
| **Antigravity** | Uggla sets `agy` to ask before every tool. | No, unless you set `UGGLA_HARNESS_CONFINE=required` |
| **Claude Code, API key** | It runs in the mode that asks before edits and commands. Its own list of harmless commands may run without a card. | Yes, on Linux and macOS |
| **Claude Code, your own sign-in** | Every tool asks Uggla, also opening a web page and starting a helper. A tool Uggla does not know is refused. | No |
| **Codex** | It asks before commands and changes that it does not trust. | Yes, on Linux and macOS |

"Shut in" means that the operating system hides most of your files from the agent. Without it, the card is
the only guard, and at Soar there is no card. More in [harnesses.md](harnesses.md).

## What you can answer

| Answer | What it covers |
| --- | --- |
| **Approve once** | This one action. |
| **Approve for this run** | Uggla's own loop: for commands, the desktop and, at Perch, file changes in the bot's computer, later uses of the same tool until the answer is finished; for everything else, only this one. A coding agent: every later request of the same kind, such as all file changes, until the answer is finished. |
| **Always approve** | This one tool, at this address, for this bot, for 30 days. |
| **Deny** | It is not done. Uggla's own loop ends the run. A coding agent is told no and may go on another way. |

- **A command, a move or a delete by a coding agent on your computer is approved one at a time.** So is
  changing or deleting a file in a folder you shared.
- **Always approve** is not offered for spending, secrets, anything that can't be undone, or anything asked
  after reading untrusted content. Coding agents' own tools never have it.
- You find the standing rules under **Approvals → Always allowed**. Remove one and the bot asks again.

## If you don't answer

A card is open for **15 minutes**. For a routine it is **24 hours**. After that the action is not done. In a
chat with a coding agent that counts as a no. A routine that nobody answered is stopped and not tried again.

## Stop

**Stop** ends the run. An open card is refused. A command that is running is ended, with the programs it
started. On Windows, and in some cases on macOS, a program that a coding agent's command left behind can go
on (see [harnesses.md](harnesses.md#chat-turns)). What was already done stays done.

## From your phone

- Open the Approvals page in your phone's browser, or install the web app on the home screen. It sends no push
  notifications.
- Or connect Telegram, Slack or Discord and switch on **Approve actions from this chat**. It is off by default.
  There each approval covers one action, once. Spending, using a secret and deleting can only be approved in
  the app, and so can a coding agent's commands on your computer. See [chat-apps.md](chat-apps.md#approving).

Whoever holds your unlocked phone can approve what the chat offers.

## What is written down

The audit log in Uggla's database notes that an approval was asked for, how it was decided and when. What goes
ahead without a card because of the level is noted as `approval.not_asked`; if that can't be written, it asks.
(What Uggla's own loop does in the bot's computer is in the run's steps instead.) The log holds who and when,
and a fingerprint of the request. It does not hold the command itself. The card, with what was asked, is kept with the run.

## What approvals do not do

- They do not check whether a command is safe. Uggla shows it, you judge it.
- They do not see what an approved program does next. An approved `make test` runs whatever is in the Makefile.
- They do not stop data from leaving by way of an approved command, or of a tool that needs no card.
- A model can describe its own action wrongly. Judge by the command, path and address on the card, not by what
  the bot says about it.
- A harmful web page or file can talk a bot into asking for something harmful. A card marked **Untrusted
  content** deserves a second look.
