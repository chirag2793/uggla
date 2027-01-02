# Changelog

All notable changes to Uggla are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/). One version number is used everywhere: the binaries,
`/healthz`, the web app, the packages and the git tag (`scripts/check-version.sh` enforces it).

## [Unreleased]

### Added

- **You choose how freely a bot works**, in the message box, whichever model or coding agent answers:
  **Perch** asks before every command and change, **Glide** (the default) works in the bot's computer
  without asking, and **Soar** does so on your computer too. With a model that means the folders you
  shared, with a coding agent the whole computer.
- **Choose the model Antigravity or Claude Code answers with**, and its reasoning effort, under Settings →
  Models → Harness. The same chat goes on with the new model.
- The Claude Code card says why it needs an API key although Claude is signed in on the computer.
- **Claude Code can answer with your own sign-in**, as an option that is off by default
  (`UGGLA_CLAUDE_OWN_LOGIN`). You sign in with `claude auth login` in your own terminal; Uggla never does it
  for you and never reads your login. It then runs with your full rights, so read
  [docs/harnesses.md](docs/harnesses.md#with-your-own-sign-in) first.
- **[docs/approvals.md](docs/approvals.md)** says what a bot asks you first and what an approval does not
  protect you from. **[docs/privacy.md](docs/privacy.md)** now covers coding agents and chat apps, what they
  leave on your computer, and how to delete it.
- Pictures you attach go to Antigravity with your message.
- **What Claude Code and Antigravity use is on the usage page**: input, output and cached tokens of each
  turn, and the cost Claude Code reports. That cost is in dollars, is not converted, and counts towards
  no budget.
- `AGY_BIN` names the `agy` to use, and `ANTIGRAVITY_ACP_AUTH_METHOD` picks how it signs in.

### Changed

- **Blue mist glass.** The light and dark glass themes show a calm blue-mist wallpaper through frosted panes. The window behind the panes was covered by a solid body colour, and the large panes had no blur. Dialogs and the message box now blur what is behind them. The large panes stay unblurred, because blurring them dropped frames while a reply streamed, and they keep a bright thin edge and a soft top highlight. High contrast and reduced transparency stay solid.


- **A simpler layout.** Five named icons on the left (Chats, Approvals, Work, Library, Knowledge), your
  chats beside them, and a small menu on your initials with Settings, the dark theme and Log out. Work
  holds the overview and routines, Library holds files and pages, Knowledge holds memory and skills, and
  Connectors, Usage and Vault are in Settings. Live View opens from the computer beside a chat. Every old
  address still works. On a phone the menu is a drawer over the page.
- **The glass look on the new layout.** The menu, the chat, its computer and every page are panes of glass
  over the wallpaper, in the light and the dark theme. High contrast and reduced transparency stay solid.
- **Files shows every bot's files in one list**, newest first, with a menu for the type and one for the bot.
- Pages share one title position, one set of sizes for text, corners and controls, and cool greys instead of
  beige. No card looks like a second sheet inside another.
- Approvals are titled with what is asked, routines say "Every day at 02:00" and "Asks first", and Usage says
  "Reported by provider", "Calculated" or "Estimated".
- Motion has three speeds and one way to slow down. Pages fade in the same way, the open tab's mark slides,
  and an approval that is dealt with folds out of the list.
- **Claude Code can't switch off asking.** Before its first message Uggla checks that it is in the mode
  that asks before each edit and command, and doesn't use it otherwise. Its `auto` mode is turned off.
- **Antigravity is ended at once when Google refuses it**, instead of being left to try again and again.
  It then stays off for a minute, also after a restart. A quota that is back soon is still waited for.
- A coding agent nobody has used for 5 minutes is ended, and all of them end with the server. Your next
  message starts it again with the conversation so far.
- **A coding agent that can't be shut in doesn't start** on Linux and macOS, and its card says why;
  `UGGLA_HARNESS_CONFINE` changes that. A shared server starts none.
- **Antigravity runs beside Uggla by default, not shut in**, so it has your own sign-in. It does a bot's
  work on the bot's computer. `UGGLA_HARNESS_CONFINE=required` shuts it in like the others.
- **A tool is judged by what it is, not by its name.** Every tool has an entry that says how risky it
  is, and one without an entry is refused. An approval says which scopes it can be approved with, so
  the server and the app no longer read that out of its text.
- **A bot's computer does several things at once.** Live View, the terminal and the browser keep
  working while a long command runs. Stopping a run also stops its command and everything the command
  started. This needs a new computer image: `scripts/start.sh` builds it by itself, otherwise run
  `scripts/build-guest-image.sh`.
- **`/v1/openapi.json` describes the whole API.** It listed only part of it before. Every route except
  a short, tested list needs you to be signed in.

### Fixed

- Messages in coloured banners start beside their icon instead of in the middle; approval requests use the
  app's font; the Settings sections fit on a phone; the approval buttons on a phone no longer let the text
  under them show through.
- **Chat works again after Claude Code or Antigravity crashed.** Every later message in that chat used
  to fail until the server was restarted. Now the turn says what happened and your next message starts
  the agent again with the conversation so far. What you had asked, or stopped, is not simply done a
  second time.
- **Stop ends everything a coding agent started.** If it doesn't stop within a few seconds, or leaves a
  command running, it is ended with all its processes, also while an approval waits.
- **A refused API key says what to do**: check `ANTHROPIC_API_KEY` and restart the server. The key itself
  is never shown.
- `claude`, `claude-agent-acp` and `agy` are found where their installers put them, also when that is
  not on the server's `PATH`. A path you set that does not work is an error instead of being passed over.
- **The usage page shows the newest requests.** With more than 200, it was stuck on the oldest ones.
- **A site you allow for a bot is on its list of sites**, and can be taken off it. Before, an allow was
  not saved when no rule blocked the site.
- **"Allow" on a blocked site no longer blocks all the others.** On a bot that could open every public
  site, it left the bot only the one site you had just allowed. A bot this happened to stays limited
  until you remove that site from its list.
- The API description says what the site rules really answer.
- **A saved password can be typed again after you approve it.** While a run waited for the approval, its
  browser was closed and the page was gone. A field that is not a password field is now refused with a
  clear reason.
- **Stop ends a running command at once**, together with everything it started, and the run says that it
  was stopped.
- **A stopped reply is not saved**, however late you press Stop, also with a coding agent and after an
  approval. The text on screen stops moving at once.
- **A bot carries on when work it handed to another bot is done.** It gets one turn with the result, or
  with the reason when the work failed. Results that arrive while it is busy or waits for your approval
  are kept, also over a restart, and handed over together. After three such turns in a row it waits
  for you.
- **A bot can list a folder you shared from your computer**, not only the folders inside it.
- In a group, another bot's reply shows that bot's own picture.
- **What another bot answers to an @mention shows up by itself**, without reloading the page.
- A new routine accepts a cron line such as `0 9 * * 1`, as its form says.
- **Reading no longer fails with "database is locked" on a slow disk.** Every request took the
  database's one write lock, even to read, so it waited for whatever was being written.
- "Answered by" names a backup model only when that model wrote the reply, not when it only helped on
  the way.
- Cancelling over the live connection no longer marks a run that had already ended as cancelled.
- **After the server stopped in the middle of a step that must not simply be done twice**, such as a
  sent message, the run now shows what the step was and lets you go on without it, do it again or stop.
  Before, it stayed stuck.
- **One bot's computer starting slowly no longer holds up the others.**
- Stopping a run also stops it when another process is working on it, in the middle of a step too.
- Long conversations are read and unsealed once per run instead of once per step, and the server gives
  back the memory of conversations nobody uses.
- The scheduler, the chat apps and the recovery of runs start again by themselves after a crash.
- **Stopping a command no longer breaks the bot's computer.** The answer to a stopped call used to be
  taken for the answer to the next one.
- A run whose computer took long to start could be executed twice. A run that crashes the server is given
  up after three restarts at the same step.
- A model that goes silent or a computer that stops answering no longer holds a run for ever, and a
  provider that starts its stream with a byte order mark no longer crashes the run.
- Bot computers stop with the server, and ones left from a crash are removed at the next start.
- Searching messages no longer fails on some letters, such as "İ".

### Security

- **A coding agent can't read Uggla's database wherever it is**, also when `UGGLA_DB_PATH` puts it
  outside your home folder.
- **A bot's browser runs in its own container**, apart from its commands, so no command can read what
  you signed in to. Saved sign-ins move over the first time a computer starts. A second container
  uses more memory; `UGGLA_SANDBOX_BROWSER_APART=0` goes back to one.
- **"Always approve" covers one tool.** It used to allow every tool of the same risk, without saying so.
  Those older rules are removed by this update, so bots ask again. The Approvals page lists the rules and
  removes them, and "always" is not offered for spending, secrets, credentials or what can't be undone.
- **What a click does is judged by the page, not by what the bot says about it.**
- **Approval cards show what would be sent**, with keys masked.
- **A conversation that contains untrusted content stays marked** in later messages.
- **A bot asks before it uses the shell of a computer someone signed in on**, once it has read untrusted
  content. Computers with a browser profile from before count as signed in until its saved logins are
  cleared.
- Uploads and downloads of a bot's files no longer follow a link the bot left in its folder.
- Preparing a bot's workspace folders no longer follows links.
- By default only the server's own address may open a WebSocket. Port 8080 was allowed as well.
- Uggla warns when Docker or Podman runs as root.
- **Webhook signatures cover the delivery id.** Sign `v2:{timestamp}:{delivery}:{body}` in place of
  `v1:{timestamp}:{body}`, which is refused now: a captured request could be sent again under a new id.
  **Anything that calls your webhooks has to be changed.**
- **A saved secret goes only into password fields**, unless its grant allows other fields: a switch on the
  Vault page, for user names and codes. Grants from before this version are for password fields only.
- After a saved secret was typed, no more screenshots go to the model in that run.
- A bot computer can't reach this machine by its own public address, nor a private address wrapped in
  IPv6. Block rules cover plain IP addresses too.
- Commands in a bot's computer, and the browser Uggla opens on yours, no longer inherit Uggla's own
  settings and keys.
- A notification written after reading outside content says so in its first line.
- A coding agent leaves a bot's computer alone while you have control of it, and its approval cards say
  when the run had read untrusted content.
- For a server behind a TLS proxy: `UGGLA_SECURE_COOKIE` and `UGGLA_TRUSTED_PROXY`.

## [0.1.0-beta.4] - 2026-12-25

The first public release since 0.1.0-beta.2, and the first with a Windows app. 0.1.0-beta.3 was never
published, so everything listed under
[0.1.0-beta.3](https://github.com/chirag2793/uggla/blob/main/CHANGELOG.md#010-beta3---2026-12-20) is
new here too: the Windows app, Live View of the whole desktop with Take control, Antigravity, and the
glass look as the default.

### Added

- **Coding agents run shut in.** Antigravity, Claude Code and the new Codex start inside the operating
  system's sandbox (bubblewrap on Linux, Seatbelt on macOS), without your home folder and without the
  server's keys. `UGGLA_HARNESS_CONFINE` can make this required or switch it off. The network stays
  open to them.
- **Chat can be answered by Codex**, through `codex app-server`, with your own sign-in or an API key.
- **Claude Code is held to managed settings**, so hooks and "always allow" rules in a project don't
  apply.
- **A coding agent can look up more tools**: the browser of the bot's computer and your connectors,
  under the same rules and approvals.
- **A message sent while a coding agent is answering reaches it**, and a turn waits a short while when
  the agent's quota is about to come back.
- **Long runs summarise their older steps** before they outgrow the model's window.
- **More than one API key per provider, and a backup provider.** A key that is nearly out of quota
  rests until its limit resets.
- **Bots can suggest what to remember and which skill to keep** after longer work. Off by default;
  nothing is used until you approve it.
- **Quiet routines** that stay silent when there is nothing to report, and **routines that start after
  others** and hand over checked fields.
- **Chat apps:** talk to a bot and approve its actions from Telegram, Slack or Discord. Pairing takes
  you through it step by step, and for Telegram one press sends the code. Answers keep their headings,
  bold text, lists and code. The approvals page and the installed web app fit a phone.
- **Bot computers in Firecracker microVMs** for a self-hosted Linux server with KVM
  (`UGGLA_SANDBOX=firecracker`, not in the release builds). A bot can be allowed to be root in its own
  machine and install system packages.

### Changed

- A reply may take up to 16,384 tokens instead of 2,048, thinking included, less for a small model. A
  reasoning model could spend all of it thinking, and the run ended with nothing. One that says
  nothing is now asked again, and the run fails with a reason if that doesn't help.
- The chat says so when a fallback or the backup model answered.
- A run may take 100 steps instead of 24. `UGGLA_MAX_STEPS` changes it.
- An unfinished task list from earlier is continued only when the newest message asks for it.

### Fixed

- A bot that asked for several tools at once could use up its steps and stop without an answer. The
  last step is now always kept for one.
- A failed reply still says why after a reload, and one that failed before its first step is shown.
- A message sent while a run is working is answered even when that run fails.
- An empty desktop in Live View says so instead of showing only black.
- With a glass theme, dialogs such as **Add your own server** and the command palette opened below the
  window, so a button seemed to do nothing. They open in the middle again.

### Security

- A click in the browser is stopped when something else has moved in front of the element.
- Keys are masked in streamed text even when they arrive split over several pieces.
- Keys are masked in the list of approvals, not only in the detail.

## [0.1.0-beta.3] - 2026-12-20

### Fixed

- **The browser in a bot computer no longer crashes since the move to Alpine 3.25.** Alpine 3.25's
  libc makes a system call (`pwritev2`) that Chromium's own sandbox does not allow, so Chromium
  stopped with "GPU process isn't usable" as soon as it started, in the hardened container. The
  guest image now loads a small library that uses the older call, and Chromium keeps its sandbox
  on. CI now builds the guest image and runs Chromium in it, so this cannot slip through again.

### Added

- **Chat can be answered by Antigravity (`agy`).** Choose **Antigravity** under **Settings → Models**
  (or **Settings → Models → Harness**); it signs in with your own Google account through `agy`, which Uggla
  never reads. Each file write or command it wants to run shows up as an approval card, and **Stop**
  cancels the turn. The bot's name and instructions go to it as its system prompt. Background tasks
  and routines still use Uggla's own model. The choice is kept in memory, so after a restart chat
  uses your normal model until you choose again. Checked with `agy` 1.6.1; the Claude Code adapter
  has not been run.
- **Antigravity can use Uggla's own tools.** Without approval it can list your bots, groups and the
  bot's allowed skills, read a skill, recall the bot's memory and read a file in the bot's computer.
  Each time you approve, it can save a memory, create a bot, create a group, write a file in the
  bot's computer or run a command there. It acts as you, with a token that ends when the turn ends.
  There is no tool for grants, policy, secrets or sign-in. See `docs/harnesses.md`.

- **Uggla for Windows (beta).** A desktop app with a window, a tray icon and its own local server
  (`Uggla_0.1.0-beta.4_x64-setup.exe` for one user, no admin rights, or the `.msi` for all users).
  It signs itself in, keeps your data in `%LOCALAPPDATA%\Uggla`, and ends its server when you quit.
  The installers are not code-signed yet, so Windows SmartScreen will warn. See
  [docs/windows.md](docs/windows.md).
- **Bot computers on Windows through Docker Desktop.** The bot computer's channel to Uggla now
  runs over the container's own input and output instead of a shared Unix socket, which Docker
  Desktop cannot share. The container is as locked down as on Linux: no network, no capabilities,
  read-only files, filtered outbound access. The app turns bot computers on when Docker Desktop is
  running, and offers Docker's download page when it is not (it never installs Docker itself).
- **Mandatory self-update (Windows).** Installed apps check a signed feed at start and every 6
  hours, download the new installer only from this project's release downloads, verify its
  checksum, and install it (your data is kept). There is no setting to turn it off.
- **Uninstall can remove your data.** The NSIS uninstaller's "Delete the application data" box
  and `msiexec /x ... DELETEAPPDATA=1` remove `%LOCALAPPDATA%\Uggla`. Without them your data stays.
- **Bots know about the vault.** A bot with a computer has a new read-only tool,
  `list_vault_handles`, that lists the saved logins granted to it: handle, kind and allowed
  origin, never the value. It needs no approval. Such bots are also told how to use a saved login
  with `browser_type`, to ask you to add one on the Vault page when none fits, and that saved logins
  do not work in the local browser or in terminal commands.
- **Live View shows the bot computer's whole desktop**, not just its browser page, once a bot opens
  a window. The picture is scaled to fit and keeps its shape, and a **Desktop / Browser** switch
  chooses which screen to watch. Frames are read into memory and sent as JPEG; none is saved.
- **Take control works on the desktop:** clicks (right-click too), keys with Ctrl, Shift and Alt,
  and the mouse wheel. While you have control, every key typed on the screen goes to the bot's
  computer and none to Uggla's own shortcuts; Escape gives the keyboard back and moves to
  **Done, hand back**, and **Send Escape** sends Escape itself. Keys still held are let go of at
  hand back, when Live View closes, when you switch views and when the lease ends.
- **Full screen in Live View:** a **Full screen** button above the screen fills your monitor with
  the bot's screen, with the Desktop / Browser switch and the control bar above it. Clicks still
  land where you point. Escape on the screen leaves full screen; in Firefox a second Escape then
  gives the keyboard back.
- `UGGLA_SANDBOX_BROWSER_ON_DESKTOP=1` opens the bot's browser on the desktop so it shows in Live
  View beside other windows. Off by default; the browser stays headless unless you set it.
- **Wallpapers for the glass themes:** five bright built-in wallpapers and the soft gradient, chosen
  in **Settings → Display & localization preferences**. Text stays at 4.5:1 or more over every one.
- **Your own wallpaper:** a PNG, JPEG or WebP picture up to 8 MB (SVG is refused). It is kept in
  your browser only and never sent to the server; **Remove** goes back to a built-in wallpaper.
- **Glass strength**, from frosted to clear, with a clearest setting that still keeps text at
  4.5:1 over the brightest wallpaper, and a **Glass menus** switch for menus, dropdowns and
  pickers. With reduced transparency on in your system, everything stays solid.
- **Glass lens**, off by default: bends the wallpaper along the edges of the side panel and
  dialogs. Chromium browsers only; off with reduced motion or reduced transparency.
- **Glass sign-in page:** the sign-in page uses the same wallpaper, with its card and panels as
  glass panes.

### Changed

- **The bot computer image moves from Alpine 3.21 to Alpine 3.25**, pinned by digest. Alpine 3.21's
  Chromium and LibreOffice stopped getting fixes when 3.22 shipped, and 3.21 itself reached end of
  support on 2026-11-01. This brings Chromium 136 to 159 and LibreOffice 7.6 to 25.8. Rebuild the
  image with `scripts/build-guest-image.sh`; the image grows by roughly 100 MB.
- **Glass is now the default look.** If you never picked a theme, Uggla opens in Glass light, or
  Glass dark when your system is set to dark, after you upgrade. High contrast in your system still
  wins, and a theme you picked yourself is kept. The old "System" theme is now called **Classic,
  follows system**.

- The bot computer image and the server must be the same version: an older guest image is refused
  with an error that says to rebuild it (`./scripts/build-guest-image.sh`).

### Fixed

- In the glass themes, a dropdown, menu or tooltip opened inside a window (such as **Primary
  model** in **Create bot**) showed behind the window's dimmed backdrop and could not be used.
- A model provider chosen in **Settings → Models** (a local OpenAI-compatible server, for one)
  now shows its models in **Create bot** and the chat straight away. Before, the old provider's
  list stayed for up to five minutes on the server and until a page reload in the app, and a
  model set by `UGGLA_LLM_MODEL` for the old provider stayed the default.

## [0.1.0-beta.2] - 2026-12-16

Second public beta, for Linux. Install the `.deb` (Debian 13+, Ubuntu 24.04+) or the signed
`.tar.gz`, then open <http://127.0.0.1:8081>. It brings a new glass look, motion while a bot
replies, and routines and side chats that can be deleted. See [docs/beta.md](docs/beta.md) for what works, what does not yet, and
how to report a problem.

**Upgrading from 0.1.0-beta.1:** install the new `.deb` over the old one, or run
`sudo ./install.sh upgrade` from the new tarball. There are no database changes: your data,
settings and secrets are kept. See [Upgrade](docs/beta.md#upgrade).

### Added

- **Glass look:** two new themes, Glass light and Glass dark, beside Light, Dark and High
  contrast. Choose one from the theme button in the sidebar footer.
- Motion while a reply is written: the reply's card glows, new text fades in, finished steps tick
  and the bot's owl nods. It stays still if your system asks for reduced motion.
- Icon-only buttons show a tooltip with their name on hover and on keyboard focus; Escape closes it.
- Routines can be deleted, with a confirmation. The routine, its run history and its schedule go;
  receipts and the audit log stay. A routine with a run under way is not deleted. API:
  `DELETE /v1/routines/{id}`.
- A bot's side chats can be deleted from the sidebar, with a confirmation. The chat leaves your list
  and cannot be reopened; receipts and the audit log stay. A chat with a run under way, or a
  group's chat, is not deleted. API: `DELETE /v1/sessions/{id}`.
- Skills, Approvals and Routines show a loading state, and an error with a **Retry** button when
  the server cannot be reached; Approvals no longer says "No pending approvals" before it has
  loaded.
- Add your own MCP server on the Connectors page, by its `https://` address. Tools the server
  marks read-only run without asking; every other call waits for your approval. A tool that
  changes later is refused until you press **Refresh tools**. Self-hosted only.
- A bot with a desktop can show its screenshots to the model (`"screenshots_to_model": true` in the
  bot's settings; Anthropic and OpenAI models). Off by default.
- Each step's request is checked against the model's context window and shortened to fit, so a
  long run no longer fails with "prompt too long". Set `"context_window_tokens"` on a bot that uses
  a model Uggla doesn't know.
- A Firecracker microVM sandbox driver for Linux hosts with KVM (`uggla-sandbox` feature
  `firecracker`; spec 008 T005, first slice). Each VM runs under the jailer with its own uid,
  cgroup and pid namespace, a read-only root image checked against a pinned SHA-256 before
  every boot, a persistent workspace volume, and **no network interface**: the guest reaches
  the host only over vsock, through the same authenticated channel and egress-checked tunnels
  as containers. Not yet usable for bot computers: `UGGLA_SANDBOX=firecracker` refuses to start
  them (and never falls back to containers). Boots a real VM on KVM with the guest image from
  `scripts/build-microvm-image.sh`; the rest is tested against a mocked Firecracker.

### Fixed

- The sidebar footer (theme, bell, Sign out) stays on screen on a short window; the page links and
  the chats and groups lists scroll in their own areas, and a group's row is never cut off.
- Files, Memory and Skills each have one main landmark, which screen readers rely on.
- Copying a message that fails now says so.
- Claude models failed on the second step of any run that used a tool: the request sent tool
  calls and results in a form the Anthropic API rejects. They now go as `tool_use` and
  `tool_result` blocks.
- `sha256sum -c` failed on the downloaded `.deb`: GitHub renamed the file, so it no longer
  matched the name in the `.sha256` file. The file name now uses `-` instead of `~`; the checksum file
  on the 0.1.0-beta.1 release has been corrected too.

## [0.1.0-beta.1] - 2026-12-13

First public beta, for Linux. Install the `.deb` (Debian 13+, Ubuntu 24.04+) or the signed
`.tar.gz`, then open <http://127.0.0.1:8081>. See [docs/beta.md](docs/beta.md) for what works,
what does not yet, and how to report a problem.

### Added

- The `.deb` adds Uggla to the applications menu. It opens in its own window with Chrome, Chromium,
  Brave, Edge or Vivaldi, and as a tab in other browsers.
- **Routines from the app:** a New routine button with plain-English or cron schedules and the next
  three runs, or a webhook or connector event (GitHub, Slack, Gmail) as the trigger.
- Bots can save their own skills and create or change routines, with your approval.
- **Work page:** notifications, tracked tasks a bot comes back to by itself, and each bot's summary
  of the last 24 hours.
- Bots can notify you (`notify_user`) in the app, through a Slack incoming webhook or by email. Email
  uses plain SMTP with no TLS or sign-in, so point it only at a relay on your own machine.
- Each bot can have a role (its job, what it owns, whom it escalates to); a group lead sees these
  when handing work out.
- A monthly budget cap per bot, with a warning at 80% and a pause at 100%.
- A step refused by the network filter shows the blocked site with a button to allow it.
- Connector sign-in walks through setting up an OAuth app, and a server can supply its own client
  (`UGGLA_OAUTH_<PROVIDER>_CLIENT_ID` and `_CLIENT_SECRET`). Not yet tried against a real provider.
- Times are shown in your browser's time zone unless you choose another.
- **Bot groups:** 2 to 12 bots work on one conversation. You talk to the lead, which hands work to
  the others, and each bot keeps its own permissions.
- Type `@` in a chat to pick a bot from a list; in a group the list holds its members.
- Bots can create up to 100 bots in one call (`create_bots`), approved once for the whole batch, and
  delete a bot with its computer and files (`delete_bot`), approved first.
- The app starts in a simple view; Settings > General > Advanced tools adds Usage, Live View, Vault
  and the full detail of each step.
- Live View's Terminal tab shows the commands a bot runs, their output, and the pages it opens.
- Bots can edit part of a file (`edit_file`, undoable), list folders, find files by name and search
  inside files.
- The bot computer image includes Word, Excel, PowerPoint and PDF tooling and LibreOffice.
- A chat turn lists the files and pages the run made, under its reply, with links to Files and
  Pages; failed or stopped writes are not listed as made.
- The app is available in German (a draft that needs review by a native speaker). Choose the
  language in Settings > General; it is remembered, and otherwise follows the browser. The English
  catalog has every UI message (`pnpm i18n:sync`; CI checks it) and any language is checked for the
  same keys and placeholders.
- A bot's own panel has Memory, Skills and Files tabs next to Settings, Threads, Pages and Folders.
- Lists and readers stack on a phone-sized screen instead of scrolling sideways.
- A stylesheet check keeps literal colours out of the CSS so light, dark and high-contrast reach
  every element.
- A bot can use a cheaper model for the steps that read tool output (`tool_followup_model`); usage
  is recorded against the model that ran each step.
- A model that keeps failing hands over to the approved fallback models on the same provider,
  optionally cheapest first (Usage & Limits).
- Bots can ask you a question with choices (`ask_user`; the choices show as buttons), and send a
  workspace file to a web address (`upload_file`, approved each time and showing which file goes
  where). Undo now also appears for edits and for changes to your own folders.
- Bots can read a web page as text (`fetch_url`), download a file, read a spreadsheet
  (`spreadsheet_read`), and change Word text as a tracked change (`docx_tracked_edit`).
- Each release publishes `latest.json` for the update banner; a bot can have its own `fast_model`.
- Routines can be scheduled in words ("every Monday at 8am"), with a preview of the next runs.
- Connector OAuth tokens are refreshed automatically before they expire.
- **Files**, **Memory** and **Skills** screens: what each bot made (preview, download, restore an
  earlier version), what it remembers (edit, delete, approve what came from untrusted content), and
  its skills (allow a version, remove, approve skills learned by watching).
- Approvals to change or delete a file in a shared folder show a diff first, and the change can be
  undone.
- Bots can copy text files between a shared folder and their workspace (`local_files_import`,
  `local_files_export`); exporting shows a diff, needs approval, and can be undone.
- An update banner when a newer release exists (`UGGLA_UPDATE_CHECK=on`, off by default).
- Connector calls that run long move to the background; the bot collects the result later with
  `connector_task_result` (`UGGLA_CONNECTOR_DETACH_SECS`).
- `UGGLA_FAST_MODEL` picks a cheaper model for conversation summaries.
- `uggla` Debian package: the server, the web app with sign-in, a hardened systemd unit, and
  maintainer scripts that create the service user and its secrets. `apt remove` keeps your data;
  `apt purge` deletes it.
- `install.sh uninstall` (keeps data) and `uninstall --purge` for the tarball.
- Settings → Models shows when an EU-resident server blocks the chosen provider, and lets an owner
  accept the provider's unverified data retention (recorded and audited as a ZDR waiver) or
  withdraw it.
- Settings → General → About shows the server version and copies details for a bug report.
- `uggla-server --help` and `--version`; `/healthz` reports the version.
- Bot computers can run on Podman (`UGGLA_SANDBOX=podman`) as well as Docker.
- The release workflow builds, signs and publishes the Linux tarball, the `.deb`, SBOMs and
  build provenance, and pushes the signed guest image.

### Changed

- With no `UGGLA_DB_PATH`, the database lives in the per-user data folder
  (`$XDG_DATA_HOME/uggla`, else `~/.local/share/uggla`). An existing `./uggla-local.db` in the
  working directory is still used.
- Logs are readable lines on a terminal and JSON otherwise (`UGGLA_LOG_FORMAT` overrides); the
  default level is `info`.
- A run blocked by data residency now says why and what to do, instead of `ZdrUnverified`.
- A database that cannot be unlocked explains the missing keychain and `UGGLA_DB_PASSPHRASE`.

### Fixed

- A ZDR waiver recorded for a provider was ignored by the run's residency guard, so EU runs stayed
  blocked.
- Stopping the service (`systemctl stop`, Ctrl-C) now drains open requests for up to 10 seconds
  instead of dropping them; interrupted runs resume from their last step on the next start.
- The web app no longer shows a blank page when a screen fails to render; it offers to reload.
- On a short window the sidebar's conversations no longer cover the navigation links.
- The server could abort with `double free or corruption` while exiting, after its work was done.
- A page the bot's browser refuses to open is reported as refused, not as an empty page.
- Without a bot computer (`UGGLA_SANDBOX` unset), files given to or made by bots are kept in a
  temp folder that is now closed to other accounts on the machine.
