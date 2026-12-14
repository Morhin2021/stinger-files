# No real shortcuts, associations, user profiles or uninstall registration.
param([string]$Build = "debug")
$ErrorActionPreference = 'Stop'
$id = [Guid]::NewGuid()
$root = Join-Path $env:TEMP "opencode\sf026-$id"
$source = Join-Path $root "package"
$dest = Join-Path $root "Stinger Files"
$installer = Join-Path $source "install-stinger.ps1"
New-Item $source -ItemType Directory | Out-Null
Copy-Item (Join-Path $PSScriptRoot "install-stinger.ps1") $source
foreach ($file in @('stingerfiles.exe','directlook.exe','rustyfiles_dialog.dll','rustyfiles-shellguard.exe')) {
    Copy-Item (Join-Path $PSScriptRoot "..\target\$Build\$file") $source
}
$env:RUSTYFILES_CONFIG_DIR = Join-Path $root "isolated"
$env:RUSTYFILES_MULTI_INSTANCE = "1"
Set-Content (Join-Path $source VERSION) "1.1.3-test"
& $installer -Sandbox $id -Desktop
$shell = New-Object -ComObject WScript.Shell
foreach ($name in @("Desktop.lnk", "Start.lnk")) {
    $link = $shell.CreateShortcut((Join-Path $dest $name))
    if ($link.TargetPath -ne (Join-Path $dest 'stingerfiles.exe')) { throw "Shortcut target mismatch" }
}
Set-Content (Join-Path $source VERSION) "1.1.3-next"
& $installer -Sandbox $id
$manifest = Join-Path $dest 'install-stinger.json'
if ((Get-Content $manifest -Raw | ConvertFrom-Json).version -ne "1.1.3-next") { throw "Upgrade failed" }
& $installer -Sandbox $id -Rollback
if ((Get-Content $manifest -Raw | ConvertFrom-Json).version -ne "1.1.3-test") { throw "Rollback failed" }
Set-Content (Join-Path $dest 'user.txt') "retain"
& $installer -Sandbox $id -Uninstall
foreach ($file in @("Start.lnk","Desktop.lnk","stingerfiles.exe","install-stinger.json")) {
    if (Test-Path (Join-Path $dest $file)) { throw "Not removed: $file" }
}
if ((Get-Content (Join-Path $dest 'user.txt')) -ne "retain") { throw "User file lost" }
Write-Host "PASS: sandbox $root"
