<#
.SYNOPSIS
  Builds the Windows installers (NSIS .exe and MSI) for the Uggla desktop app.

.DESCRIPTION
  Steps: the web app (sign-in page on), the server (release), the Tauri bundle. By default the
  installers are NOT signed: the signing hook (scripts/codesign-windows.sh) needs credentials
  that belong to the release pipeline, so a local build turns it off. Do not distribute an
  unsigned build.

  Needs: Rust (rust-toolchain.toml), Strawberry Perl, Node + pnpm, and the Tauri CLI
  (cargo install tauri-cli --version "^2" --locked). The first run downloads the NSIS and WiX
  tools that Tauri uses, into %LOCALAPPDATA%\tauri.

.EXAMPLE
  pwsh -File scripts\windows\build-installer.ps1
#>
[CmdletBinding()]
param(
  # Keep the signing hook on (release pipeline: needs the Azure Trusted Signing variables).
  [switch]$Signed,
  # Cargo features of the desktop app. Only tests add `test-hooks` (never a release).
  [string]$Features = 'tauri-native'
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$Root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
Set-Location $Root

function Step([string]$Message) { Write-Host "==> $Message" -ForegroundColor Cyan }
function Run([scriptblock]$Command) {
  & $Command
  if ($LASTEXITCODE -ne 0) { throw "failed (exit code $LASTEXITCODE): $Command" }
}

Step 'Web app (VITE_LOGIN_ENABLED=1)'
Push-Location (Join-Path $Root 'apps\web')
try {
  Run { pnpm install --frozen-lockfile }
  $env:VITE_LOGIN_ENABLED = '1'
  Run { pnpm build }
} finally { Pop-Location }

Step 'Server (release)'
Run { cargo build --release -p server-local }
$triple = (rustc -vV | Select-String '^host:').ToString().Split(' ')[1]
$bin = Join-Path $Root 'apps\desktop\src-tauri\binaries'
New-Item -ItemType Directory -Force $bin | Out-Null
Copy-Item (Join-Path $Root 'target\release\server-local.exe') (Join-Path $bin "server-local-$triple.exe") -Force

Step ($(if ($Signed) { 'Installers (signed by scripts/codesign-windows.sh)' } else { 'Installers (unsigned)' }))
Push-Location (Join-Path $Root 'apps\desktop\src-tauri')
try {
  if ($Signed) {
    Run { cargo tauri build --features $Features --bundles nsis,msi }
  } else {
    # A file, not an inline string: Windows PowerShell 5.1 drops the quotes inside native arguments.
    $noSign = Join-Path ([System.IO.Path]::GetTempPath()) 'uggla-unsigned.conf.json'
    Set-Content -Path $noSign -Value '{"bundle":{"windows":{"signCommand":null}}}' -Encoding ascii
    Run { cargo tauri build --features $Features --bundles nsis,msi --config $noSign }
  }
} finally { Pop-Location }

Step 'Done'
Get-ChildItem (Join-Path $Root 'target\release\bundle') -Recurse -Include *.exe, *.msi |
  Select-Object FullName, @{n = 'MB'; e = { [math]::Round($_.Length / 1MB, 1) } } | Format-Table -AutoSize
