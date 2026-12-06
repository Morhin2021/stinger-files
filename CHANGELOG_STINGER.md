# Stinger Files — changelog

Only the fork's own changes are listed here. Upstream's history is in the upstream repository; the fork's
base tag is noted per release. IDs refer to `CUSTOMIZATIONS.md`.

## 1.1.3-stinger.3 — 2026-12-06 (base: upstream v1.1.3)

Third fork build: SF-008 fixes the massive clipboard bottleneck. Ctrl+X/Ctrl+V on 356,000 folders now
completes in 0.14 s instead of blocking the system clipboard for 17+ minutes with 11 GB RAM and 20–40% CPU.
Installed beside previous builds; rollback via `scripts\install-stinger.ps1 -Rollback`.

### Fixed
- **SF-008 - Massive clipboard operations.** `clipboard::set_files` skips the expensive "Shell IDList Array"
  (CIDA) for selections > 4096 items. A plain `CF_HDROP` list is built in one pass; the CIDA (one
  `SHParseDisplayName` per item) was the bottleneck. Verified up to 500,000 items: copy 0.19 s, paste 0.10 s,
  clipboard never blocked (`crates/rf-win/src/clipboard.rs`, new `clipboard_integration` example).

---

## 1.1.3-stinger.2 — 2026-12-06 (base: upstream v1.1.3)

The second fork build: SF-005 and SF-006 are in, SF-007's remaining payload read is fixed, and the
256,000-item drag/copy/move/cancel run passes. It was installed beside the first build, which stays as the
rollback (`scripts\install-stinger.ps1 -Rollback`).

### Added
- **SF-005** the Windows 11-style conflict manager and **SF-006** shell extensions in Settings (see below).

### Fixed
- **SF-007 follow-up** reading a large drop list in one pass: 256,000 paths **1037 s → 0.03 s**.

---

## 1.1.3-stinger.1 — 2026-12-06 (base: upstream v1.1.3)

First local fork build. Cloned from upstream, branched at tag `v1.1.3`, and the fork's own changes applied
on top.

### Added
- **SF-001 - Independent archives.** The "Create archive" dialog can write the selection as 1-10 independent
  archives, split evenly with the remainder in the last one (`ctx_menu.rs`, `status_center.rs`).
- **SF-004 - Notification-only upstream update checker.** The About page reports a newer upstream release,
  its version and a link to its release notes; "Skip this version" and a configurable check interval
  (`stinger.rs`, `settings.rs`, `settings_view.rs`, `lib.rs`).
- **SF-005 - Windows 11-style conflict manager.** A virtualized list of conflicts with Replace, Skip, Keep
  both, Keep newer, Keep older and choose-each, an "apply to all" header, and on-demand SHA-256 to tell
  identical files (`fastcopy.rs`, `conflict_dialog.rs`).
- **SF-006 - Shell extensions in Settings.** Settings > "Sağ tık menüsü" lists the Windows extensions our
  menus show; each can be moved, pinned, hidden or grouped, and the arrangement applies to "Show more
  options", the background menu and "New" (`shell_exts.rs`, `settings.rs`, `ctx_menu.rs`, `settings_view.rs`).

### Changed
- **SF-002 — Branding.** The product shows as "Stinger Files" (About page, Windows file description).
- **SF-003 — Update safety.** The upstream Velopack updater is disabled (`installer::STINGER_FORK`), so an
  official build can never replace this one. This is the fix for the official updater overwriting the earlier
  1.1.2 modification.

### Fixed
- **SF-007 - Mass drag-and-drop freeze.** `rf_win::dnd::is_invalid_drop_as` no longer walks the whole selection
  on every frame the pointer is over a drop target (it remembers the running drag's verdict per target), and
  `rf_win::dnd::data_object` builds the drag's payload as a plain `CF_HDROP` file list above 4096 items instead
  of one shell `ParseDisplayName` per item - measured at 50,000 items: **2.21 s → 0.01 s**
  (`crates/rf-win/src/dnd.rs`).
- **SF-007 follow-up - reading a large drop list.** `dnd::hdrop_paths` reads the `CF_HDROP` block in one pass
  (clipboard paste; Windows' per-item reader as the fallback): 50,000 paths **37.7 s → 0.01 s**, 256,000 paths
  **1037 s → 0.03 s**, every path identical. The 256,000-item drag/copy/move/cancel integration run passed.

### Re-applied from the earlier 1.1.2 modification
- The 1.1.2 independent-archives patch (previously lost when the official updater replaced the modified
  executable) is re-applied to 1.1.3 as SF-001.

### Planned (not in this build; see `CUSTOMIZATIONS.md`)
- Nothing from the original plan is left: SF-001 to SF-007 are implemented. The remaining costs of a drag are
  documented (the GPUI fork's drop-target read of the file list).

### Notes
- The executable, AppUserModelID, settings folder and wordmark stay as upstream's on purpose (see SF-002).
