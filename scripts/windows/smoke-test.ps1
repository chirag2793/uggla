<#
.SYNOPSIS
  Installs the built NSIS and MSI installers, starts the installed server, signs in with the
  install token, then uninstalls with "delete my data" and checks everything is gone.

.DESCRIPTION
  It installs and removes software and deletes %LOCALAPPDATA%\Uggla, so it is meant for a CI
  runner or a throwaway Windows machine. It refuses to run when %LOCALAPPDATA%\Uggla already
  exists (that may be real data) unless -IAmOnAThrowawayMachine is given. The MSI part needs an
  elevated shell (per-machine install).

.EXAMPLE
  pwsh -File scripts\windows\smoke-test.ps1 -Bundle target\release\bundle -IAmOnAThrowawayMachine
#>
[CmdletBinding()]
param(
  [Parameter(Mandatory)] [string]$Bundle,
  [switch]$IAmOnAThrowawayMachine,
  [switch]$SkipMsi
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$data = Join-Path $env:LOCALAPPDATA 'Uggla'
if ((Test-Path $data) -and -not $IAmOnAThrowawayMachine) {
  throw "$data exists and may hold real data. Re-run with -IAmOnAThrowawayMachine only on a throwaway machine."
}
$nsis = (Get-ChildItem (Join-Path $Bundle 'nsis') -Filter '*-setup.exe' | Select-Object -First 1).FullName
$msi = (Get-ChildItem (Join-Path $Bundle 'msi') -Filter '*.msi' | Select-Object -First 1).FullName
if (-not $nsis -or -not $msi) { throw "installers not found under $Bundle" }
$version = (Select-String -Path (Join-Path $PSScriptRoot '..\..\Cargo.toml') -Pattern '^version = "([^"]+)"' |
  Select-Object -First 1).Matches[0].Groups[1].Value

function Step([string]$m) { Write-Host "==> $m" -ForegroundColor Cyan }
function Check([bool]$ok, [string]$m) {
  if (-not $ok) { throw "FAILED: $m" }
  Write-Host "ok: $m"
}
function Free-Port {
  $l = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0); $l.Start()
  $p = $l.LocalEndpoint.Port; $l.Stop(); $p
}

# Runs the installed server for a moment and proves it serves and accepts the install token.
function Test-InstalledServer([string]$dir) {
  $exe = Join-Path $dir 'server-local.exe'
  Check (Test-Path $exe) "server-local.exe is in $dir"
  Check (Test-Path (Join-Path $dir 'uggla-desktop.exe')) "uggla-desktop.exe is in $dir"
  Check (Test-Path (Join-Path $dir 'web\index.html')) "the web app is in $dir"
  $port = Free-Port
  $token = -join ((1..32) | ForEach-Object { '{0:x2}' -f (Get-Random -Maximum 256) })
  $env:UGGLA_BIND_ADDR = "127.0.0.1:$port"
  $env:UGGLA_API_TOKEN = $token
  $env:UGGLA_WEB_DIR = Join-Path $dir 'web'
  $p = Start-Process $exe -PassThru -WindowStyle Hidden
  try {
    $up = $false
    1..40 | ForEach-Object {
      if (-not $up) {
        try { $up = (Invoke-WebRequest "http://127.0.0.1:$port/healthz" -UseBasicParsing -TimeoutSec 2).StatusCode -eq 200 }
        catch { Start-Sleep -Milliseconds 500 }
      }
    }
    Check $up 'the installed server answers /healthz'
    $h = (Invoke-WebRequest "http://127.0.0.1:$port/healthz" -UseBasicParsing).Content
    Check ($h -like "*$version*") "/healthz reports version $version"
    $page = (Invoke-WebRequest "http://127.0.0.1:$port/" -UseBasicParsing).Content
    Check ($page -match '<html|<!doctype') 'the web app is served'
    $login = Invoke-WebRequest "http://127.0.0.1:$port/auth/local/login" -Method Post `
      -ContentType 'application/json' -Body (@{ token = $token } | ConvertTo-Json) -UseBasicParsing
    Check ($login.StatusCode -eq 200) 'the install token signs in'
    $bad = try {
      (Invoke-WebRequest "http://127.0.0.1:$port/auth/local/login" -Method Post -ContentType 'application/json' `
        -Body '{"token":"wrong"}' -UseBasicParsing).StatusCode
    } catch { [int]$_.Exception.Response.StatusCode }
    Check ($bad -ge 400) 'a wrong token is refused'
  } finally {
    Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
    Start-Sleep -Seconds 2
    Remove-Item Env:UGGLA_BIND_ADDR, Env:UGGLA_API_TOKEN, Env:UGGLA_WEB_DIR -ErrorAction SilentlyContinue
  }
  Check (Test-Path (Join-Path $data 'uggla.db')) 'the server wrote its data to %LOCALAPPDATA%\Uggla'
}

# ---- NSIS: per user -------------------------------------------------------------------------
Step "NSIS install (silent): $nsis"
Start-Process $nsis -ArgumentList '/S' -Wait
Test-InstalledServer $data
Step 'NSIS uninstall keeps data by default'
Start-Process (Join-Path $data 'uninstall.exe') -ArgumentList '/S' -Wait
Start-Sleep -Seconds 3
Check (-not (Test-Path (Join-Path $data 'uggla-desktop.exe'))) 'program files are gone'
Check (Test-Path (Join-Path $data 'uggla.db')) 'data is kept'
Step 'NSIS reinstall, then uninstall with /DELETEAPPDATA'
Start-Process $nsis -ArgumentList '/S' -Wait
Start-Process (Join-Path $data 'uninstall.exe') -ArgumentList '/S', '/DELETEAPPDATA' -Wait
Start-Sleep -Seconds 3
Check (-not (Test-Path $data)) '%LOCALAPPDATA%\Uggla is gone'

# ---- MSI: per machine -----------------------------------------------------------------------
if (-not $SkipMsi) {
  $admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
  ).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
  Check $admin 'the MSI part runs elevated'
  $dir = Join-Path $env:ProgramFiles 'Uggla'
  Step "MSI install (silent): $msi"
  $r = Start-Process msiexec -ArgumentList '/i', "`"$msi`"", '/qn', '/l*v', "$env:TEMP\uggla-msi-install.log" -Wait -PassThru
  Check ($r.ExitCode -eq 0) "msiexec /i exit code 0 (was $($r.ExitCode))"
  Test-InstalledServer $dir
  Step 'MSI uninstall keeps data by default'
  $r = Start-Process msiexec -ArgumentList '/x', "`"$msi`"", '/qn' -Wait -PassThru
  Check ($r.ExitCode -eq 0) 'msiexec /x exit code 0'
  Check (-not (Test-Path (Join-Path $dir 'uggla-desktop.exe'))) 'program files are gone'
  Check (Test-Path (Join-Path $data 'uggla.db')) 'data is kept'
  Step 'MSI reinstall, then uninstall with DELETEAPPDATA=1'
  Start-Process msiexec -ArgumentList '/i', "`"$msi`"", '/qn' -Wait | Out-Null
  $r = Start-Process msiexec -ArgumentList '/x', "`"$msi`"", 'DELETEAPPDATA=1', '/qn', '/l*v', "$env:TEMP\uggla-msi-uninstall.log" -Wait -PassThru
  Check ($r.ExitCode -eq 0) 'msiexec /x DELETEAPPDATA=1 exit code 0'
  Start-Sleep -Seconds 3
  Check (-not (Test-Path $data)) '%LOCALAPPDATA%\Uggla is gone'
}
Step 'All install/uninstall checks passed'
