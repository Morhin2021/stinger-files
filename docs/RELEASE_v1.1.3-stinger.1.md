# Stinger Files v1.1.3-stinger.1

First public snapshot of **Stinger Files**, a Windows-focused fork of
[rustyfiles](https://github.com/gelenmedya/rustyfiles) by Gelen Medya.

- **Base:** upstream `v1.1.3` (MIT)
- **Branch:** `stinger/main`
- **Platform:** Windows 10/11, x64
- **Source:** this repository, tag `v1.1.3-stinger.1`

This build contains all fork work **SF-001 through SF-010**. The technical notes, root causes, measurements
and test results are in `CUSTOMIZATIONS.md` and `CHANGELOG_STINGER.md` in the source tree.

## Highlights

| ID | Change |
|----|--------|
| SF-001 | "Create archive" can write 1–10 independent archives. |
| SF-002 | Fork identity and branding: the app, About card and installer say **Stinger Files**. |
| SF-003 | The official Velopack updater is disabled, so an upstream release cannot replace this build. |
| SF-004 | New upstream releases are only reported, never installed automatically. |
| SF-005 | Windows 11-style conflict manager: keep newer/older, bulk apply, content compare. |
| SF-006 | Hide, pin, order and group third-party shell extensions in the context menu. |
| SF-007 | Mass drag-and-drop no longer freezes: one-pass `CF_HDROP` building and reading. |
| SF-008 | Massive clipboard operations: 356,000+ items no longer block the clipboard or use 11 GB RAM. |
| SF-009 | An interrupted transfer is offered once and resumed once, not three times. |
| SF-010 | Folder opens from Explorer and browsers take ~0.1 s, including with an elevated instance; the instance IPC is reachable across integrity levels but closed to low-integrity processes. |

## Install

1. Extract the zip.
2. Keep the files together and run:

   ```powershell
   powershell -NoProfile -ExecutionPolicy Bypass -File .\install-stinger.ps1
   ```

The script installs to `%LOCALAPPDATA%\Programs\Stinger Files`, keeps the previous copy under `backups\`,
and does not touch the official `rustyfiles` installation or `%APPDATA%\rustyfiles` settings. To go back:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\install-stinger.ps1 -Rollback
```

## Verification

- Build: `cargo build --release -p rf-app --bins -p rf-dialog -p rf-shellguard`.
- SF-009: one prompt and one run per interrupted operation; duplicate journals are merged.
- SF-010: elevated first instance + medium launch **4282 ms → 64 ms**; installed desktop-style open
  **111 ms**; browser "Show in folder" **131 ms**; four opens in a row 95/122/154/169 ms with one process.
- IPC: DACL is owner/SYSTEM/Administrators only, mandatory label **Medium**; a low-integrity client is denied,
  the same user's medium process opens the pipe read/write and the mutex with `MUTEX_ALL_ACCESS`.

## Assets

| File | SHA-256 |
|------|---------|
| `stinger-files-v1.1.3-stinger.1-win-x64.zip` | `6EEC4BC8933AE8E466B566218A3E09F66315AB464C2430CA87FAE591EA7319F4` |
| `rustyfiles.exe` | `83B580FCBBCE1F471D8C9A422DD125FCE650400C2EC4AF58C7AD61955D3BE8B5` |
| `directlook.exe` | `F0E0FA8A6EC773B9159A2A551C036445F1FEFD48B03228438B48167DCCA93FB4` |
| `rustyfiles_dialog.dll` | `D5D517E71AF49FD9E569811DD616A7EF12B2B01F060A93FEA5C001CE0D297625` |
| `rustyfiles-shellguard.exe` | `A8356EDE21FECB267446DFC21D26F3ACF25A0A0117966FF17B0A7CC80624B857` |

## License

MIT. The original upstream copyright notice is preserved in `LICENSE`; the fork's changes are distributed
under the same terms. This release is a modified build, not an official rustyfiles release.
