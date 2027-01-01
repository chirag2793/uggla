# Uggla on Linux — beta guide

> **Windows?** `0.1.0-beta.4` also has a Windows app (installer, window and tray, bot computers
> through Docker Desktop). It is covered in [windows.md](windows.md); this page is for Linux.

Uggla `0.1.0-beta.4` is the third public beta (beta.3 was not published). It runs on your own Linux machine as a service and
you use it in a browser, or from the applications menu after a `.deb` install. This page covers installing, upgrading, removing, backing up, and what to
do when something goes wrong. For every setting, see [running-the-server.md](running-the-server.md).

## Requirements

- x86-64 Linux with systemd and glibc 2.39 or newer: Debian 13+, Ubuntu 24.04+ (the `.deb`), or
  another distribution that new (the tarball). Debian 12 and Ubuntu 22.04 are not supported yet.
- An API key from a model provider (Anthropic, OpenAI, Google Gemini, DeepSeek, NVIDIA), or a
  local OpenAI-compatible server such as Ollama or LM Studio.
- Optional, for bot computers: Docker or Podman, about 2.6 GB of disk for the image (it includes Chromium and the Word, Excel, PowerPoint and PDF tools), and
  unprivileged user namespaces (see [Troubleshooting](#troubleshooting)).

## Install

Download the files for the release from GitHub Releases, then check them before installing:

```bash
sha256sum -c uggla_*_amd64.deb.sha256
openssl dgst -sha256 -verify uggla-release.pub \
  -signature uggla_*_amd64.deb.sig uggla_*_amd64.deb
```

**Debian / Ubuntu**

```bash
sudo apt install ./uggla_*_amd64.deb
```

`apt` may end with `N: Download is performed unsandboxed as root … Permission denied`. It is a
notice, not an error: the file is in a folder that `apt`'s own user cannot read.

**Other distributions (tarball)**

```bash
tar -xzf uggla-local-0.1.0-beta.4-linux-x86_64.tar.gz
cd uggla-0.1.0-beta.4
sudo ./install.sh install --pubkey ../uggla-release.pub
```

Both start the `uggla` service. It listens on `127.0.0.1:8081` only.

## First run

1. Open **Uggla** from the applications menu (`.deb` installs), or <http://127.0.0.1:8081>, on the
   same machine. There is no default account: the page shows
   **Create your admin account**.
2. Choose a username and a password (at least 10 characters), and paste the **install token**
   when asked. It proves you run this server, so nobody else who can reach the port can claim the
   account first:

   ```bash
   sudo cat /etc/uggla/credentials/api-token
   ```
3. Go to **Settings → Models**, choose your provider, paste your key, and press **Save and check**.
   The service does not see keys set in your shell or in a development setup, and until a provider
   is saved here the model list in **Create bot** stays empty.
4. Your data residency is **EU** by default. Uggla cannot verify how a provider reached with your
   own key stores data, so the card says your bots can't use it yet. Press **Accept and use it**
   if that is acceptable for your data (you can withdraw it there later), or set
   `UGGLA_ORG_RESIDENCY=other` in `/etc/uggla/uggla.env`.
5. Create a bot and start chatting.
6. Bot computers are **off** after installing. To give bots a shell and a browser, follow the next
   section.

### Bot computers (optional)

Give each bot its own sandboxed computer with a shell, a desktop and a browser. Until you do, Live
View says **This bot has no computer right now**. Install Docker first, then:

```bash
sudo usermod -aG docker uggla              # Docker: let the service use it
echo 'UGGLA_SANDBOX=docker' | sudo tee -a /etc/uggla/uggla.env
sudo systemctl restart uggla
```

> **Know what this grants.** Anyone in the `docker` group can take full control of the machine, so
> this trusts the Uggla service with root-level access. Bots run inside containers, not as that
> user. Skip bot computers if that is not acceptable on this machine.

To check it worked, open a bot and ask it to run `uname -a`: the command and its output appear in
**Live View → Terminal**.

**Watching and taking over the desktop.** Once a bot opens a window, **Live View → Screen** shows
the computer's whole desktop, scaled to fit; the **Desktop / Browser** switch above it shows the
bot's browser page instead, and **Full screen** fills your monitor with it (Escape leaves).
**Take control** sends your clicks and keys to that screen and pauses
the bot. Press **Escape** to get your keyboard back, then **Done, hand back** to let the bot carry
on. After upgrading, the guest image must match the server: Uggla downloads the new one, and a
self-built image needs `./scripts/build-guest-image.sh` again.

The first time a bot uses its computer, Uggla downloads the release's guest image (pinned by
digest, signed). For the system service, use Docker. Podman (`UGGLA_SANDBOX=podman`) works when you
run `uggla-server` as your own user with `systemctl --user enable --now podman.socket`.

**Saved logins.** A bot with a computer can ask which saved logins you have granted it
(`list_vault_handles`). It sees each login's handle, kind and allowed origin, never the secret. To
give a bot a login, add it on the **Vault** page (shown when **Settings → Interface → Advanced
tools** is on) and grant that bot access. Saved logins are not used in the local browser or in
terminal commands.

## Where things are

| What | `.deb` | Tarball |
| --- | --- | --- |
| Program | `/usr/bin/uggla-server` | `/usr/local/bin/uggla-server` |
| Web app | `/usr/share/uggla/web` | `/usr/local/share/uggla/web` |
| Settings | `/etc/uggla/uggla.env` | same |
| Secrets (root only) | `/etc/uggla/credentials/` | same |
| Data | `/var/lib/uggla/` | same |
| Logs | `journalctl -u uggla` | same |

The database is encrypted. Its key comes from `/etc/uggla/credentials/db-passphrase`, created at
install and never replaced. **Without that file the data cannot be read.**

## Looks and themes

Uggla opens in glass: frosted panes over a bright wallpaper, **Glass dark** if your system is set
to dark and **Glass light** otherwise, following the system as it changes. If your system asks for
more contrast, **High contrast** is used instead. A theme you picked yourself is always kept, also
from before glass became the default.

**Dark theme** in the menu on your initials, at the foot of the left side, switches between light and
dark; following the system and high contrast are in **Settings → Display & localization
preferences**. The choice is remembered in your browser. In a glass theme, **Settings → Display & localization
preferences** also has:

- **Wallpaper:** five bright pictures and the soft gradient, or **Your picture** (PNG, JPEG or
  WebP, up to 8 MB; SVG is refused). Your picture stays in this browser and is never sent to the
  server; **Remove** goes back to a built-in wallpaper.
- **Glass strength:** from frosted to clear. Text stays at 4.5:1 contrast or more at every setting,
  over every wallpaper.
- **Glass menus:** menus, dropdowns and pickers as glass, or solid.
- **Glass lens** (Chrome, Edge and other Chromium browsers only; off by default): bends the
  wallpaper along the edges of the side panel and dialogs. It uses more graphics power.

The sign-in page uses the same wallpaper and glass. With **Reduce transparency** on in your system,
every pane is solid; with **Reduce motion** or **Reduce transparency** on, the lens stays off.

Buttons that show only an icon have a tooltip with their name; hover or focus one, and press
Escape to close it.

## Deleting things

| What | How | What stays |
| --- | --- | --- |
| A side chat | The bin beside it in the chat list | Receipts and the audit log |
| A routine | **Delete** on its card | Receipts and the audit log |

A chat or routine with a run still under way is not deleted: stop the run first. A group's
conversation goes with the group. A deleted chat is hidden and cannot be opened again. Deleting it does not erase its messages from
the database: they stay there, encrypted, marked as deleted.

## Upgrade

```bash
sudo apt install ./uggla_<new-version>_amd64.deb                      # .deb
sudo ./install.sh upgrade --pubkey uggla-release.pub                  # tarball, from the new bundle
```

Data, settings and secrets are kept; going from 0.1.0-beta.2 to 0.1.0-beta.4 updates the
database by itself at the first start. Running jobs stop for the restart and continue from their
last step afterwards. The tarball keeps the previous version: `sudo ./install.sh rollback`.

## Back up and restore

Back up the data **and** its key together, with the service stopped so the database is consistent:

```bash
sudo systemctl stop uggla
sudo tar -czf uggla-backup-$(date +%F).tar.gz /var/lib/uggla /etc/uggla
sudo systemctl start uggla
```

Restore on the same or a new machine (install Uggla first):

```bash
sudo systemctl stop uggla
sudo tar -xzf uggla-backup-<date>.tar.gz -C /
sudo chown -R uggla:uggla /var/lib/uggla
sudo systemctl start uggla
```

Keep backups somewhere safe: they contain the key to everything in them.

## Uninstall

```bash
sudo apt remove uggla            # keeps data, settings and secrets
sudo apt purge uggla             # deletes them too — there is no undo
sudo ./install.sh uninstall      # tarball; add --purge to delete data
```

## Logs and reporting a problem

```bash
journalctl -u uggla -f                          # follow the log
journalctl -u uggla --since "10 min ago"        # recent history
```

For more detail, add `RUST_LOG=debug` to `/etc/uggla/uggla.env` and restart. Your API key is never
logged, but read logs before sharing them: they can name sites and files your bots used.

To report a problem, open **Settings → General → About**, press **Copy details for a bug report**,
and include it with what you did, what you expected, and the relevant log lines. If a screen
breaks, its **Copy error details** button gives the technical part. Security issues go to the
address in [SECURITY.md](../SECURITY.md), not a public issue.

## Troubleshooting

| Symptom | What to do |
| --- | --- |
| The page says it can't reach the server | `systemctl status uggla`; then `journalctl -u uggla -n 50`. |
| `127.0.0.1:8081 is already in use` | Another Uggla or program has the port. Stop it, or set `UGGLA_BIND_ADDR` in `uggla.env`. |
| `could not unlock …: Its key is kept in the OS keychain` | Running `uggla-server` by hand without a desktop keyring. Set `UGGLA_DB_PASSPHRASE` (the service already does this for you). |
| `UGGLA_DB_PASSPHRASE is not the passphrase this database was created with` | `/etc/uggla/credentials/db-passphrase` was replaced. Restore it from your backup. |
| Bots reply "Blocked by data residency" | Settings → Models → **Accept and use it**, or `UGGLA_ORG_RESIDENCY=other`. |
| Every run fails right away | No model key: Settings → Models. A rejected key says so there when saved. |
| Live View says **This bot has no computer right now** | Bot computers are off: see [Bot computers](#bot-computers-optional). |
| **Couldn't list models from the provider** | Choose a provider in Settings → Models and press **Save and check**, which says what went wrong. You can also type a model ID. |
| A bot's computer does not start | `UGGLA_SANDBOX` set? The `uggla` user in the `docker` group? See the log line that follows "computer". |
| The browser in a bot's computer fails to start | Ubuntu 24.04+: `sudo sysctl -w kernel.apparmor_restrict_unprivileged_userns=0`, and persist it in `/etc/sysctl.d/`. |
| `Podman's API socket was not found` | `sudo systemctl enable --now podman.socket`, or set `DOCKER_HOST`. |
| Forgot the password | On the sign-in page choose **Locked out? Use the install token** and paste `sudo cat /etc/uggla/credentials/api-token`. To choose a new password without the old one: `sudo systemctl stop uggla && sudo rm /var/lib/uggla/uggla.credentials.json && sudo systemctl start uggla`; the create-account screen returns, still gated by the install token. |

## Known limitations in this beta

- **Linux x86-64 only.** No native desktop app (the menu entry opens the web app), Windows/macOS
  installers, ARM builds or auto-update yet; upgrade by installing the next release.
- **Deleting is hiding, not purging.** A deleted chat keeps its messages in the encrypted database.
- **One owner account.** There are no other users or roles in the local edition.
- **Bot computers use containers**, which suit your own use, not untrusted users. The system
  service supports Docker; Podman only when you run the server as your own user.
- **Taught skills** are recorded from Live View through the API (`/v1/bots/{id}/teach`); the
  **Skills** screen then shows them for approval. Memory, Skills and Files each have a screen.
- **OAuth tokens for connectors** are refreshed automatically when the provider issued a refresh
  token. Press Connect again if the provider revokes it, or for tokens you pasted in by hand.
- **English, and a German draft** that a native speaker has not reviewed. Some newer screens, such
  as **Work**, are in English only.
- **Web search** without a search-provider key uses DuckDuckGo's instant answers, which return
  little for general questions. Set e.g. `UGGLA_TAVILY_API_KEY`.
- **The Chromium version** in bot computers is fixed per Uggla release, not updated in between.
- **Take control** sends clicks, not drags, and cannot catch your own browser's shortcuts such as
  Ctrl+W or Ctrl+T. The bot's browser shows on the desktop only with
  `UGGLA_SANDBOX_BROWSER_ON_DESKTOP=1`, which is off by default; otherwise use the Browser view.
## Your own MCP server

On the **Connectors** page choose **Add your own server**, give it a name and its `https://`
address (and an access token if it needs one), then give a bot access.

- Tools the server marks as read-only run without asking. Every other call waits for your
  approval, even if a rule would normally allow it.
- If a tool changes on the server, calls to it are refused until you press **Refresh tools**.
- The address must be public. Servers on this computer or your local network are refused, and so
  are servers started as a local command.

