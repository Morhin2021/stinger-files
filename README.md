# Stinger Files

<p align="center">
  <img alt="Stinger Files: a workspace folder with the Stinger Files icon, an ember stinger on a dark folder" src="docs/readme/stinger-cover.svg" width="720">
</p>

**Stinger Files** is an independent, **unofficial fork** of [rustyfiles](https://github.com/gelenmedya/rustyfiles) by
Gelen Medya and its contributors. Based on upstream **v1.1.3**, it has its own Windows identity and profile.

It is **not affiliated with, endorsed by or supported by the rustyfiles project**. Bugs and requests about this build
belong here, not upstream.

- **Windows 10 and 11**, x64.
- **MIT licence**, the upstream copyright notice preserved in [LICENSE](LICENSE).
- **No account, no telemetry.** Settings stay on your PC.
- **Download:** [latest release](https://github.com/Morhin2021/stinger-files/releases/latest) →
  `stinger-files-<version>-win-x64.zip`.

## What Stinger Files changes

The fork lives on the branch `stinger/main`; the original repository stays configured as the `upstream` remote.
Each change has an `SF-*` id and a full technical note in [CUSTOMIZATIONS.md](CUSTOMIZATIONS.md).

| ID | Change | What it fixes |
|----|--------|----------------|
| SF-001 | Independent archives | "Create archive" can split a selection into 1–10 independent archives. |
| SF-002 | Fork identity | The app, About card, window title and installer say **Stinger Files**. |
| SF-003 | Updater disabled | Velopack's official updater is off: an upstream release cannot replace this build. |
| SF-004 | Upstream notifications | A newer upstream release is only *reported*, not installed automatically. |
| SF-005 | Conflict manager | Windows 11-style conflict handling: keep newer/older, bulk apply, content compare. |
| SF-006 | Shell extensions | Hide, pin, order and group third-party right-click entries in Settings. |
| SF-007 | Mass drag-and-drop | Large selections no longer freeze the window while hovering over a drop target. |
| SF-008 | Massive clipboard | Ctrl+X/Ctrl+V on 356,000+ items no longer blocks the clipboard or uses ~11 GB RAM. |
| SF-009 | One resume per operation | An interrupted transfer is offered once and resumes once, not three times. |
| SF-010 | Instant folder opens | Opening a folder from Explorer or a browser takes ~0.1 s, even with an elevated instance running. |
| SF-011 | Unified branding | Own icon, wordmark, EXE metadata and installer identity. |
| SF-012 | CI example fix | Fork example `index_busy_gate.rs` now compiles and runs in CI. |

## Why it is worth switching from Explorer

- **Work stays off the interface thread.** Listing, icons, thumbnails, the context menu and every copy run on a
  background executor, so a slow network share or a very large folder is far less likely to stall the window.
- **Explorer's job, with more tools.** Tabs, dual panes, archives that open like folders, indexed search, bulk
  rename, undo and its own copy engine — measured by upstream at 17× File Explorer on small files.
- **Fixes for very large operations.** A conflict manager that shows what actually changes, clipboard and
  drag-and-drop paths that stay responsive at six-figure selections, and one instance that hands a folder over in
  about 0.1 s whether or not it runs elevated.

## Performance Overview

The chart compares the upstream v1.1.3 code path with the same operation after each fork fix, measured on one
Windows 11 x64 machine. Bars share a logarithmic time axis, so the rows are comparable; lower is better.
The baseline is the pre-fix code, not a re-run of the official build.

<p align="center">
  <img alt="Performance overview: folder open 4282 ms to 64 ms, drag payload 2.21 s to 0.01 s, read drop list 1037 s to 0.032 s, clipboard set about 17 minutes to 0.135 s" src="docs/readme/performance-overview.png" width="100%">
</p>

<sub>Folder open: elevated instance, one folder. Drag payload and drop list: 50,000 and 256,000 items. Clipboard:
356,000 items; the pre-fix value is estimated from the CIDA cost. Absolute times vary by hardware — methods and
exact commands are in [BENCHMARKS.md](BENCHMARKS.md).</sub>

## Install

1. Download `stinger-files-<version>-win-x64.zip` from the
   [latest release](https://github.com/Morhin2021/stinger-files/releases/latest).
2. Extract it and keep the files together.
3. Run, in that folder:

   ```powershell
   powershell -NoProfile -File .\install-stinger.ps1
   ```

The script installs to `%LOCALAPPDATA%\Programs\Stinger Files`, keeps the previous copy under `backups\` and
does **not** touch the official `rustyfiles` installation or your `%APPDATA%\rustyfiles` settings. To go back:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\install-stinger.ps1 -Rollback
```

### Build from source

Needs [Rust](https://rustup.rs) (stable, MSVC toolchain) and the Windows SDK.

```powershell
cargo build --release -p rf-app -p rf-dialog -p rf-shellguard
scripts\install-stinger.ps1 -NoBuild
```

## Compatibility

- **SF-026 builds:** before first launch close both apps and DirectLook. Add `-MigrateProfile` to the
  installer only for a trusted legacy profile. Otherwise `stingerfiles.exe` starts fresh. See [migration](STINGER_MIGRATION.md).
- **Windows integration:** re-pin the new executable and opt into associations separately. Disable Shell,
  startup and dialog integration before uninstalling from Installed apps. Profiles and backups remain.
- **Stinger Download** is the UI name of HyperDownload. Install the add-on separately; its protocol is unchanged.
- **Upstream updates** are never installed (SF-003). A newer upstream release is reported only (SF-004).

## Known limitations

- **Windows only, x64.** Upstream's macOS app and the ARM64 build are not produced from this fork.
- **Unsigned.** The binaries carry no Authenticode signature; Windows SmartScreen may warn on first run. They are
  published with SHA-256 hashes in the release notes. A digital signature from upstream does not apply to these files.
- **Upstream features are inherited as they are.** Bugs not listed above are upstream's; fixes come in when
  upstream merges.
- **The fork is young.** SF-001 to SF-012 have unit and integration tests, but the long-term maintenance of every
  upstream subsystem is not part of this fork's promise.

## Credits and licence

- **Fork, packaging and SF-001–SF-012:** Stinger (Stinger Files).
- **Original program, design, all upstream features:** Özer Güzel ([@gelenmedya](https://github.com/gelenmedya)) and
  the [rustyfiles contributors](https://github.com/gelenmedya/rustyfiles/graphs/contributors).
- **GUI layer:** [GPUI](https://github.com/zed-industries/zed) by Zed Industries and contributors (Apache-2.0;
  the fork's patched `gpui-pre-windows` is vendored in `vendor/gpui-pre-windows`).
- **Brand fonts:** Bricolage Grotesque and Doto, [SIL Open Font License 1.1](crates/rf-app/assets/fonts/OFL.txt).
- **Logo:** derived from the upstream rustyfiles logo; the ember stinger shape comes from the Markdown icon set
  (MIT).

`LICENSE` is MIT with the original notice:
`Copyright (c) 2026 Özer Güzel (gelenmedya)`. The fork's changes are distributed under the same terms. The release
archive also carries the Apache-2.0 licence of GPUI and the OFL notice of the brand fonts.

---

<p align="center">
  <b>English</b> ·
  <a href="README.ru.md">Русский</a>
</p>
