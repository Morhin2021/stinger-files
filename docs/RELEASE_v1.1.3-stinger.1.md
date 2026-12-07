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
| `stinger-files-v1.1.3-stinger.1-win-x64.zip` | `A937BA57B0893B7AD89DAC301E8C4B43CD491BDA8C554892D6C0082BA1F7F256` |
| `rustyfiles.exe` | `6F3B9252E2431923FFAC4CC8C6A47C3B8EAA675EB3B9B7B3FE1D70EE915BDAEB` |
| `directlook.exe` | `847E88FAD4E33480A61A7BF939451EE14F640D67B687CCA3C2704DEA73275AE9` |
| `rustyfiles_dialog.dll` | `48712BB7CCBE3065928E004CF187380DE332A3AEFC447E9B54477DF4231C0AE7` |
| `rustyfiles-shellguard.exe` | `1F544B87797AF340C3BAF05C4A64ABEF34263EBC9136310F393A6DDE9474EC24` |

## License

MIT. The original upstream copyright notice is preserved in `LICENSE`; the fork's changes are distributed
under the same terms. This release is a modified build, not an official rustyfiles release.
