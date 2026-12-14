# No real shortcuts, associations, user profiles or uninstall registration.
param([string]$Build = "debug", [string]$LegacyExe)
$ErrorActionPreference = 'Stop'
$id = [Guid]::NewGuid()
$root = Join-Path ([IO.Path]::GetTempPath()) "opencode\sf026-$id"
$source = Join-Path $root "package"
$dest = Join-Path $root "Stinger Files"
$installer = Join-Path $source "install-stinger.ps1"
New-Item $source -ItemType Directory | Out-Null
Copy-Item (Join-Path $PSScriptRoot "install-stinger.ps1") $source
foreach ($file in @('stingerfiles.exe','directlook.exe','rustyfiles_dialog.dll','rustyfiles-shellguard.exe')) {
    Copy-Item (Join-Path $PSScriptRoot "..\target\$Build\$file") $source
}
$env:RUSTYFILES_CONFIG_DIR = $root
$env:RUSTYFILES_MULTI_INSTANCE = "1"
$old = Join-Path $root 'Roaming\rustyfiles'
$new = Join-Path $root 'Roaming\stingerfiles'
$local = Join-Path $root 'Local\rustyfiles'
New-Item $old,$local -ItemType Directory | Out-Null
$settings = @'
language = "ru"
theme = "dark"
menu_material = "micaalt"
show_hidden = true
run_in_background = false
directlook_enabled = false
restore_session = true
session_tabs = ['C:\Windows', 'C:\Users']
pinned = ['C:\Windows']
[keybindings]
"ctrl-shift-j" = "rustyfiles::ZoomIn"
[menu]
shell_submenu = false
'@
Set-Content (Join-Path $old "settings.toml") $settings -Encoding ASCII
Set-Content (Join-Path $old "bookmarks.json") "[]" -Encoding ASCII
Set-Content (Join-Path $local "folder_history.json") "[]" -Encoding ASCII
$original = (Get-FileHash (Join-Path $old "settings.toml")).Hash
Set-Content (Join-Path $source VERSION) "1.1.3-test"
& $installer -Sandbox $id -Desktop -MigrateProfile
if ((Get-FileHash (Join-Path $new "settings.toml")).Hash -ne $original) { throw "Migration lost settings" }
if (!(Test-Path (Join-Path $new "bookmarks.json")) -or !(Test-Path (Join-Path $root 'Local\stingerfiles\folder_history.json'))) {
    throw "History or bookmarks missing"
}
Add-Content (Join-Path $new "settings.toml") "# keep my changes" -Encoding ASCII
$changed = (Get-FileHash (Join-Path $new "settings.toml")).Hash
$shell = New-Object -ComObject WScript.Shell
foreach ($name in @("Desktop.lnk", "Start.lnk")) {
    $link = $shell.CreateShortcut((Join-Path $dest $name))
    if ($link.TargetPath -ne (Join-Path $dest 'stingerfiles.exe')) { throw "Shortcut target mismatch" }
}
Set-Content (Join-Path $source VERSION) "1.1.3-next"
# Exercise a real byte-level replacement without executing a modified binary.
$guard = Join-Path $dest 'rustyfiles-shellguard.exe'
$originalGuard = (Get-FileHash $guard).Hash
Set-Content (Join-Path $source 'rustyfiles-shellguard.exe') "sandbox-only replacement" -Encoding ASCII
& $installer -Sandbox $id -MigrateProfile
if ((Get-FileHash $guard).Hash -eq $originalGuard) { throw "Guard not updated" }
if ((Get-FileHash (Join-Path $new "settings.toml")).Hash -ne $changed) { throw "Repeat import overwrote profile" }
$manifest = Join-Path $dest 'install-stinger.json'
if ((Get-Content $manifest -Raw | ConvertFrom-Json).version -ne "1.1.3-next") { throw "Upgrade failed" }
$lock = [IO.File]::Open((Join-Path $dest "rustyfiles_dialog.dll"), 'Open', 'Read', 'Read')
try {
    $blocked = $false
    try { & $installer -Sandbox $id -Rollback } catch {
        if ($_.Exception.Message -notlike "File unavailable:*rustyfiles_dialog.dll*") { throw }
        $blocked = $true
    }
    if (!$blocked -or (Get-Content $manifest -Raw | ConvertFrom-Json).version -ne "1.1.3-next") { throw "Unsafe rollback" }
} finally { $lock.Dispose() }
& $installer -Sandbox $id -Rollback
if ((Get-FileHash $guard).Hash -ne $originalGuard) { throw "Guard not restored" }
Copy-Item $guard $source -Force
if ((Get-Content $manifest -Raw | ConvertFrom-Json).version -ne "1.1.3-test") { throw "Rollback failed" }
Set-Content (Join-Path $dest 'user.txt') "retain"
& $installer -Sandbox $id -Uninstall
foreach ($file in @("Start.lnk","Desktop.lnk","stingerfiles.exe","install-stinger.json")) {
    if (Test-Path (Join-Path $dest $file)) { throw "Not removed: $file" }
}
if ((Get-Content (Join-Path $dest 'user.txt')) -ne "retain") { throw "User file lost" }
if ((Get-FileHash (Join-Path $new "settings.toml")).Hash -ne $changed -or (Get-FileHash (Join-Path $old "settings.toml")).Hash -ne $original) {
    throw "Profile changed during rollback or removal"
}
Write-Host "PASS: sandbox $root"

if ($LegacyExe) {
    $legacyHash = (Get-FileHash -LiteralPath $LegacyExe).Hash
    $id = [Guid]::NewGuid()
    $root = Join-Path ([IO.Path]::GetTempPath()) "opencode\sf026-$id"
    $dest = Join-Path $root "Stinger Files"
    $env:RUSTYFILES_CONFIG_DIR = $root
    New-Item $dest,(Join-Path $root 'Roaming'),(Join-Path $root 'Local') -ItemType Directory | Out-Null
    Copy-Item $old (Join-Path $root 'Roaming\rustyfiles') -Recurse
    Copy-Item $local (Join-Path $root 'Local\rustyfiles') -Recurse
    $legacy = Join-Path $dest 'rustyfiles.exe'
    Copy-Item -LiteralPath $LegacyExe -Destination $legacy
    $manifest = Join-Path $dest 'install-stinger.json'
    @{fork='Stinger Files'; version='1.1.3-legacy'} | ConvertTo-Json | Set-Content $manifest
    $link = $shell.CreateShortcut((Join-Path $dest 'Start.lnk'))
    $link.TargetPath = $legacy
    $link.Save()
    $lnkHash = (Get-FileHash (Join-Path $dest 'Start.lnk')).Hash
    Set-Content (Join-Path $source VERSION) "1.1.3"
    & $installer -Sandbox $id -MigrateProfile -Desktop
    $slot = Get-ChildItem (Join-Path $dest 'backups') -Directory | Select-Object -First 1
    if ((Get-FileHash (Join-Path $slot.FullName 'rustyfiles.exe')).Hash -ne $legacyHash) { throw "Legacy backup mismatch" }
    if ((Get-FileHash (Join-Path $root 'Roaming\stingerfiles\settings.toml')).Hash -ne $original) { throw "Legacy profile mismatch" }
    $savedManifest = Join-Path $dest "backups\install-stinger.$($slot.Name).json"
    $bytes = [IO.File]::ReadAllBytes($savedManifest)
    Add-Content $savedManifest ' '
    $rejected = $false
    try { & $installer -Sandbox $id -Rollback } catch {
        if ($_.Exception.Message -notlike "Invalid backup:*") { throw }
        $rejected = $true
    }
    if (!$rejected -or (Get-Content $manifest -Raw | ConvertFrom-Json).version -ne "1.1.3") { throw "Damaged backup accepted" }
    [IO.File]::WriteAllBytes($savedManifest, $bytes)
    & $installer -Sandbox $id -Rollback
    if ((Get-FileHash $legacy).Hash -ne $legacyHash -or (Test-Path (Join-Path $dest 'stingerfiles.exe'))) { throw "Legacy binary not restored" }
    if ($shell.CreateShortcut((Join-Path $dest 'Start.lnk')).TargetPath -ne $legacy) { throw "Legacy shortcut not restored" }
    if ((Get-FileHash (Join-Path $dest 'Start.lnk')).Hash -ne $lnkHash) { throw "Legacy shortcut metadata changed" }
    foreach ($file in @('Desktop.lnk','directlook.exe','rustyfiles_dialog.dll','rustyfiles-shellguard.exe','install-stinger.ps1')) {
        if (Test-Path (Join-Path $dest $file)) { throw "Unexpected file after rollback: $file" }
    }
    if ((Get-Content $manifest -Raw | ConvertFrom-Json).version -ne '1.1.3-legacy') { throw "Legacy manifest not restored" }
    if ((Get-FileHash (Join-Path $root 'Roaming\rustyfiles\settings.toml')).Hash -ne $original) { throw "Legacy settings changed" }
    Write-Host "PASS: legacy rollback $root SHA256 $legacyHash"
}
