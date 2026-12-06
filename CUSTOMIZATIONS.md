# Stinger Files customizations

Stinger Files is a **local fork** of [rustyfiles](https://github.com/gelenmedya/rustyfiles) (upstream, by
Gelen Medya). This file is the single index of everything the fork changes, so a rebase on a newer upstream
release can re-apply the changes one by one and nothing is silently lost.

Each entry has an **ID**, what it does, the **upstream files** it touches, the **tests** that cover it, and the
fork commit that introduced it. Keep the IDs stable; add a new one instead of reshaping an old one.

Status legend: ✅ done · 🔜 planned (documented, not yet implemented).

---

## SF-001 — Independent archives in the "Create archive" dialog ✅

**What.** The archive dialog gets a **"Number of independent archives"** setting with the values
`1, 2, 3, 4, 5, 6, 8, 10` (default `1`). With a value above 1 the selection is written as that many
**separate** archives (not multi-volume parts), split evenly by item count; an uneven remainder goes into
the **last** archive. Folder structure is preserved (the normal archive core is used per chunk), compression
settings, password and split size are kept, the overall run is one status-card operation with progress and
cancel, nothing is held in RAM, nothing is overwritten without the core's unique-name rule, and **source files
are never deleted**. 82,000 items into 4 archives → 20,500 + 20,500 + 20,500 + 21,000.

**Where.**
- `crates/rf-app/src/ctx_menu.rs` — `ARCHIVE_COUNTS`, the new `Choice` in `create_archive_dialog`, passing
  `archive_count` into the split functions.
- `crates/rf-app/src/status_center.rs` — `compress_opts_split`, `compress_rar_split` (kept as thin wrappers
  `compress_opts`/`compress_rar` for the other callers), `archive_title`, `archive_ranges`,
  `archive_part_path`, `compress_many`.
- i18n key `Bağımsız arşiv sayısı` → en "Independent archives", ru "Количество независимых архивов"
  (`crates/rf-app/src/i18n_en.rs`, `crates/rf-app/locales/*.json`).

**Tests.** `status_center::tests::independent_archives_divide_the_selection_evenly` (pure split maths, incl.
the 82,000/4 case and "never more archives than items"), `four_independent_archives_are_written_as_zip_files`
(10 items → 4 real ZIP files with counts 2, 2, 2, 4).

**Commit.** `Stinger: independent archives in Create archive (1..10, even split, remainder last)`.

---

## SF-002 — Fork identity and branding ✅

**What.** The product identifies itself as **Stinger Files**. The visual style is unchanged (the same theme,
icons and layouts). The Windows file description (`FileDescription`/`ProductName`, what Task Manager and
"Open with" show) reads "Stinger Files". The About page's name card and clipboard copy read "Stinger Files".

**Deliberately not changed (documented, low risk now):** the executable is still `rustyfiles.exe`, the
AppUserModelID is still `velopack.rustyfiles`, the settings folder is still `%APPDATA%\rustyfiles`, and the
wordmark image (which draws "rustyfiles") is unchanged. Reasons: the fork installs beside the official app in
its own folder, and keeping the exe name and data folder preserves the user's existing settings and all the
Windows integrations (dialog DLL, dock, single-instance, default-file-manager). Changing the wordmark needs a
regenerated asset.

**Where.** `crates/rf-app/src/stinger.rs` (`NAME`), `crates/rf-app/rustyfiles.rc`,
`crates/rf-app/src/settings_view.rs` (`about`).

**Tests.** Covered indirectly by the `stinger` module tests and the build.

---

## SF-003 — The official updater can never replace the fork ✅

**What.** The upstream Velopack update path is switched off for this build: `installer::manager()` returns
`None`, so no official release is ever found, downloaded or applied, and `VelopackApp` is started with
auto-apply **off**. This is the fix for the incident where an official update overwrote the 1.1.2
modification: the fork must not be auto-replaced by the official build.

**Where.** `crates/rf-app/src/installer.rs` — `STINGER_FORK`, `startup()`, `manager()`.

**Tests.** The existing installer tests still pass (`applies_update_at_start`, versions, deltas). No test
asserts the fork flag itself because it is a compile-time constant of the build.

---

## SF-004 — Notification-only upstream update system ✅

**What.** Instead of installing upstream updates, the fork **reports** a newer upstream release. A single
unauthenticated GitHub API request (off the UI thread) runs at start (after 30 s) and then every configured
interval; the About page shows the fork version and the upstream base version, and when a newer upstream
release exists it shows the version, offers **"Open release notes"** (opens the release page in the browser)
and **"Skip this version"** (remembered in `skip_upstream_version`). The check interval is configurable
(`upstream_check_hours`, presets 6/12/24/48/168 h or off) with the default of 24 h. Nothing is downloaded or
written. Test copies (`RUSTYFILES_CONFIG_DIR`) and side processes do not check.

**Where.** `crates/rf-app/src/stinger.rs` (the whole checker), `crates/rf-app/src/settings.rs`
(`upstream_check_hours`, `skip_upstream_version`), `crates/rf-app/src/settings_view.rs`
(`update_card`, `stinger_check_now`, `open_url_string`, the interval card), `crates/rf-app/src/lib.rs`
(`stinger::spawn_checks`).

**Tests.** `stinger::tests::versions_are_numbers_not_text`, `only_a_newer_stable_release_is_reported`
(pre-releases and drafts are skipped; a release newer than the base is reported; nothing when up to date).

**Commit.** `Stinger: fork identity, Velopack auto-update disabled, notification-only upstream checker`.

---

## SF-005 — Windows 11-style conflict manager 🔜

**What it should do.** Replace the single conflict dialog with a manager: a virtualized list of conflicts
with columns (name, full path, size, created, modified, type, source, destination), the actions **Replace,
Skip, Rename both, Keep newer, Keep older, Manual choice, Apply to all**, on-demand **SHA-256** (never
automatic), bulk selection, folder conflicts/merges and identical files handled explicitly, and overwrite
only by an explicit policy.

**Why it is not in this build.** It replaces `crates/rf-app/src/conflict_dialog.rs` and the conflict handling
in `ops.rs`, which is a large, self-contained subsystem; doing it safely needs its own design pass. The
architecture hook is already there: conflict resolution is centralised in `conflict_dialog`, so a manager can
grow beside it behind a feature flag without touching the copy engine.

---

## SF-006 — Customizable context menu (Settings section) 🔜

**What it should do.** A settings section that lists the built-in context-menu commands, detects installed
shell extensions, and lets the user pin commands/submenus to the main menu, drag-reorder, hide, move between
main and secondary menus, add separators/groups, save/restore defaults, import/export, choose icons and nest
submenus — with fast, non-blocking opening and without touching the global Windows context menu.

**Why it is not in this build.** The menu is built procedurally in `crates/rf-app/src/ctx_menu.rs` and
`fluent_menu.rs`; a configurable model on top of it is a large feature that needs its own design and testing.
The hook: menu building already reads `Settings` (`menu` preferences), so a data-driven model can be added
without a rewrite.

---

## SF-007 — Mass drag-and-drop hang 🔜 / 🔧

**What.** Dragging a huge selection (256,000 folders, ~768,000 objects) must not freeze the window. See
`BENCHMARKS.md` for the scenario and the measurements; the root-cause analysis and the fix are recorded here
when done. The requirement: bounded queues and batching, no per-file threads, limited concurrency, no needless
recursion, efficient same-volume renames, safe cross-volume copy-then-delete, correct handling of
access errors, long paths, reparse points, symlinks and junctions, no infinite loops, progress/speed/cancel,
no data loss, throttled UI/file notifications, and kept Explorer drag compatibility.

**Status.** Root cause under investigation (2026-12-06). See the note in `BENCHMARKS.md` and this entry's
follow-up.
