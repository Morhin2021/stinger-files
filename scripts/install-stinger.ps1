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
    $dest = Join-Path ([IO.Path]::GetTempPath()) "opencode\sf026-$Sandbox\Stinger Files"
    if ($MigrateProfile -and ($env:RUSTYFILES_CONFIG_DIR -ne (Split-Path $dest -Parent) -or $env:RUSTYFILES_MULTI_INSTANCE -ne "1")) {
        throw "Sandbox import requires an isolated test root."
    }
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
$links = @{"Start.lnk" = $startMenu; "Desktop.lnk" = $desktopLnk}
if (!$Sandbox -and (Test-Path $arp) -and (Get-ItemProperty $arp).InstallLocation -ne $dest) {
    throw "Another installation owns Stinger.Files."
}
if (Test-Path $manifest) {
    $previous = Get-Content -LiteralPath $manifest -Raw | ConvertFrom-Json
    if ($previous.fork -ne "Stinger Files") { throw "Unknown installation." }
} else {
    if ($Uninstall -or $Rollback) { throw "No Stinger Files installation manifest." }
    foreach ($n in ($names + "rustyfiles.exe" + "install-stinger.ps1")) {
        if (Test-Path -LiteralPath (Join-Path $dest $n)) { throw "Unmanaged installation: $dest" }
    }
}

function Require-Closed {
    foreach ($p in (Get-Process stingerfiles,rustyfiles,directlook,rustyfiles-shellguard -ErrorAction SilentlyContinue)) {
        if (($MigrateProfile -and !$Sandbox) -or ($p.Path -and (Split-Path $p.Path -Parent) -eq $dest)) {
            throw "Close $($p.ProcessName) before continuing."
        }
    }
    # A host may still hold the dialog DLL. Fail before changing any program, link or profile.
    foreach ($n in ($names + "rustyfiles.exe" + "install-stinger.json" + "install-stinger.ps1")) {
        $file = Join-Path $dest $n
        if (Test-Path -LiteralPath $file) {
            # Test whether writes are denied, not whether any reader (e.g. icon lookup) exists.
            for ($attempt = 0; ; $attempt++) {
                try {
                    $handle = [IO.File]::Open($file, 'Open', 'Write', 'ReadWrite, Delete')
                    $handle.Dispose()
                    break
                } catch {
                    $cause = $_.Exception.GetBaseException()
                    if ($attempt -ge 3 -or ($cause.HResult -band 65535) -ne 32) {
                        throw "File unavailable: $file. $($cause.Message)"
                    }
                    Start-Sleep -Milliseconds 200
                }
            }
        }
    }
}

function Copy-Verified($sourcePath, $targetPath) {
    $hash = (Get-FileHash -LiteralPath $sourcePath -Algorithm SHA256).Hash
    Copy-Item -LiteralPath $sourcePath -Destination $targetPath -Force
    if ((Get-FileHash -LiteralPath $targetPath -Algorithm SHA256).Hash -ne $hash) {
        throw "Copy verification failed: $targetPath"
    }
    return $hash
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
    $latest = Get-ChildItem $backupRoot -Directory -Filter '20*' | Sort-Object Name | Select-Object -Last 1
    if (-not $latest) { throw "No backups in $backupRoot." }
    Require-Closed
    $oldManifest = Join-Path $backupRoot "install-stinger.$($latest.Name).json"
    if ((Get-Content -LiteralPath $oldManifest -Raw | ConvertFrom-Json).fork -ne "Stinger Files") { throw "Invalid backup manifest." }
    $target = if (Test-Path (Join-Path $latest.FullName $names[0])) { $exe } else { $legacy }
    if (!(Test-Path (Join-Path $latest.FullName (Split-Path $target -Leaf)))) { throw "No executable in backup." }
    $checks = Join-Path $latest.FullName "SHA256.json"
    if ($latest.Name -match '^\d{8}-\d{6}-\d{7}$' -and !(Test-Path -LiteralPath $checks)) { throw "Missing backup checksums." }
    if (Test-Path -LiteralPath $checks) {
        $hashes = Get-Content -LiteralPath $checks -Raw | ConvertFrom-Json
        foreach ($n in ($names + "rustyfiles.exe" + "install-stinger.json" + "install-stinger.ps1" + @($links.Keys))) {
            $file = if ($n -eq "install-stinger.json") { $oldManifest } else { Join-Path $latest.FullName $n }
            if ($hashes.$n -or (Test-Path -LiteralPath $file)) {
                if (!$hashes.$n -or !(Test-Path -LiteralPath $file) -or (Get-FileHash -LiteralPath $file).Hash -ne $hashes.$n) { throw "Invalid backup: $n" }
            }
        }
    }
    foreach ($n in @("rustyfiles_dialog.dll", "directlook.exe", "rustyfiles-shellguard.exe", "rustyfiles.exe", "stingerfiles.exe")) {
        $file = Join-Path $latest.FullName $n
        if (Test-Path $file) { $null = Copy-Verified $file (Join-Path $dest $n) }
    }
    $null = Copy-Verified $oldManifest $manifest
    $oldScript = Join-Path $latest.FullName "install-stinger.ps1"
    if (Test-Path $oldScript) { $null = Copy-Verified $oldScript $script }
    if ($hashes.linksCaptured) {
        # Re-targeting an existing link retains the *new* taskbar ID. Restore the original bytes instead.
        foreach ($n in $links.Keys) {
            $path = $links[$n]
            if ((Test-Path -LiteralPath $path) -and $shell.CreateShortcut($path).TargetPath -notin @($legacy, $exe)) { continue }
            if ($hashes.$n) {
                $null = Copy-Verified (Join-Path $latest.FullName $n) $path
            } elseif ((Test-Path -LiteralPath $path) -and (Get-FileHash -LiteralPath $path).Hash -eq $previous.files.$n) {
                Move-Item -LiteralPath $path -Destination (Join-Path $backupRoot "retired-$([Guid]::NewGuid())-$n")
            }
        }
    } else { Set-Links $target }
    if (!$Sandbox -and $hashes.arpCreated -and (Test-Path $arp)) {
        Remove-Item -LiteralPath $arp
    } elseif (!$Sandbox -and (Test-Path $arp)) {
        Set-ItemProperty $arp DisplayIcon $target
        Set-ItemProperty $arp DisplayVersion (Get-Content $manifest -Raw | ConvertFrom-Json).version
    }
    # Keep any files introduced by this upgrade out of the restored legacy installation.
    foreach ($n in ($names + "install-stinger.ps1")) {
        $path = Join-Path $dest $n
        if ($previous.files.$n -and !(Test-Path -LiteralPath (Join-Path $latest.FullName $n)) -and
            (Test-Path -LiteralPath $path) -and (Get-FileHash -LiteralPath $path).Hash -eq $previous.files.$n) {
            Move-Item -LiteralPath $path -Destination (Join-Path $backupRoot "retired-$([Guid]::NewGuid())-$n")
        }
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
New-Item -ItemType Directory $dest -Force | Out-Null

# Publish a complete verified rollback slot before either profile or program changes.
if ((Test-Path $exe) -or (Test-Path $legacy)) {
    $stamp = Get-Date -Format "yyyyMMdd-HHmmss-fffffff"
    $slot = Join-Path $backupRoot $stamp
    $stage = Join-Path $backupRoot "pending-$stamp"
    New-Item -ItemType Directory $stage | Out-Null
    $hashes = @{linksCaptured = $true; arpCreated = (!$Sandbox -and !(Test-Path $arp))}
    foreach ($n in $links.Keys) {
        $path = $links[$n]
        if ((Test-Path -LiteralPath $path) -and $shell.CreateShortcut($path).TargetPath -in @($legacy, $exe)) {
            $hashes[$n] = Copy-Verified $path (Join-Path $stage $n)
        }
    }
    foreach ($n in ($names + "rustyfiles.exe" + "install-stinger.ps1")) {
        $p = Join-Path $dest $n
        if (Test-Path -LiteralPath $p) { $hashes[$n] = Copy-Verified $p (Join-Path $stage $n) }
    }
    $hashes["install-stinger.json"] = Copy-Verified $manifest (Join-Path $backupRoot "install-stinger.$stamp.json")
    $hashes | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $stage "SHA256.json") -Encoding UTF8
    [IO.Directory]::Move($stage, $slot)
    Write-Host "Previous copy verified in $slot"
}
$pending = Join-Path $dest "pending-$([Guid]::NewGuid())"
New-Item -ItemType Directory $pending | Out-Null
$files = @{}
foreach ($n in $names) {
    $files[$n] = Copy-Verified (Join-Path $from $n) (Join-Path $pending $n)
}
$files["install-stinger.ps1"] = Copy-Verified $PSCommandPath (Join-Path $pending "install-stinger.ps1")
if ($MigrateProfile) {
    $saved = $env:STINGER_IMPORT_CONFIRMED
    try {
        $env:STINGER_IMPORT_CONFIRMED = if ($Sandbox) { "sandbox" } else { "1" }
        $import = Start-Process (Join-Path $pending $names[0]) -ArgumentList "--stinger-import-profile" -PassThru -Wait
        if ($import.ExitCode -eq 3) { Write-Warning "Existing Stinger profile kept; nothing imported." }
        elseif ($import.ExitCode -ne 0) { throw "Profile import failed ($($import.ExitCode)). Original retained." }
    } finally { $env:STINGER_IMPORT_CONFIRMED = $saved }
}

# Publish same-volume files only after successful validation. Replace the main exe last.
$published = @()
try {
    foreach ($n in @("rustyfiles_dialog.dll", "directlook.exe", "rustyfiles-shellguard.exe", "install-stinger.ps1", "stingerfiles.exe")) {
        $file = Join-Path $pending $n
        $installed = Join-Path $dest $n
        if (Test-Path -LiteralPath $installed) {
            if ($hashes[$n] -eq $files[$n]) {
                Remove-Item -LiteralPath $file
                continue
            }
            [IO.File]::Replace($file, $installed, (Join-Path $pending "$n.previous"))
        } else {
            [IO.File]::Move($file, $installed)
        }
        $published = @($n) + $published
    }
} catch {
    $failure = "Publication failed for $n : $($_.Exception.GetBaseException().Message)"
    foreach ($name in $published) {
        $prior = Join-Path $pending "$name.previous"
        $path = Join-Path $dest $name
        $candidate = Join-Path $pending $name
        if (Test-Path -LiteralPath $prior) {
            [IO.File]::Replace($prior, $path, $candidate)
        } else {
            [IO.File]::Move($path, $candidate)
        }
    }
    throw $failure
}
foreach ($n in ($names + "install-stinger.ps1")) {
    $prior = Join-Path $pending "$n.previous"
    if ((Test-Path -LiteralPath $prior) -and $hashes[$n] -and (Get-FileHash -LiteralPath $prior).Hash -eq $hashes[$n]) {
        Remove-Item -LiteralPath $prior
    }
}
if (![IO.Directory]::GetFileSystemEntries($pending).Length) { [IO.Directory]::Delete($pending) }

$cargo = Join-Path $root "Cargo.toml"
$version = if (Test-Path $cargo) {
    (Select-String -Path $cargo -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1).Matches.Groups[1].Value
} elseif (Test-Path (Join-Path $PSScriptRoot "VERSION")) {
    (Get-Content (Join-Path $PSScriptRoot "VERSION") -Raw).Trim()
} else {
    "unknown"
}
Set-Links $exe
foreach ($n in $links.Keys) {
    $path = $links[$n]
    if ((Test-Path -LiteralPath $path) -and $shell.CreateShortcut($path).TargetPath -eq $exe) {
        $files[$n] = (Get-FileHash -LiteralPath $path).Hash
    }
}
@{ installed = (Get-Date).ToString("o"); source = $from; version = $version; fork = "Stinger Files"; files = $files } |
    ConvertTo-Json | Set-Content $manifest -Encoding UTF8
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
