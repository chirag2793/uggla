# Running Uggla on Windows (server only)

This page covers the Uggla server and web app on Windows 10/11 (x86-64), and bot computers through
Docker Desktop (section 6). Everything below is PowerShell unless it says otherwise.

Last checked on Windows 11 with Rust 1.100.1 (MSVC), Node 26.15, pnpm 12.30 and Strawberry Perl 5.42.

## 1. Install what the build needs

| Tool | Why | Notes |
| --- | --- | --- |
| Rust 1.100.1, MSVC toolchain | The server | `rustup` reads `rust-toolchain.toml` and installs the right version on first `cargo` run. The MSVC C++ build tools must be installed. |
| **Strawberry Perl** | The database (SQLCipher) builds OpenSSL from source, which needs a full Perl | The Perl that comes with Git for Windows is **not enough** (the build fails with exit code 2). Install from <https://strawberryperl.com>, or `winget install StrawberryPerl.StrawberryPerl`. Open a new terminal afterwards. |
| Node.js | The web app | |
| pnpm | The web app | `npm install --global pnpm@12` (installs for your user only). |

Check:

```powershell
rustc --version      # rustc 1.100.1
perl -v              # must say MSWin32, not cygwin
node -v
pnpm -v
```

## 2. Build

```powershell
git clone https://github.com/chirag2793/uggla.git
cd uggla

cargo build -p server-local

cd apps\web
pnpm install --frozen-lockfile
$env:VITE_LOGIN_ENABLED = '1'      # turns the sign-in page on
pnpm build
cd ..\..
```

The first server build takes several minutes (OpenSSL is compiled).

### If the build is blocked or runs out of memory

- `An Application Control policy has blocked this file (os error 4551)`: Windows' Smart App Control
  or an App Control policy is blocking build scripts. Turning Smart App Control off (Windows
  Security, App & browser control) removes the block. Turning it off is a machine-wide setting.
- `The paging file is too small` while compiling: too many compiler jobs at once. Add `-j 3`
  (or `-j 2`) to the `cargo` command.

## 3. Run

Set `UGGLA_LLM_PROVIDER` to `anthropic`, `openai`, `gemini`, `deepseek`, `nvidia` or
`openai-compat` (which also needs `UGGLA_LLM_BASE_URL`) and put your own key in `UGGLA_LLM_API_KEY`. The full list of settings is in [running-the-server.md](running-the-server.md).

```powershell
$env:UGGLA_WEB_DIR       = "$PWD\apps\web\dist"
$env:UGGLA_LLM_PROVIDER  = 'anthropic'
$env:UGGLA_LLM_API_KEY   = Read-Host 'API key'   # your own key; do not commit it
$env:UGGLA_ORG_RESIDENCY = 'other'
.\target\debug\server-local.exe
```

On first start the server prints a one-time **setup token**. Then:

1. Open <http://127.0.0.1:8081>.
2. Create the admin account with that token.
3. Create a bot, set its model to one your provider offers, and send a message.

`scripts\windows\start.ps1` does the same and also starts the Vite dev server; it reads settings from
`%USERPROFILE%\.config\uggla\env`.

## 4. Where your data lives, and who can read it

With `UGGLA_DB_PATH` unset, everything is under `%LOCALAPPDATA%\Uggla`:

| File | What it holds |
| --- | --- |
| `uggla.db` (plus `-wal`, `-shm`) | Bots, chats, runs, approvals, audit log. Encrypted (SQLCipher). |
| `uggla.credentials.json` | Your username and the password hash. |

- `uggla.credentials.json` is limited to your user account only (`icacls`, inheritance removed).
- When the server **creates** the data folder it limits it to your user account too, and files made
  in it inherit that. A folder that already exists is left as it is, so if you point
  `UGGLA_DB_PATH` at an existing folder, check who can read it: `icacls <folder>`.
- The folder under `%LOCALAPPDATA%` normally allows only you, SYSTEM and Administrators.

To start over, stop the server and delete the folder.

## 5. Tests

```powershell
# What CI runs on Windows
cargo test -p uggla-core -p uggla-llm -p uggla-vault -p uggla-store-sqlite

# Everything (add -j 3 if the compiler runs out of memory)
cargo test -j 3 --workspace --no-fail-fast
```

The bot-computer tests that need Unix sockets, the guest runtime or the Linux container driver are
compiled only on Unix (`#[cfg(unix)]`), so they do not run on Windows; Linux CI runs them.
`bins/sandboxd-host` builds on Windows but only prints that it is not available there. Windows
bot computers are tested by `relay_docker` (section 6).

## 6. Bot computers (Docker Desktop, WSL2 backend)

A bot computer is a Linux container, so it needs Docker Desktop running with the Linux engine. The
server reaches Docker through Docker Desktop's named pipe (`\\.\pipe\docker_engine`); nothing
listens on a TCP port. How the server talks to the container is in
[windows-host-channel.md](windows-host-channel.md).

### Build the guest image

The image holds a static Linux `sandboxd`. `scripts/build-guest-image.sh` is bash; these are the
same steps in PowerShell. The Linux binary is cross-compiled with Rust's bundled linker, so no WSL
and no C compiler are needed:

```powershell
$env:CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER = 'rust-lld'
$env:CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS = '-C linker-flavor=ld.lld -C link-self-contained=yes'
cargo build --release -p uggla-guest --target x86_64-unknown-linux-musl

$ctx = Join-Path $env:TEMP 'guestctx'
Remove-Item $ctx -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory $ctx | Out-Null
Copy-Item target\x86_64-unknown-linux-musl\release\sandboxd $ctx
Copy-Item infra\docker\guest\LICENSES.txt, infra\docker\guest\requirements.txt, infra\docker\guest\uggla-chromium, infra\docker\guest\pwritefix.c $ctx
Copy-Item infra\docker\guest\playwright $ctx\playwright -Recurse
docker build -f infra\docker\guest\Dockerfile -t uggla/guest:013 $ctx
```

The build downloads base images and packages (about 840 MB image). If `docker` is not on your PATH,
it is in `%LOCALAPPDATA%\Programs\DockerDesktop\resources\bin`.

### Run

Add one setting to the run step in section 3:

```powershell
$env:UGGLA_SANDBOX = 'docker'
.\target\debug\server-local.exe
```

Optional: `UGGLA_SANDBOX_BROWSER_ON_DESKTOP=1` shows the browser on the computer's desktop in Live
view. `UGGLA_SANDBOX_CHANNEL=socket|relay` overrides how the server reaches the container; Windows
uses `relay`, Linux uses `socket`.

### Check it

With Docker running and the image built, this runs a computer through the same channel the server
uses, runs a command, moves files both ways, and checks that private addresses are refused:

```powershell
$env:UGGLA_TEST_DOCKER = '1'
cargo test -p uggla-sandbox --test relay_docker -- --nocapture
```

What the egress filter does for a computer (the filter runs on the host, not in the container):

- The container has no network interface; its only way out is the filtered tunnel.
- `10.x`, `172.16.x`, `192.168.x`, `169.254.x` (cloud metadata) and `host.docker.internal` are
  refused (HTTP 403). `127.0.0.1` and `::1` do not connect.
- Public sites load.

## 7. The desktop app

`apps/desktop` is a Tauri 2 window around the local server. Build the server and the web app first
(sections 2 and 3), then:

```powershell
# From the repo root; the window app looks for server-local.exe next to itself and apps\web\dist above it.
cargo build -p server-local
cargo run -p uggla-desktop --features tauri-native
# or, with the Tauri CLI (cargo install tauri-cli --version "^2" --locked):
cd apps\desktop\src-tauri
cargo tauri dev --features tauri-native
```

What it does:

- Starts `server-local` as a child on a free `127.0.0.1` port with a new random install token each
  launch, keeps your data in `%LOCALAPPDATA%\Uggla`, and opens a window once the server answers.
- The window signs itself in with that token (only on the server's own address), so there is no
  password prompt. The token never leaves the two processes.
- Only one copy runs: starting it again brings the first window forward.
- Closing the window hides it to the tray; **Quit Uggla** in the tray menu stops the server and
  exits. If the app was killed without quitting, the next start stops the server it left behind.
- It does not change settings: model provider, residency (fail-closed until you accept it in
  Settings) and `UGGLA_SANDBOX` come from you, as for `server-local`.
- It needs the Microsoft Edge WebView2 Runtime (already part of Windows 11 and most Windows 10
  installs). If it is missing, Uggla says so and shows where to get it.
- The server's log is `%LOCALAPPDATA%\Uggla\logs\desktop-server.log` (limited to your user).

The default build (without `--features tauri-native`) does not include any of this, so Linux builds
are unchanged.

## 8. Installers (NSIS and MSI)

```powershell
pwsh -File scripts\windows\build-installer.ps1
```

It builds the web app, the release server, and then both installers with the Tauri CLI. The first
run downloads the NSIS and WiX tools Tauri uses (into `%LOCALAPPDATA%\tauri`). Output is in
`target\release\bundle\nsis` and `target\release\bundle\msi`.

**These local builds are not signed.** The script turns off the signing hook
(`scripts/codesign-windows.sh`) because it needs release credentials. Do not hand an unsigned
build to other people: Windows SmartScreen will warn, and nothing proves who made it.

| | NSIS `Uggla_<version>_x64-setup.exe` | MSI `Uggla_<version>_x64_en-US.msi` |
| --- | --- | --- |
| Size (0.1.0-beta.3) | 19 MiB | 28 MiB |
| Installs for | the current user, no admin rights | all users (`ALLUSERS=1`), admin rights |
| Default folder | `%LOCALAPPDATA%\Uggla` | `Program Files\Uggla` |
| Silent | `Uggla_..._x64-setup.exe /S` | `msiexec /i Uggla_....msi /qn` |
| Uninstall | `%LOCALAPPDATA%\Uggla\uninstall.exe /S` | `msiexec /x` or Settings, Apps |

Both carry `uggla-desktop.exe`, `server-local.exe` and the `web` folder. The MSI version is
`0.1.0.4` because MSI cannot hold `-beta.4`.

The NSIS installer's default folder is the same folder the server keeps its data in. Uninstalling
removes the program files, shortcuts and the Apps entry and keeps `uggla.db` and the logs. If you
would rather keep them apart, pick another folder in the installer.

WebView2: the installers use Tauri's default, which downloads Microsoft's bootstrapper at install
time when WebView2 is missing.

### Updates

The signed, anti-rollback update checks (`src-tauri/src/updater.rs`) are a library only. The
desktop app does not check for updates yet: that needs the release verifying key, an update feed
and the step that runs the new installer, all of which belong to the release process.


### Bot computers in the installed app

The desktop app turns bot computers on by itself when Docker Desktop's engine is running
(`UGGLA_SANDBOX=docker`; a value you set yourself is never overridden). If Docker Desktop is not
installed it asks once whether to open Docker's download page. It does not install Docker: that
needs administrator rights, a licence acceptance and possibly a restart. The bot computer image
(`uggla/guest:013`) is not inside the installer; until a release pins one
(`UGGLA_RELEASE_GUEST_IMAGE`), build it once with the steps in section 6.

### Logging out, uninstalling and running the setup again

- **Log out:** the launch token never reaches the person, so the window signs itself back in
  within a couple of seconds of a log-out (it checks the session every 2 seconds).
- **Uninstall:** the uninstaller's "Delete the application data" box also removes
  `%LOCALAPPDATA%\Uggla` (database, bots, chats, settings). Unticked, or with a silent
  uninstall, your data stays. `/DELETEAPPDATA` ticks the box for silent runs.
- **Running the setup again on an installed copy:** Tauri's installer shows its "already
  installed" page. Choosing "Uninstall before installing" removes the old copy and then goes on
  to install, which is why an install follows. To only remove Uggla, use Settings > Apps or
  `uninstall.exe`.

## 9. Releasing the Windows installers

The `windows-installers` job in `.github/workflows/release.yml` builds both installers on a clean
`windows-latest` runner, then runs `scripts/windows/smoke-test.ps1` on it: install (NSIS silent,
then MSI silent), start the installed server, check `/healthz` shows the release version, sign in
with the install token, uninstall (data kept), reinstall, uninstall with "delete my data"
(`/DELETEAPPDATA`, `DELETEAPPDATA=1`) and check `%LOCALAPPDATA%\Uggla` is gone. A tag build
attaches the installers, their `.sha256` files and a build attestation to the release.

- **Signing is fail-closed.** With the Azure Trusted Signing secrets (`AZURE_TENANT_ID`,
  `AZURE_CLIENT_ID`, `AZURE_CLIENT_SECRET`, `AZURE_CODE_SIGNING_ENDPOINT`, `AZURE_CERT_PROFILE`)
  the installers are signed through `scripts/codesign-windows.sh`. Without them a tag build stops,
  unless the repository variable `UGGLA_ALLOW_UNSIGNED_WINDOWS` is `true`; the release notes then
  say the installers are unsigned. The live signing call in that script is still a placeholder
  (`signtool sign` with no certificate arguments) and needs the owner's signing setup.
- **Bot computers:** the build bakes in the release's digest-pinned guest image
  (`UGGLA_RELEASE_GUEST_IMAGE`), which the app downloads on first use.
- **Not covered by CI:** the window itself (tray, WebView2 dialog) and Docker bot computers
  (Windows runners cannot run Linux containers). Those were run by hand; see the release notes
  of the PR that added them.

## 10. Updates (mandatory)

Installed copies update themselves; there is no switch to turn it off.

- At start and every 6 hours the app downloads `update-windows.json` from the rolling release
  `update-feed` of this repository. The file is signed with the **update key** (Ed25519); the
  matching public key is built into the app (`UGGLA_UPDATE_PUBKEY` at build time). A feed that is
  not signed by that key, is for another channel, or is not newer than the running version is
  refused.
- The installer must come from `https://github.com/<this repository>/releases/download/...` and
  its SHA-256 must match the signed feed. Anything else is deleted unrun.
- A per-user (NSIS) copy shows "Uggla X is ready", then runs the new installer in update mode
  (no administrator needed; your data stays) and starts again. An MSI copy downloads the new MSI
  and Windows asks for administrator approval.
- If the machine is offline or GitHub is unreachable the check is skipped and retried later.
  `%LOCALAPPDATA%\Uggla\logs\desktop-update.log` records each check.
- A build without an update key (a development build) does not update, and says so in that log.

**Create the key once** (the owner, on a trusted machine):

```powershell
cargo run -p uggla-desktop --example update_key -- generate
```

Store the `SECRET` line as the repository secret `UGGLA_UPDATE_SIGNING_KEY` and the `PUBLIC` line as
the repository variable `UGGLA_UPDATE_PUBKEY`. Lose the secret and installed apps can never be
updated again, so keep an offline copy. The release pipeline refuses to publish Windows installers
without both (unless `UGGLA_ALLOW_UNSIGNED_WINDOWS` is `true`, in which case that release does not
update itself).

