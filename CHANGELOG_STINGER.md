# Stinger Files — changelog

Only the fork's own changes are listed here. Upstream's history is in the upstream repository; the fork's
base tag is noted per release. IDs refer to `CUSTOMIZATIONS.md`.

## 1.1.3-stinger.1 — 2026-12-06 (base: upstream v1.1.3)

First local fork build. Cloned from upstream, branched at tag `v1.1.3`, and the fork's own changes applied
on top.

### Added
- **SF-001 — Independent archives.** The "Create archive" dialog can write the selection as 1–10 independent
  archives, split evenly with the remainder in the last one (`ctx_menu.rs`, `status_center.rs`).
- **SF-004 — Notification-only upstream update checker.** The About page reports a newer upstream release,
  its version and a link to its release notes; "Skip this version" and a configurable check interval
  (`stinger.rs`, `settings.rs`, `settings_view.rs`, `lib.rs`).

### Changed
- **SF-002 — Branding.** The product shows as "Stinger Files" (About page, Windows file description).
- **SF-003 — Update safety.** The upstream Velopack updater is disabled (`installer::STINGER_FORK`), so an
  official build can never replace this one. This is the fix for the official updater overwriting the earlier
  1.1.2 modification.

### Re-applied from the earlier 1.1.2 modification
- The 1.1.2 independent-archives patch (previously lost when the official updater replaced the modified
  executable) is re-applied to 1.1.3 as SF-001.

### Planned (not in this build; see `CUSTOMIZATIONS.md`)
- **SF-005** Windows 11-style conflict manager.
- **SF-006** Customizable context menu (Settings section).
- **SF-007** Mass drag-and-drop performance fix.

### Notes
- The executable, AppUserModelID, settings folder and wordmark stay as upstream's on purpose (see SF-002).
