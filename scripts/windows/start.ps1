<#
.SYNOPSIS
  Starts the local backend (server-local, :8081) and the web dev server (Vite, :5173) on Windows.
  Ctrl-C stops both. Windows counterpart of scripts/start.sh.

.DESCRIPTION
  Settings come from the environment, or from an env file that is read if it exists:
    $env:UGGLA_ENV_FILE, default ~/.config/uggla/env (that is %USERPROFILE%\.config\uggla\env)
  The file uses the same KEY=VALUE format as on Linux (see .config/uggla/env-example).

  Bot computers need Docker Desktop (Linux engine) and the uggla/guest:013 image; set
  UGGLA_SANDBOX=docker. See docs/windows.md. Without it the server runs without them.

.EXAMPLE
  pwsh -File scripts\windows\start.ps1
#>
[CmdletBinding()]
param()

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$RootDir = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
Set-Location $RootDir

function Fail([string]$Message) {
  Write-Host $Message -ForegroundColor Red
  exit 1
}

# --- Settings file ---------------------------------------------------------------------------
$EnvFile = $env:UGGLA_ENV_FILE
if (-not $EnvFile) { $EnvFile = Join-Path $HOME '.config\uggla\env' }
if (Test-Path -LiteralPath $EnvFile -PathType Leaf) {
  foreach ($line in Get-Content -LiteralPath $EnvFile) {
    $t = $line.Trim()
    if (-not $t -or $t.StartsWith('#')) { continue }
    if ($t.StartsWith('export ')) { $t = $t.Substring(7).TrimStart() }
    $eq = $t.IndexOf('=')
    if ($eq -lt 1) { continue }
    $name = $t.Substring(0, $eq).Trim()
    $value = $t.Substring($eq + 1).Trim()
    if ($value.Length -ge 2 -and (($value[0] -eq '"' -and $value[-1] -eq '"') -or ($value[0] -eq "'" -and $value[-1] -eq "'"))) {
      $value = $value.Substring(1, $value.Length - 2)
    }
    Set-Item -Path "Env:$name" -Value $value
  }
  Write-Host "==> Loaded settings from $EnvFile"
}

$missing = @('UGGLA_LLM_PROVIDER', 'UGGLA_LLM_API_KEY') | Where-Object { -not [Environment]::GetEnvironmentVariable($_) }
if ($missing) {
  Fail ("Missing: $($missing -join ' ')`nSet them in the environment or in $EnvFile (see docs/running-the-server.md).")
}
if ($env:UGGLA_LLM_API_KEY -like '*...*') {
  Fail "UGGLA_LLM_API_KEY still looks like a placeholder (contains `"...`"). Put your real key in $EnvFile."
}

# --- Defaults --------------------------------------------------------------------------------
# A fresh sign-in token each start unless you set one. You paste it into the sign-in page.
if (-not $env:UGGLA_API_TOKEN) {
  $bytes = New-Object byte[] 32
  $rng = [System.Security.Cryptography.RandomNumberGenerator]::Create()
  try { $rng.GetBytes($bytes) } finally { $rng.Dispose() }
  $env:UGGLA_API_TOKEN = -join ($bytes | ForEach-Object { $_.ToString('x2') })
}
if (-not $env:UGGLA_ORG_RESIDENCY) { $env:UGGLA_ORG_RESIDENCY = 'other' }
if (-not $env:UGGLA_BIND_ADDR) { $env:UGGLA_BIND_ADDR = '127.0.0.1:8081' }
$BindAddr = $env:UGGLA_BIND_ADDR
$WebPort = if ($env:WEB_PORT) { $env:WEB_PORT } else { '5173' }

foreach ($port in @($BindAddr.Split(':')[-1], $WebPort)) {
  if (Get-NetTCPConnection -State Listen -LocalPort ([int]$port) -ErrorAction SilentlyContinue) {
    Fail "Port $port is already in use. Stop whatever is using it, or set UGGLA_BIND_ADDR / WEB_PORT."
  }
}
# The web dev server runs on another origin than the API, so allow it for WebSockets.
if (-not $env:UGGLA_ALLOWED_ORIGINS) {
  $env:UGGLA_ALLOWED_ORIGINS = "http://$BindAddr,http://localhost:$WebPort,http://127.0.0.1:$WebPort"
}

# --- Sandbox ---------------------------------------------------------------------------------
# Bot computers run in Docker Desktop and are reached through its named pipe (docs/windows.md).
if ($env:UGGLA_SANDBOX -and $env:UGGLA_SANDBOX -notin @('docker', 'podman')) {
  Fail ("UGGLA_SANDBOX=$($env:UGGLA_SANDBOX): on Windows use docker (Docker Desktop, Linux engine).")
}
if ($env:UGGLA_SANDBOX) {
  Write-Host "==> Bot computers: $($env:UGGLA_SANDBOX) (Docker Desktop must be running; image uggla/guest:013)" -ForegroundColor Green
} else {
  Write-Host '==> Bot computers are off (set UGGLA_SANDBOX=docker to turn them on).' -ForegroundColor Yellow
}

# --- Build -----------------------------------------------------------------------------------
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
  $cargoBin = Join-Path $HOME '.cargo\bin'
  if (Test-Path (Join-Path $cargoBin 'cargo.exe')) { $env:PATH = "$cargoBin;$env:PATH" }
  else { Fail 'cargo not found. Install Rust from https://rustup.rs' }
}

# The encrypted SQLite store builds OpenSSL from source, which needs a full Windows Perl.
# Git's own Perl lacks modules OpenSSL's build uses, so Strawberry Perl goes first.
$strawberry = 'C:\Strawberry\perl\bin'
if (Test-Path (Join-Path $strawberry 'perl.exe')) {
  $env:PATH = "$strawberry;$env:PATH"
} elseif (-not (Get-Command perl -ErrorAction SilentlyContinue)) {
  Fail 'Perl not found. Install it with: winget install StrawberryPerl.StrawberryPerl (then open a new terminal).'
}

Write-Host '==> Building the backend'
cargo build -p server-local
if ($LASTEXITCODE -ne 0) { Fail 'Backend build failed.' }

if (-not (Test-Path (Join-Path $RootDir 'apps\web\node_modules'))) {
  Write-Host '==> Installing web dependencies'
  Push-Location (Join-Path $RootDir 'apps\web')
  try {
    npx --yes pnpm@10 install
    if ($LASTEXITCODE -ne 0) { Fail 'Web dependency install failed.' }
  } finally { Pop-Location }
}

# --- Run -------------------------------------------------------------------------------------
$procs = @()
try {
  $procs += Start-Process -FilePath (Join-Path $RootDir 'target\debug\server-local.exe') `
    -WorkingDirectory $RootDir -NoNewWindow -PassThru

  $env:VITE_LOGIN_ENABLED = '1'
  $env:UGGLA_API_URL = "http://$BindAddr"
  # npx is a .cmd shim on Windows, so it runs through cmd.exe.
  $procs += Start-Process -FilePath $env:ComSpec `
    -ArgumentList '/d', '/c', "npx --yes pnpm@10 dev --port $WebPort --strictPort" `
    -WorkingDirectory (Join-Path $RootDir 'apps\web') -NoNewWindow -PassThru

  Write-Host ''
  Write-Host "  Backend : http://$BindAddr"
  Write-Host "  Frontend: http://localhost:$WebPort"
  Write-Host "  Sign-in token: $($env:UGGLA_API_TOKEN)"
  Write-Host '  Ctrl-C stops both.'
  Write-Host ''

  # If either service exits, stop the other too.
  while (-not ($procs | Where-Object { $_.HasExited })) { Start-Sleep -Milliseconds 500 }
} finally {
  # Runs on Ctrl-C as well. taskkill /T takes each service's child processes too.
  Write-Host ''
  Write-Host '==> Stopping backend and frontend'
  foreach ($p in $procs) {
    if ($p -and -not $p.HasExited) { taskkill /PID $p.Id /T /F *> $null }
  }
}
