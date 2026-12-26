# Stinger Files — changelog

Only the fork's own changes are listed here. Upstream's history is in the upstream repository; the fork's
base tag is noted per release. IDs refer to `CUSTOMIZATIONS.md`.

> **Public releases.** `v1.1.3-stinger.1` holds every change through SF-010 (local builds `.1`–`.3` were the
> same upstream base, never published). The public-release preparation — SF-011, the new README set and the
> repository metadata — is in preparation for `v1.1.3-stinger.2` and is published only after the owner's review.

## 1.1.3-stinger.5 — 2026-12-07 (unreleased, base: upstream v1.1.3)

Public-release preparation: one Stinger Files identity, and a README that says what this fork is.

### Added
- **SF-017 — Ctrl+double-click opens a folder in a new window.** As in Explorer, holding Ctrl while double-clicking
  a folder opens it beside the current one, including folders picked in the columns beside the list; files keep
  opening in their program, and Ctrl+Shift still selects a range.
- **SF-016 — Conflict comparison panel.** The conflict manager can now compare the two versions in full before
  answering: a new "Ayrıntılı karşılaştır" button (or the row's compare control) opens both versions side by side
  with type, size, modified and created dates and SHA-256, then whether the content is identical and a bounded
  line-by-line diff with source and destination line numbers. Files over 1 MiB or non-text files are compared by
  SHA-256 only and the panel says so; a file that differs only in line endings or encoding is named as such.
  Escape, "Geri" and the footer's "Geri" go back to the answers without losing the per-item choices. The list
  itself gained seven filter chips with live counters (all, files, folders, either side newer, same and different
  size), an independent checkbox on every row and a select-all for the visible ones (`Seçilen: n/m`); unchecked
  rows are skipped. The size and date that differ are shown bold. A comparison is tied to the size and time it
  was made from and is dropped when either file changes; before a destructive answer the dialog re-checks the
  pair on disk, refreshes the metadata and asks again with a warning if anything moved. "Tümünü karşılaştır"
  compares the filtered files with at most three workers, shows progress and can be cancelled. Files that
  disappear between the question and the copy leave the destination untouched.
- **SF-014 — WinRAR in our context menu.** With WinRAR installed, its add/extract commands ("Add to
  archive…", "Extract Here", "Extract to <folder>\", "Extract files…") are grouped into one pinned
  **"WinRAR" submenu** at the top level of our own context menu the first time the shell offers them, with
  WinRAR's own icon, instead of four separate rows or hiding under "Show more options". The choice is made
  once and recorded, so unpinning one in Settings › Context menu keeps it unpinned. WinRAR's email, convert,
  test and profile rows stay where the shell put them.

### Fixed
- **Test-only: the special-folder icon test.** `icon_theme::tests::special_folders_get_their_own_icon_names_without_leaking_to_subfolders`
  built its paths from the English names (`Documents`, `Downloads`, `Pictures`). A redirected known folder keeps
  its localized real name (on this machine Documents is `C:\Users\aefre\OneDrive\Документы`), so the test failed
  with an empty match on any profile not named in English. It now takes each leaf from Windows' known folders
  and still checks the same rule: a direct child of a profile or OneDrive root gets the known folder's icon, a
  subfolder or a project folder named after one stays plain.
- **SF-013 - Hanging shell extensions.** A third-party context-menu or property-sheet handler that never returns
  used to hold the single shell STA thread for the rest of the session: the menu it was building stayed empty,
  and every later menu, icon and property request queued behind it. The app now waits a bounded time for the
  shell's menu data and opens its own menu without it, and a shell job still running after 5 s is left on its
  abandoned thread - the next job (and anything still queued) moves to a fresh STA, so the rest of the shell keeps
  working. The STA threads are pooled and capped: a recovered thread is reused instead of starting another, idle

Public-release preparation: one Stinger Files identity, and a README that says what this fork is.

### Added
- **SF-017 — Ctrl+double-click opens a folder in a new window.** As in Explorer, holding Ctrl while double-clicking
  a folder opens it beside the current one, including folders picked in the columns beside the list; files keep
  opening in their program, and Ctrl+Shift still selects a range.
- **SF-016 — Conflict comparison panel.** The conflict manager can now compare the two versions in full before
  answering: a new "Ayrıntılı karşılaştır" button (or the row's compare control) opens both versions side by side
  with type, size, modified and created dates and SHA-256, then whether the content is identical and a bounded
  line-by-line diff with source and destination line numbers. Files over 1 MiB or non-text files are compared by
  SHA-256 only and the panel says so; a file that differs only in line endings or encoding is named as such.
  Escape, "Geri" and the footer's "Geri" go back to the answers without losing the per-item choices. The list
  itself gained seven filter chips with live counters (all, files, folders, either side newer, same and different
  size), an independent checkbox on every row and a select-all for the visible ones (`Seçilen: n/m`); unchecked
  rows are skipped. The size and date that differ are shown bold. A comparison is tied to the size and time it
  was made from and is dropped when either file changes; before a destructive answer the dialog re-checks the
  pair on disk, refreshes the metadata and asks again with a warning if anything moved. "Tümünü karşılaştır"
  compares the filtered files with at most three workers, shows progress and can be cancelled. Files that
  disappear between the question and the copy leave the destination untouched.
- **SF-014 — WinRAR in our context menu.** With WinRAR installed, its add/extract commands ("Add to
  archive…", "Extract Here", "Extract to <folder>\", "Extract files…") are grouped into one pinned
  **"WinRAR" submenu** at the top level of our own context menu the first time the shell offers them, with
  WinRAR's own icon, instead of four separate rows or hiding under "Show more options". The choice is made
  once and recorded, so unpinning one in Settings › Context menu keeps it unpinned. WinRAR's email, convert,
  test and profile rows stay where the shell put them.

### Fixed
- **Test-only: the special-folder icon test.** `icon_theme::tests::special_folders_get_their_own_icon_names_without_leaking_to_subfolders`
  built its paths from the English names (`Documents`, `Downloads`, `Pictures`). A redirected known folder keeps
  its localized real name (on this machine Documents is `C:\Users\aefre\OneDrive\Документы`), so the test failed
  with an empty match on any profile not named in English. It now takes each leaf from Windows' known folders
  and still checks the same rule: a direct child of a profile or OneDrive root gets the known folder's icon, a
  subfolder or a project folder named after one stays plain.
- **SF-013 - Hanging shell extensions.** A third-party context-menu or property-sheet handler that never returns
  used to hold the single shell STA thread for the rest of the session: the menu it was building stayed empty,
  and every later menu, icon and property request queued behind it. The app now waits a bounded time for the
  shell's menu data and opens its own menu without it, and a shell job still running after 5 s is left on its
  abandoned thread - the next job (and anything still queued) moves to a fresh STA, so the rest of the shell keeps
  working. The STA threads are pooled and capped: a recovered thread is reused instead of starting another, idle
  spares are shut down properly, and every stuck thread counts against a hard ceiling, so hangs cannot accumulate
  apartments and COM objects without end (no thread is ever terminated forcibly). Menu commands stay on the
  thread that built their `IContextMenu` session, even after the pool made another thread current.
- **CI build of the fork-added examples.** `crates/rf-win/examples/index_busy_gate.rs` (added with SF-008) moved
  the search result before asserting on it, so the example never compiled and `cargo test --workspace` — what CI
  runs — failed before a single test. It now borrows the result; the example's behaviour is unchanged.

- **Test-only: the SF-009 duplicate-journal test.** `fastcopy::tests::repeated_journals_of_one_operation_are_offered_once` in
  `crates/rf-win/src/fastcopy.rs` removed the temp dir `base` at the end; the journal folder is process-wide
  and set only once, so a later test that uses the same name would fail (ENOENT). The test now keeps the shared
  journal directory (a temporary folder under `TEMP`) and returns early if it already exists, avoiding the
  duplicate creation.

- **SF-019 — Cache pinned shell extensions to avoid menu flicker.** When right-clicking a folder, the "Shell
  Extensions" row (Kabuk uzantıları) would flicker: the shell's menu items would be shown for 100 ms, then
  replaced by the pinned extensions. The cause was that `note_in_app` was called synchronously on every menu
  build, updating the labels of pinned extensions with the latest shell items. The fix caches the pinned shell
  items in a thread-local variable and only queries the shell for new items when the cache is empty or stale,
  preserving the async behavior and COM session safety.

### Changed
  (`set_journal_dir` sets it only once), and the resume tests that run after this one write their journals here
  too, so removing the dir made all three of them fail in a full run.

### Changed
- **SF-015 — Any number of independent archives.** The fixed `1..10` list in "Create archive" is replaced by an
  editable whole-number field with − / + buttons and quick chips (1, 2, 4, 10). Any positive count up to the
  number of selected items is accepted; a value above the selection or a non-number keeps the dialog open with a
  message instead of silently clamping it. The split never writes an empty archive, for ZIP and for WinRAR's
  RAR: the three-way RAR test lists and extracts every part and checks that every selected item is in exactly
  one of them.
- **SF-011 — Icon, wordmark and metadata.** Windows, taskbar and tray icons come from the new
  `stinger.ico` (dark folder, ember stinger; a separate 16–24 px drawing), the About and speed-test cards draw
  `stinger-wordmark.svg` ("Stinger" in ink, "Files" in ember), and `directlook.exe` now declares
  `CompanyName = Stinger Files (fork of rustyfiles by Gelen Medya)` and `ProductName = Stinger Files`.
  Settings folder, registry keys, jumplist id and single-instance names are untouched.
- **Russian and en-GB localisation.** The 23 texts of SF-015/SF-016 (archive count messages, the comparison
  panel, the seven filters and the changed-files warning) were added to the translation source; Russian now has
  all of them (plus the 10 administrator-helper texts that were still missing), and en-GB, which had fallen 61
  texts behind, is complete again. `scripts/i18n_check.py ru-RU en-GB` reports no missing texts or placeholder
  mismatches for either.
- **README.md / README.ru.md** rewritten for public distribution: "unofficial fork" notice, the SF-001-011 table,
  a benchmark table taken from `BENCHMARKS.md`, screenshots, install and rollback, known limitations, and
  credits split between Stinger (fork) and Gelen Medya and contributors (original). The other language
  READMEs moved unchanged to `docs/upstream/readme-v1.1.3/`.
- **Repository metadata** prepared: description, topics, and the notice that issues belong to this fork.
- **Inherited workflows trimmed** (`.github/workflows/`): `ci.yml` and `cache.yml` stay; `release.yml` and
  `sign-test.yml` (upstream Velopack/SignPath signing), `virustotal.yml` and `badges.yml` are removed because they
  publish *as upstream* and need upstream's credentials. Upstream's `FUNDING.yml` (its maintainer's donations) is
  removed too; the fork keeps a link to the original project instead.

### Known limitations (published as such)
- x64 Windows only; unsigned binaries (SHA-256 in the release notes); upstream features inherited as they are.

## 1.1.3-stinger.4 — 2026-12-07 (base: upstream v1.1.3)

Published as the tag `v1.1.3-stinger.1`. SF-009 makes an interrupted transfer resume once, and SF-010 removes the
5–15 s wait when a folder is opened from Explorer or a browser while an elevated instance is running.

### Fixed
- **SF-009 - One resume per interrupted operation.** Journals left by repeated attempts at the same
  copy/move are merged (the attempt that got furthest is kept), and a second prompt or duplicate journal
  cannot start the same job again (`crates/rf-win/src/fastcopy.rs`).
- **SF-010 - Folder opens from Explorer and browsers.** The instance mutex and pipes now use a shared
  security descriptor: owner/SYSTEM/Administrators only, with a **Medium** mandatory label. A medium
  process of the same user can reach an elevated instance; low-integrity sandboxes still cannot. A pipe
  that refuses write access is no longer waited on (`crates/rf-win/src/single_instance.rs`,
  `handover.rs`). Measured: **4282 ms → 64 ms** for an elevated first instance; **111–131 ms** for real
  desktop and browser opens; one `rustyfiles.exe` instead of a pile of copies.

---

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
## Local development — unreleased

- SF-020: recovered the interrupted menu work and recorded a pre-change test baseline.
- SF-021: pinned shell commands now come only from the current menu. Repeated
  openings can reserve disabled preview rows until the shell responds.
- SF-022: added a local Windows memory sampling fixture, not a runtime change.
- SF-023: indexed pinned upstream changes separately from the local fork.
- SF-024-A: TAR extraction now counts small files written in parallel toward
  the same byte limit as large files.
- SF-024-B: ZIP, 7z and TAR creation preserve existing temporary files and
  fail instead of overwriting a late destination or an occupied split volume.
- SF-024-C: internal extraction stops on existing symbolic links or junctions
  inside the destination instead of writing through them.
- SD-001: documented the HyperDownload integration and tested the upstream
  HTTP engine separately. No installer or native messaging changes.
- SF-024-D: replaying a local move recreates the source folder removed by a merge.
- SF-026: documented the side-by-side identity and profile migration plan.
- SF-027: listed optional Windows features, dependencies and measurement needs.
- SF-028: added a synthetic HDROP and SHA-256 transfer integrity check.
- SF-022-A: measured deletion of up to 700000 synthetic files and isolated
  recycle bookkeeping without using the Windows Recycle Bin.
- SF-022-B: avoid copying entire selections for operation cards and duplicating
  completed path pairs when recording undo.
- SF-024-E: bounded preview allocations for PSD, EPS, DIB and SVG and stopped
  SVG thumbnails from loading files named inside the drawing.
- SF-024-F: Nearby rejects duplicate streams, incorrect lengths, invalid
  resume offsets and incomplete hashes before publishing received files.
- SF-022-C: while a window is busy, file operations keep the latest progress
  instead of queuing every file name. Conflict and retry questions stay in order.
- SF-022-D: confirming a normal deletion now passes the original selection
  once and no longer copies the list of pinned folders for each selected path.
- SF-024-G: direct restore no longer replaces a file created at the original
  name during restoration. Access failures are not counted as missing files.
- SF-024-H: undo after a repeated deletion uses the new recycle paths. A
  partial restore or shell conflict does not authorize repeating that deletion.
- SF-022-E: added manual measurements for listing snapshots and undo history.
  The reported 16.4 GB was not reproduced in these isolated scenarios.
- SF-022-F: diagnostic CSV now distinguishes resident private memory from
  private commit and total working set for the isolated process.
- SF-024-I: paused archive workers respond to Cancel without Resume. Skipping
  unselected regular files now checks cancellation between reads, including TAR.
- SF-023-B: extended the local upstream inventory through 1.2.1 and the pinned
  post-release main without merging upstream or changing the official updater.
- SF-025: "Create archive" can fill independent ZIP archives up to a chosen
  number of files and a chosen finished size (KB/MB/GB). Each archive opens on
  its own, folders are repeated where needed, nothing is overwritten and a
  cancelled run leaves only complete archives. A file that cannot fit is named.
- SF-025-A: fixed exact AES limits, splitting trees containing only empty
  directories, repeated selections and cancellation at the last progress
  update. Limited ZIP runs now report scan errors and detected file changes.
- SF-025-B: Create archive now shows only relevant settings for the selected
  format and mode, keeps the size unit beside the value and scrolls the form
  above fixed action buttons. Added Russian archive labels and errors.
- SF-025-B: removed the Select submenu, not selection shortcuts. Text Utils
  Pack, Sublime Text and the native WinRAR submenu now default to the first
  level when supplied by Windows.
- SF-025-C: the file menu no longer rebuilds itself when shell extensions
  arrive. It opens with the rows the last menu of that file type showed, and a
  menu that grows resizes in place instead of flashing an empty frame.
- SF-025-C: removed our own "Send to" row and its Settings switch. Windows'
  own "Send to" stays under "Show more options".
- SF-025-D: a fresh profile uses Mica Alt for popups again, the classic menu
  look (padding, row height, hover, submenu) instead of HyperGlass. A saved
  Menu material choice is kept; on Windows 10 the default falls back to
  Acrylic instead of an opaque popup.
- SF-026 (local): Stinger Files now runs as `stingerfiles.exe`, with separate
  settings, logs, Windows identity and instance forwarding. Stinger Download is
  the name shown for HyperDownload. Before the first launch, close both apps
  and DirectLook and use `install-stinger.ps1 -MigrateProfile` if you want to
  copy trusted legacy settings. No existing profile is merged or deleted.
  Windows defaults and pinned shortcuts are not silently migrated.
- SF-026 transition checks: verify previous program files and owned shortcuts
  before migration. Rollback restores the shortcut's original taskbar identity.
  Refuse locked files and damaged backups rather than silently proceeding.
- SF-027-A (local, pending manual acceptance): X hides the Status Center;
  collapsing a card changes only its size. Cancel shows Stopping until the
  worker returns. Exit requests a stop for tracked file operations. Check
  cancellation during planning, directory creation, transfers, verification
  and cleanup, and preserve sources when their destination is unavailable.
  A move whose verified sources could not all be removed now reports the
  count instead of success; a source folder kept only for a conflict the
  user chose to skip is not counted (and survives crash resume). Files that
  fall back to the Windows engine now keep their undo pairs.
  Final audit: count a locked file once, not once per parent. Check that
  Windows actually removed delegated move sources before reporting success.
  With the tray disabled, closing the last window stops paused transfers
  instead of leaving an invisible process waiting for Resume.
- SF-027-B (local): file-operation journals are compact and streamed. New
  operations write `.jrn2` with paths relative to the operation roots and
  batched completion records; old `.jrn` journals still load and resume (and
  keep single-index records). A torn crash tail is cut in place instead of
  rewriting the journal, and the startup scan no longer loads every record into
  memory (200,000 synthetic jobs: 76.6 MB -> 17.4 MB, scan 177 ms -> 14 ms).
  Resuming an old journal no longer lets a concurrent prompt offer or discard it.
  Pre-release audit: two processes resuming one journal are serialized by holding the
  journal handle before reading it (the second gets ALREADY_RUNNING); crash before a
  batched F record re-copies/renames safely without deleting sources early or
  duplicating files; torn F batches and undo pairs are covered by tests. Resume
  preparation no longer stats/removes every missing source, destination and temp
  path individually (200,000 synthetic jobs: 9.57 s -> 0.25 s).
- SF-027-C (local): Undo after Resume covers the whole operation, including files
  copied, moved or renamed before the crash. New operations write `.jrn3` with
  explicit undo coverage (folder-root `U` pairs and per-job `c`/`r` records);
  resumed Copy/Move (same-volume rename and cross-volume copy) returns one undo
  record for prior and newly completed work, preserves it on cancel/failure, and
  never claims a destination it cannot prove. Old `.jrn`/`.jrn2` journals still
  resume but warn that Undo is unavailable instead of reconstructing history;
  duplicate journals prefer the undo-capable one; undo skips destinations that
  are already gone.
- SF-027-C.1 (local, safety hotfix): Resume and Undo no longer adopt user files
  or folders that appeared at a destination after a crash. Journals (`.jrn4`)
  record object identities (rename source, planned replace target, created
  folders, created destination/temporary, finished destinations) and
  Resume/Undo verify them through pinned file handles; anything that cannot be
  proven is left untouched with a warning, foreign files in a recreated folder
  are kept, and replace conflicts never fall back to the shell. Finished and
  created identities are flushed per file, so a killed run keeps the proof of
  its completed files and Resume can finish or remove its own partial copy
  without touching another object; a displaced original is deleted only once
  the new copy is proven in place, and file systems without identities keep
  the previous name-based rule with a limited-Undo warning. Undo after Replace
  still removes the new file without restoring the overwritten original, now
  reported explicitly. Older journals stay resumable without automatic Undo.
- SF-027-D+E (local): large transfers and resumes scale with the job count.
  Undo collection walks only each entry's ancestors instead of rescanning every
  folder and job per folder root (100,000 synthetic jobs: 35.8 s -> 126 ms, same
  order and proof rules); the post-cancel stranded scan uses bitsets instead of
  linear searches; finished jobs are batched before taking the `done` lock;
  progress reporting uses an atomic throttle instead of a mutex per copy
  callback; failed-file grouping uses a map; resume preparation no longer clones
  the destination root per journal record and releases its maps before copying;
  Undo checks destinations on the worker instead of the interface thread.
  Journal formats, identities and Undo limits are unchanged. Accepted on the
  Release build (isolated Copy/Resume/Undo, Move/Undo, Cancel and a
  1,000,000-job synthetic benchmark) and installed locally on 2026-12-16.
- SF-028 (local): the context menu for large selections no longer loses WinRAR and other
  shell rows. The wait for the shell menu grows with the selection (6 s + 4 ms per item, up
  to 45 s) and a long menu job is no longer treated as a hung STA thread; a timed-out answer
  no longer caches "nothing pinned". The last extract row opens our own dialog: destination
  folder with Browse, layout (own folder by default, directly, smart), "Open the folder after
  extracting" (default from settings), validation of empty/relative/non-folder destinations,
  and existing files are never overwritten. The duplicate "Open" row is off by default (its
  Settings switch stays). Measured on 7 000 zips: menu opens at once, WinRAR appears after
  ~18.8 s, UI latency below 5 ms.
- SF-028 (local, Russian): the locale source list was brought up to date (20 texts
  added since SF-025-B, 8 of them from the extract dialog) and `ru-RU.json` translated
  for all 20: dialog title, layout rows, "existing files are kept", the full-path error
  and the background-job / Undo texts. Before this the Russian UI fell back to English
  for the 8 new extract-dialog rows. `scripts/i18n_check.py ru-RU` is clean.
- SF-029-A (local): two sources with one name copied into a folder that already has it no
  longer overwrite each other. Answering "Replace" to both keeps the first at the existing
  name and the second beside it as `name (2)`, as "Keep both" does; before this the second
  write replaced the first, and a move then deleted both sources leaving one file (upstream
  7e78492e, issue 2190). A folder copied or moved into itself or one of its own subfolders is
  now refused with its own sentence and nothing is made or changed, including when the path
  is spelled with `..`, a junction, a `subst` or mapped drive, or an 8.3 name, and a Move no
  longer creates the destination folder before the refusal (upstream 0fb4c22c, issue 3283;
  the fork's Resume, journal, cancel and Undo rules of SF-024–SF-028 are unchanged).
- SF-029-B (local): starts are faster. Extra folders on the command line are checked side by side
  against one 2 s deadline while the window opens, so an unreachable share no longer holds it back
  (measured 2475 → 465 ms with one dead share); the recent items are read 3 s after start or when
  Home opens, and a new window reuses resolved shortcut targets by the link's own time; the settings
  file is parsed once, and the readonly load no longer builds a table it drops; 20 s after the last
  window closes the tray process gives its working set back (84 → 5 MB, it stayed at 86 MB before);
  and the main binary delay-loads 42 of its libraries, so a start that only hands a folder to the
  running window does not map them (upstream 1f682b7a, 9d79e70e, c0f8353c, 1b1df2ca, 22cfea3d,
  3f5e75aa; the fork's updater stays off and its `startup()` still reads no settings). The
  single-folder start change is within run-to-run noise (469 → 457 ms median), the forwarded launch
  is unchanged because the fork's own 4 s "Show in folder" wait dominates it.
- SF-029-C (local): context-menu rows whose state comes later ("Edit with Notepad++", New+, WPS) are
  no longer greyed out: the top menu gets its init message as Explorer's does, and on Windows 11 the
  menu state is now polled in 25 ms steps up to 600 ms instead of one 150 ms wait; `CMF_ASYNCVERBSTATE`
  is passed only on Windows 11 (upstream 69820066, aa60ac63). Context menus have their own shell STA
  and a handler that never returns leaves its thread behind instead of holding every later menu at
  "Loading..." (upstream 1e9cd4da). Copy, cut and paste have a separate STA: with a 7 000-file context
  menu's query running, Ctrl+C of 3 files dropped from 16 544 to 244 ms and Ctrl+V stays 244 ms
  (upstream 6d1d9d98). A command whose label carries the selected file's name ("Compress to
  "Song.zip"") is now one command whatever file it names, so hiding it holds for every file (upstream
  603c32d0). Menu sessions stay on the thread that built them (SF-013), and the long-selection menu
  behaviour of SF-028 is kept.

- SF-029-D (local): an unchanged index is no longer touched every minute. The change journal position
  now lives in a 64-byte `.rfpos` file beside the index and is saved every five minutes instead of
  every 60 seconds, so a quiet drive's index file keeps its date (the reported "6 MB written a
  minute", issue 2145: before, the index file's date changed 6 times in 7 minutes, after not at
  all); the small file is refused when torn, foreign, older than the index or from a different index
  content (upstream 8b28f9ef, a64eda72). An index of a drive with no change journal (FAT/exFAT, a
  share) is no longer rewritten when nothing changed (upstream bfefea42). The whole-save interval
  stays at 10 minutes (the fork's value; upstream raises it to 30) and `.rfidx` files stay
  compatible in both directions.

- SF-029-E (local): encrypted ZIPs, solid 7z extraction, TAR.GZ and big ZIP files now use the
  cores. The pool of threads that already compresses ordinary ZIPs now also seals each small
  file of a WinZip AES-256 ZIP (its own salt, AES key derivation and Deflate in parallel, merged
  in order), extraction of a solid 7z writes its small members through the existing writer pool,
  and TAR.GZ and a large streamed ZIP file are Deflated in parallel blocks (upstream d29e62f5,
  d966f519, 9e08b08e). Measured on identical sets: encrypted 10 000-file ZIP 6.9 s → 0.9 s,
  TAR.GZ 96 MiB 0.9 s → 0.08–0.12 s, streamed ZIP 96 MiB 1.8–2.1 s → 0.13–0.15 s, solid 7z
  5 000 files 3.0–3.8 s → 1.2 s; every extracted tree SHA-256-identical. Listing opens an archive
  once instead of twice or three times, and a ZIP whose names begin with `./` (Windows
  `tar -a -c -f x.zip .`) lists its files instead of a lone `.` folder (upstream f1ee136b,
  1e1a1f22). Check-password opens an archive once too; the parallel Deflate output can differ by
  a few bytes between runs (valid alternative encodings; the unpacked content and CRC are the
  same).

- SF-029-F (local): big folders sort in the background. A sort click on a folder of 20 000
  entries or more (un-grouped, without tag/path rank sorts) clones the entries and builds the
  new order off the UI thread; the old order stays until the result is ready, and a result
  that arrives after another view (navigation, filter, grouping, watcher patch, size re-sort,
  property/tag sort, collapse) is dropped (upstream 94234419). Grouping by date, size, type or
  name now computes "today/this week/last month", calendar parts and headers once per list and
  lays groups out with a stable counting sort instead of sorting all entries again (upstream
  39a086d2); at 1 000 000 synthetic entries Day 8.8 s → 3.2 s, Size 2.05 s → 0.20 s, Name
  1.41 s → 0.47 s. The filter parses its query once per list and reuses a folded-name buffer
  (upstream 7b7650bc, 8f5723e4); no measurable gain on the plain-text benchmark, covered by
  tests. Order, groups, counts and selection matched before/after by fingerprint at 10 000 /
  100 000 / 1 000 000; `contains_ignore_case` no longer panics on an empty ASCII needle.

- SF-029-G (local): selected upstream gpui-pre-windows fixes brought in by hand (the crate is
  not bumped, so the fork's hybrid renderer, one-pass CF_HDROP reader, Mica Alt and
  demand-driven frames stay): `Deactivate` in `DirectManipulationHandler::drop` only while the
  window still exists (no "Invalid window handle" per closed window, upstream ccd515f); a
  missing DXGI debug interface is logged at info, not as an error, and moved/resize callbacks
  are skipped while a task holds the app (the task-end replay delivers them; upstream 0bb926b);
  a hit test during a task answers from the last control area instead of borrowing the app
  (upstream ab57f3e); the swap-chain surface is clamped to 16384 px a side (upstream 0ee82fd,
  #2394) and the device-lost panic prints the error chain; the adapter driving the primary
  monitor goes first unless the program has a GPU preference in Windows' graphics settings
  (upstream 6b02490, `Win32_System_Registry` feature). Upstream e377495 (autohint, new
  skrifa/zeno dependencies) is not included.

- SF-029 acceptance (local, on `7e8cc0cf`): final automated acceptance of SF-029-A…G. Full
  workspace regression: no new failures (the same 3 known environmental failures in rf-win as
  on clean main); `rf-archive --test-threads=1` 110 passed / 0 failed. WinRAR and 7-Zip open and
  extract the SF-029-E archives byte-identically (AES-256 ZIP, big ZIP, TAR.GZ, solid 7z;
  WinRAR needs about 16 min for the 5 000-file solid 7z, 7-Zip 1.7 s). GUI on isolated profiles:
  tabs, Fluent and classic menus, sorting, clipboard (CF_HDROP, 7 000-item selection), archives
  list and Extract to…, DirectLook, tray, Move + Undo, Cancel (stops mid-copy, no leftovers),
  crash → Resume → Undo (128/128 identical), all exits 0. Self-copy into an own subfolder is
  refused for local, junction, subst, UNC-vs-UNC and mapped-vs-UNC spellings; a mixed
  local-drive vs `\\localhost\C$` / mapped-drive spelling is not refused and copies one level
  into the subfolder (source intact, no recursion) — recorded as a limitation for a follow-up.
  `target\release\directlook.exe` rebuilt without code changes for the same install. Not
  installed, not pushed.

- SF-029-H (local): final stabilization after the SF-029 acceptance. Copying or moving a folder into its own
  subfolder is now refused when the two sides are spelled differently — local drive vs `\\localhost\C$` (or
  this computer's name) vs a drive mapped to that share — as it already was for local, junction, subst and
  UNC-vs-UNC spellings (`rf-win/src/fileops.rs`, `local_servers`/`local_admin_share` in `plain_key`; parent
  folder, file and other machine's share still allowed). Closing a window no longer logs
  `ERROR … 0x80070578` (invalid window handle): the vendor `gpui-pre-windows` marks a window closed at
  `WM_DESTROY`, drops it from the tracked list, skips `RedrawWindow` on a destroyed handle in the vsync
  thread, returns from the window-message async tasks (active-status, visibility, fullscreen, resize,
  activate, attention), makes `close_one_window` idempotent and resets the dispatcher's wake flag on a failed
  `PostMessageW`. Password prompt closes on Esc (confirmed live; the remaining text is the archive view's own
  "Couldn't open folder" message). `solid\solid` on Extract to… is the default "Own folder" mode (archive
  stem folder + the archive's own root folder); "Directly" and "Smart" behave as before. WinRAR's slow
  extraction of small solid 7z archives is independent of SF-029-E (the old and new writers produce
  byte-identical 7z files; 7-Zip's own solid archive is just as slow in WinRAR, 7-Zip itself is fast).
  Release rebuilt once: `stingerfiles.exe` 59 676 160 B SHA-256 `1A32A632…4DDF`, `directlook.exe` 42 102 784 B
  SHA-256 `9F53E7A0…C342`. Installed locally on 2026-12-18 (below); not pushed.

- SF-029-H (local, install): installed the SF-029-H Release locally on 2026-12-18 with
  `scripts\install-stinger.ps1 -NoBuild` (previous copy kept in
  `backups\20261218-050150-8081175`, rollback verified in a sandbox, external backup in
  `C:\Users\aefre\Stinger Files Backups\SF029-H-install-backup-20261218-050010`).
  The installed `stingerfiles.exe`, `directlook.exe`, `rustyfiles_dialog.dll` and
  `rustyfiles-shellguard.exe` match `target\release` by SHA-256; settings, registry,
  associations and the Start Menu shortcut were unchanged; the installed build starts,
  shows the folder, starts DirectLook and closes cleanly without the old `0x80070578`
  lines. Not pushed.

- SF-031-A (local): the Recycle Bin is stable on a huge bin (the user's bin had 49 572 items): "delete permanently"
  and "empty" go in batches of 256 with a progress line and Cancel instead of one `DeleteItems` call for all items
  (and `SHEmptyRecycleBinW` for empty), a refused batch is retried one item at a time, errors are counted from the
  bin's listing before and after (with "unknown" on a timeout and no "deleted" claim), key lookup is a `HashSet`
  (10 008 → 44 ms on a 49 572-key fixture), bin work runs on its own STA thread instead of the shared shell thread,
  the size walk for sending a folder to the bin can be cancelled and no longer wraps, and the bin page shows a
  failed listing instead of an empty bin. Docs: `CUSTOMIZATIONS.md` SF-031-A, `BENCHMARKS.md` SF-031-A.
  Release built once: `stingerfiles.exe` 59 799 552 B SHA-256 `24BA1E57:6BCE`, `directlook.exe` 42 024 448 B
  SHA-256 `C1BCFA1C:DA4F`. Acceptance on 2026-12-18 (Release, isolated profiles, the real bin read-only):
  the bin page opens in 4.8 s (rows after launch; 4.4 s when handed over into a running window), header
  `50052 items · 85.6 GB`, idle UI latency 0.07 ms avg, idle CPU 0.8 %, peak working set 190 MiB, filter,
  sort and scroll work, no log hits, bin unchanged. Installed with `scripts\install-stinger.ps1 -NoBuild`
  (backup `SF031-A-install-backup-20261218-140006`, 264 files / 9.45 GB verified, rollback slot
  `20261218-140142-6914397`); installed files match the Release by SHA-256, profiles and shortcut
  unchanged before launch, launch check `starts` 107→108 with 0 `ERROR` lines and the new dialog DLL
  registered in a new cache folder. Not pushed.

- SF-031-A.1 (local): the Recycle Bin's own deletion no longer opens the Windows shell's "Deleting" progress
  window (about 50 of them appeared while emptying ~40 579 items, stealing focus): `delete_pidls` now uses
  `FOF_SILENT` (with `FOF_NOCONFIRMATION`, `FOF_NOERRORUI`, and `FOFX_SHOWELEVATIONPROMPT` so a needed
  elevation prompt still shows); our confirmation, progress line and Cancel stay. A shell progress sink
  (`BinSink`) reports each deleted item and ticks inside a running 256-item batch (throttled to 100 ms) so the
  progress line moves during a long first batch (plus a pulsing icon in the page header), resets the wait's
  inactivity limit, and aborts the running batch on Cancel/timeout instead of waiting for the batch to end.
  Progress never goes backwards; an aborted batch is a cancel, not an error and not retried item by item.
  Probe: old flags showed the shell's `OperationStatusWindow` for 3.8 s on synthetic folders, new flags 0
  visible windows with the same deletion result; real bin untouched. Docs: `CUSTOMIZATIONS.md` SF-031-A.1,
  `BENCHMARKS.md` SF-031-A.1.

- SF-031-C (local): extracting thousands of archives at once no longer hangs: instead of one status-center
  operation, one `rf-op` thread and its own writer pool (up to 32 `ParWriter` threads) per archive, all started
  at once, `extract_to_with` now runs one sequential `extract_batch` operation on a single worker; the writer
  pools scale with the unpacked size (`threads_for_size`, one per 64 KiB) or small-file count (`threads_for_small`,
  one per 8 files) and a failed thread spawn is an error (`ParWriter::new -> Result`), not a panic (abort in
  Release). Archives stay independent (a corrupt one is reported and the rest continue), password prompts are
  asked lazily per archive through a queue that re-asks after a wrong remembered password and stops the batch on
  cancel/close/strip-cancel, and at most one folder opens at the end. `prompt.rs` got dialog ids (`close_id`,
  `current_id`, `close_replaced`, `window_closed`) so an old prompt cannot answer or close a newer one. Synthetic
  manual run: 1000 tiny zips in 1823 ms (peak working set 16.2 MiB), 3000 in 5561 ms (peak 17.7 MiB).
  Docs: `CUSTOMIZATIONS.md` SF-031-C, `BENCHMARKS.md` SF-031-C. Release built once (exit 0): `stingerfiles.exe`
  59 975 680 B SHA-256 `46e9399a1e7c8960fc60106c6aa151813fe2625e42c687be1083896a0910c6f5`,
  `directlook.exe` 41 991 168 B SHA-256 `5cdb7d381db7884e93d2073b291f16c6bd17c604b0fb9cdb33bce2da8285a12e`.
  Not installed, not pushed; live GUI/HyperGlass prompt path and the old-code hang are not reproduced in GUI.

- SF-032 (local): the sidebar drive bars and Home cards refresh the free space when a Stinger Files window
  comes to the front and every 10 s while one stays there (non-network drives only, off the UI thread; port
  of upstream `3dfe572a` adapted to the fork's `Drive`), and the Info viewer for a drive labels its free/total
  line `Boş alan` ("Free space") instead of `Boş` ("Empty"). Tests: `places::space_tests` 2 passed,
  `drives::tests` 4 passed; `cargo check -p rf-app -p rf-win --tests` exit 0. Not pushed, no Release rebuild,
  not installed.

- SF-033 (local integration branch `sf033-integration`): merged SF-031-C and SF-032 into a branch from
  `stinger/main` (`f47a9e0d`) preserving history (merges `e9ec1bd0`, `73d514fa`; docs-only conflicts
  resolved by keeping SF-031-C text then appending SF-032). Closed SF-032's residual "unknown space shown as
  0 B": an unreadable drive stays 0/0 as an unknown marker, `space_of`/`volume_info` accept sizes only after a
  successful query with `total > 0`, `used_fraction` becomes `Option`, and Info, Home cards, Properties,
  sidebar, downloads and `put_space` show unknown/omit bar or ignore a 0/0 read instead of drawing 0 B or 0%.
  Localized the new SF-031-C/SF-031-A texts (writer thread error, batch failure, four recycle lines) into
  Russian through `scripts/i18n_source.py` + `i18n_merge.py ru-RU` (6 taken, 0 refused; 46 other locales still
  missing them); English already in `i18n_en.rs` and now asserted. ParWriter pool sizing and the password
  queue/close/cancel paths were checked statically (no code change; no heavy tar/solid benchmark, no GUI
  launch). One static review minor was fixed (a password dialog that failed to show now requeues/restores
  the request for retry instead of silently ending the batch as cancelled; the same-owner inline close
  guard remains a documented latent minor, closed in SF-040). `status_center::tests` 33 passed / 0
  failed / 3 ignored.
  Context menu unchanged (no «Send to»). SF-022 stays open; its probe now uses `stingerfiles.exe` and
  the diagnostic procedure is documented (SF-022-G). Tests: `drives::` 9, `volume::` 12 (+1 ignored),
  `places::space_tests` 2, `i18n` 4, `recycle_text` 5 — all passed, 0 failed. No Release rebuild, no GUI
  acceptance, not installed. Docs: `CUSTOMIZATIONS.md` SF-033 / SF-022-G.

- SF-040 (local): stable release candidate on `sf033-integration`. `prompt::close` now checks the dialog's
  own id as well as its own window (inline vs popup), closing SF-033's residual minor: a superseded dialog
  in the same owner cannot close the newer one, and the owner window cannot close its popup dialog.
  `prompt::main_button_tests` 3 passed, `status_center::tests` 33 passed / 0 failed / 3 ignored; targeted
  static review approved after the popup-window guard was hardened. Backup/install/rollback procedure and
  manual GUI acceptance checklist for Recycle Bin, mass extraction, protected archives, free space and
  context menu are in `STINGER_PROGRESS.md` SF-040. No Release rebuild, no GUI, no installation/profile
  backup (active file move); SF-039 deferred, SF-022/WinRust next cycle. Docs: `CUSTOMIZATIONS.md` SF-040.

- SF-041 (`sf033-integration`): the isolation check now verifies the fork's default
  `%APPDATA%\stingerfiles` profile instead of the pre-SF-026 location. No runtime changes.
