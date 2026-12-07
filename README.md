# Stinger Files

<p align="center">
  <img alt="Stinger Files: a workspace folder with the Stinger Files icon, an ember stinger on a dark folder" src="docs/readme/stinger-cover.svg" width="720">
</p>

**Stinger Files** is an independent, **unofficial fork** of [rustyfiles](https://github.com/gelenmedya/rustyfiles) by
Gelen Medya and its contributors. It is built on upstream **v1.1.3** and keeps the same features, the same settings
location and the same Windows integration — with the fixes listed below on top.

It is **not affiliated with, endorsed by or supported by the rustyfiles project**. Bugs and requests about this build
belong here, not upstream.

- **Windows 10 and 11**, x64.
- **MIT licence**, the upstream copyright notice preserved in [LICENSE](LICENSE).
- **No account, no telemetry.** Settings stay on your PC.
- **Download:** [latest release](../../releases/latest) →
  `stinger-files-<version>-win-x64.zip`.

## What Stinger Files changes

The fork lives on the branch `stinger/main`; the original repository stays configured as the `upstream` remote.
Each change has an `SF-*` id and a full technical note in [CUSTOMIZATIONS.md](CUSTOMIZATIONS.md).

| ID | Change | What it fixes |
|----|--------|----------------|
| SF-001 | Independent archives | "Create archive" can split a selection into 1–10 independent archives. |
| SF-002 | Fork identity | The app, About card, window title and installer say **Stinger Files**. |
| SF-003 | Updater disabled | Velopack's official updater is off: an upstream release can never replace this build. |
| SF-004 | Upstream notifications | A newer upstream release is only *reported*, never installed automatically. |
| SF-005 | Conflict manager | Windows 11-style conflict handling: keep newer/older, bulk apply, content compare. |
| SF-006 | Shell extensions | Hide, pin, order and group third-party right-click entries in Settings. |
| SF-007 | Mass drag-and-drop | Large selections no longer freeze while hovering over a drop target. |
| SF-008 | Massive clipboard | Ctrl+X/Ctrl+V on 356,000+ items no longer blocks the clipboard or eats 11 GB RAM. |
| SF-009 | One resume per operation | An interrupted transfer is offered once and resumes once, not three times. |
| SF-010 | Instant folder opens | Opening a folder from Explorer or a browser takes ~0.1 s, even with an elevated instance running. |
| SF-011 | Unified branding | Own icon, wordmark, EXE metadata and installer identity. |
| SF-012 | CI example fix | Fork example `index_busy_gate.rs` now compiles and runs in CI. |

## Why it is worth switching from Explorer

- **Never waits on the disk.** Listing, icons, thumbnails, the context menu and every copy run off the window's
  thread. A slow network share or a folder of 100,000 files cannot freeze it.
- **Explorer's work, done faster.** Tabs, dual panes, archives that open like folders, an index for instant search,
  bulk rename, undo, and its own copy engine (17× File Explorer on small files, upstream measurement).
- **A safer shell around it.** Upstream fixes plus a conflict manager that shows what actually changes, a clipboard
  and drag-and-drop engine that survives six-figure selections, and one instance that answers folder opens in
  ~0.1 s whether or not it runs elevated.

## Performance: Stinger Files vs Rusty Files

All numbers measured on the fork's development machine (Windows 11 x64, SSD). Methods, test names and the exact
commands are in [BENCHMARKS.md](BENCHMARKS.md) — they are indicative, not a promise.

> **Note:** path-list processing speedup ≠ physical move speedup. Indexing load reduction partly from smaller scan scope.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/readme/perf-comparison.png">
  <img alt="Performance comparison: Stinger Files vs Rusty Files — horizontal bars with before/after values and speedup factors" src="docs/readme/perf-comparison.png" width="100%">
</picture>

<sub>Key improvements: drag payload 50k files 2.21 s → 0.01 s (221×); reading 256k drop list 1037 s → 0.032 s (32,400×);
Ctrl+X 356k items ~17 min → 0.135 s (7,500×); folder open with elevated instance 4282 ms → 64 ms (67×);
background indexing RAM 1358+ MB → 204–211 MB (6.4×↓). See BENCHMARKS.md for methodology.</sub>

## Massive File Operations — Real Measurements

Stinger Files v1.1.3-stinger.2. Windows 11 x64, SSD, 256,000 folders (each with subfolder + file) = 768,000 objects.
Single NTFS volume, warm SSD cache. Synthetic test — not a universal guarantee.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/readme/massive-ops.png">
  <img alt="Massive file operations: copy/move/cancel times, clipboard set/get speeds, peak RAM, UI latency, timeouts" src="docs/readme/massive-ops.png" width="100%">
</picture>

<sub>256k folder copy 89.9 s, move 79.8 s; clipboard set 356k items 0.135 s, get 0.075 s;
peak receiver RAM 598 MB at 356k; max UI latency 111 ms; zero UI timeouts.</sub>

## Feature Comparison

Upstream features (●) and fork additions (◆). Base: Rusty Files v1.1.3 → Stinger Files v1.1.3-stinger.2

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/readme/feature-comparison.png">
  <img alt="Feature comparison table: Rusty Files vs Stinger Files with checkmarks for upstream and fork additions" src="docs/readme/feature-comparison.png" width="100%">
</picture>

<sub>● — from upstream &nbsp; ◆ — fork addition (SF-001…SF-012)</sub>

## Screenshots

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/readme/projects-dark.png">
  <img alt="Stinger Files showing a Projects folder in details view, with tabs, a breadcrumb bar and pinned folders in the sidebar" src="docs/readme/projects-light.png" width="100%">
</picture>

<sub>The default Mica backdrop, as in Explorer. Settings → Appearance switches it (e.g. to HyperGlass).</sub>

| | |
|---|---|
| <img alt="Opening folders: Stinger Files against File Explorer, Files, Arke and Sigma" src="docs/readme/compare-speed.png"> | <img alt="The copy engine: 17 times faster than File Explorer on small files" src="docs/readme/copy-speed.png"> |
| <img alt="The built-in speed test card" src="docs/readme/speed.png"> | <img alt="Tabs, previews and the archive browser" src="docs/readme/shell.png"> |

## Install

1. Download `stinger-files-<version>-win-x64.zip` from the [latest release](../../releases/latest).
2. Extract it and keep the files together.
3. Run, in that folder:

   ```powershell
   powershell -NoProfile -ExecutionPolicy Bypass -File .\install-stinger.ps1
   ```

The script installs to `%LOCALAPPDATA%\Programs\Stinger Files`, keeps the previous copy under `backups\` and
does **not** touch the official `rustyfiles` installation or your `%APPDATA%\rustyfiles` settings. To go back:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\install-stinger.ps1 -Rollback
```

### Build from source

Needs [Rust](https://rustup.rs) (stable, MSVC toolchain) and the Windows SDK.

```powershell
cargo build --release -p rf-app --bins -p rf-dialog -p rf-shellguard
scripts\install-stinger.ps1 -NoBuild
```

## Compatibility

- **Settings** are stored in the same place upstream uses, so a stale `%APPDATA%\rustyfiles` folder keeps
  working; only values the fork adds are new.
- **Windows integration** — default file manager, context-menu entries, jumplists, file associations and the
  Open/Save dialog are unchanged upstream features; the fork only adds the context-menu customisation of SF-006.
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
`Copyright (c) 2026 Özer Güzel (gelenmedya)`. The fork's changes are distributed under the same terms. Full
dependency licences are listed by `cargo install cargo-about` (`cargo about generate`) or in each vendored crate.

---

<p align="center">
  <b>English</b> ·
  <a href="README.ru.md">Русский</a>
</p>