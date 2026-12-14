# Installs the Stinger Files fork **beside** the official rustyfiles, so the official updater can never touch
# it (SF-003). It copies stingerfiles.exe, directlook.exe, rustyfiles_dialog.dll and rustyfiles-shellguard.exe
# into %LOCALAPPDATA%\Programs\Stinger Files, keeps the previous copy under backups\, and can go back.
#
#   scripts\install-stinger.ps1            # build (release) and install
#   scripts\install-stinger.ps1 -NoBuild   # install the existing target\release build
#   scripts\install-stinger.ps1 -Desktop   # also make a desktop shortcut
#   scripts\install-stinger.ps1 -Rollback  # restore the previous installed copy
#
# No default associations. -MigrateProfile explicitly copies a trusted, closed profile before first launch.
param(
    [switch]$NoBuild,
    [switch]$Desktop,
    [switch]$Rollback,
    [switch]$MigrateProfile,
    [switch]$Uninstall,
    [Guid]$Sandbox
)
$ErrorActionPreference = "Stop"
$root = Split-Path $PSScriptRoot -Parent
$dest = Join-Path $env:LOCALAPPDATA "Programs\Stinger Files"
$arp = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Stinger.Files"
if ($Sandbox) {
    if ($MigrateProfile) { throw "Sandbox never imports real profiles." }
    $dest = Join-Path $env:TEMP "opencode\sf026-$Sandbox\Stinger Files"
}
$backupRoot = Join-Path $dest "backups"
$manifest = Join-Path $dest "install-stinger.json"
$startMenu = Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs\Stinger Files.lnk"
$desktopLnk = Join-Path ([Environment]::GetFolderPath("Desktop")) "Stinger Files.lnk"
$names = @("stingerfiles.exe", "directlook.exe", "rustyfiles_dialog.dll", "rustyfiles-shellguard.exe")
$exe = Join-Path $dest $names[0]
$legacy = Join-Path $dest "rustyfiles.exe"
$script = Join-Path $dest "install-stinger.ps1"
if ($Sandbox) {
    $startMenu = Join-Path $dest "Start.lnk"
    $desktopLnk = Join-Path $dest "Desktop.lnk"
}
if (Test-Path $manifest) {
    $previous = Get-Content -LiteralPath $manifest -Raw | ConvertFrom-Json
    if ($previous.fork -ne "Stinger Files") { throw "Unknown installation." }
} elseif ($Uninstall -or $Rollback -or (Test-Path $exe) -or (Test-Path $legacy)) {
    throw "No Stinger Files installation manifest."
}

function Require-Closed {
    foreach ($p in (Get-Process stingerfiles,rustyfiles,directlook,rustyfiles-shellguard -ErrorAction SilentlyContinue)) {
        if ($MigrateProfile -or ($p.Path -and (Split-Path $p.Path -Parent) -eq $dest)) {
            throw "Close $($p.ProcessName) before continuing."
        }
    }
}

$shell = New-Object -ComObject WScript.Shell
function Set-Links($target) {
    foreach ($path in @($startMenu, $desktopLnk)) {
        if (Test-Path -LiteralPath $path) {
            $link = $shell.CreateShortcut($path)
            if ($link.TargetPath -notin @($exe, $legacy)) { continue }
        } elseif ($path -eq $desktopLnk -and !$Desktop) { continue }
        if (!$target) {
            if (Test-Path -LiteralPath $path) { Remove-Item -LiteralPath $path }
            continue
        }
        $link = $shell.CreateShortcut($path)
        $link.TargetPath = $target
        $link.WorkingDirectory = $dest
        $link.Description = "Stinger Files"
        $link.Save()
        if ($target -eq $exe) {
            $stampLink = Start-Process $exe -ArgumentList "--stinger-stamp-link `"$path`"" -Wait -PassThru
            if ($stampLink.ExitCode) { throw "Cannot set Stinger.Files AppUserModelID on $path" }
        }
    }
}

if ($Uninstall) {
    Require-Closed
    if (!$Sandbox) {
        if ((Get-ItemProperty $arp).InstallLocation -ne $dest) { throw "Not our installation." }
        foreach ($key in @('HKCU:\Software\Classes\Folder\shell\open\command',
            'HKCU:\Software\Classes\Folder\shell\explore\command',
            'HKCU:\Software\Classes\Directory\shell\open\command',
            'HKCU:\Software\Classes\StingerFiles.Archive\shell\open\command',
            'HKCU:\Software\Microsoft\Windows NT\CurrentVersion\Winlogon',
            'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run')) {
            if (Test-Path $key) {
                $k = Get-Item $key
                foreach ($name in @('', 'Shell', 'Stinger Files', 'Stinger DirectLook')) {
                    if ([string]$k.GetValue($name) -like "*$dest\*") { throw "Disable Shell and startup integrations in Settings first." }
                }
            }
        }
        foreach ($id in @('{DC1C5A9C-E88A-4dde-A5A1-60F82A20AEF7}', '{C0B4E2F3-BA21-4773-8DBA-335EC946EB8B}')) {
            $key = "HKCU:\Software\Classes\CLSID\$id\InprocServer32"
            if ((Test-Path $key) -and ((Get-Item $key).GetValue('') -like '*\stingerfiles_dialog.dll')) {
                throw "Disable Open/Save integration first."
            }
        }
    }
    Set-Links $null
    foreach ($n in $names) {
        $file = Join-Path $dest $n
        if (Test-Path -LiteralPath $file) { Remove-Item -LiteralPath $file }
    }
    if (!$Sandbox) { Remove-Item -LiteralPath $arp }
    Remove-Item -LiteralPath $manifest, $script
    return
}

if ($Rollback) {
    if (-not (Test-Path $backupRoot)) { throw "Nothing to roll back: $backupRoot does not exist." }
    $latest = Get-ChildItem $backupRoot -Directory | Sort-Object Name | Select-Object -Last 1
    if (-not $latest) { throw "No backups in $backupRoot." }
    Require-Closed
    foreach ($n in ($names + "rustyfiles.exe")) {
        $file = Join-Path $latest.FullName $n
        if (Test-Path $file) { Copy-Item $file $dest -Force }
    }
    Copy-Item (Join-Path $backupRoot "install-stinger.$($latest.Name).json") $manifest -Force
    $target = if (Test-Path (Join-Path $latest.FullName $names[0])) { $exe } else { $legacy }
    Set-Links $target
    if (!$Sandbox) {
        Set-ItemProperty $arp DisplayIcon $target
        Set-ItemProperty $arp DisplayVersion (Get-Content $manifest -Raw | ConvertFrom-Json).version
    }
    Write-Host "Rolled back to $($latest.Name)."
    return
}

# a release zip has the programs next to this script; the source tree builds them
$zip = (Test-Path (Join-Path $PSScriptRoot "stingerfiles.exe")) -and (Test-Path (Join-Path $PSScriptRoot "directlook.exe"))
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
foreach ($n in $names) {
    if (-not (Test-Path (Join-Path $from $n))) { throw "Not found: $(Join-Path $from $n) (build with: cargo build --release -p rf-app -p rf-dialog -p rf-shellguard)" }
}

Require-Closed
if ($MigrateProfile) {
    $saved = $env:STINGER_IMPORT_CONFIRMED
    try {
        $env:STINGER_IMPORT_CONFIRMED = "1"
        $import = Start-Process (Join-Path $from $names[0]) -ArgumentList "--stinger-import-profile" -PassThru -Wait
        if ($import.ExitCode -eq 3) { Write-Warning "Existing Stinger profile kept; nothing imported." }
        elseif ($import.ExitCode -ne 0) { throw "Profile import failed ($($import.ExitCode)). Original retained." }
    } finally { $env:STINGER_IMPORT_CONFIRMED = $saved }
}
New-Item -ItemType Directory $dest -Force | Out-Null

# Keep the copy that is there now, before anything is written.
if ((Test-Path $exe) -or (Test-Path $legacy)) {
    $stamp = Get-Date -Format "yyyyMMdd-HHmmss-fffffff"
    $slot = Join-Path $backupRoot $stamp
    New-Item -ItemType Directory $slot -Force | Out-Null
    foreach ($n in ($names + "rustyfiles.exe")) {
        $p = Join-Path $dest $n
        if (Test-Path $p) { Copy-Item $p $slot -Force }
    }
    if (Test-Path $manifest) { Copy-Item $manifest (Join-Path $backupRoot "install-stinger.$stamp.json") -Force }
    Write-Host "Previous copy kept in $slot"
}

# Copy the new build. A loaded DLL can't be overwritten but can be renamed (apps keep the old one).
foreach ($n in @("stingerfiles.exe", "directlook.exe", "rustyfiles-shellguard.exe")) {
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
Copy-Item -LiteralPath $PSCommandPath -Destination $script -Force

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

Set-Links $exe
if (!$Sandbox) {
    if (!(Test-Path $arp)) { New-Item $arp | Out-Null }
    Set-ItemProperty $arp DisplayName "Stinger Files"
    Set-ItemProperty $arp DisplayVersion $version
    Set-ItemProperty $arp DisplayIcon $exe
    Set-ItemProperty $arp InstallLocation $dest
    Set-ItemProperty $arp UninstallString "powershell.exe -NoProfile -File `"$script`" -Uninstall"
}

Write-Host "Stinger Files installed to $dest (version $version)."
Write-Host "The original rustyfiles profile was not changed. Use -MigrateProfile before first launch to import it."
Write-Host "To go back: scripts\install-stinger.ps1 -Rollback"
