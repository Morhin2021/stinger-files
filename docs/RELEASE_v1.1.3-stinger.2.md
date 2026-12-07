# Stinger Files v1.1.3-stinger.2

Public-release build of **Stinger Files**, an independent, unofficial fork of
[rustyfiles](https://github.com/gelenmedya/rustyfiles) by Gelen Medya and its contributors.

- **Base:** upstream `v1.1.3` (MIT)
- **Branch:** `stinger/main`
- **Platform:** Windows 10/11, x64
- **Previous release:** `v1.1.3-stinger.1`

## What is new since v1.1.3-stinger.1

The program itself is unchanged (SF-001 … SF-010 are the same code). This build is about identity and packaging:

- **One Stinger Files icon** (SF-011): the window, taskbar and tray icon, and the icon Explorer shows for the exe,
  now come from a Stinger Files drawing — the dark folder with an ember stinger — with a separate 16–24 px version
  so it stays legible in the taskbar and tray.
- **Stinger Files wordmark** in About and on the speed-test card ("Stinger" in ink, "Files" in ember).
- **Honest file properties**: `rustyfiles.exe` and `directlook.exe` both report `ProductName = Stinger Files`,
  `CompanyName = Stinger Files (fork of rustyfiles by Gelen Medya)` and a copyright line crediting Özer Güzel and
  the fork. File names stay `rustyfiles.exe` / `directlook.exe` so your shortcuts, default-app choice and settings
  keep working.
- **New README** (English and Russian): unofficial-fork notice, the SF table, a benchmark table, install and
  rollback, known limitations, and credits split between the fork and the original authors.
- **Repository housekeeping**: SECURITY.md, CONTRIBUTING.md and the issue templates point at this fork; upstream's
  release/signing/badge/VirusTotal workflows were removed (they published *as upstream* and need upstream
  credentials).

## Install

1. Download and extract `stinger-files-v1.1.3-stinger.2-win-x64.zip`.
2. In that folder run:

   ```powershell
   powershell -NoProfile -ExecutionPolicy Bypass -File .\install-stinger.ps1
   ```

Installs to `%LOCALAPPDATA%\Programs\Stinger Files`, keeps the previous copy under `backups\`, and does not touch the
official `rustyfiles` or `%APPDATA%\rustyfiles`. Rollback: `install-stinger.ps1 -Rollback`.

## Known limitations

- Windows x64 only. No macOS app, no ARM64 build.
- The binaries are **unsigned** (no Authenticode signature; an upstream signature would not apply to these files).
  Verify the SHA-256 below; SmartScreen may warn on first run.
- Upstream features are inherited as they are; fixes arrive here through upstream merges.
- The official updater is disabled (SF-003): upstream releases are reported, never installed.

## Assets

| File | SHA-256 |
|------|---------|
| `stinger-files-v1.1.3-stinger.2-win-x64.zip` | `<pending>` |
| `rustyfiles.exe` | `<pending>` |
| `directlook.exe` | `<pending>` |
| `rustyfiles_dialog.dll` | `<pending>` |
| `rustyfiles-shellguard.exe` | `<pending>` |

## License

MIT. The original upstream copyright notice is preserved in `LICENSE`; the fork's changes are distributed under the
same terms. This is a modified build, not an official rustyfiles release.
