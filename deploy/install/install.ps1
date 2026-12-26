<#
.SYNOPSIS
  Nucleation MCP + Studio + CLI installer for Windows (PowerShell 5.1+ / PowerShell 7+).

.DESCRIPTION
  Installs `nucleation-mcp.exe`, `nucleation.exe`, and the Studio Web UI into a fixed
  Nucleation workfolder (default: %USERPROFILE%\.nucleation), updates User PATH cleanly,
  saves defaults in config.json, and optionally registers a logon background task.

.EXAMPLE
  .\deploy\install\install.ps1
  .\deploy\install\install.ps1 -WorkDir "D:\nucleation" -Start
  irm https://raw.githubusercontent.com/Schem-at/Nucleation/master/deploy/install/install.ps1 | iex
#>

[CmdletBinding()]
param(
    [string]$WorkDir = $(if ($env:NUCLEATION_HOME) { $env:NUCLEATION_HOME } else { Join-Path $HOME ".nucleation" }),
    [string]$Addr = "127.0.0.1:2565",
    [string]$Version = "latest",
    [switch]$FromSource,
    [string]$SourceDir = "",
    [switch]$SkipBuild,
    [switch]$NoCli,
    [switch]$NoUi,
    [switch]$NoPath,
    [switch]$Service,
    [switch]$Start,
    [switch]$Tray
)

$ErrorActionPreference = "Stop"
$RepoSlug = "Schem-at/Nucleation"
$RepoUrl = "https://github.com/$RepoSlug.git"
$TaskName = "NucleationDaemon"
$TrayTaskName = "NucleationTray"

function Write-Info([string]$Msg) { Write-Host "==> $Msg" -ForegroundColor Cyan }
function Write-Ok([string]$Msg)   { Write-Host " [ok] $Msg" -ForegroundColor Green }
function Write-Warn([string]$Msg) { Write-Host " [!] $Msg" -ForegroundColor Yellow }

$ArchTag = switch ($env:PROCESSOR_ARCHITECTURE) {
    "ARM64" { "aarch64" }
    default { "x86_64" }
}

# Auto-detect local repo checkout
if (-not $SourceDir) {
    if ($PSScriptRoot) {
        $cand = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
        if ((Test-Path (Join-Path $cand "Cargo.toml")) -and (Test-Path (Join-Path $cand "services\mcp"))) {
            $SourceDir = $cand
            $FromSource = $true
        }
    }
    if (-not $SourceDir -and (Test-Path (Join-Path $PWD "Cargo.toml")) -and (Test-Path (Join-Path $PWD "services\mcp"))) {
        $SourceDir = $PWD.Path
        $FromSource = $true
    }
}
if ($SkipBuild) { $FromSource = $true }

$WorkDir = [System.IO.Path]::GetFullPath($WorkDir)
$BinDir = Join-Path $WorkDir "bin"
$UiDir = Join-Path $WorkDir "ui"
$StateDir = Join-Path $WorkDir "state"
$LogsDir = Join-Path $WorkDir "logs"
$ExportsDir = Join-Path $WorkDir "exports"
$LibraryDir = Join-Path $WorkDir "library"

Write-Info "Preparing Nucleation workfolder at $WorkDir"
foreach ($d in @($WorkDir, $BinDir, $StateDir, $LogsDir, $ExportsDir, $LibraryDir)) {
    New-Item -ItemType Directory -Force -Path $d | Out-Null
}

# Stop running daemon and tray icon before upgrading binaries
$McpExe = Join-Path $BinDir "nucleation-mcp.exe"
$DaemonJson = Join-Path $WorkDir "daemon.json"
if ((Test-Path $McpExe) -and (Test-Path $DaemonJson)) {
    Write-Info "Stopping running daemon before upgrading binaries"
    try { & $McpExe daemon stop --work-dir $WorkDir | Out-Null } catch {}
}
try {
    Get-Process -Name "nucleation-mcp" -ErrorAction SilentlyContinue |
        Where-Object { $_.Path -ieq $McpExe } |
        Stop-Process -Force -ErrorAction SilentlyContinue
} catch {}

$TempDir = $null
function Cleanup-Temp {
    if ($TempDir -and (Test-Path $TempDir)) {
        Remove-Item -Recurse -Force -Path $TempDir -ErrorAction SilentlyContinue
    }
}

function Try-DownloadRelease {
    $asset = "nucleation-mcp-windows-$ArchTag.zip"
    $url = if ($Version -eq "latest") {
        "https://github.com/$RepoSlug/releases/latest/download/$asset"
    } else {
        "https://github.com/$RepoSlug/releases/download/$Version/$asset"
    }
    $script:TempDir = Join-Path ([System.IO.Path]::GetTempPath()) ("nucleation-install-" + [Guid]::NewGuid().ToString("N"))
    New-Item -ItemType Directory -Force -Path $TempDir | Out-Null
    $zipPath = Join-Path $TempDir $asset
    Write-Info "Checking GitHub Releases for prebuilt bundle ($asset)"
    try {
        Invoke-WebRequest -Uri $url -OutFile $zipPath -UseBasicParsing
        Expand-Archive -Path $zipPath -DestinationPath $TempDir -Force
        $extractedMcp = Join-Path $TempDir "nucleation-mcp.exe"
        if (Test-Path $extractedMcp) {
            Copy-Item -Force $extractedMcp $McpExe
            $extractedCli = Join-Path $TempDir "nucleation.exe"
            if ((-not $NoCli) -and (Test-Path $extractedCli)) {
                Copy-Item -Force $extractedCli (Join-Path $BinDir "nucleation.exe")
            }
            $extractedUi = Join-Path $TempDir "ui"
            if ((-not $NoUi) -and (Test-Path $extractedUi)) {
                if (Test-Path $UiDir) { Remove-Item -Recurse -Force $UiDir }
                Copy-Item -Recurse -Force $extractedUi $UiDir
            }
            Write-Ok "Installed prebuilt release bundle"
            Set-Content -Path (Join-Path $WorkDir "version.txt") -Value $Version
            return $true
        }
    } catch {
        return $false
    }
    return $false
}

function Build-FromSource {
    if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
        throw "cargo is required to build from source (install Rust from https://rustup.rs)"
    }
    if (-not $SourceDir) {
        if (-not (Get-Command git -ErrorAction SilentlyContinue)) {
            throw "git is required to clone $RepoUrl"
        }
        if (-not $TempDir) {
            $script:TempDir = Join-Path ([System.IO.Path]::GetTempPath()) ("nucleation-install-" + [Guid]::NewGuid().ToString("N"))
            New-Item -ItemType Directory -Force -Path $TempDir | Out-Null
        }
        $script:SourceDir = Join-Path $TempDir "Nucleation"
        Write-Info "Cloning $RepoUrl (shallow)"
        & git clone --depth 1 $RepoUrl $SourceDir
        if ($LASTEXITCODE -ne 0) { throw "git clone failed" }
    }

    Push-Location $SourceDir
    try {
        if (-not $SkipBuild) {
            Write-Info "Building nucleation-mcp (release)"
            & cargo build --release --locked -p nucleation-mcp
            if ($LASTEXITCODE -ne 0) { throw "cargo build nucleation-mcp failed" }
            if (-not $NoCli) {
                Write-Info "Building nucleation CLI with mcp-http (release)"
                & cargo build --release --locked -p nucleation-cli --features mcp-http
                if ($LASTEXITCODE -ne 0) { throw "cargo build nucleation-cli failed" }
            }
        }

        $builtMcp = Join-Path $SourceDir "target\release\nucleation-mcp.exe"
        if (-not (Test-Path $builtMcp)) { throw "Missing $builtMcp" }
        Copy-Item -Force $builtMcp $McpExe
        Write-Ok "Installed $McpExe"

        $builtCli = Join-Path $SourceDir "target\release\nucleation.exe"
        if ((-not $NoCli) -and (Test-Path $builtCli)) {
            Copy-Item -Force $builtCli (Join-Path $BinDir "nucleation.exe")
            Write-Ok "Installed $(Join-Path $BinDir 'nucleation.exe')"
        }

        if (-not $NoUi) {
            $uiSrc = Join-Path $SourceDir "services\mcp\ui"
            $uiDist = Join-Path $uiSrc "dist"
            if ((-not (Test-Path (Join-Path $uiDist "index.html"))) -and (Test-Path (Join-Path $uiSrc "package.json"))) {
                if (Get-Command npm -ErrorAction SilentlyContinue) {
                    Write-Info "Building Studio Web UI"
                    Push-Location $uiSrc
                    try {
                        if (-not (Test-Path "node_modules")) { & npm ci }
                        & npm run build
                    } finally { Pop-Location }
                } else {
                    Write-Warn "npm not found; skipping Studio Web UI build"
                }
            }
            if (Test-Path (Join-Path $uiDist "index.html")) {
                if (Test-Path $UiDir) { Remove-Item -Recurse -Force $UiDir }
                Copy-Item -Recurse -Force $uiDist $UiDir
                Write-Ok "Installed Studio Web UI -> $UiDir"
            }
        }

        $srcInstall = Join-Path $SourceDir "deploy\install\install.ps1"
        if (Test-Path $srcInstall) {
            Copy-Item -Force $srcInstall (Join-Path $WorkDir "install.ps1")
        }
        $srcUninstall = Join-Path $SourceDir "deploy\install\uninstall.ps1"
        if (Test-Path $srcUninstall) {
            Copy-Item -Force $srcUninstall (Join-Path $WorkDir "uninstall.ps1")
        }
        if (Get-Command git -ErrorAction SilentlyContinue) {
            $ver = (& git describe --tags --always 2>$null)
            if ($ver) { Set-Content -Path (Join-Path $WorkDir "version.txt") -Value $ver }
        }
    } finally {
        Pop-Location
    }
}

try {
    if ($FromSource) {
        Build-FromSource
    } else {
        if (-not (Try-DownloadRelease)) {
            Write-Warn "No prebuilt bundle found for windows-$ArchTag; falling back to building from source"
            Build-FromSource
        }
    }

    # Save defaults into config.json
    Write-Info "Configuring workfolder defaults in $(Join-Path $WorkDir 'config.json')"
    $cfgArgs = @("daemon", "config", "--work-dir", $WorkDir, "--set-addr", $Addr)
    if (Test-Path (Join-Path $UiDir "index.html")) {
        $cfgArgs += @("--set-ui-dir", $UiDir)
    }
    & $McpExe @cfgArgs | Out-Null
    Write-Ok "Saved defaults to $(Join-Path $WorkDir 'config.json')"

    # Copy install/uninstall scripts if missing (remote download mode)
    $installedInstall = Join-Path $WorkDir "install.ps1"
    if (-not (Test-Path $installedInstall)) {
        try {
            Invoke-WebRequest -Uri "https://raw.githubusercontent.com/$RepoSlug/master/deploy/install/install.ps1" `
                -OutFile $installedInstall -UseBasicParsing
        } catch {}
    }
    $installedUninstall = Join-Path $WorkDir "uninstall.ps1"
    if (-not (Test-Path $installedUninstall)) {
        try {
            Invoke-WebRequest -Uri "https://raw.githubusercontent.com/$RepoSlug/master/deploy/install/uninstall.ps1" `
                -OutFile $installedUninstall -UseBasicParsing
        } catch {}
    }

    # Update User PATH + NUCLEATION_HOME without needing Administrator
    if (-not $NoPath) {
        [Environment]::SetEnvironmentVariable("NUCLEATION_HOME", $WorkDir, "User")
        $userPath = [Environment]::GetEnvironmentVariable("Path", "User")
        $parts = @()
        if ($userPath) {
            $parts = $userPath.Split(';') | Where-Object { $_ -and ($_.TrimEnd('\') -ine $BinDir.TrimEnd('\')) }
        }
        $newPath = (@($BinDir) + $parts) -join ';'
        [Environment]::SetEnvironmentVariable("Path", $newPath, "User")
        if (($env:Path.Split(';') | Where-Object { $_.TrimEnd('\') -ieq $BinDir.TrimEnd('\') }).Count -eq 0) {
            $env:Path = "$BinDir;$env:Path"
        }
        $env:NUCLEATION_HOME = $WorkDir
        Write-Ok "Added $BinDir to User PATH and set NUCLEATION_HOME"
    }

    if ($Service) {
        Write-Info "Registering Windows Scheduled Tasks ($TaskName + $TrayTaskName) at user logon"
        $action = New-ScheduledTaskAction -Execute $McpExe `
            -Argument "daemon start --work-dir `"$WorkDir`" --addr $Addr"
        $trigger = New-ScheduledTaskTrigger -AtLogOn -User $env:USERNAME
        $settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -StartWhenAvailable
        Register-ScheduledTask -TaskName $TaskName -Action $action -Trigger $trigger -Settings $settings -Force | Out-Null
        Start-ScheduledTask -TaskName $TaskName
        Write-Ok "Registered & started Scheduled Task '$TaskName'"

        $trayAction = New-ScheduledTaskAction -Execute "powershell.exe" `
            -Argument "-NoProfile -WindowStyle Hidden -Command `"& '$McpExe' tray --work-dir '$WorkDir'`""
        Register-ScheduledTask -TaskName $TrayTaskName -Action $trayAction -Trigger $trigger -Settings $settings -Force | Out-Null
        Start-ScheduledTask -TaskName $TrayTaskName
        Write-Ok "Registered & started system tray Scheduled Task '$TrayTaskName'"
    } elseif ($Start) {
        Write-Info "Starting Nucleation background daemon"
        & $McpExe daemon start --work-dir $WorkDir --addr $Addr
    }

    if ($Tray -and (-not $Service)) {
        Write-Info "Launching Windows system tray icon"
        & $McpExe tray --work-dir $WorkDir --background
    }

    Write-Host ""
    Write-Host "Nucleation installed successfully!" -ForegroundColor Green
    Write-Host "  Workfolder : $WorkDir"
    Write-Host "  Binaries   : $BinDir"
    if (Test-Path (Join-Path $UiDir "index.html")) { Write-Host "  Studio UI  : $UiDir" }
    Write-Host "  Uninstaller: $(Join-Path $WorkDir 'uninstall.ps1')"
    Write-Host ""
    Write-Host "Quick start (open a new terminal if PATH wasn't reloaded):"
    Write-Host "  nucleation-mcp daemon start --open     # launch daemon + Studio Windows Overview"
    Write-Host "  nucleation-mcp tray --start -d         # launch Windows system tray icon + daemon"
    Write-Host "  nucleation-mcp daemon status           # view health, workfolder & open windows"
    Write-Host "  nucleation-mcp daemon windows          # list all workspaces & direct URLs"
    Write-Host "  nucleation-mcp update                  # update to the latest GitHub Release"
    Write-Host "  nucleation-mcp daemon stop             # gracefully flush state & stop"
} finally {
    Cleanup-Temp
}
