# Chat apps: Telegram, Slack and Discord

Talk to a bot and approve its actions from your phone. You make a bot of your own on the service, give
Uggla its token, and pair it with your account.

- **Local edition only.** The server asks the service for new messages every few seconds, so it needs no
  public address and no open port. It has to be running, or nothing is read or answered.
- **What you and the bot write there also passes through that service.** Keys in an approval are masked,
  but do not use a chat app for anything the service must not see.

| | Telegram | Slack | Discord |
| --- | --- | --- | --- |
| What you need | A bot from @BotFather | A Slack app in your workspace | An app with a bot, in a server you are in |
| Token | From @BotFather | Bot User OAuth Token, starts with `xoxb-` | Bot token |
| Your member ID | Not needed | Needed | Needed |
| Who writes first | You | The bot | The bot |
| Approving | Buttons | Typed code | Typed code |
| Shows "typing" | Yes | No | Yes |
| Tried with the real service | Yes | Yes | Not yet |

**Keep the token private.** Whoever has it can read and write as your bot. Paste it only into Uggla, not
into a chat, an issue or a screenshot.

## Telegram

### Make the bot

1. In Telegram, open [@BotFather](https://t.me/BotFather) and send `/newbot`.
2. Choose a name, then a username that ends in `bot`.
3. Copy the token that BotFather sends.

### Connect it

1. In Uggla, open **Work → Chat apps → Telegram**.
2. Paste the token into **Bot token** and choose the bot you want to talk to first.
3. Switch on **Approve actions from this chat** if you want that. It is off by default.
4. Press **Connect**. Uggla shows a code and waits for it.
5. Press **Open Telegram**, then **Start** in Telegram. That sends the code for you.

   If Telegram is on another device, search for your bot's username there and send the code as a message.
6. The bot answers "Paired", and Uggla shows **Connected**.

Then write to it as you would in Uggla:

![A Telegram chat: the bot answers with a heading, a bold sentence and a list](media/chat-apps/telegram-answer.png)

What you write there is in Uggla as well, under the bot, as **From Telegram**:

![Uggla with the conversation "From Telegram" open: a question about a pull request and the answer](media/chat-apps/uggla-from-telegram.png)

## Slack

You need a workspace where you may install apps. Make the app for that workspace only: Slack limits how
often some widely shared apps may read messages.

### Create the Slack app

1. Open [api.slack.com/apps](https://api.slack.com/apps) and choose **Create New App → From a manifest**.
2. Choose your workspace, then the **YAML** tab, and replace what is there with this:

   ```yaml
   display_information:
     name: Uggla
   features:
     app_home:
       home_tab_enabled: false
       messages_tab_enabled: true
       messages_tab_read_only_enabled: false
     bot_user:
       display_name: Uggla
       always_online: false
   oauth_config:
     scopes:
       bot:
         - chat:write
         - im:write
         - im:history
   settings:
     org_deploy_enabled: false
     socket_mode_enabled: false
     token_rotation_enabled: false
   ```

3. Create the app. Open **OAuth & Permissions**, press **Install to Workspace** and allow it.
4. On the same page, copy the **Bot User OAuth Token**. It starts with `xoxb-`.

The tokens under **Basic Information** (app-level tokens and the verification token) are not the right ones.

To use an app you already have, check these two things instead:

- **OAuth & Permissions → Bot Token Scopes** lists the three scopes below. After adding one, press
  **Reinstall to Workspace**: a new scope does nothing until then.
- **App Home** has the Messages tab on, and lets people send messages from it.

| Scope | What it is for |
| --- | --- |
| `im:write` | Open the direct chat with you |
| `chat:write` | Write in it |
| `im:history` | Read what you answer |

### Find your member ID

In Slack, press your own profile picture, then **Profile → ⋮ → Copy member ID**. It has to be yours, not
the bot's.

### Connect it

1. In Uggla, open **Work → Chat apps → Slack**.
2. Paste the token and your member ID, and choose the bot you want to talk to first.
3. Switch on **Approve actions from this chat** if you want that. It is off by default.
4. Press **Connect**. Uggla shows a code.
5. In Slack, look under **Apps** for your app and open its **Messages** tab. The bot has written "Hello!
   Send me the code that Uggla shows you."
6. Answer there with only the code. Uggla does not read channels.
7. The bot answers "Paired", and Uggla shows **Connected**.

Then write to it as you would in Uggla:

![A Slack chat with the Uggla app: a request to review a pull request, and the start of the answer](media/chat-apps/slack-answer.png)

The same conversation is in Uggla, under the bot, as **From Slack**:

![Uggla with the conversation "From Slack" open: the same question and answer](media/chat-apps/uggla-from-slack.png)

## Discord

This has been tested only against a stand-in server.

1. In the [developer portal](https://discord.com/developers/applications), make an application with a bot
   and copy the bot token.
2. Add the bot to a server you are in. Without a shared server it cannot write to you.
3. In Discord, switch on **Developer Mode** in the advanced settings, then right-click your own name and
   choose **Copy User ID**.
4. In Uggla, open **Work → Chat apps → Discord**, paste the token and your user ID, choose a bot and press
   **Connect**.
5. The bot writes to you in a direct message. Answer with the code that Uggla shows.

## Pairing

- The code works once, for 15 minutes. Press **Make a new code** when it has expired.
- Until the code arrives the bot is silent in Telegram, and says only its "Hello!" in Slack and Discord.
  Nobody else who finds it gets an answer. If something other than the code arrives, Uggla says so.
- Afterwards only you, in that direct chat, are answered.
- **Pair again** makes a new code, for example for another account. Leave **Bot token** empty to keep the
  saved one.
- **Disconnect** makes Uggla forget the token. The bot itself still exists: delete it, or revoke its token,
  on the service.

## Using it

Write a message to talk to the bot. Its headings, bold text, lists and code are shown the way each service
does it, and a link always shows its address. What it asks you to approve is shown as plain text, so
nothing in it can be hidden (in Discord, Markdown in it still shows as formatting).

| Send | What it does |
| --- | --- |
| `/bots` | Lists your bots |
| `/bot NAME` | Talks to another one |
| `/new` | Starts a new conversation |
| `/stop` | Stops what it is doing |
| `/pending` | Shows what waits for your approval |
| `approve CODE`, `deny CODE` | Decides one action |

**In Slack, put a space before the slash** (` /bots`). Slack keeps a message that starts with `/` for its own
commands.

### Approving

- Each approval is for one action, once. In Telegram you press a button; in Slack and Discord you type
  `approve` with the code from the card.
- Spending, using a secret and deleting can only be approved in the app.
- Anyone holding your unlocked phone can approve the rest.
- A forwarded message counts as somebody else's words, so writes that follow it ask first.

After a crash a message can be lost; it is never handled twice.

## If it does not work

Look at the card in Uggla first: it shows what the service answered. After an error Uggla waits about a
minute before it tries again.

| What you see | What to do |
| --- | --- |
| The Chat apps card is missing | Reload the page. A hosted server has no chat apps. |
| "the service does not accept the bot token" | Copy the token again. For Slack it starts with `xoxb-`. |
| The bot does not answer in Telegram | Before pairing it only takes the code. Press **Open Telegram** and **Start**, and check that the server is running. |
| No "Hello!" in Slack | Check the three scopes, reinstall the app, check your member ID, then press **Pair again**. |
| "the Slack app needs the scopes chat:write, im:write and im:history" | Add them, press **Reinstall to Workspace**, and paste the token again. |
| "Slack knows no such member" | Copy your own member ID again. |
| "Sending messages to this app has been turned off" in Slack | In the app's settings, open **App Home** and let people send messages from the Messages tab. Then reload Slack. |
| "Your bot got a message, but it was not the code" | Send only the code that Uggla shows now. An older one no longer works. |

What an attacker could try, and what stops it, is in the
[threat model](threat-models/018-chat-apps-and-coding-agents.md).
