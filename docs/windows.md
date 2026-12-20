# Running Uggla on Windows (server only)

This page covers the Uggla server and web app on Windows 10/11 (x86-64). **Bot computers are not
available on Windows yet** (they need a Linux container; that is a later phase), so the server runs
with `UGGLA_SANDBOX` unset. Everything below is PowerShell.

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
compiled only on Unix (`#[cfg(unix)]`), so they do not run on Windows. `bins/sandboxd-host` builds
on Windows but only prints that it is not available there yet. Both go away with the Docker Desktop
phase.
