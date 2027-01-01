# Running the server

Uggla is in beta. To install a release on Linux, start with the [beta guide](beta.md); this page
lists every setting and how to run Uggla from a checkout.

## Local edition

```sh
# Web app with the sign-in page switched on. `npx` fetches pnpm, so it need not be installed.
(cd apps/web && npx --yes pnpm@10 install && VITE_LOGIN_ENABLED=1 npx --yes pnpm@10 build)

export UGGLA_WEB_DIR=apps/web/dist
export UGGLA_LLM_PROVIDER=anthropic
export UGGLA_LLM_API_KEY=...                       # your own key
export UGGLA_ORG_RESIDENCY=other                   # see "Residency" below
cargo run -p server-local
```

Open <http://127.0.0.1:8081>. Set each bot's model to one your provider offers.

For development, one script builds the backend and runs it together with the Vite dev server
(<http://localhost:5173>). It reads settings from `~/.config/uggla/env` (format:
`.config/uggla/env-example`) and prints the install token. Ctrl-C stops both.

- Linux and macOS: `./scripts/start.sh`
- Windows (PowerShell): `pwsh -File scripts\windows\start.ps1`. Bot computers need Docker Desktop
  and the `uggla/guest:013` image, which has to be built from WSL or Linux with
  `scripts/build-guest-image.sh`. If neither is available and `UGGLA_SANDBOX` is unset, the script
  starts without bot computers.

### Signing in

There is no default account. The first time you open the web app it shows **Create your admin
account**: choose a username and a password (at least 10 characters, not the username, not an
obvious guess). The account is kept as an Argon2id hash, mode 0600, in
`<database>.credentials.json`.

- Creating the account needs the **install token**, so someone else who can reach the server cannot
  claim it first. It is `UGGLA_API_TOKEN` when set (`scripts/start.sh` makes one each start and
  prints it). Without it, the server makes a one-time setup token and prints it in its terminal.
- Once the account exists, the page only offers sign-in. A wrong username and a wrong password get
  the same answer.
- Failed sign-ins are limited per client: five wrong passwords, tokens or setup attempts and that
  address waits a minute. Fifty failures from anywhere pause sign-in for everyone for a minute.
- Change the password from the account page (`/auth`). Changing it signs out other browsers.
- Locked out? "Locked out? Use the install token" (or "Forgot password?") signs you in with
  `UGGLA_API_TOKEN`. To choose a new password without the old one, stop the server, delete
  `<database>.credentials.json` and start it again: the first-run screen comes back, still gated by
  the install token.
- Installs from before this change that never replaced the old starting password are treated as
  having no account: the first-run screen appears and the old starting password no longer works.
- The server listens on `127.0.0.1` unless `UGGLA_BIND_ADDR` says otherwise, and the sign-in page
  shows the address. Bound to anything else, such as `0.0.0.0`, the page warns that other devices
  can reach it. The server speaks plain HTTP, so passwords and session cookies would cross your
  network unencrypted: put TLS in front of it (a reverse proxy) before you do that.

### Where your data lives

Everything the local edition keeps is on this computer, next to the database
(`UGGLA_DB_PATH`; see [Settings](#settings) for the default):

| File | What it holds |
| --- | --- |
| `<database>` | Bots, chats, runs, approvals and the audit log, encrypted (SQLCipher). |
| `<database>.credentials.json` | Your username and the Argon2id hash of your password. |
| `<database>.model.json` | The model provider you chose, with its key sealed by the vault. |
| `<database>.tombstones.json` | Records of erased data, so it stays erased. |
| `<database>.sandboxes/` | Files in each bot's computer, when bot computers are on. |

What leaves the computer is what a run needs: messages sent to the model provider you configured,
and calls to the connectors and websites your bots use, subject to the approvals you give in the app.

## Settings

| Variable | Default | Meaning |
| --- | --- | --- |
| `UGGLA_API_TOKEN` | none | Install token: creates the first account, signs in when locked out, and authorises scripts. Without it a one-time setup token is printed on first run. Hosted edition requires it. |
| `UGGLA_BIND_ADDR` | `127.0.0.1:8081` (hosted `:8080`) | Listen address. Keep it on `127.0.0.1` unless you have put TLS in front; the sign-in page warns otherwise. |
| `UGGLA_ALLOWED_ORIGINS` | the listen address | Browser origins allowed to open a WebSocket, separated by commas. Nothing else on this computer is allowed by default, whatever its port. |
| `UGGLA_SECURE_COOKIE` | off | `1` marks the sign-in cookie `Secure`, so it never travels over plain HTTP. Set it when TLS is in front. |
| `UGGLA_TRUSTED_PROXY` | none | Addresses of your reverse proxies, separated by commas. Wrong passwords are then counted per client, taken from the `X-Forwarded-For` they add, and not for the proxy as a whole. |
| `UGGLA_WEB_DIR` | none | Built web app to serve. |
| `UGGLA_DB_PATH` | your data folder | Local database file. Default `$XDG_DATA_HOME/uggla/uggla.db`, else `~/.local/share/uggla/uggla.db` (`~/Library/Application Support/Uggla` on macOS, `%LOCALAPPDATA%\Uggla` on Windows). An existing `./uggla-local.db` in the working directory is still used. |
| `UGGLA_DB_PASSPHRASE` | none | Derives the local keys from a passphrase. Without it they live in the OS keychain. |
| `UGGLA_LLM_PROVIDER` | none | `anthropic`, `openai`, `gemini`, `deepseek`, `nvidia` or `openai-compat`. Unset: every run fails. |
| `UGGLA_LLM_API_KEY` | none | Provider key. |
| `UGGLA_LLM_BASE_URL` | vendor address | Required for `openai-compat`. `nvidia` defaults to `https://integrate.api.nvidia.com/v1`; set it to use a self-hosted NIM instead. Plain `http` is accepted on localhost only. |
| `UGGLA_LLM_REGION` | unknown | Region of the provider endpoint. |
| `UGGLA_LLM_EXTRA_API_KEYS` | none | More keys of yours for the same provider, separated by commas or new lines. See [When a model keeps failing](#when-a-model-keeps-failing). |
| `UGGLA_LLM_QUOTA_MARGIN_PERCENT` | `10` | A key with less than this share of its limit left is rested until the limit resets, if another key can take over. |
| `UGGLA_LLM_BACKUP_PROVIDER`, `UGGLA_LLM_BACKUP_MODEL`, `UGGLA_LLM_BACKUP_API_KEY`, `UGGLA_LLM_BACKUP_BASE_URL`, `UGGLA_LLM_BACKUP_REGION` | none | A second provider for runs when the first has nothing left. It passes the same residency rules. |
| `UGGLA_HARNESS_CONFINE` | `off` for Antigravity, `required` for Claude Code and Codex (`auto` on Windows) | Whether a coding agent is shut in by the operating system: `auto`, `required` or `off`. A value you set counts for all three. See [harnesses.md](harnesses.md). |
| `UGGLA_CLAUDE_OWN_LOGIN` | off | `1` lets the installed `claude` answer with the sign-in of the person who runs Uggla, instead of an API key. It then runs with that person's full rights, so it does not start when `UGGLA_HARNESS_CONFINE` is set to anything but `off`, and never on a shared server. Read [With your own sign-in](harnesses.md#with-your-own-sign-in) first. |
| `UGGLA_AGY_BIN`, `AGY_BIN` | unset | Where the Antigravity CLI is, if not on `PATH` or in `~/.local/bin`. |
| `ANTIGRAVITY_ACP_AUTH_METHOD` | unset | How `agy` signs in: `oauth-personal`, `oauth-business`, `gemini-api-key` or `agent-platform`. See [harnesses.md](harnesses.md). |
| `UGGLA_HARNESS_MAX_QUOTA_WAIT_SECS` | `600` | Longest a chat turn waits for a coding agent's quota to come back. `0` never waits. |
| `UGGLA_ORG_RESIDENCY` | `eu` | `eu` or `other`. |
| `UGGLA_SANDBOX` | off | `docker` or `podman` gives each bot its own computer (local edition only). `firecracker` gives each one a virtual machine of its own; see [Bot computers in microVMs](#bot-computers-in-microvms). If the host can't do that, no bot computers start: Uggla never falls back to containers. Podman is reached through its Docker-compatible socket: `DOCKER_HOST`, else `$XDG_RUNTIME_DIR/podman/podman.sock`, else `/run/podman/podman.sock`. |
| `UGGLA_SANDBOX_IMAGE` | release builds: the published image, pinned by digest; development builds: `uggla/guest:013` (`s1` when browser mode is off) | Guest image. Only an image named by digest (`name@sha256:…`) is downloaded automatically; a missing tag must be built with `scripts/build-guest-image.sh`. |
| `UGGLA_SANDBOX_BROWSER` | on | `0` runs terminal-only computers: the `s1` image and the plain container profile, with no browser. |
| `UGGLA_SANDBOX_BROWSER_APART` | on | The browser runs in a second container, so commands can't read what you signed in to. It starts when a bot first uses its browser and may use as much memory as `UGGLA_SANDBOX_MEMORY_MB` again. `0` runs both in one container; a bot that read outside content then asks before it runs commands. Not available with the browser on the desktop or with Firecracker. |
| `UGGLA_SANDBOX_BROWSER_ON_DESKTOP` | off | `1` shows each computer's browser on its desktop, so it appears in Live View with the other windows. Off, the browser runs headless as before. See "The desktop". |
| `UGGLA_TAVILY_API_KEY`, `UGGLA_BRAVE_API_KEY`, `UGGLA_EXA_API_KEY`, `UGGLA_YOUCOM_API_KEY`, `UGGLA_FIRECRAWL_API_KEY` | unset | Enables that provider for the `web_search` tool and makes it the default. Without any key, search uses DuckDuckGo's free instant-answer endpoint, which returns nothing for general queries. |
| `UGGLA_SEARCH_PROVIDER` | first keyed provider | Picks the default provider (`tavily`, `brave`, `exa`, `youcom`, `firecrawl`, `duckduckgo`). Ignored if not configured. |
| `UGGLA_SANDBOX_CPUS`, `UGGLA_SANDBOX_MEMORY_MB`, `UGGLA_SANDBOX_PIDS`, `UGGLA_SANDBOX_DISK_MB` | `2`, `2048`, `512`, `4096` | What one computer may use. The disk limit applies to microVMs only: a container's files are a folder on your disk, with no limit. Installing and building software needs more than browsing. |
| `UGGLA_LOCAL_BROWSER_BIN` | first of `google-chrome`, `chromium`, `brave-browser`, `microsoft-edge` on `PATH` | The browser used for the local browser (spec 016). The bot can use it only after you turn it on in the chat for that bot. |
| `UGGLA_LOCAL_BROWSER_HEADLESS` | off | `1` hides the window (tests, machines without a display). |
| `UGGLA_SANDBOX_MAX` | `4` | Most computers running at once. |
| `UGGLA_SANDBOX_IDLE_SECS` | `900` | A computer unused this long is removed. Its files are kept. |
| `UGGLA_MAX_STEPS` | `100` | Steps one run may take, from 4 to 1000. Model calls and tool calls both count. The last step is kept for the answer. There is no "unlimited": a bot going in circles would keep spending. |
| `UGGLA_EVENT_POLL_SECS` | `60` | How often connected apps are checked for new events. |
| `UGGLA_LOG_FORMAT` | `text` on a terminal, else `json` | Log format. `RUST_LOG` sets the level (default `info`). |

`uggla-server --help` lists the main settings; `--version` prints the version, which `/healthz` and
**Settings → General → About** also show. Stopping the server (Ctrl-C or SIGTERM) lets open requests
finish for up to 10 seconds; jobs that were running continue from their last step on the next start.

`UGGLA_API_TOKEN`, `UGGLA_LLM_API_KEY` and `UGGLA_DB_PASSPHRASE` can instead be read from a
file named by `<NAME>_FILE`.

## Residency

The default is `eu`, which is fail-closed: a provider reached with your own key has unverified data
retention, so every run is blocked until an owner accepts that. **Settings → Models** shows the
block and an **Accept and use it** button. The acceptance is recorded per provider type, audited as
a ZDR waiver (`zdr.waiver_granted`), kept across restarts, and can be withdrawn there at any time.
Changing to a provider of another type asks again. Choose `UGGLA_ORG_RESIDENCY=other` instead only
if your organisation has no EU residency requirement.

## Bot computers

Needs Linux and Docker or Podman. Release builds download their guest image on first use. For a
development build, build it once:

```sh
rustup target add x86_64-unknown-linux-musl
./scripts/build-guest-image.sh
```

Then start the server with `UGGLA_SANDBOX=docker` (or `podman`). Bots get `shell_exec`, `read_file` and
`write_file`, and the Computer panel gets a terminal. Commands and file reads or writes inside the bot's
own computer run without asking, by design: they cannot touch your machine, and the chat marks those
steps "Auto-approved: runs only inside the bot's computer". The exception is a computer on which someone
signed in to a site: see [When a bot asks first](#when-a-bot-asks-first). Approval is asked for actions with
consequences outside it: creating or deleting bots, lending a bot's computer to another bot, uploading a
file out of the computer, connector writes, and browser steps that submit, send, spend or delete.
The container has no network interface of its own; the internet is reachable only through the filtered
proxy (see below). Each computer also has a real browser and a graphical desktop. Files are in the
`*.sandboxes` folder next to the database.

Container isolation is meant for your own use, not for untrusted users. Docker usually runs as root, so a
program that broke out of a container would be root on your machine. Uggla says so in its log and next to
the computer when that is the case; rootless Podman or rootless Docker avoids it.

When the server stops, it stops the bots' computers. After a crash, the next start removes the ones left
running. Containers made before this version have no label to find them by; `docker ps -a --filter
name=uggla-sbx` lists them.

### Bot computers in microVMs

With `UGGLA_SANDBOX=firecracker` each bot computer is a virtual machine with its own kernel, and a
bot can be allowed to be root in it and install system packages. It is for a Linux x86-64 host with
`/dev/kvm`, needs a build with the driver in it, and **the server must run as root**, because
Firecracker's jailer does. That is a real cost: everything else the server does then runs as root
too. Use a machine that does nothing else.

```sh
cargo build --release -p server-local --features uggla-agent/microvm
scripts/build-guest-image.sh
scripts/build-microvm-image.sh rootfs.ext4 --from uggla/guest:013   # prints its SHA-256
sudo install -m 644 rootfs.ext4 /srv/images/rootfs.ext4
```

You also need the `firecracker` and `jailer` binaries, `mkfs.ext4`, and an uncompressed guest kernel.
Firecracker publishes kernels for its own tests; 6.1 has what is needed (ext4, overlayfs, vsock).

| Variable | Default | Meaning |
| --- | --- | --- |
| `UGGLA_FC_KERNEL`, `UGGLA_FC_KERNEL_SHA256` | required | The guest kernel and its digest, checked before every start. |
| `UGGLA_FC_ROOTFS`, `UGGLA_FC_ROOTFS_SHA256` | required | The guest system and its digest. |
| `UGGLA_FC_BOT_ROOT` | off | `1` lets the bot be root in its own machine (`sudo apk add …`). |
| `UGGLA_FC_BIN`, `UGGLA_FC_JAILER` | `/usr/local/bin/…` | The two binaries. |
| `UGGLA_FC_CHROOT_BASE` | `/srv/uggla-jailer` | Where the jails are. It must exist. One server at a time uses it. |
| `UGGLA_FC_VOLUME_DIR` | `volumes` in it | The bots' disks, on the same filesystem. |
| `UGGLA_FC_UID_BASE`, `UGGLA_FC_MAX_VMS` | `900000`, `64` | Each machine runs as a user of its own from this range. |
| `UGGLA_FC_BOOT_TIMEOUT_SECS` | `30` | How long a guest may take to answer. |

What is different from a container:

- A bot's files are on its own disk, not in a folder on the host. The Files page, uploads and
  downloads go through the guest and start the computer if it is asleep. A bot moved from
  containers starts with an empty disk. The disks are **not encrypted** by Uggla.
- With `UGGLA_FC_BOT_ROOT=1`, what the bot changes outside `/workspace` is on a second disk laid over
  the read-only system. If it breaks its system, delete `<bot id>.system.ext4` in the volume folder
  while its computer is stopped; its files stay.
- There is still no network interface, for root either. Everything goes through the filtered proxy.
- Docker inside the machine is not set up or tested.

This was run in the app with Firecracker 1.19 and its jailer on one x86-64 Linux machine with KVM,
with a stand-in model: the screen, terminal and files, blocked addresses, sleep and wake, root for the
bot, and recovery after the server was killed. CI has no KVM, so it does not repeat this. See
`specs/008-multitenant-hardening/isolation-status.md`.

## Background tasks

A bot can hand longer work to a background task. The chat shows how many are running; open one to
see its steps or cancel it. The result is posted into the conversation. Up to three run at once per
conversation. Cancelling a reply does not cancel tasks it already started.

## Web search

Bots are offered `web_search`. It sends the query to the search provider you set a key for (see
`UGGLA_SEARCH_PROVIDER` under [Settings](#settings)), or to DuckDuckGo without one.

## Hosted edition

The server runs your bots' replies itself. `cargo run -p worker` is optional: it takes over runs
abandoned by a stopped server, using the same settings.

Also needs `UGGLA_PG_URL`, `UGGLA_AUDIT_KEK_HEX`, `UGGLA_KMS_KEY_ID`,
`UGGLA_APPROVAL_SEED_HEX` (64 hex characters), `AWS_REGION`, `AWS_ACCESS_KEY_ID` and
`AWS_SECRET_ACCESS_KEY`. Set `UGGLA_TOMBSTONE_BUCKET` (with Object Lock) to enable erasure.
There is no browser sign-in for the hosted edition yet. It has not been run against real AWS.

## Routines, memory, skills and receipts

Routines, Memory, Skills, Files and Approvals have screens in the app. This table is for using them
through the API with `Authorization: Bearer <token>`; the server lists every route at
`/v1/openapi.json`.

| Path | Purpose |
| --- | --- |
| `/v1/routines` | List and create; `{id}` (delete), `{id}/toggle`, `{id}/trigger`, `{id}/runs`, `{id}/forecast`. |
| `/v1/memories` | List, edit, delete, and approve pending ones. |
| `/v1/skills` | List, publish, allow for a bot, revoke. |
| `/v1/proposals` | Review taught skills. |
| `/v1/runs/{id}/receipt` | Signed record of a finished run. |
| `/v1/receipts/public-key` | Key for checking receipts offline. |

Check a receipt with `receipt-verify receipt.json --pubkey key-file`.

A routine that was due while the server was stopped follows its catch-up setting: run the latest
missed time once (default), run the latest few, or skip.

### Chat apps

Under **Work → Chat apps** you can connect Telegram, Slack or Discord, then talk to a bot and approve
its actions from your phone. Local edition only. The server asks the service for new messages, so it
needs no public address and no open port.

[Chat apps](chat-apps.md) has the steps for each service: making the Telegram bot or the Slack app,
pairing, the commands, approving, and what to do when it does not work.

The approvals page is made for a phone too, and the web app can be installed to the home screen. It
sends no push notifications itself; the chat apps do that.

### Webhooks

`GET /v1/routines/{id}/webhook` returns the secret. Send `POST /v1/hooks/{id}` with:

- `x-uggla-timestamp`: Unix time in seconds.
- `x-uggla-delivery`: a unique id, without a colon; repeats are ignored.
- `x-uggla-signature`: `sha256=` followed by the hex HMAC-SHA256 of `v2:{timestamp}:{delivery}:{body}`.
  Earlier versions signed `v1:{timestamp}:{body}`. That is refused now, because a captured request
  could be sent again under a new delivery id.

The body may be at most 256 KiB.

## Headless Linux

Installing a release (`.deb` or signed tarball), upgrading, backing up and removing it are in the
[beta guide](beta.md). To build the packages yourself:

```sh
openssl genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:3072 -out sign.key   # keep private
openssl pkey -in sign.key -pubout -out sign.pub

cargo build --release --locked -p server-local -p uggla-receipts
UGGLA_SIGN_KEY=sign.key dist/package.sh                                     # tarball, to target/dist
UGGLA_SIGN_KEY=sign.key scripts/package-linux-deb.sh                        # .deb, to target/dist
```

The web app is built with sign-in on if pnpm is installed and `apps/web` dependencies are in
place, or taken from `UGGLA_WEB_DIST`; the `.deb` requires it.

On the target machine, unpack the tarball and run `sudo ./install.sh install --pubkey sign.pub`
(later `upgrade`, `rollback`, or `uninstall [--purge]`). Settings go in `/etc/uggla/uggla.env`;
secrets are separate root-only files that the installer creates.

## Bot Computer (Browser, Live Screen & Take Control)

With `UGGLA_SANDBOX=docker`, each bot gets its own computer with a real Chromium. The browser's own process sandbox stays on; there is no `--no-sandbox`.

**Host requirements**

- Docker (or a compatible engine) reachable from the server.
- The kernel must allow unprivileged user namespaces, because Chromium's sandbox uses them. On Ubuntu 24.04 and later run `sudo sysctl -w kernel.apparmor_restrict_unprivileged_userns=0` (persist it in `/etc/sysctl.d/`). If it is blocked, the browser fails to start and the error says why.

**Set up**

1. Build the guest image: `./scripts/build-guest-image.sh`. It builds a static `sandboxd`, then an Alpine image with Chromium (the Chromium version is whatever Alpine ships; it is not pinned yet).
2. Start `server-local` with `UGGLA_SANDBOX=docker`. Browser mode and the `uggla/guest:013` image are the defaults; set `UGGLA_SANDBOX_BROWSER=0` for terminal-only computers.
3. Open **Live View** for the running sandbox (`/v1/sandboxes/{id}/stream`, defaulting to **View-only**). It shows the whole desktop once the bot has started one (see below), and the bot's browser page until then; the **Desktop / Browser** switch above the screen picks one. The picture is scaled to fit the panel and keeps its shape. Frames are sent only when the screen changes, are held in memory only and are never written to disk or the database.
4. When the bot pauses at a sign-in, OTP, or CAPTCHA (`ask_human` -> `NeedsAttention`), click **Take control** (`POST /v1/sandboxes/{id}/lease`), use the pointer, keyboard and scroll, then **Done — Hand back** (`POST /v1/runs/{id}/help/resolve` + lease release). The run resumes from its saved step.
5. Manage per-bot files (`/v1/bots/{id}/files`, 10 MiB cap), clear the encrypted profile (`DELETE /v1/bots/{id}/profile`), or set per-bot egress rules (`PUT /v1/bots/{id}/egress`).

**Network access.** The computer has no network interface. Everything goes through a tunnel to the host, which checks every connection: private, loopback, link-local and metadata addresses are always refused. With no egress rules a bot can reach any public site; an `allow` rule set with `PUT /v1/bots/{id}/egress`, or under "Site to allow", limits it to the allowed domain suffixes (`block` rules always win). "Allow" on a blocked site (`POST /v1/bots/{id}/egress/allow`) adds the site to the list and never limits a bot that was not limited before. `GET /v1/bots/{id}/egress` lists every rule; `limits_bot` says which ones limit the bot. Rule changes apply to the next connection. A computer is never started before its bot's rules are loaded.

**Limits.** Up to 8 tabs, 1280×800 viewport, 3 MiB browser profile (a larger profile is refused with an error rather than saved), HTTPS is tunnelled so policy is by host name.

**Checking your setup against a real browser** (needs Docker, the image above and internet):

```text
cargo test -p uggla-tests --test integration browser_live_013 -- --ignored --nocapture --test-threads=1
```


## The desktop

Each computer has a 1280x800 virtual screen with a window manager (Xvfb and openbox). Bots use it
through `desktop_run`, `desktop_windows`, `desktop_screenshot`, `desktop_click`, `desktop_type`,
`desktop_key` and `desktop_focus`. The screen starts the first time a bot uses it, and apps run as
the same unprivileged user as the shell, inside the same container limits. Screenshots are saved under
`screenshots/` in the workspace. The bot reads the window list, not the pixels, so it works best with
apps it can also check from files or the shell. It cannot yet look at the screen the way a person does.

Once the desktop is running, **Live View** shows the whole desktop instead of the browser page. The
**Desktop / Browser** switch above the screen chooses which one you watch; anyone watching may use it,
with or without control. If you choose the desktop and none is running yet, Live View keeps showing
the browser page and says so. **Full screen**, beside the switch, fills your monitor with the screen,
the switch and the control bar; Escape on the screen leaves it. Firefox keeps that Escape for itself,
so there a second Escape gives the keyboard back. The computer reads the screen straight from the X server into memory
and sends it as JPEG; nothing is saved. During **Take control**, clicks, keys and the mouse wheel go
to whichever screen Live View shows. On the desktop they are applied with XTest over the local X socket: clicks are scaled to the
1280x800 screen, right-click and modifiers (Ctrl, Shift, Alt) work, and every key still held is let
go of at hand back, when Live View closes or when the lease ends, so the bot never carries on with
a key stuck down. Switching to the browser view lets go of held desktop keys too. The bot stays
paused while you hold control.

**Taking control in the web app.** Take control puts your keyboard on the remote screen, which gets
a thick border and a bar above it that says you have control. Every key typed there goes to the bot
computer, Tab and Ctrl+K included, and none reaches Uggla's own shortcuts. Press **Escape** to give
the keyboard back to the page: focus moves to **Done, hand back**, so Escape then Enter ends control.
To send Escape itself to the computer, use **Send Escape**. Click the screen, or Tab to it, to type
into it again. Clicks are a press and release; dragging is not supported yet. A few shortcuts belong
to your own browser and cannot be caught by any web page (in Chromium, Ctrl+W, Ctrl+T and Ctrl+N):
they act on your browser, not the bot's computer. View-only stays view-only, and a
lease only counts in its own organisation. The bot computer image must be rebuilt (`./scripts/build-guest-image.sh`) after upgrading: an
older image is refused with an error that says so.

With `UGGLA_SANDBOX_BROWSER_ON_DESKTOP=1`, the browser opens on the desktop too, full screen with no
address bar or tabs, so you see it in Live View beside the other windows and Take control reaches it
there. The computer starts the desktop itself when the browser first opens. The bot's browser tools
work the same way, a password is still typed only on the site it belongs to, and the container keeps
every limit it has with a headless browser: same user, no network interface, read-only root, dropped
capabilities, Chromium's own sandbox on, and the X server on its local socket only. If the desktop
or the windowed browser cannot start, the browser runs headless instead. This is off by default
because it has not yet been tried against the published image, and because a windowed browser
likely lets someone with Take control open its developer tools from the keyboard, which a headless
one does not.

Live View sends each screen frame as one binary WebSocket message: `USF1`, then a source byte
(0 browser, 1 desktop), a format byte (0 PNG, 1 JPEG), width and height as big-endian 16-bit
numbers, then the image. Status lines, terminal output and errors stay JSON text. To choose a
screen, the client sends `{"type":"show_screen","source":"desktop"}` (or `"browser"`, or `null` to
let the server pick); it is not input, so it needs no lease.

## Talking to a bot while it works

You can send a message while a bot is busy. It reads the message before its next step and changes
course without starting over; it is told the message arrived mid-work. If the message arrives while
the bot is writing its final answer, a follow-up run answers it, so nothing goes unanswered. Messages
sent while a run is waiting for your approval start their own run, as before.

Bots also keep their own task list (`update_plan`). It shows in the activity view as a checklist and
is stored with the run, so it survives a restart. It does not carry over to a later run.

## Pages

A bot can write a report or summary as a page (`publish_page`: Markdown, one slug per report) and update
the same page next time. Everyone in the organisation can read pages under **Pages** in the app; they are
shown as sanitised text, and a page written after the bot read untrusted content says so. Pages are
stored sealed like messages, are not public links, and can be deleted from the Pages view.

## Several bots working together

A bot in a normal conversation can use `list_bots`, `delegate_to_bot`, `message_bot`, `create_bot`, `create_bots` (up to 100 bots under one approval) and `delete_bot`. Creating or deleting bots asks the person first.
Delegating starts the other bot on a job in the background, with its own computer and permissions.
`message_bot` keeps a conversation with that bot: each message carries the recent exchange, the reply
is posted in your conversation, and the asking bot gets a turn to answer it. After three such turns in
a row without a person writing, the bots stop and wait for you. Creating a bot asks for your approval.
The Team and background tasks list in the chat shows who is working on what. Bots that were started by
another bot cannot start more.

`delegate_to_bot` and `message_bot` accept `share_computer`, which lends the bot your bot's computer
(browser, desktop and files) for that job; it asks for approval. Write `@BotName` at the start of a
message to send it straight to that bot. An unfinished plan from the previous run of a conversation is
carried into the next one.

## Connecting an account with OAuth

In **Connectors**, enter the client ID (and client secret, if your provider requires one) of an OAuth
app you created with that provider, then press **Connect**. A sign-in tab opens; when you approve, the
provider redirects to `/v1/oauth/callback` on this server, which exchanges the code (PKCE) and stores the
tokens in the vault. The redirect URL to register with the provider is
`http://127.0.0.1:8081/v1/oauth/callback` on the local edition. The client secret is kept in the vault,
never returned by the API. Pending sign-ins expire after ten minutes and work once. Tokens are not
refreshed automatically yet; when one expires, press Connect again.

## The computer's shell and the internet

A bot's shell reaches the internet through the same filtered proxy as its browser, so `git`, `curl`,
`pip` and `npm` work, and compilers are installed. The container itself has no network interface.

- Private, loopback, link-local and cloud-metadata addresses are refused. Every destination is logged.
- The bot's Blocked-sites list applies. An allow rule restricts the bot to those sites only.
- The root filesystem is read-only and the user is not root, so system packages (`apk`) cannot be
  installed. Install into the workspace: `pip install --user`, `npm install`, or a virtualenv. Caches
  and installs persist in the bot's workspace.
- Rebuild the image with `scripts/build-guest-image.sh` after pulling this change. A computer that is
  already running keeps its old image until it idles out (15 minutes by default).

## Answering chat with Antigravity

Chat can be answered by Google's Antigravity CLI (`agy`) instead of your model provider. It uses your
own Google sign-in, and Uggla never reads it.

1. Install `agy`. Uggla finds it on your `PATH` or in `~/.local/bin`; otherwise set `UGGLA_AGY_BIN`
   (or `AGY_BIN`).
2. Open **Settings → Models**, choose **Antigravity (agy, your Google sign-in)** and click **Use
   Antigravity**. It signs in through `agy` if needed. **Settings → Models → Harness** shows
   the same choice.
3. Chat now answers with Antigravity, and the message box shows its name. Choose another provider
   or click **Stop using** to go back.

What to expect:

- `agy` runs its own loop and tools on this computer. Before it writes a file, edits, deletes or runs
  a command, Uggla shows an approval card with what it wants to do. **Approve once** covers that one
  request; **Approve for this run** covers later requests of the same kind in that turn. Reading
  files inside its own workspace (`~/.uggla/harness-workspace`) needs no card.
- It knows which bot it is answering as and follows that bot's instructions.
- It can use Uggla's own tools: list bots, groups and the bot's skills, and recall memory without
  asking; and, each time you approve, save a memory, create a bot or a group, or write a file or run
  a command in the bot's own computer (this needs `UGGLA_SANDBOX`, see above). Anything from the
  computer or a skill counts as outside content.
- Background tasks and routines still use your normal model.
- The choice is kept in memory: after the server restarts, choose Antigravity again.

Details, limits and how it was checked are in [harnesses.md](harnesses.md).

## Choosing a model

When you create or configure a bot, the model list comes from your provider: the server asks it which
models your key can use (`GET /v1/models`, cached for five minutes) and new bots start on
`UGGLA_LLM_MODEL` if set, otherwise the provider's first model. If the provider can't list models,
the field becomes a text box for a model ID. OpenAI's list is narrowed to chat models.

NVIDIA (`UGGLA_LLM_PROVIDER=nvidia`, key from <https://build.nvidia.com>, starts with `nvapi-`)
lists its whole catalogue, embedding and reward models included, so set `UGGLA_LLM_MODEL` to a chat
model that supports tool calls, or pick one per bot. Its free tier is rate-limited and meant for
trying things out; check NVIDIA's terms before relying on it.

## Interface

**Settings → Interface → Advanced tools** shows Usage, Live View, Vault and the full detail of each
step. Simple, the default, hides them; nothing is lost by switching. A bot's settings, the threads
other bots opened with it, and its pages are in one panel: open it with the settings button in the
chat header.

### Saved logins and bots

A bot that has a computer (`UGGLA_SANDBOX`) has a tool, `list_vault_handles`, that lists the saved
logins it may use. For each one it returns the handle, the kind and the origin the login is allowed
on, and nothing else: never the value, the ciphertext or a key. Only logins with an active grant for
that bot are listed, so a login that was never granted, whose grant was revoked, or that was granted
to another bot does not appear. The tool needs no approval. A bot that lends its computer to
another bot lists the lending bot's grants, because those are the ones `browser_type` checks.

Such a bot is also told, in its instructions, how to use them: pass the handle as `secret_handle` to
`browser_type` on the allowed origin; if there is no suitable handle, ask you to add one on the
**Vault** page and grant that bot access (the page is shown when **Advanced tools** is on); never
ask you to paste a password or token into the chat; saved logins are not used in the local browser
or in terminal commands. Bots without a computer get neither the tool nor this note.

## Handing work to other bots

- A task that fails now says why on its row in the task panel (and in the report posted back
  to the asking conversation), instead of a generic "did not finish".
- Every task row has an **Open** button that jumps to the task's own conversation when it is
  listed under its bot (threads and delegations); otherwise it opens the task's activity window.
- When three tasks are already running, or the target bot is still answering your earlier
  message, a new handoff **waits** instead of being rejected. Up to five can wait per
  conversation; each starts when a slot frees. After a server restart, waiting handoffs start
  again within about five minutes.

## Undoing a file write

Bots write files without asking. Each write shows **Undo** beside it in the conversation: it puts the
file back as it was, or removes it if the write created it. The last 20 writes per bot are kept on
disk under `workspaces/.undo/`, readable only by the server's own user, so undo still works after a
server restart. Files over 1 MiB are written without an undo.

## Working with files and documents

Bots have `list_dir`, `find_files`, `search_files` and `edit_file` next to `read_file` and
`write_file`. `fetch_url` reads a web page as text and `download_file` saves a file (up to 50 MB) into the
workspace; both go through the computer's network rules and their content is untrusted.
`spreadsheet_read` shows the first rows of an .xlsx/.csv, and `docx_tracked_edit` changes Word text
as a tracked change you accept or reject in Word. `edit_file` replaces text that must match exactly once (or every match with
`replace_all`), and can be undone like a write. The guest image carries Word, Excel, PowerPoint and
PDF tooling (`python-docx`, `openpyxl`, `python-pptx`, `pypdf`, LibreOffice and poppler), so a bot
can make and edit those files in place. `scripts/check-guest-office.sh IMAGE` proves a built image
can. The image is about 1 GB larger than without Office tooling.

Open **Files** to see what each bot has made, grouped by kind. Text can be read in place;
everything can be downloaded (always as an attachment, never as a page). Earlier versions of a file
a bot changed with `write_file` or `edit_file` can be put back (the last 20 writes per bot are kept).

### Your own folders

When a bot asks to change or delete a file in a folder you shared, the approval shows what it would
do, as a diff of the lines it would change, before you decide. The preview is kept in memory only,
because it contains your file's text, and is gone after a restart. The change can be undone from the
same **Undo** button as any other write (the last 20 per bot are kept next to the bot workspaces).

Bots can also copy between a shared folder and their own workspace. `local_files_import` copies a
text file in, so the bot can work on its own copy without touching yours. `local_files_export`
copies a file back; it is approved one file at a time, shows the diff first, and can be undone. Your
original changes only when you approve an export. Only plain-text files up to 4 MiB are copied.

## Scheduling in words

A cron routine accepts `{"kind": "cron", "when": "every Monday and Friday at 5pm"}` instead of
`expr`. Supported: `every day at 8am`, `every weekday at 9`, `every weekend at 10am`, named days,
`on the 1st of every month at 9am`, `last day of every month at noon`, `every 15 minutes` (at least
5) and `every 6 hours`. Anything else is refused, never guessed. `POST /v1/routines/schedule-preview`
with `{"when", "tz"}` returns the cron, the sentence as understood, and the next three runs.

## Updates

`UGGLA_UPDATE_CHECK=on` makes the server look for a newer release (every 6 hours at most) and shows
a banner with the release notes, **Remind me later** and **Skip this version**. It only informs; it
never downloads or installs anything. It is off by default, so a self-hosted server makes no request
to the release site unless you ask. `UGGLA_UPDATE_URL` points it at another manifest
(`{"version", "url", "notes"}`, default the `latest.json` of the project's latest GitHub release; each release publishes one. GitHub's "latest" skips pre-releases, so during the beta point it at a tag's `latest.json`).
Upgrade a `.deb` with `sudo apt install ./uggla_….deb`.

## Slow connector calls

A connector call still running after `UGGLA_CONNECTOR_DETACH_SECS` (default 30; 0 turns it off)
moves to the background and the bot gets a task id. It carries on with other work and collects the
result with `connector_task_result`. Policy, approvals and rate limits were applied before the call
started; the result is still marked untrusted. Calls in flight are lost if the server restarts, and
the bot is told so.

## Models

A cheaper model on the same provider can write conversation summaries: a bot's own `fast_model`
setting wins, then `UGGLA_FAST_MODEL`. With neither set, summaries use the bot's model.

A bot can also have a `tool_followup_model` in its settings (`PATCH /v1/bots/{id}` with it in
`config`). Steps that only read what a tool returned then use that cheaper model, while the step
that plans and the first step of every run keep the bot's own model. Usage is recorded against the
model that ran each step. The model must be on the same provider as the bot's own.

A bot with a desktop can show its screenshots to the model: set `"screenshots_to_model": true` in
its `config`. It is off by default. Only Anthropic and OpenAI models get the pictures; with any
other provider the model is told a screenshot was taken and works from the window list. Pictures
are not stored with the run, only the last two go with each step, and a run stops sending them once
a private value from the vault has been typed into a tool, since it may be on screen. A picture
can't be tokenized, so anything on screen reaches the model provider as is.

Before each step, the request is checked against the model's context window. When it would not
fit, older tool output is cut first, then screenshots, then the newest tool output, then older
messages; the person's last message is never cut. Before it comes to that, at 80% of the window, the
older steps of a long run are folded into a summary by the cheaper model. The summary is kept with
the run, so a resumed run sees the same thing. Known models have their window built in; for any
other model (a local one, say) Uggla assumes 32,000 tokens unless the bot sets
`"context_window_tokens"` in its `config`.

## When a model keeps failing

With more than one key of your own for the same provider (**Settings → Models**, or
`UGGLA_LLM_EXTRA_API_KEYS`), a key that is out of quota rests until its limit resets and another takes
over before any output has started. Uggla reads the limits the provider reports with each answer and
changes over a little before a key is empty. When every key is empty, a backup provider answers if you
named one. The backup is used for runs only, not for summaries, loops or background review. These are
API keys; Uggla never pools consumer sign-ins. Check that your provider's terms allow several keys.

If you approve a fallback chain in **Usage & Limits**, a run whose model keeps failing with a
temporary error (after its normal retries) tries the other approved models on the same provider,
one each, before any output has started, and the run says which model took over. Switch on **Try
the cheapest model first** to go from cheapest to dearest instead of down the list. A model with no
known price goes last. Usage is still counted against the run's own model, so the figure can be a
little high when a cheaper fallback answered.

## Long jobs and long conversations

- **Pause and resume.** Each running task in the task panel has **Pause**. A job stops at its next
  step and stays paused through restarts until you press **Resume**. **Cancel** clears a pause.
- **Temporary model errors.** A rate limit, overload or 5xx is retried up to three times (2, 4 and 8
  seconds, or the provider's `Retry-After`, at most 60 seconds) before the job fails.
- **Silence.** A model that sends nothing for ten minutes, or a bot computer that does not answer a while
  after a command's own time limit, counts as failed instead of holding the job for ever.
- **Crashes.** A job whose server died continues from its last step. After three such restarts without
  finishing another step it is stopped, with the reason.
- **Interrupted steps.** If the server died in the middle of a step that must not simply be done twice,
  such as a sent message, the job stops and shows that step. You choose: go on without it, do it again
  (it is checked and approved like a new step), or stop the job.
- **Stuck jobs.** A job with no step for `UGGLA_STALL_MINUTES` (default 10) shows "No progress for
  N min" and a **Restart from last step** button. Steps already done are not run again.
- **Approvals that nobody answers.** When every approval a job is waiting on passes its deadline,
  the job stops with a reason. It does not wait forever.
- **Cost.** The task panel shows each job's cost so far. A warning appears at 80% of the budget.
  The conversation panel (history button in the chat header) shows what a job with this bot
  typically costs and how long it takes.
- **Notifications.** Settings → **Notify me about background jobs** lets the browser tell you when
  a job finishes, fails or needs approval while the tab is in the background.
- **Summary and notes.** After 60 messages, older messages are summarised. The model then gets the
  summary plus the latest 20 messages. The bot can also keep short notes for the conversation. You
  can read and edit both in the conversation panel.
- **Branch, hand over, export, search.** The conversation panel can:
  - branch a copy, or branch from before any job;
  - hand the conversation to another bot;
  - export it as Markdown;
  - search your conversations;
  - show a timeline of the jobs in this conversation.

## When a bot asks first

[approvals.md](approvals.md) is the overview: each answer, how long a card waits, coding agents, and your phone.

Routine work on the bot's own computer just goes ahead: searching, reading and writing files in its
workspace, running commands in its shell, using its virtual desktop, and typing and clicking in its
browser. That computer has no network of its own, a read-only system, and no access to your machine.
Set the bot to **Perch** in the message box and it asks before commands and file changes there too; the levels
are in [approvals.md](approvals.md#how-freely-a-bot-works).

A bot stops for your approval before anything with consequences: sending or posting (a message, an
email, a form submit), spending money, deleting, using a stored secret, changing credentials, creating
a bot, lending its computer to another bot, and anything it does in the visible browser on your own
computer. Tools a connector declares as writes ask too. Your own rules for a bot still apply on top.

- **What counts as sending** is judged by the element on the page as Uggla last saw it, not by what the
  bot says it is clicking. An element Uggla has not seen asks. Labels are matched in English only.
- **Always approve** covers that one tool, at that address, for that bot, for 30 days. It is not offered
  for spending, secrets, credentials, anything that can't be undone, or after the bot has read untrusted
  content. The Approvals page lists these rules and removes them.
- **Untrusted content** (a web page, a file, a forwarded message) marks the conversation from then on, not
  only the answer that read it.
- **Sign-ins on a bot's computer.** The shell and the browser there are the same user, so a command could
  read the browser's logins. Once someone used Take control, or a saved login was filled in, a bot that has
  read untrusted content asks before it uses the shell or the desktop. **Approve for this run** covers the
  rest of that answer. Clearing the bot's saved logins ends this. Computers that had a browser profile
  before this version count as signed in. A password you paste into the chat for the bot to type is not
  noticed.

## Upcoming

- **Slack channels.** Talking to a bot in a Slack direct message works today, see
  [Chat apps](chat-apps.md). `@mentions` in channels do not yet.
- **Automatic OAuth token refresh** for connectors connected with one-click OAuth.
- **`@mention` autocomplete** in the chat composer.

## Bot groups

A group is two to twelve bots working together. Make one with the Groups "+" in the sidebar, or `POST /v1/groups` with `{"name": "...", "members": [bot ids]}`; the first bot leads. The group's conversation is a chat with the lead. In it the lead is told who the other members are, and `list_bots`, `delegate_to_bot`, `message_bot` and `@Name` reach only them. Each member keeps its own permissions and approvals, a member's reply reaches the lead as outside content, and the existing limit on bot-to-bot turns per message stops loops. Deleting a group leaves its conversation in place.
