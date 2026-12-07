# Installs the Stinger Files fork **beside** the official rustyfiles, so the official updater can never touch
# it (SF-003). It copies rustyfiles.exe, directlook.exe, rustyfiles_dialog.dll and rustyfiles-shellguard.exe
# into %LOCALAPPDATA%\Programs\Stinger Files, keeps the previous copy under backups\, and can go back.
#
#   scripts\install-stinger.ps1            # build (release) and install
#   scripts\install-stinger.ps1 -NoBuild   # install the existing target\release build
#   scripts\install-stinger.ps1 -Desktop   # also make a desktop shortcut
#   scripts\install-stinger.ps1 -Rollback  # restore the previous installed copy
#
# It does NOT change the default file manager, the registry, or %APPDATA%\rustyfiles (your settings), and it
# does not stop an official rustyfiles running from another folder.
param(
    [switch]$NoBuild,
    [switch]$Desktop,
    [switch]$Rollback
)
$ErrorActionPreference = "Stop"
$root = Split-Path $PSScriptRoot -Parent
$dest = Join-Path $env:LOCALAPPDATA "Programs\Stinger Files"
$backupRoot = Join-Path $dest "backups"
$manifest = Join-Path $dest "install-stinger.json"
$startMenu = Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs\Stinger Files.lnk"
$desktopLnk = Join-Path ([Environment]::GetFolderPath("Desktop")) "Stinger Files.lnk"
$names = @("rustyfiles.exe", "directlook.exe", "rustyfiles_dialog.dll", "rustyfiles-shellguard.exe")

# Only the copies that live in *our* folder are stopped; an official rustyfiles elsewhere keeps running.
function Stop-Ours {
    $mine = @(Get-Process rustyfiles, directlook -ErrorAction SilentlyContinue | Where-Object { $_.Path -and $_.Path.StartsWith($dest, [StringComparison]::OrdinalIgnoreCase) })
    if ($mine.Count) {
        $mine | Stop-Process -Force -ErrorAction SilentlyContinue
        $mine | Wait-Process -Timeout 10 -ErrorAction SilentlyContinue
    }
}

if ($Rollback) {
    if (-not (Test-Path $backupRoot)) { throw "Nothing to roll back: $backupRoot does not exist." }
    $latest = Get-ChildItem $backupRoot -Directory | Sort-Object Name | Select-Object -Last 1
    if (-not $latest) { throw "No backups in $backupRoot." }
    Stop-Ours
    Start-Sleep -Milliseconds 800
    Copy-Item (Join-Path $latest.FullName "*") $dest -Recurse -Force
    Copy-Item (Join-Path $backupRoot "install-stinger.$($latest.Name).json") $manifest -Force -ErrorAction SilentlyContinue
    Write-Host "Rolled back to $($latest.Name)."
    return
}

# a release zip has the programs next to this script; the source tree builds them
$zip = (Test-Path (Join-Path $PSScriptRoot "rustyfiles.exe")) -and (Test-Path (Join-Path $PSScriptRoot "directlook.exe"))
if ($zip) {
    $from = $PSScriptRoot
} else {
    if (-not $NoBuild) {
        Push-Location $root
        cargo build --release -p rf-app -p rf-dialog -p rf-shellguard
        if ($LASTEXITCODE -ne 0) { Pop-Location; throw "The release build failed." }
        Pop-Location
    }
    $from = Join-Path $root "target\release"
}
foreach ($n in @("rustyfiles.exe", "directlook.exe", "rustyfiles_dialog.dll")) {
    if (-not (Test-Path (Join-Path $from $n))) { throw "Not found: $(Join-Path $from $n) (build with: cargo build --release -p rf-app -p rf-dialog -p rf-shellguard)" }
}

Stop-Ours
New-Item -ItemType Directory $dest -Force | Out-Null

# Keep the copy that is there now, before anything is written.
if (Test-Path (Join-Path $dest "rustyfiles.exe")) {
    $stamp = Get-Date -Format "yyyyMMdd-HHmmss"
    $slot = Join-Path $backupRoot $stamp
    New-Item -ItemType Directory $slot -Force | Out-Null
    foreach ($n in $names) {
        $p = Join-Path $dest $n
        if (Test-Path $p) { Copy-Item $p $slot -Force }
    }
    if (Test-Path $manifest) { Copy-Item $manifest (Join-Path $backupRoot "install-stinger.$stamp.json") -Force }
    Write-Host "Previous copy kept in $slot"
}

# Copy the new build. A loaded DLL can't be overwritten but can be renamed (apps keep the old one).
foreach ($n in @("rustyfiles.exe", "directlook.exe")) {
    for ($try = 1; ; $try++) {
        try { Copy-Item (Join-Path $from $n) $dest -Force -ErrorAction Stop; break }
        catch { if ($try -ge 10) { throw }; Start-Sleep -Milliseconds 500 }
    }
}
$dllDest = Join-Path $dest "rustyfiles_dialog.dll"
try { Copy-Item (Join-Path $from "rustyfiles_dialog.dll") $dllDest -Force -ErrorAction Stop }
catch {
    Rename-Item $dllDest ("rustyfiles_dialog.old-{0}.dll" -f [DateTime]::Now.Ticks) -ErrorAction Stop
    Copy-Item (Join-Path $from "rustyfiles_dialog.dll") $dllDest -Force -ErrorAction Stop
}
if (Test-Path (Join-Path $from "rustyfiles-shellguard.exe")) {
    Copy-Item (Join-Path $from "rustyfiles-shellguard.exe") $dest -Force -ErrorAction SilentlyContinue
}

# Windows caches an exe's display name; drop ours so "Stinger Files" shows up.
$mui = "HKCU:\Software\Classes\Local Settings\Software\Microsoft\Windows\Shell\MuiCache"
foreach ($n in @("rustyfiles.exe", "directlook.exe")) {
    foreach ($v in @("FriendlyAppName", "ApplicationCompany")) {
        Remove-ItemProperty $mui -Name "$(Join-Path $dest $n).$v" -ErrorAction SilentlyContinue
    }
}

$cargo = Join-Path $root "Cargo.toml"
$version = if (Test-Path $cargo) {
    (Select-String -Path $cargo -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1).Matches.Groups[1].Value
} elseif (Test-Path (Join-Path $PSScriptRoot "VERSION")) {
    (Get-Content (Join-Path $PSScriptRoot "VERSION") -Raw).Trim()
} else {
    "unknown"
}
@{ installed = (Get-Date).ToString("o"); source = $from; version = $version; fork = "Stinger Files" } |
    ConvertTo-Json | Set-Content $manifest -Encoding UTF8

$shell = New-Object -ComObject WScript.Shell
foreach ($lnkPath in @($startMenu) + $(if ($Desktop) { @($desktopLnk) } else { @() })) {
    $lnk = $shell.CreateShortcut($lnkPath)
    $lnk.TargetPath = Join-Path $dest "rustyfiles.exe"
    $lnk.WorkingDirectory = $dest
    $lnk.Description = "Stinger Files - a fast file manager (fork of rustyfiles)"
    $lnk.Save()
}

Write-Host "Stinger Files installed to $dest (version $version)."
Write-Host "The official rustyfiles and your settings in %APPDATA%\rustyfiles were not touched."
Write-Host "To go back: scripts\install-stinger.ps1 -Rollback"
