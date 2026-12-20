<#
.SYNOPSIS
  Nucleation MCP + Studio + CLI uninstaller for Windows.

.DESCRIPTION
  Stops any running daemon, removes the Windows logon Scheduled Task (if installed),
  removes binaries and Studio UI, and cleans User PATH + NUCLEATION_HOME.
  Preserves your workspaces, exports, and hardware library by default; pass -Purge
  to delete the entire workfolder as well.

.EXAMPLE
  & "$env:USERPROFILE\.nucleation\uninstall.ps1"
  & "$env:USERPROFILE\.nucleation\uninstall.ps1" -Purge -Yes
#>

[CmdletBinding()]
param(
    [string]$WorkDir = $(if ($env:NUCLEATION_HOME) { $env:NUCLEATION_HOME } else { Join-Path $HOME ".nucleation" }),
    [switch]$Purge,
    [switch]$Yes
)

$ErrorActionPreference = "Stop"
$TaskName = "NucleationDaemon"
$TrayTaskName = "NucleationTray"

function Write-Info([string]$Msg) { Write-Host "==> $Msg" -ForegroundColor Cyan }
function Write-Ok([string]$Msg)   { Write-Host " [ok] $Msg" -ForegroundColor Green }
function Write-Warn([string]$Msg) { Write-Host " [!] $Msg" -ForegroundColor Yellow }

$WorkDir = [System.IO.Path]::GetFullPath($WorkDir)
$HomeFull = [System.IO.Path]::GetFullPath($HOME)
$RootFull = [System.IO.Path]::GetPathRoot($WorkDir)
if ((-not $WorkDir) -or ($WorkDir -ieq $HomeFull) -or ($WorkDir -ieq $RootFull)) {
    throw "Refusing to uninstall unsafe workfolder path: '$WorkDir'"
}

$BinDir = Join-Path $WorkDir "bin"
$UiDir = Join-Path $WorkDir "ui"
$McpExe = Join-Path $BinDir "nucleation-mcp.exe"

# 1. Remove Windows Scheduled Tasks (daemon + tray) if registered
foreach ($tName in @($TrayTaskName, $TaskName)) {
    try {
        $task = Get-ScheduledTask -TaskName $tName -ErrorAction SilentlyContinue
        if ($task) {
            Write-Info "Removing Scheduled Task '$tName'"
            Stop-ScheduledTask -TaskName $tName -ErrorAction SilentlyContinue
            Unregister-ScheduledTask -TaskName $tName -Confirm:$false
            Write-Ok "Removed Scheduled Task '$tName'"
        }
    } catch {}
}

# 2. Gracefully stop running daemon & tray icon
if ((Test-Path $McpExe) -and (Test-Path (Join-Path $WorkDir "daemon.json"))) {
    Write-Info "Stopping running Nucleation daemon"
    try { & $McpExe daemon stop --work-dir $WorkDir | Out-Null } catch {}
}
try {
    Get-Process -Name "nucleation-mcp" -ErrorAction SilentlyContinue |
        Where-Object { $_.Path -ieq $McpExe } |
        Stop-Process -Force -ErrorAction SilentlyContinue
} catch {}
Remove-Item -Force -Path (Join-Path $WorkDir "daemon.json") -ErrorAction SilentlyContinue

# 3. Remove binaries and Studio UI
if (Test-Path $BinDir) {
    Remove-Item -Recurse -Force -Path $BinDir
    Write-Ok "Removed binaries ($BinDir)"
}
if (Test-Path $UiDir) {
    Remove-Item -Recurse -Force -Path $UiDir
    Write-Ok "Removed Studio UI ($UiDir)"
}

# 4. Clean User PATH and NUCLEATION_HOME
$userPath = [Environment]::GetEnvironmentVariable("Path", "User")
if ($userPath) {
    $cleaned = ($userPath.Split(';') | Where-Object { $_ -and ($_.TrimEnd('\') -ine $BinDir.TrimEnd('\')) }) -join ';'
    if ($cleaned -ne $userPath) {
        [Environment]::SetEnvironmentVariable("Path", $cleaned, "User")
        Write-Ok "Removed $BinDir from User PATH"
    }
}
$curHome = [Environment]::GetEnvironmentVariable("NUCLEATION_HOME", "User")
if ($curHome -and ([System.IO.Path]::GetFullPath($curHome) -ieq $WorkDir)) {
    [Environment]::SetEnvironmentVariable("NUCLEATION_HOME", $null, "User")
    Write-Ok "Cleared NUCLEATION_HOME user environment variable"
}

# 5. Optionally purge user data
if ($Purge) {
    if (-not $Yes) {
        $ans = Read-Host "Delete all Nucleation data in $WorkDir (state, exports, library, logs, config)? [y/N]"
        if ($ans -notin @("y", "Y", "yes", "YES")) {
            Write-Warn "Purge cancelled; user data preserved at $WorkDir"
            exit 0
        }
    }
    Remove-Item -Recurse -Force -Path $WorkDir
    Write-Ok "Purged workfolder $WorkDir"
} else {
    Write-Host ""
    Write-Host "Nucleation uninstalled." -ForegroundColor Green
    Write-Host "Your workspaces, exports, and hardware library were preserved in:"
    Write-Host "  $WorkDir"
    Write-Host "To delete all saved data as well, re-run with -Purge or remove that folder."
}
