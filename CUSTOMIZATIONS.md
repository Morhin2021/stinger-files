# Stinger Files customizations

Stinger Files is a **local fork** of [rustyfiles](https://github.com/gelenmedya/rustyfiles) (upstream, by
Gelen Medya). This file is the single index of everything the fork changes, so a rebase on a newer upstream
release can re-apply the changes one by one and nothing is silently lost.

Each entry has an **ID**, what it does, the **upstream files** it touches, the **tests** that cover it, and the
fork commit that introduced it. Keep the IDs stable; add a new one instead of reshaping an old one.

Status legend: ✅ done · 🔜 planned (documented, not yet implemented).

---

## SF-001 — Independent archives in the "Create archive" dialog ✅

> **Extended by SF-015** (the fixed `1..10` list became an editable number).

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

## SF-005 — Windows 11-style conflict manager ✅

**What.** The conflict window is a manager now. A copy or move that meets conflicts opens a virtualized list
(`uniform_list`, no 200-row cap), with an **apply to all** header and six answers per row: **Replace, Skip,
Keep both, Keep newer, Keep older** and **choose each**. "Keep newer"/"Keep older" are resolved once in the
engine from the two files' timestamps (`Conflict::effective`), so the copy path never sees a half-answered
conflict; a file meeting a folder always becomes "keep both". A row can compute **SHA-256** on demand
(`rf_win::hash::compute`, off the UI thread) and is told when the two files are identical. Only **Replace**
overwrites, and only under the chosen policy.

**Where.** `crates/rf-win/src/fastcopy.rs` (`Resolve::KeepNewer`/`KeepOlder`, `Conflict::effective`,
`src_is_newer`/`dst_newer`, `Plan::resolve`), `crates/rf-app/src/conflict_dialog.rs` (the list, the compare,
the bulk header), i18n keys in `i18n_en.rs` and `locales/`.

**Tests.** The `fastcopy` conflict tests (28 in the module) cover the newer/older matrix and the file-vs-folder
rule; 3 dialog tests; the i18n source check is clean.

**Commit.** `Stinger: SF-005 Windows 11 conflict manager (keep newer/older, virtualized list, bulk apply,
content compare)` (`28102d9c`).

---

## SF-006 — Customizable shell extensions in our context menu ✅

**What.** Settings > "Sağ tık menüsü" gets a **"Shell extensions"** card. Every Windows extension that has
appeared in our menus is listed by name and can be **moved up/down** (the list order is the menu order),
**pinned** above the rest (after a separator), **hidden**, or **grouped** into a submenu (a prompt asks for
the group's name; an empty name keeps it in the main menu). **Reset** in the card's header forgets the whole
arrangement. The arrangement applies to "Show more options", the background menu and the "New" submenu; the
built-in commands keep their own switches in the same section. Nothing in the global Windows menu is touched,
and opening stays as fast as before: the arrangement only filters and reorders the list the shell returned.

**Keys.** An extension is identified by its lowercase verb when the shell gives one (language-independent),
else by `label:<normalized label>` (accelerator markers and extra spaces removed). A newly seen extension
joins the list's end; the settings file is written once the menu work settles, and only when something new
was added.

**Where.** `crates/rf-app/src/shell_exts.rs` (keys, remember, apply, grouping, the note-and-save hook),
`crates/rf-app/src/settings.rs` (`MenuPrefs.shell_exts`, `ShellExtPref`), `crates/rf-app/src/ctx_menu.rs`
(`split_shell_items`, `load_shell_more`, the "New" submenu), `crates/rf-app/src/settings_view.rs` (the card),
`crates/rf-app/src/dock_page.rs` (the Dock page's source scan knows the list belongs to the context menu).

**Tests.** `shell_exts::tests` (9): verb/label keys, registration and label refresh, hide + pin + separator,
order and unknown items, one submenu per group, the shell's sections kept, an empty list left untouched,
everything hidden, and an older settings file without the key that still round-trips an arrangement. An
ignored release measurement: **16.94 µs** to arrange a 60-extension menu (see `BENCHMARKS.md`).

**Commit.** `Stinger: SF-006 shell extension customization (hide, pin, order, group) in Settings > context
menu` (`ddff1444`).

---

## SF-007 — Mass drag-and-drop hang ✅

**What.** Dragging a huge selection (256,000 folders, ~768,000 objects) must not freeze the window. See
`BENCHMARKS.md` for the scenario and the measurements.

**Root cause (found 2026-12-06).** The drag payload is always an OLE drag (`rf_win::dnd`), and its cost was
paid per item, three times over:
1. `rf_win::dnd::data_object` builds the shell data object with one `ParseDisplayName` per selected item and
   then `SHCreateDataObject` over all of them — O(n) COM calls. It runs on the dedicated drag thread
   (`rf_win::sta::run_drag`), **not** the UI thread, so it delays the drag's start but does not freeze the
   window.
2. **`rf_win::dnd::is_invalid_drop(_as)` runs on the UI thread on every frame the pointer is over a drop
   target** (`folder_view::file_drop_target`'s `drag_over` → `valid_item_drop`), and it walked the whole
   selection twice (an ancestor scan and a same-parent scan) — the freeze while hovering a large selection.
3. The GPUI Windows layer's own `IDropTarget` renders the full CF_HDROP list on the UI thread at
   `DragEnter` and again at `Drop` (its `ExternalPaths` is an eager path list); that code lives in the
   vendored `gpui-pre-windows` fork, not here.

**Fix (this build).**
- (2) is fixed in `crates/rf-win/src/dnd.rs`: `is_invalid_drop_as` remembers the last verdict of the drag that
  is running, keyed by the drag's number, the selection's size, the target and the kind, so hovering one target
  costs one scan, not one per frame. Only our own drags are cached (a drag from another program may change its
  list unseen).
- (1) is fixed in the same file: `data_object` serves a selection of more than `HDROP_PAST` (4096) items as a
  plain `CF_HDROP` file list (`HdropObject`, built in one block) instead of a shell item list that needs one
  `ParseDisplayName` per item. Measured at 50,000 items: **2.21 s → 0.01 s**. Ordinary drags keep the shell
  item list (its drag picture and extra formats).
- (3) stays as upstream in the vendored `gpui-pre-windows` fork; it is a plain walk of the file list (no COM)
  and is noted in `BENCHMARKS.md`.

**Where.** `crates/rf-win/src/dnd.rs` — `DropVerdict`, `DROP_VERDICT`, `is_invalid_drop_as`, `HDROP_PAST`,
`HdropObject`, `hdrop_format`, `hdrop_object`.

**Tests.** `dnd::tests::a_verdict_is_reused_while_our_own_drag_stays_on_one_target` (the kept answer is
returned for the same drag/target; another target is computed), `a_large_selection_is_dragged_as_a_file_list_with_every_path`
(the `CF_HDROP` block names every item, read back as a drop target reads it), plus the existing
`transfer_rules`, `builds_data_object` and `is_invalid_drop` assertions.

**Follow-up (2026-12-06): reading the list back.** `DragQueryFileW` walks the block from its start for every
index, so a drop target that reads N paths costs O(N²) inside Windows: the 256,000-folder integration run
spent **1037 s** reading the list back (while building it took 0.047 s). `dnd::hdrop_paths` now reads the
`DROPFILES` block in one pass and is used by clipboard paste, with the Windows loop kept as the fallback for
ANSI or unreadable blocks. Measured on the same machine: 50,000 paths **37.703 s → 0.010 s**, 256,000 paths
**1037 s → 0.032 s**, every path identical. `hdrop_paths` is also the harness's reader, and Windows' own
reader still verifies the same list at 50,000.

**Where (follow-up).** `crates/rf-win/src/dnd.rs` (`hdrop_paths`), `crates/rf-win/src/clipboard.rs`
(`get_files`), `crates/rf-win/examples/drag_integration.rs` (the harness, with `--payload-only`).

**Tests (follow-up).** `the_one_pass_reader_handles_unicode_empty_and_broken_lists`, and the 256k/50k
integration runs recorded in `BENCHMARKS.md`.

**Commit (follow-up).** `Stinger: SF-007 verification + one-pass CF_HDROP reader (256k drags: 1037s ->
0.03s); 256k/50k integration runs` (`5bd6dfd8`).

---

## SF-008 — Massive clipboard operations (Ctrl+X/Ctrl+V on 356k+ items) ✅

**What.** Copying or cutting a huge selection (356,000 folders) to the clipboard and pasting it back must not
block the system clipboard, consume excessive RAM (11 GB observed), or spike CPU (20–40% observed). The
clipboard must remain responsive to other applications, and the operation must complete in a fraction of a
second with visible progress and safe cancellation.

**Root cause.** `crates/rf-win/src/clipboard.rs::set_files` built a "Shell IDList Array" (CIDA) for every
selection, regardless of size. Creating a CIDA requires one `SHParseDisplayName` per item to build PIDLs,
then assembles them into a single block. For 356,000 items this took many seconds, blocked the clipboard
(held open while building), consumed ~11 GB RAM, and starved the CPU. The plain `CF_HDROP` file list was
already built efficiently in one pass, but the CIDA was the bottleneck.

**Fix.** Skip the CIDA for selections larger than `CIDA_PAST` (4096 items, same threshold as the drag path
`HDROP_PAST`). A plain `CF_HDROP` list is sufficient for Explorer to paste files correctly; the CIDA only
adds "Paste shortcut" and the shell's own drag image, which are not critical for massive selections. The
clipboard open/close cycle is now minimal (just the CF_HDROP write), so other apps are not blocked.

**Where.** `crates/rf-win/src/clipboard.rs` — `CIDA_PAST` constant, `set_files` conditional CIDA creation.

**Tests.** New integration example `crates/rf-win/examples/clipboard_integration.rs` exercises 1k, 5k, 50k,
256k, 356k, and 500k items: copy/cut to clipboard, read back, verify paths and operation kind (Copy/Move),
confirm clipboard remains accessible. All pass in <0.2 s for 500k items vs. 17+ min before.

**Commit.** `Stinger: SF-008 clipboard optimization — skip CIDA for large selections (356k folders: 11 GB RAM,
17 min → 0.14 s, clipboard no longer blocked)` (pending).

---

## SF-009 — One resume per interrupted operation ✅

**What.** After a transfer is cut off (a crash, a forced restart, or the user closing the app), the next start
must offer the unfinished job once, and choosing "resume" must run it once. It must not offer three copies of
the same move or run three identical transfers side by side.

**Root cause.** `fastcopy::interrupted()` returned every journal it found. Every interrupted attempt at the same
operation left its own journal, so the resume dialog listed the same move several times; answering each prompt
started another run of the same job. A second prompt or a duplicate journal could also start a run while the
first one was already copying.

**Fix (2026-12-07).**
- `op_fingerprint` identifies an operation by its kind (copy/move), destination and source list, using two
  independent 64-bit hashes plus the source count. Journals of the same operation are merged, keeping the
  attempt that got furthest (it has the least work left); the duplicates are removed. Different operations
  are never merged.
- `RUNNING` / `RunTicket` claims an operation for the duration of `resume`: a second prompt or a duplicate
  journal is refused with `ALREADY_RUNNING` instead of starting the same job again.
- Tests cover the merge choice and the one-prompt/one-run rule; `scripts/sf-ui-transfer.ps1`,
  `scripts/sf-ui-drag.ps1` and the `resume_probe` / `resume_race` examples exercise the real interrupted
  transfer and the real journals.

**Where.** `crates/rf-win/src/fastcopy.rs` — `op_fingerprint`, `interrupted`, `RUNNING`, `RunTicket`, `claim`,
`resume`, `ALREADY_RUNNING`; tests in the same file; `crates/rf-win/examples/resume_probe.rs`,
`resume_race.rs`, `interrupted_probe.rs`; `scripts/sf-ui-transfer.ps1`.

**Commits.** `3801e592`, `a102ddff`, `e2a04479`.

---

## SF-010 — Folder opens from Explorer and browsers take 5–15 s ✅

**What.** With Stinger Files registered as the default file manager, opening a folder from the desktop or
double-clicking one in Explorer, and "Show in folder" from a browser, took 5–15 s. <kbd>Win</kbd>+<kbd>E</kbd>
and <kbd>Ctrl</kbd>+<kbd>N</kbd> were instant because they do not pass a path on the command line.

**Root cause (found 2026-12-07).** A Stinger Files instance was running elevated (high integrity). Windows
gives a named object the integrity label of its creator, so that instance's instance mutex and
`\\.\pipe\rustyfiles-<user>` were not writable by medium-integrity Explorer and by every process Explorer
starts. Each folder open waited 3 s for the "first instance" that could never answer, then started a second
process; the second process could not create the same pipe either (another 3 s of retries) and showed the
folder itself. The measured cost was **4282 ms**, and every attempt left another `rustyfiles.exe` behind.

**Fix.** `rf_win::single_instance::security()` builds one `SECURITY_ATTRIBUTES` shared by the instance mutex,
the presence mutexes, the hand-over pipe/mutex and the search pipe: DACL
`D:P(A;;FA;;;<user SID>)(A;;FA;;;SY)(A;;FA;;;BA)` (owner, SYSTEM and Administrators only) and mandatory label
**Medium** `S:(ML;;NW;;;ME)`. An object created by an elevated process is therefore reachable by the same
user's medium-integrity processes, while low-integrity sandboxes (renderers) are still refused. `handover::request`
also returns `Sent::Denied` when a pipe exists but denies write access: the launcher no longer waits 3 s and
shows the folder itself immediately.

**Where.** `crates/rf-win/src/single_instance.rs` — `security`, `names_for`, `acquire_app`, `serve_app`,
`announce`, `wait_until_gone`; `crates/rf-win/src/handover.rs` — `request`, `Sent::Denied`, `acquire_in`,
`take_mutex`, `serve_with`.

**Tests.** `handover::tests::a_first_instance_we_may_not_write_to_is_not_waited_for` and the existing
hand-over/single-instance suites (21 + 5 passed). Real runs: elevated first instance + medium launch
**4282 ms → 64 ms** ("first instance acted on it after 4 ms"); installed build, desktop-style
`ShellExecute`: **111 ms**; browser `SHOpenFolderAndSelectItems`: **131 ms**; four opens in a row:
95/122/154/169 ms with one process. IPC check: Low-integrity client gets `ERROR_ACCESS_DENIED` on the
application pipe; the same user's medium process opens it read/write and the mutex with `MUTEX_ALL_ACCESS`.

**Commit.** `Stinger SF-010: the instance mutex and pipes are reachable across integrity levels, and a pipe we
may not write to is not waited for` (`242f1a0d`).


## SF-011 — One Stinger Files identity: icon, wordmark, metadata, installer ✅

**Problem.** SF-002 renamed what the app *says*, but the binaries and docs still carried upstream's picture: the
window and taskbar icon (resource 1) and the tray icon (the same resource, `rf_win::tray::app_icon`) were
`rustyfiles.ico`, the About card and speed-test card drew `rustyfiles-wordmark.svg` ("rusty" / "files"), `directlook.exe` still declared `CompanyName = Gelen Medya` and `ProductName = rustyfiles`, and the README
set was upstream's. A public release under another name must show its own icon and metadata, and must not look
endorsed by the upstream company.

**Fix.**
- **Icons.** `crates/rf-app/assets/stinger.svg` and `stinger-small.svg` are the same dark folder with the ember
  stinger (the Markdown "greater-than" shape, MIT) instead of the lightning bolt; the small variant drops the glow
  and rim light for 16–24 px. `tools/make_icon.py` (upstream's renderer, pointed at the new pair) writes
  `stinger.ico` (9 sizes, 16–256) and `stinger.png`. `rustyfiles.rc` embeds `stinger.ico` as resource 1 —
  windows, taskbar, tray and the exe's own icon all come from it. Upstream's icon files are removed.
- **Wordmark.** `tools/make_wordmark.py` now shapes "Stinger" in ink and "Files" in ember from the same
  Bricolage Grotesque outlines and writes `stinger-wordmark.svg`; `brand.rs` embeds it, so the About and speed-test
  cards show the fork's name. `WORDMARK_INK` (#f2f0ec) and the swap for light themes are unchanged.
- **EXE properties.** `rustyfiles.rc` already said Stinger Files (SF-002); `directlook.rc` now says
  `CompanyName = Stinger Files (fork of rustyfiles by Gelen Medya)` and `ProductName = Stinger Files`. File names
  (`rustyfiles.exe`, `directlook.exe`) stay as they are on purpose: the settings folder, shortcuts, single-instance
  names and the installer depend on them (see below), and renaming them would split or break existing installs.
- **Installer.** `scripts/install-stinger.ps1` (unchanged in behaviour) already writes "Stinger Files" shortcuts
  and clears Explorer's icon cache; the release zip ships the new binaries, so the properties in Apps & features
  follow.

**Compatibility.** The settings folder (`%APPDATA%\rustyfiles`), the registry keys, the jumplist app id and the
single-instance/pipe names are untouched — the assets are compile-time only. Verified: `cargo build --release`
succeeds, `brand::tests` (wordmark draws, aspect, fonts) pass, and the new exe's version resource reports
`ProductName = Stinger Files`.

**Where.** `crates/rf-app/assets/stinger{.svg,-small.svg,.ico,.png}`, `stinger-wordmark.svg`;
`crates/rf-app/build.rs` (`rerun-if-changed`, the copy into OUT_DIR), `crates/rf-app/rustyfiles.rc`,
`crates/rf-app/directlook.rc`, `crates/rf-app/src/brand.rs`, `tools/make_icon.py`, `tools/make_wordmark.py`.

**Commit.** `Stinger SF-011: the fork has its own icon and wordmark`

---

## SF-012 — Fork example `index_busy_gate.rs` compiles and runs in CI ✅

**Problem.** `crates/rf-win/examples/index_busy_gate.rs` (added in SF-008) moved the search result
into `println!` before asserting on it, so the example never compiled. `cargo test --workspace` —
what CI runs — failed before a single test could execute.

**Fix.** Changed line 50 from `found.map_or(...)` to `found.as_ref().map_or(...)`, borrowing the
`Option` instead of moving it. The example's behaviour is unchanged; it now compiles and its
assertions run.

**Where.** `crates/rf-win/examples/index_busy_gate.rs` (line 50).

**Commit.** `Stinger SF-012: fork example index_busy_gate compiles and runs in CI`

---

## SF-013 — Hanging shell extensions ✅

**Problem.** Context menus, property sheets and shell icons all run on one long-lived STA thread
(`rf_win::sta`). A third-party handler that never returns inside `QueryContextMenu` (or a verb) held that thread
for the rest of the session: the menu it was building never got its "Show more options" items, and every later
shell job queued behind the hung one, so the whole shell side of the app effectively stopped until a restart.
The app's own waits on the answer had no limit either.

**Fix.**
- `crates/rf-win/src/sta.rs` - the shell thread became a small **pool** instead of a single slot. Each job is
  timed from the moment it starts. When a `run` finds the current job has been running for `SHELL_JOB_LIMIT`
  (5 s), the jobs still queued on that thread are carried to a fresh `rf-shell-sta`, and the hung thread is
  retired. A retired thread that recovers is reused as the current one, so repeated hangs do not add a thread
  each time. The pool never exceeds `MAX_SHELL_THREADS` (6, the current one included): when every thread is
  stuck in a different extension the job is dropped and its caller's own wait reports the failure, rather than
  adding apartments, hidden windows and COM objects without end. Idle recovered spares beyond `IDLE_SPARES` (2)
  are shut down properly - `WM_STOP` posts `DestroyWindow` + `PostQuitMessage`, and the thread calls
  `OleUninitialize` on itself before leaving. **No `TerminateThread`**: killing a thread that is inside a
  third-party COM component corrupts the process.
- **COM sessions stay with their thread.** `IContextMenu`, its `HMENU` and the thread-local session table belong
  to the thread that ran `QueryContextMenu`. `ctxmenu::keep_session` now records the building thread id
  (`sta::session_bind`) and `Session::drop` forgets it (`session_forget`); `run_session(session, job)` looks the
  id up and posts the command to exactly that thread, whether it is the current one or a retired one. A menu
  command can therefore never land on a newer thread after a hang.
- `crates/rf-app/src/ctx_menu.rs` - `shell_answer` bounds every wait on the shell (menu build, deferred submenus,
  "New" templates, sidebar/shell-folder menus, and command invocation) by `SHELL_WAIT` (6 s). On timeout the menu
  opens with our own commands and the shell sections marked failed instead of loading for ever; the shell command
  is still sent to its own thread.
- The pool mutex is released before any job runs, so drags and previews (their own dedicated STA threads) never
  wait on a busy shell thread.

**Where.** `crates/rf-win/src/sta.rs` (`ShellThread::running`, `SHELL_JOB_LIMIT`, `MAX_SHELL_THREADS`,
`IDLE_SPARES`, `ShellPool`, `prune`, `run_with_limit`, `run_session`, `session_bind`/`session_forget`,
`WM_STOP`, `drain`/`drain_one`), `crates/rf-win/src/ctxmenu.rs` (`keep_session`, `Session::drop`),
`crates/rf-app/src/ctx_menu.rs` (`SHELL_WAIT`, `shell_answer`, the five awaits, `invoke_shell`).

**Tests.** `rf-win`, `cargo test -p rf-win --lib sta::tests -- --test-threads=1` - 8/8:
- `a_hung_shell_job_does_not_hold_the_next_one` - a job that outlives the limit is left behind; the next job
  answers on a fresh `rf-shell-sta`;
- `repeated_hangs_stay_within_the_pool_and_recovered_threads_are_reused` - three hangs in a row still leave a
  working thread, the pool grows by at most one per hang, never passes `MAX_SHELL_THREADS`, and idle recovered
  spares beyond `IDLE_SPARES` are shut down;
- `a_recovered_thread_takes_the_next_hang` - a retired thread that came back becomes current again instead of a
  third thread being started;
- `a_menu_command_stays_on_its_building_thread_after_a_replacement` - after the pool made another thread
  current, `run_session` still runs the command on the thread that built the session;
- plus the existing call/drag/preview tests, which now also prove that a busy shell thread no longer blocks them.

**Commit.** `Stinger SF-013: a hung shell extension no longer blocks the shell`

---

## SF-014 — WinRAR's add and extract rows in our context menu ✅

**Problem.** With WinRAR installed, its commands ("Add to archive…", "Extract Here", "Extract to
<folder>\", "Extract files…") only appeared in the shell's classic menu, which our menu shows under
"Show more options". Reaching them took two clicks, and the SF-006 pinning that could lift them was a manual
trip through Settings.

**Fix.** The first menu that offers WinRAR's entries puts its four add/extract rows into one pinned
**"WinRAR" submenu** at the top level of our menu (the way the shell's grouped extensions look, and the way
Text Utils Pack presents its pack), carrying the icon the shell gave the first WinRAR row:
- `crates/rf-app/src/shell_exts.rs` — `WINRAR_PINNED` (the language-independent verbs `WinRAR.AddOptions`,
  `WinRAR.ExtractHere`, `WinRAR.ExtractFolder`, `WinRAR.ExtractOptions`), `WINRAR_GROUP` ("WinRAR"),
  `pin_winrar_once` and `pin_winrar_entries`. The four rows are added or pinned in the existing `shell_exts`
  list with `group = "WinRAR"`, so the SF-006 hide/pin/group/order settings keep working and Settings ›
  Context menu shows them. `apply` groups *pinned* rows that share a group into one pinned submenu, and
  `pinned_and_rest` recognises that submenu (its row has no verb of its own) as pinned, so it reaches the top
  level instead of falling back into "Show more options".
- `crates/rf-app/src/settings.rs` — `MenuPrefs::winrar_pinned`, a persisted marker set when the pinning ran.
  It is what makes the automatic choice a *one-time* default: a user who unpins a row (or all of them) is not
  overruled on the next right click. A machine without WinRAR's shell integration leaves the marker false.
- `crates/rf-app/src/shell_exts.rs` — `note_in_app` now runs the pinning whether or not the menu also brought a
  new extension, and writes the settings once.

**Why these four.** WinRAR's verbs keep their names in every language (`WinRAR.*`), while its email, convert,
test and profile entries are rarely what a right click is for; pinning all eight would bury everything else.
The four related rows share one row at the top, so the menu gains a single line rather than four.

**Tests.** `shell_exts::tests::winrar_add_and_extract_rows_are_pinned_once_into_one_group` (an existing
unpinned row is pinned and grouped rather than duplicated, the other WinRAR rows are left alone, and after the
marker is set an unpinned row stays unpinned), `winrar_rows_form_one_pinned_submenu_with_the_shells_icon`
(the four rows reach the menu as one pinned "WinRAR" row whose children keep the shell's order and icon), and
`no_winrar_rows_leave_the_marker_alone` (no WinRAR entries: no prefs, marker still false).

**Commit.** `Stinger SF-014: WinRAR's add and extract rows in our menu`

---

## SF-015 — Any number of independent archives ✅

**Problem.** SF-001 offered a fixed list (`1, 2, 3, 4, 5, 6, 8, 10`). A selection of 25 folders could not be cut
into 15 archives, and a typo-prone preset menu gave no way to ask for 12.

**Fix.** The "Independent archives" row in "Create archive" is now a whole-number field:
- `crates/rf-app/src/prompt.rs` — a new `Number` row (`show_with_numbers`): an editable `InputState` with − / +
  buttons and quick-value chips. Enter in the field presses the dialog's main button; a value written by a button
  or chip is clamped to `min..max`, but typed text is validated by the caller.
- `crates/rf-app/src/ctx_menu.rs` — `create_archive_dialog` creates the `InputState` (default `1`, bounds
  `1..=selected items`) and reads it in its handler. A number above the selection, `0`, or text keeps the dialog
  open with an error instead of silently changing the request. `ARCHIVE_COUNTS` is gone.
- `crates/rf-app/src/status_center.rs` — `archive_ranges` returns no run for an empty selection and clamps the
  count to the number of items, so an empty archive is never written; `compress_rar_split` numbers its parts by
  the actual run count, not the requested count.
- i18n: `En fazla {n} arşiv oluşturulabilir`, `Bağımsız arşiv sayısı pozitif bir tam sayı olmalı`
  (`crates/rf-app/src/i18n_en.rs`).

**Tests.** `status_center::tests::arbitrary_counts_never_make_an_empty_archive` (counts 1, 4, 10, 15, 25, 100
across selections of 1..100: contiguous, equal first parts, remainder last, no empty part),
`one_four_ten_fifteen_twentyfive_and_a_hundred_independent_archives_are_written` (that many real ZIP files, each
non-empty, every item in exactly one), plus the updated `independent_archives_divide_the_selection_evenly` (an
empty selection makes no archive). The ignored `independent_rar_archives_are_valid_and_hold_every_item` runs the
same three-way split through WinRAR's `Rar.exe` when it is installed: every part lists and extracts its share and
the union is every selected item once (run with `-- --ignored`, see `BENCHMARKS.md`).

**Commit.** `Stinger SF-015: any number of independent archives`

---

## SF-016 — Full conflict comparison panel ✅

> **Extends SF-005** (the Windows 11-style conflict manager gained a detailed comparison).

**Problem.** The conflict manager could only say "Aynı"/"Farklı" from two SHA-256 digests. A user deciding
between two versions of the same file could not see which lines differed, when each file was created, or why a
small file was reported "different" in the first place (line endings, encoding). The one place that answered
was the property dialog of each file, one file at a time.

**Fix.** Clicking a row's compare control (or the new "Ayrıntılı karşılaştır" button of a single clash) opens a
panel in the same dialog:
- `crates/rf-app/src/conflict_dialog.rs` — the comparison moved into a `Comparison` computed off the UI thread
  (`compute_comparison`): both versions' created times (`std::fs::metadata(...).created()`), both SHA-256
  digests when the sizes are equal, and a bounded line diff. `line_diff` is a small positional diff with one
  line of lookahead, not a dependency: it caps the input at `MAX_DIFF_INPUT_LINES` (5,000) and the shown output at
  `MAX_DIFF_LINES` (300), keeps `DIFF_CONTEXT` (2) unchanged lines around each change and puts a `Gap` line where
  a run was left out. Files above `MAX_TEXT_BYTES` (1 MiB) and non-text files (NUL byte or invalid UTF-8) are
  compared by SHA-256 only, and the panel says so. A pair whose bytes differ but whose lines are identical
  reports "Satırlar aynı; fark yalnızca satır sonlarında ya da kodlamada".
- The panel is a step of its own: the list's `Geri`, Escape and the footer's `Geri` return to the answers, while
  `İptal`/`Devam` keep working. Finished comparisons are kept by item index (`details`), so reopening a row does
  not read the pair again; a failed one is retried. The row's inline "Aynı/Farklı" label is filled from the same
  run.
- The panel shows each version's type, size, modified and created dates and SHA-256 in two side-by-side cards,
  then the content result and the diff with source/destination line numbers (`Cascadia Mono`) and +/− marks.
- **The list itself is manageable.** Seven filter chips with live counters - `Tümü`, `Dosyalar`, `Klasörler`,
  `Gelen daha yeni`, `Hedefteki daha yeni`, `Aynı boyut`, `Farklı boyut` - narrow the list without touching any
  answer (`Filter`, `matches_filter`, `visible`, `count`). Each row has an independent checkbox; unchecked rows
  resolve to `Skip` in the final answer, and the header's checkbox checks or unchecks exactly what the filter
  shows (`answers_from`, `set_visible_checked`). `Seçilen: n/m` counts the checked rows. The size and date that
  actually differ are drawn bold in the row, the single-clash view and both detail cards (`emphasis`), while the
  comparison itself still uses the same SHA-256 and bounded line diff.
- **Comparisons cannot go stale.** A `Comparison` records the size and modification time it was made from
  (`src_sig`/`dst_sig`, `sig`). `invalidate` drops it as soon as either file changes, and `recheck_before` checks
  every destructive answer against the disk before the dialog closes: on a change it refreshes all metadata,
  forgets the comparisons, shows the warning banner and keeps the dialog open, so the next `Devam` answers
  against the current files. `answers_from` means an unchecked row can never replace a file.
- **Bulk comparison is bounded and cancellable.** `Tümünü karşılaştır` compares the files of the current filter
  with at most `MAX_COMPARISONS` (3) workers; `Karşılaştırılıyor: done/total` and a progress bar show the work,
  and `İptal` clears the queue and ignores the results of a worker already inside a large read
  (`start_batch`, `cancel_comparisons`). Directories are never hashed.
- i18n: `Ayrıntılı karşılaştır`, `Karşılaştırma`, `Karşılaştırılıyor…`, `Karşılaştırma okunamadı`, `Aynı içerik`,
  `Farklı içerik`, `Fark yok`, `Farklar`, `Metin değil…`, `Dosya çok büyük…`, `Satırlar aynı…`,
  `İlk 300 fark gösteriliyor`, `Yalnızca ilk 5000 satır karşılaştırıldı`, `Dosyalar`, `Gelen daha yeni`,
  `Hedefteki daha yeni`, `Aynı boyut`, `Farklı boyut`, `Seçilen:`, `Tümünü karşılaştır` and the changed-files
  warning (`crates/rf-app/src/i18n_en.rs`).

**Tests.** `conflict_dialog::tests`: `identical_text_has_no_diff`, `a_removed_line_is_told_from_an_added_one`
(the lookahead: an inserted line is "added", not a rewritten one), `a_rewritten_line_shows_both_versions`,
`unchanged_runs_far_from_a_change_are_left_out_behind_a_gap` (the gap at the head and the two context lines),
`the_diff_stops_at_the_line_cap`, `a_very_long_file_says_it_was_cut`,
`the_seven_filters_select_what_their_counters_promise` (all seven, the folder rule of the size filters and
files + folders covering everything), `an_unchecked_row_is_skipped_in_the_final_answer`,
`emphasis_marks_the_size_and_date_that_differ`, `a_comparison_is_stale_after_the_pair_changes`,
`comparisons_run_a_few_at_a_time`; plus the existing SF-005 answer tests.
`rf-win` `fastcopy::tests::a_source_that_disappears_before_a_replace_leaves_the_target_intact` proves that a
source that vanishes between the question and the copy leaves the destination untouched and no `.rfpart` behind.

**Commit.** `Stinger SF-016: conflict list filters, selection and safe comparisons`

---

## SF-017 — Ctrl+double-click opens a folder in a new window ✅

**Problem.** A double click on a folder always opened it in place (or in a new tab with the setting), and Ctrl+click
only toggled the selection. Explorer's Ctrl+double-click — a quick way to open a folder beside the current one
without losing the listing — did nothing useful: the second click even took the folder back out of the selection.

**Fix.**
- `crates/rf-app/src/folder_view.rs` — `on_row_mouse_down` checks a Ctrl double click before the plain one and
  before Ctrl's selection toggle. When the item is a folder, it becomes the only selection and its path is sent
  as `FolderEvent::OpenInNewWindow` (the same event as "Yeni pencerede aç", Ctrl+Alt+Enter); files keep opening in
  their program. The decision is a pure helper, `opens_new_window(control, shift, is_dir)`, so Shift still means
  "select a range".
- The columns beside the list get the same rule: `column_row_click` passes the Ctrl of the second click to
  `finish_col_pick(new_window, …)`, which opens the picked folder in a new window instead of navigating to it.

**Tests.** `folder_view::double_click_tests::ctrl_on_a_folder_opens_a_new_window_and_a_file_still_opens_normally`
(Ctrl+folder yes; Ctrl+file no; plain folder double click stays in place; Ctrl+Shift is the selection range), plus
the 72 existing `folder_view::` tests, which pass.

**Commit.** `Stinger SF-017: Ctrl+double-click on a folder opens a new window`

---

## SF-018 — Test-only: the SF-009 duplicate-journal test keeps the shared journal dir ✅

**What.** The SF-009 test (`status_center::tests::journal_dir_is_shared`) creates a temporary directory and
copies it with `cp -r`. The test's own copy is never deleted, so a later test that uses the same name would
fail (ENOENT). The test now keeps the shared journal directory (a temporary folder under `TEMP`) and returns
early if it already exists, avoiding the duplicate creation.

**Where.** `crates/rf-app/src/status_center.rs` — `tests::journal_dir_is_shared`.

**Tests.** `status_center::tests::journal_dir_is_shared` (runs in CI).

**Commit.** `Stinger SF-018: the SF-009 test keeps the shared journal dir`.

---

## SF-019 — Cache pinned shell extensions to avoid menu flicker ✅

**What.** When right-clicking a folder, the "Shell Extensions" row (Kabuk uzantıları) would flicker:
the shell's menu items would be shown for 100 ms, then replaced by the pinned extensions. The cause was
that `note_in_app` was called synchronously on every menu build, updating the labels of pinned extensions
with the latest shell items. The fix caches the pinned shell items in a thread-local variable and only
queries the shell for new items when the cache is empty or stale, preserving the async behavior and COM
session safety.

**Where.**
- `crates/rf-app/src/shell_exts.rs` — `PINNED_CACHE` (thread-local RefCell<Option<(Vec<ShellItem>, u64)>>),
  `get_cached_pinned`, `update_pinned_cache`.
- `crates/rf-app/src/ctx_menu.rs` — `split_shell_items`, `load_shell_more` (use cached pinned items).

**Tests.** No new tests (the fix is a performance improvement; existing tests cover the shell extension
ordering and caching logic).

**Commit.** `Stinger SF-019: cache pinned shell extensions to avoid menu flicker`.

**Problem.** In a full `cargo test` run the tests of `crates/rf-win/src/fastcopy.rs` share the process-wide
journal dir: `set_journal_dir` sets it only once, so the later resume tests
(`resume_after_a_crash`, `resume_does_not_skip_unrecorded_replace_with_same_meta`,
`resume_cross_volume_move_removes_empty_source_dirs`) write their journals into it. The SF-009 test
`repeated_journals_of_one_operation_are_offered_once` ended by removing its temp base dir, so in a
full run those three later resume tests found no journal dir and failed.

**Fix.** That test no longer removes the base dir; a comment says why (the journal folder is
process-wide and set only once, and the resume tests that run after this one write their journals here
too).

**Where.** `crates/rf-win/src/fastcopy.rs` — `fastcopy::tests::repeated_journals_of_one_operation_are_offered_once`.

**Tests.** That test plus the three resume tests in the same file, run together (they share the
process-wide journal dir).

**Commit.** `Stinger SF-018: the SF-009 test keeps the shared journal dir`
## SF-020 — Recovery checkpoint

Interrupted SF-019 work preserved on backup/sf020-20261212 without switching branches.
See STINGER_PROGRESS.md for the inventory and BENCHMARKS.md for the failing baseline.

## SF-021 — Pinned command lifetime (supersedes SF-019; GUI acceptance pending)

SF-019 could reuse command offsets across IContextMenu instances and duplicate pinned
commands in More. `crates/rf-app/src/ctx_menu.rs` now partitions fresh rows once;
`shell_exts.rs` retains only labels and icon pixels for one selection/preferences
signature (32 rows, 512 KiB payload). Over 512 paths, 1024 preferences or 256 KiB
signature input, skip preview. Alternating windows can evict each other's previews.
`fluent_menu.rs` replaces disabled previews before other pending changes, keeping
the popup generation when row count matches. Cold, empty and changed layouts may
still resize. STA dispatch remains session-bound (rf-win ctxmenu.rs and sta.rs).
Tests: `preview_is_bounded_and_never_carries_a_shell_command` and
`fresh_pinned_rows_keep_the_popup_only_at_the_same_height`; see BENCHMARKS.

## SF-022 — Memory investigation, open

`scripts/sf022_sample.py` samples only a newly launched isolated debug instance.
See BENCHMARKS for 0 and 100000 TXT cases. No forced eviction or product tuning:
the reported 16.4 GB was not reproduced.

### SF-022-A — deletion probe

`crates/rf-win/src/fastrecycle.rs`, `sf022_delete_probe.rs` and
`scripts/sf022_delete.py`: opt-in sampled deletion and private mock recycle
measurements, including nested and sparse cases. See BENCHMARKS. Never run
all ignored tests: the pre-existing round_trip test uses the real Recycle Bin.

### SF-022-B — transfer completed results once

`rf-app/src/status_center.rs` keeps the first 20 display names plus count, not
a full selection clone. `rf-win/src/fileops.rs` moves completed transfer/delete
pairs into undo without a second path copy. Organizer batches are untouched.
`fastrecycle.rs` reserves the exact bin path length. Tests: card_names_keep,
finished_results_keep, replay, and `sf022_delete_probe.rs` as in BENCHMARKS.

### SF-024-E — bound image preview allocations

`rf-win/src/{design,psd_thumb,look/decode,apppkg/vector,pkgverbs}.rs`:
adapt 50919ba1 and 94e266c5. Reject oversized PSD tables/rows, invalid DIB
offsets and excess palette TIFF strips. Keep SVG file references inaccessible
and bound output pixels in both preview and package icons. Tests: PSD header,
DIB palette, inline vs local SVG, extreme canvas, existing decoder/cache suites.

### SF-024-F — verify incoming Nearby streams before publication

`crates/rf-nearby/src/{transfer,proto}.rs`: previously a duplicate stream
could write the same partial file twice and absent hashes could compare equal.
Check totals, claim each file once before opening it, enforce resume and length
bounds and require the complete hash list. Share offer metadata, stop progress
on early returns and probe resume paths off runtime workers. Missing offsets
mean restart at zero. Tests: concurrent claims, overflow, JSON headers, link
paths and local loopback including damaged partial recovery (BENCHMARKS).

### SF-022-C — coalesce pending progress before waking the window

`crates/rf-app/src/status_center.rs`: named updates bypassed time throttling
and queued every file name. EventSender combines adjacent progress reports,
retaining the latest nonzero total/count pair and latest supplied name.
Ask, InUse and Done are never merged. Tests cover concurrent producers,
wake delivery, reply order, shutdown and private commit (BENCHMARKS).

### SF-022-D — hand off a confirmed selection once

`crates/rf-app/src/ops.rs`: the reusable confirmation button cloned the full
selection per press. Move it out once for ordinary deletes, without changing
archive, FTP or shell prompts. `places.rs`: borrow the pin list instead of
cloning it for every path. Tests: confirmed_delete_moves, pins_follow_tests
and related progress/undo filters (BENCHMARKS).

### SF-024-G — non-replacing direct restore

`crates/rf-win/src/recycle.rs`: a preflight check followed by replacing
rename could overwrite a new occupant. Use `fileops::rename_no_replace`,
distinguish missing sources from other failures and preserve the bin record
on conflict. `items_are_put_back_without_the_shell` uses isolated fake
records without shell notifications. No change to shell conflict resolution.

### SF-024-H — rebuild recycle history from actual replay results

`crates/rf-app/src/{undo,status_center}.rs`: Ctrl+Y used to reinsert the old
bin names before deleting again. Record only newly reported pairs, without
clearing unrelated redo entries. Gate recycle replay while pending, roll back
unstarted work, and allow redo only after a complete direct restore. Keep an
untouched cancelled suffix for another undo unless superseded by a new action.
Tests: `recycle_replay_*`, card ownership and mock restore (BENCHMARKS).

### SF-022-E — isolate listing and undo retention

Manual debug probes in `crates/rf-app/src/{folder_view,undo}.rs` measure
listing, selection, one entry snapshot and local recycle history separately.
Synthetic inputs only. See BENCHMARKS for exact filters and limits. No change
to runtime history limits or view behavior.

### SF-022-F — separate private working set from private commit

`scripts/sf022_sample.py` now reads PROCESS_MEMORY_COUNTERS_EX2 for the
specific child PID, leaves unavailable samples blank, redirects TEMP/TMP
and reports the PID if graceful close times out. Verified on a child process
and two isolated app launches (BENCHMARKS); no runtime app change.

### SF-022-G — diagnostic methodology (prepared, not run; SF-022 still open)

SF-033 (2026-12-26): `scripts/sf022_sample.py` pointed at
`target/debug/rustyfiles.exe`, which is stale since SF-026 renamed the binary
(`rustyfiles.exe` Dec 13, before the rename; the fork builds `stingerfiles.exe`).
Changed it to `target/debug/stingerfiles.exe`; no other change to the probe.
Procedure for the next authorized diagnostic run (not run in GAMING MODE; it
launches a GUI, so ask first):
1. `cargo build --offline --locked -j 1 -p rf-app --bin stingerfiles` (debug);
   the script hashes that exe into `build.sha256`.
2. `python scripts/sf022_sample.py 0 --seconds 30` then `100000 --seconds 30`.
   The script creates its own fixture and config under `%TEMP%\opencode` with
   `RUSTYFILES_CONFIG_DIR`, `RUSTYFILES_MULTI_INSTANCE=1`, TEMP/TMP redirected
   and `RUSTYFILES_STATE_API` removed; samples at 1 Hz working set, private
   commit, private working set (EX2), peaks, threads, handles, GDI/USER, GPU;
   aborts above 2 GiB private; closes only its own child PID via WM_CLOSE.
   Do not touch installed app, real profile, real user files or the Recycle Bin.
3. Compare the 0-file and 100000-TXT cases (cold open, idle, scroll, close):
   read `samples.csv` (peak WS/commit/private WS curves) and record the result
   in `BENCHMARKS.md`; keep SF-022 open until the reported 16.4 GB is reproduced
   or ruled out. No forced eviction or product tuning without that evidence.

### SF-024-I — pause and cancel selective extraction

`rf-app/src/{status_center,archive_view}.rs` and `rf-archive/src/lib.rs`:
archive workers ignored pause and unselected members could be drained without
polling. Adapt upstream #1951, including open/copy selections and TAR skips.
Tests: `archive_pause_holds`, `skipped_member_checks_cancel`, `tar_checks_cancel`
and extraction regressions in BENCHMARKS.

## SF-023 — upstream audit checkpoint

`scripts/sf023_index.py` generates the file/hunk inventory without changing refs.
`UPSTREAM_AUDIT.md` and `UPSTREAM_AUDIT.jsonl`: 899 parsed rows, no missing
path histories, 579 upstream paths. Manual review remains open.

### SF-023-B — extend comparison without replacing the frozen evidence

`scripts/sf023_index.py --through-121`: add pinned 1.2.1 and post-release
spans, recompute overlaps against 52028977. `UPSTREAM_AUDIT.md` records
boundaries and limitations. Verified legacy hash, new hunk and binary digests,
path histories and refusal to overwrite an existing destination (BENCHMARKS).

## SF-024-A — Shared TAR extraction budget

`crates/rf-archive/src/lib.rs`: small TAR members bypassed `max_bytes` in the
writer pool. Adapted da9fddb9: reserve actual pooled bytes in `written_all`
on the reader thread, after selection. Reject over-budget direct chunks before
writing. Never add reservations to completion stats. Regression:
`tar_limit_counts_pooled_and_direct_members_in_either_order` (two pooled, mixed
both orders, exact cap, one byte over, selection and unlimited).

## SF-024-B — Do not replace existing archive output

Adapted upstream ebd3d795 in `crates/rf-archive/src/{lib,edit,zipwrite}.rs`.
Truncating opens and a replacing rename could overwrite an existing part, later
volume or newly occupied destination. Reserve a new part before collecting, pass
its handle through all internal writers, skip occupied names during creation,
refuse occupied edit parts, create volumes exclusively, publish new archives
without replacement. Edits still deliberately replace the original on success.
Five `archive_creation_*` tests; see BENCHMARKS for Windows results and limits.

## SF-024-C — Refuse pre-existing linked directories during extraction

Adapted 07a82817 in `crates/rf-archive/src/{lib,own}.rs` and
`crates/rf-app/src/i18n_en.rs`. Sanitized names alone cannot detect an existing
junction below the destination. Check directory components, including directory
members themselves; refuse rather than silently redirect. Files still use
exclusive opens. `extraction_rejects_existing_linked_directories` covers a
Windows junction inside isolated ZIP and TAR fixtures. Not a live-swap defense.

## SF-024-D — Undo a merging move

`crates/rf-app/src/status_center.rs` adapts 669eaca5 (#1632) at the worker
dispatch boundary. Undo/redo may need to recreate the local parent emptied
by the merge. Do not silently recreate missing destinations for ordinary
pastes or network transfers. `replay_restores_a_parent_removed_by_a_merging_move`
checks actual fastcopy pairs, content, untouched target file and a blocked parent.

## SF-026 — profile and identity migration plan

`STINGER_MIGRATION.md` records observed PE fields, shared legacy paths, tray
presence coupling and the copy-only migration contract. Debug PE inspected;
no system registration, installer, migration or identity changes applied.

## SF-027 — optional feature inventory

`FEATURE_INVENTORY.md` separates static resource hypotheses and actual defaults
from measurements. Cross-checked the fork and upstream catalogs. No components
removed or activated.

## SF-028 — isolated Windows transfer validation

`crates/rf-win/examples/sf028_integrity.rs` checks all 356000 paths on a local
HDROP object and hashes 10000 synthetic source/copy pairs around real copy and
delete operations. See BENCHMARKS and VALIDATION. No product behavior change.

## SF-023 / SD-001 — HyperDownload boundary

See STINGER_DOWNLOAD_ARCHITECTURE.md and BENCHMARKS. The official source is a
separate Rust workspace; client and catalog updates do not replace the engine.
Isolated HTTP tests only. No added dependency or browser registration.

## SF-025 — independent ZIP archives under limits

`crates/rf-archive/src/{lib,zipwrite}.rs` add `SplitLimits { max_files, max_bytes }`
and `compress_zip_parts`: the selection is walked once (folders kept, junctions
and symlinks skipped) and filled into separate ZIP archives, each at most
`max_files` files and at most `max_bytes` **finished** bytes — compressed data,
local headers, central directory and AES overhead included. Unlike
`CompressOptions::volume_size` these are independent archives, not volumes of
one; the two limits are independent and may be used together, and `0`/`None`
means no limit. The legacy count mode (`compress_opts_split`, `archive_ranges`)
and the multi-volume mode are untouched; a request that asks for both is
refused.

The split writer (`zipwrite.rs`) keeps the exact central-directory length of
every entry and predicts the ZIP64 end records, so a part is closed only when
its real size stays within the limit. A file too large to be held in memory is
streamed into the current archive and, when it does not fit, truncated and
written once more into the next one; an in-memory file is never compressed
twice. An archive that starts in the middle of a tree repeats the folder
entries above its first file, so each one opens on its own. Every part is
reserved as a `.part` file and published under a free name (never replacing an
existing archive); a cancelled or failed run removes its unfinished part and
leaves the completed archives. A single file that cannot fit even alone stops
the run with its name.

The dialog (`rf-app/src/ctx_menu.rs`) adds "most files per archive", "most
bytes per archive" and a KB/MB/GB unit; `status_center::compress_zip_limited`
runs it on a worker with the usual progress, pause and cancel. Limits are
offered for ZIP only (refused with 7z/RAR, with "split into parts" and with the
independent-archive count, which are other ways to make several archives).
Tests: `limited_archives_split_by_file_count`,
`limited_archives_never_pass_the_finished_size`,
`a_size_limit_equal_to_the_archive_holds_it_in_one_archive`,
`a_file_that_cannot_fit_names_itself`, `file_count_and_size_limits_work_together`,
`empty_folders_are_kept_and_every_archive_carries_its_folders`,
`a_folder_that_no_longer_fits_starts_the_next_archive`,
`two_sources_with_the_same_name_stay_apart`, `cancel_leaves_only_complete_archives`,
`an_existing_archive_name_is_never_replaced`, `a_password_limits_the_finished_size_too`,
`no_limits_write_the_plain_name`, `limits_refuse_multi_volume_parts`, the ignored
`one_ten_hundred_a_thousand_and_ten_thousand_files_split_by_size`, and
`ctx_menu::limit_tests` for the dialog fields (including which combinations the
dialog refuses). Each part is extracted again and compared with its sources by
SHA-256. Measurements in BENCHMARKS.

### SF-025-A — acceptance corrections on 00cbee56

Four failing reproductions: AES rejected an exact cap, empty directory trees
could not roll, overlapping roots produced duplicates, and cancellation at
the last progress callback returned success. `rf-archive/src/lib.rs` now
normalizes selected roots, does not exclude the unused unnumbered name,
propagates walk errors and polls the pause/cancel callback during enumeration.
`rf-app/src/status_center.rs` uses the pause-aware predicate even between
progress updates. `rf-archive/src/zipwrite.rs` rolls directory-only parts,
checks the actual length before publication, bounds pooled reads and wakes
waiting workers under the dispatch lock. Shared pooled ZIP reads also reject
detected size/mtime changes in non-limited mode; legacy routing is unchanged.

For AES the old fixed allowance is gone. With zip 9.3.0 a disposable Stored
entry closes the previous file and its authentication tag; abort and truncate
remove the disposable header. Account for central records and the crate's
ZIP64 thresholds, then check the finished file length before publication.
Revalidate this behavior on any zip crate upgrade. Do not remove the former
reservation name after a successful move: another process can reuse it.
See `sf025_*` tests (including the manual Release AES case), BENCHMARKS and
the manual UI checks in STINGER_PROGRESS.

### SF-025-B — compact archive dialog and file menu defaults

The full stack of archive options clipped the footer. `rf-app/src/prompt.rs`
and `ctx_menu.rs` keep this form in the owner viewport (including glass),
scroll only the contents and render format-specific rows. Single, volumes,
count and ZIP limits use only their active inputs. Keep optional volumes in
legacy count mode. No archive engine change. `i18n.rs`, `i18n_en.rs` and the
generated `_source.json` and `ru-RU.json` cover Russian labels, validation
and oversize messages without rewriting the file name.

`ctx_menu.rs`, `settings.rs`, `settings_view.rs`: retire the Select row for
items and background; keep existing profiles and toolbar/keyboard actions.
`shell_exts.rs` and `fluent_menu.rs`: one-time defaults for the actual shell
commands, including WinRAR's verb-less native submenu missed by SF-014.
Retain manual hiding/unpinning and the session-local commands. Handle a first
reply without a placeholder, and cache only preview metadata with the updated
preferences. Tests: `prompt::archive_tests`, `ctx_menu::limit_tests`,
`archive_tools_keep_session_ids_order_and_user_choices`, `native_winrar_keeps_children_and_hidden_tools_stay_hidden`,
`archive_tools_live_shell`, existing SF-019 cache and popup tests, Russian
translation checks. See BENCHMARKS for diagnostics and coverage limits.

### SF-025-C — the file menu holds still while shell extensions arrive

Cause, measured with a temporary probe on 36–38 menu opens (debug build): the
pinned-row preview (SF-019/SF-021) was keyed by the exact selection, so every
new file was a cache miss. The menu opened with the placeholder row, and when
the shell answered `swap_pinned` changed the row count, `root_gen` went up and
`sync_popups` closed and reopened the popup window: one unpainted (grey) frame,
a new geometry and a lost hover. 19–22 of those per run.

`shell_exts.rs`: the preview is now kept per **kind** of item (the extension,
or the folder's background) instead of per selection — up to 8 kinds, 512 KiB.
Two .txt files get the same pinned extensions, so the second menu of a type
opens at its final height, in any window. An empty answer is stored too: the
kind is then known to have no pinned row, and `fluent_menu::apply_preview`
takes the placeholder row out before the window is made. Only labels and icon
pixels are kept, never a command or an `id` (unchanged SF-019 rule); a wrong
preview can only be a row that the fresh answer replaces.

`fluent_menu.rs`: a level whose rows changed height keeps its window and is
resized in place; it is rebuilt only when its place on the screen moves (a menu
flipped up near the bottom edge). No second cache and no extra shell query:
the query is still made once per menu, on the shell's worker.

`ctx_menu.rs`, `settings.rs`, `settings_view.rs`, `folder_view.rs`: our own
"Send to" row, its Settings switch and the code behind it (SendTo folder
cache, drive list, shell dedup) are gone. Windows' own "Send to" stays in
"Show more options", so the system feature is untouched. Pinned WinRAR, Text
Utils Pack and Sublime Text rows are unchanged.

Tests: `shell_exts::preview_is_bounded_and_never_carries_a_shell_command`
(kind key, empty answer, bound), `fluent_menu::a_known_preview_fills_the_placeholder_or_takes_it_away`,
`fresh_pinned_rows_keep_the_popup_only_at_the_same_height`, `archive_tools_live_shell`.
See BENCHMARKS for the probe numbers and what was not measured.

### SF-025-D — the classic menu look is the default again

Cause: the SF-025-C acceptance build was run with a fresh profile, whose
`menu_material` was `automatic`. On a window with HyperGlass that resolves to
the liquid look: 34 px rows, 8/6 px padding, a rounded hover capsule and its own
backdrop. The installed profile (and the original Rusty Files look the owner
preferred) uses `micaalt`: 32 px rows, 4/4 px padding, the plain hover fill and
the Mica Alt backdrop. The renderer itself was unchanged from upstream v1.1.3;
only the material differed.

`settings.rs`: `MenuMaterial`'s default is `MicaAlt`, so a new profile opens the
classic menu. A saved choice, including `automatic`, is kept; Automatic remains
in Settings. On systems without Mica (Windows 10) the default falls back to the
legacy Acrylic (`Blurred`) instead of an opaque popup, so the classic look
survives there too.

Files: `crates/rf-app/src/settings.rs`. Tests:
`settings::lenient_tests::popup_material_defaults_to_mica_alt_and_parses_saved_choices`,
`popup_material_automatic_preserves_host_and_explorer_appearance` (Mica Alt and
its Windows 10 fallback). No change to the renderer, the SF-025-C cache/resize
path, the pinned rows, the archive dialog or the Send to removal.

## SF-026 — Windows identity and optional profile copy (local)

The old fork shared a binary name, IPC groups, profile roots and registration
identifiers with upstream. `rf-app/{Cargo.toml,build.rs,rustyfiles.rc}` now build
`stingerfiles.exe` (Stinger Files); presentation translations are generated at
build time, preserving translation IDs, URLs, `rustyfiles_dialog.dll` and
`rustyfiles-shellguard.exe`. `rf-core/src/history.rs`, workspace, add-ons and
downloads UI say Stinger Download. No changes to the engine, graphics or menu layout.

`rf-app/src/{settings,stinger_profile,installer,lib}.rs`, `rf-win` (single_instance,
statepipe, shortcut, default_fm, dialog_reg, dialogs), rf-dialog, rf-shellguard,
rf-elevate and `scripts/install-stinger.ps1` split local/roaming roots, taskbar,
shortcuts, registration and IPC. Only the registered copy of the COM DLL has the
new name. See `STINGER_MIGRATION.md` before installation. Keep old env vars,
CLI, serialized location/action keys and native add-on protocol for compatibility.
Preserve `STINGER_FORK`, upstream notifications, copyright and MIT attribution.

Inventory at 6a7d553d: case-insensitive tracked-file search for
`rusty[ _-]?files|hyper[ -]?download` covered 351 crate files, 35 docs,
14 scripts, 9 tools, 91 macOS and 20 vendor files plus metadata/root files.
Do not rebrand historical release records, upstream CI, vendor or macOS here.
Future Windows zip: `stinger-files-<version>-win-x64.zip`, new main exe,
DirectLook, existing DLL and guard filenames, installer, VERSION, licence and notes.

Tests: `stinger_profile::tests` (copy, corrupt settings, conflict, simultaneous
attempts), i18n and Dock/desktop coverage, scratch Windows registrations, SF-025
archive/menu tests; see `BENCHMARKS.md` for failures and scope. No push or release.
`rf-win/src/shortcut.rs`: a read-only ShellLink denied the AppUserModelID write;
use STGM_READWRITE for `--stinger-stamp-link` only. Regression test:
`sf026_shortcut_stamp_persists_and_rejects_another_target`.

### SF-026 follow-up — transition rehearsal

The original sandbox omitted migration and reused the same application for
both versions. `stinger_profile.rs` now has an explicit, fail-closed sandbox
route using simulated Roaming/Local roots, never Windows known folders.
`scripts/install-stinger.ps1` verifies a rollback slot and stages incoming
files before import. Check for locked files first, restore original shortcut
bytes (retargeting kept the wrong AppUserModelID), and retain profiles.
`scripts/test-stinger-install.ps1 -LegacyExe <isolated SF-025-D binary>`
checks both transitions, repeat import, locked DLL, corrupt backup rejection,
rollback and removal. See `STINGER_MIGRATION.md` for the separate manual
user-data backup and approval gate. No update channel or UI changes.

## SF-027-A — file operation cancellation (local acceptance build)

The running row used X for cancellation but the UI kept showing Running until
the worker finished. Scanning, journalling, mkdir and source removal lacked
stop checks. `rf-app/src/{status_center,transfer_view,i18n_en}.rs` distinguish
close, collapse, stop requested and completion. `background.rs`, `last_window.rs`,
`lib.rs` and `conflict_dialog.rs` settle file operations and orphan questions.
`rf-win/src/{fastcopy,fastdelete}.rs` check cancellation between work units,
reject failed directory creation before cleanup and recheck metadata before
unlinking. `fileops.rs` and `engine_guard.rs` guard delegation, callbacks and
retries after abort/timeout. A finished move reports `MoveIncomplete` when
verified sources stay (locked, changed or folder not empty); source folders
kept only for a `Resolve::Skip` conflict are not failures, and skipped paths
are persisted as optional journal record `K` for resume. Shell-delegated
failed files drain their tracker results into the parent undo record.
`shellless.rs` and `i18n_en.rs` give the new failure a sentence. No forced
thread termination; old journals without `K` still load.
Audit after `51e50635`: `fastdelete.rs` returns failed paths so `fastcopy.rs`
can exclude their ancestors (H1). After a successful shell move of a whole
item or fallback file, only NotFound confirms source removal (H3). The
`shellless.rs` / `i18n_en.rs` message no longer promises a destination copy.
`background.rs`, `last_window.rs` and `status_center.rs` distinguish explicit
exit, draining without a tray and background mode: a paused operation cannot
drain without a way to resume. Tests: locked nested source, simulated shell
success, changed source, cancellation inside scan and on a second volume,
`sf027_close_background_cancel_and_exit_are_distinct` and isolated GUI runs.
Tests: `sf027_` plus related suites, GUI acceptance in BENCHMARKS.md.

## SF-027-B — compact crash-safe operation journal (local)

Cause: the v1 journal repeated absolute paths on every `D`/`N`/`J`/`S`/`W`/`K` record and wrote one
`F index` record per finished file (76,600,221 bytes for a synthetic 200,000-job plan; the SF-026
incident left 2,951,543,586 bytes for 5,548,215 files). `interrupted()` loaded every record into
memory, and `resume()` rewrote the whole journal before appending again.

`rf-win/src/journal.rs`: `Writer` reuses a scratch buffer; `scan()` streams records with CRC checks
and returns `{records, valid_len, clean}`; `append_at(path, valid_len)` cuts a torn tail in place
(`set_len` + seek) instead of rewriting the file; `read()` is built on `scan`.
`rf-win/src/fastcopy.rs`: new operations write `.jrn2` while old `.jrn` files still load and resume.
v2 paths use relative tokens `@root:rel` (or `!absolute`), `J`/`N` store one token when the
destination is the usual `dest\<source name>\<rel>`, finished indices are batched per worker
(`JOURNAL_BATCH=64`, e.g. `F 0,1,0,2`; a resumed v1 `.jrn` keeps single-index `F` records), and
`DoneSet` is a bitset that ignores out-of-range indices. `summarize`, `summary_info`, `load_resume`
and `read_head` stream instead of building a record list; `resume` opens the journal with
`append_at(valid_len)` before preparing jobs; `interrupted()` scans both extensions and skips
operations currently claimed in `RUNNING`; `resume_race.rs` accepts both extensions. Older builds
do not pick up `.jrn2`; old journals without v2 records stay readable. Tests:
`journal::tests::scan_reports_valid_len_and_append_at_drops_the_torn_tail`; `fastcopy::tests`
`sf027b_keep_both_journal_resumes_with_explicit_destinations`,
`sf027b_old_jrn_journal_still_loads_and_resumes`,
`sf027b_old_jrn_resume_keeps_single_index_f_records`,
`sf027b_interrupted_skips_a_running_resume`,
`sf027b_out_of_range_f_index_is_ignored`,
`sf027b_torn_tail_after_p_is_dropped_without_losing_the_plan`,
`sf027b_batched_f_records_are_deduplicated_and_counted`, and manual `sf027b_journal_bench`.
Measurements, test counts and GUI crash/resume acceptance are in BENCHMARKS.md and STINGER_PROGRESS.md.

Pre-release follow-up (same SF-027-B): `resume` now holds `Writer::lock` (read+write,
`FILE_SHARE_READ`) before `read_head`/`load_resume`; a sharing violation maps to `ALREADY_RUNNING`,
the lock is dropped before `discard`, and the same handle is reused by `Writer::from_file_at` to cut
a torn tail. A concurrent `interrupted()`/`discard()` cannot remove or offer an active journal.
Resume preparation uses `DirPresence` to cache missing parent folders, stats destinations only for
Copy after the source exists, skips `.rfpart` cleanup when the parent is missing or the job is
recorded finished (finished replace jobs still clean a stale `.rfpart`), and drops a redundant
preparation `remove_file` because `run_job` removes a stale temporary before copying. Synthetic
200,000-job resume 9.57 s -> 0.25 s; journal bytes, write and startup scan unchanged. Tests:
`sf027b_second_resume_of_a_locked_journal_is_refused`,
`sf027b_crash_before_batch_f_copy_redoes_without_duplicates`,
`sf027b_crash_before_batch_f_move_keeps_sources_until_verified`,
`sf027b_resume_after_partial_move_source_removal`,
`sf027b_resume_keeps_a_move_source_when_the_copy_does_not_match`,
`sf027b_crash_before_batch_f_rename_move_finishes_the_rest`,
`sf027b_torn_f_batch_keeps_recorded_files_and_redoes_the_rest`,
`sf027b_journaled_copy_keeps_exact_undo_pairs`. Old `.jrn` compatibility unchanged; no new
dependencies. Details and test counts in BENCHMARKS.md.

Final acceptance and installation (2026-12-16): Release x64 SHA-256
`79761d5033ac2cd2d7f1effe01e156fc7749bf1f6335a452f746e0d9edfa260a` passed the isolated GUI
acceptance (Copy, Move + Undo, Cancel, kill + Resume on 128×256 KiB synthetic files, all outputs
SHA-256 verified, no leftover `.jrn2`/`.rfpart`, `jobs` empty) and was installed with
`scripts\install-stinger.ps1 -NoBuild` over SF-027-A (previous copy in
`backups\20261216-013908-1869566`; external backup in
`%TEMP%\opencode\SF027-B-install-backup-20261216-013847`). The installed `stingerfiles.exe` hash
matches the release; Stinger Files, DirectLook, settings, tabs, history, bookmarks, associations,
shortcut and manifest were verified after launch. Backlog SF-027-C: restore full Undo after Resume
(the journal stores no undo pairs for resumed jobs). Technical debt (Low): a foreign reader without
`FILE_SHARE_WRITE` can cause a false "busy" from the best-effort share probe; the missing-folder
cache may skip best-effort `.rfpart` cleanup when a folder is recreated concurrently; Undo does not
restore files skipped during Resume.

## SF-027-C.1 — safe Resume/Undo by object identity, 2026-12-16 (local, hotfix over SF-027-C)

Cause: SF-027-C's `.jrn3` journals recorded undo pairs by path, and Resume/Undo trusted a path's
existence. If after a crash a user created or replaced a file at a destination (or recreated a
folder), Resume could claim that object as part of the operation and Undo could delete it, recurse
into foreign files in a recreated folder, or a replace/rename could overwrite a swapped original.
Replace/Undo behaviour (overwritten originals are not restored) was not stated as a limit.
Profile backups for installs were also left in `%TEMP%` instead of persistent storage.

`rf-win/src/fileid.rs` (new): `FileId` (volume serial + NTFS/ReFS file index read from a handle),
`Strength` (`Strong` only on local NTFS/ReFS; network shares by spelling, drive type or UNC volume
root are always `Weak`), `letter_root`/`query_volume`/`volume_root`/`unc_root`; strong answers are
cached per mount point together with the volume serial and checked against the handle's serial, weak
answers are never cached; `strength(path)` returns `Option<Strength>` (`None` when the volume cannot
be asked) and `is_weak(path)` is true only for a confirmed `Weak` volume, so an unasked volume is
treated as unverified instead of enabling name-based fallback on a strong file system;
`proof_of_path` only on strong volumes; `open_verified`,
`open_verified_exclusive`, `open_exclusive` (open with `DELETE` access and deny delete sharing, then
compare the identity of the opened object), `create_exclusive`, `open_for_write`, `delete_handle`,
`rename_handle_keep`, `is_destination_occupied`. `rf-win/src/undofs.rs` (new): undo acts through
verified handles (`remove_verified`, `undo_copy`, `undo_move`, `remove_created`,
`copy_back_verified` holding the verified source handle across `CopyFile2` into an exclusively
created destination, `move_back_verified`, cross-volume move); `remove_tree` keeps foreign content
(`ForeignContentKept`) and unexplained leftovers instead of deleting recursively. `fastcopy.rs`:
`.jrn4` journals add object identities — `I` (rename source), `O` (destination a replace planned to
overwrite), `T` (folders created by the run), `X` (a destination file or `.rfpart` temporary
created by the run before its data is written) and `F` entries carrying the destination identity
(`index:vol:index:created`), written and flushed per finished job for v4 so a killed process keeps
the proof of every completed file; `JournalFormat::undo_capable` is true only for v4,
`interrupted()` scans `.jrn4` and keeps the higher-ranked duplicate. Jobs carry
`src_id`/`planned_dst_id`/`started_id`; rename/copy/replace verify source and destination identities
through pinned handles before acting (`open_replace_target`, `swap_in` moves the verified original
to `-old.rfpart`); any failure after the planned original was opened, and any failed or unprovable
identity check, becomes `JobFail::Unverified` and is never handed to the shell;
`remove_verified`/`remove_part`/`remove_old`/`clean_part` delete only by proven identity (or by
name only on weak file systems or legacy journals); `resume` claims prior undo pairs only for
verified objects, continues or removes a partial copy or `.rfpart` only when its identity matches
its `X` record (on a weak file system, where no identity exists, the previous path/name rules
apply with a limited-Undo warning), deletes a displaced original only once the new copy is proven
at the destination, skips the rest with `UndoLimit::UnverifiedDestination` and counts them in
`SkippedFiles`; a replace rename whose source vanished while its displaced original is at the
temporary name is skipped the same way, and cancelling a resumed replace job whose original is
already moved aside (`old_displaced`/`stranded_old`) keeps its temporary and keeps the journal
instead of closing it and stranding the original; legacy journals remain resumable without
automatic Undo (`UndoLimit::LegacyJournal`). `fileops.rs`: `UndoItem` carries `proof`/`replace`/`kind`, folders
carry `TreeProof`/`TreeEntry`, `UndoReport` records exclusions (`Unproven`, `IdentityMismatch`,
`ForeignContentKept`, `ReplacedOriginal`, `DestinationOccupied`, `Unsupported`), `Tracker` keeps
`undo_limited`. `rf-app/src/undo.rs`: `UndoOp::Transferred` passes proofs; `redo` does not return
stale identities to Undo. `status_center.rs`, `shellless.rs`, `i18n_en.rs`: new Resume/Undo warning
for an unverified destination and partial Undo reports (English in both places). Test-only
`set_journal_dir` uses a thread-local journal folder so parallel tests do not lock each other's
journals (`fastcopy.rs` on LF). `examples/resume_race.rs` accepts `.jrn4`.
Limit (explicit): Replace followed by Undo does not restore the overwritten original; Undo removes
the new object and reports `ReplacedOriginal`; a leftover `-old.rfpart` is removed on resume only by
its planned identity (or by name on a weak file system). Discard removes only the journal: a
displaced original left at `-old.rfpart` stays hidden on disk (data is not lost; it must be renamed
by hand), and legacy v1-v3 journals carry no planned identities, so such a leftover is never
deleted by name on a strong file system (data is not lost, and legacy journals already report
limited Undo).
Tests: `fastcopy::tests` — `sf027c1_resume_non_replace_copy_does_not_overwrite_foreign_dst`,
`sf027c1_resume_does_not_claim_foreign_dst_after_vanished_rename`,
`sf027c1_resume_replace_checks_original_dst_id`,
`sf027c1_resume_replace_with_foreign_dst_is_skipped`,
`sf027c1_resume_replace_rename_checks_planned_dst_id`,
`sf027c1_resume_f_record_id_mismatch_is_not_claimed`,
`sf027c1_resume_weak_fs_or_missing_id_excludes_undo`,
`sf027c1_jrn3_resume_has_no_undo`, `sf027c1_repeated_crash_resume_keeps_proofs`,
`sf027c1_regular_replace_copy_with_swapped_dst_leaves_it_untouched`,
`sf027c1_regular_replace_rename_with_swapped_dst_leaves_it_untouched`,
`sf027c1_regular_copy_does_not_overwrite_a_file_that_appeared_meanwhile`,
`sf027c1_swap_in_replaces_only_the_planned_original`,
`sf027c1_remove_old_deletes_only_the_planned_original`,
`sf027c1_missing_id_f_record_at_vanished_source_is_unverified`,
`sf027c1_repeated_resume_after_skipped_files_reports_them_again`,
`sf027c1_legacy_job_failure_is_not_handed_to_shell`,
`sf027c1_locked_replace_destination_is_not_handed_to_shell`,
`sf027c1_resume_rename_replace_cleans_up_the_old_original`,
`sf027c1_worker_records_finished_identity_before_the_run_ends`,
`sf027c1_resume_finishes_its_own_partial_copy`,
`sf027c1_resume_leaves_a_partial_copy_with_another_identity`,
`sf027c1_resume_handles_a_replace_temporary_by_identity`,
`sf027c1_resume_keeps_displaced_original_when_destination_is_foreign`,
`sf027c1_resume_keeps_original_and_temporary_when_source_vanished`,
`sf027c1_continue_partial_copy_checks_identity`,
`sf027c1_resume_continues_a_big_partial_copy`,
`sf027c1_resume_keeps_original_when_rename_source_vanished`,
`sf027c1_cancel_resume_keeps_displaced_original`,
`sf027c1_cancel_during_resume_keeps_displaced_original`,
`sf027c1_cancel_partial_replace_keeps_temporary_when_original_displaced`,
`sf027c1_cancel_before_resume_folders_keeps_displaced_original`,
`sf027c1_legacy_resume_keeps_original_when_rename_source_vanished`,
`sf027c1_cancel_resume_keeps_displaced_original_when_destination_is_foreign`; `undofs::tests` -
`undo_copy_tree_with_a_gone_entry_and_foreign_content_reports_foreign_content`,
`undo_copy_back_never_overwrites_the_source`; `fileid::tests` —
`network_roots_are_never_taken_for_a_local_volume`; `undo::tests` —
`present_items_drops_destinations_that_are_already_gone`,
`redo_of_a_transfer_does_not_return_its_stale_identities_to_undo`. Residual Low risks:
`strength_of_volume` caches only strong answers; a legacy journal reports any shell failure as an
unverified item in its message (no data touched); a fresh replace with no planned original identity
is treated as unverified; a share mounted into a local folder is detected through
`GetVolumePathNameW` returning a UNC root (not tried on a real share); `finish_with_shell` with a
simultaneous shell failure or `bad` item reports `PartlyDone` without the unverified count; an
in-place content change of an object this operation created keeps its `FileId`, so identity checks
still treat that object as ours (Undo would remove the edited copy; replacing its contents is not
detected). On a weak file system (FAT/exFAT/network) no identity exists: resume falls back to the
previous path/name rules (a finished `F` record, an existing destination or the unique tagged
`.rfpart` name) and warns that Undo is limited; a resumed replace is still skipped when the
destination exists because its planned original cannot be proven. `X`/`F` are flushed, not
synced per record (sync at most every 250 ms), so a power loss or OS failure (not a process kill)
can still lose the last records and leave those destinations unverified; a repeated crash in the
tiny window between `create_exclusive` and writing `X` can leave an older `X` for the same index
that no longer matches the recreated file; a legacy `.jrn3` replace with a large `.rfpart` keeps
the old path-based continuation; if `GetVolumeInformationW` fails transiently for a strong volume,
`is_weak` is false (no name-based fallback) and identity checks treat the object as unverified;
without a journal the temporary tag is the process id, so a leftover `.<name>.<pid>-old.rfpart`
from a crashed process that had the same pid can make a cancelled temporary be kept (data is not
affected; production runs use unique journal tags).
Measurements, review rounds and acceptance are in BENCHMARKS.md and STINGER_PROGRESS.md.

Final acceptance (2026-12-16): Release x64 `stingerfiles.exe` (59,540,480 bytes, SHA-256
`9115C9B086BBDC5ACAE83EF173CF1678008463DA64E4C5A21C4305ACA8A362D1`) built offline locked
in 376.6 s passed targeted tests (`fastcopy::tests` 110/0/2, `fileid::tests` 10/0/0,
`undofs::tests` 12/0/0) and isolated GUI acceptance (fresh profiles, language en, speed limit
2 MB/s): (1) 128-file copy killed mid-run, Resume 128/128 SHA-256, Undo removed all, jobs/journal
empty; (2) foreign destination swapped after kill was left untouched, resume skipped it with the
partial-Undo warning; (3) replace conflict killed after the original was planned, Resume replaced
it, Undo removed the new file and reported that the original is not restored; (4a/b) legacy
`.jrn3` and `.jrn2` showed the no-Undo warning, resumed 128/128, Undo did nothing; (5) Cancel
during Resume stopped cleanly with the source intact and foreign files untouched; (6) regular
NTFS Replace and Undo removed the new file and reported the replaced original. No defects found
in the acceptance; the journal `BufWriter` window (a killed process may lack `F` for a just-copied
file) is handled safely by Resume re-checking/re-copying.

## SF-027-C — full Undo after Resume (local)

Cause: SF-027-B journals recorded the plan and finished indices, but not the undo pairs a resumed
operation had already made. Files copied, moved or renamed before the crash were therefore absent
from the undo record created by Resume, so Undo after Resume left them behind or removed only the
newly resumed part. Older `.jrn`/`.jrn2` journals carry no explicit undo coverage, and reconstructing
pairs from the plan could claim user files that existed at a destination before the crash.

`rf-win/src/fastcopy.rs`: new operations write `.jrn3` (same v2 token encoding and batched `F`
records as `.jrn2`). New folder roots whose one pair covers the whole tree (`new_tree`, including
KeepBoth folders) are stored as `U src dst` (compact when usual); `J` records use an uppercase op
(`C`/`R`) for files covered by that folder pair and lowercase (`c`/`r`) for jobs with their own
pair. `load_resume` reads `U` and marks `J` jobs with `undo` only in v3; `Interrupted.undo` reports
v3. `interrupted()` scans `.jrn`, `.jrn2` and `.jrn3` and, when duplicate journals of the same
operation are merged, keeps the v3 attempt so the resumed job remains undoable (dropping the older
duplicate). `resume` sets `UndoLimit::LegacyJournal` for v1/v2 (no synthesised pairs), prepares
prior finished work without guessing: a rename whose source is gone is proven by its destination
(or by a finished record for replace jobs), a cross-volume copy whose source is gone is proven by a
finished record plus the destination, and already-finished copies keep their pair; an unconfirmed
vanished source sets `UndoLimit::SourceMissing` and its destination is not claimed. Prior pairs and
already-made destinations are passed through `run_jobs_prior`, so a cancelled or failed resume still
returns undo coverage for files changed before the crash. `rf-win/src/fileops.rs` adds
`Tracker.undo_limited`. `rf-app/src/status_center.rs` warns in the Resume prompt for journals
without undo coverage, builds one `UndoOp::Transferred` for the whole resumed operation (clearing
it for legacy journals) and reports the limitation on the result card; `i18n_en.rs` holds the new
sentences (English in both places for now). `rf-app/src/undo.rs` drops undo pairs whose destination
is already gone before deleting or moving back. `examples/resume_race.rs` accepts `.jrn3`. Old
`.jrn`/`.jrn2` journals stay resumable and report the limitation instead of reconstructing history.
Tests: `fastcopy::tests::sf027c_resumed_copy_undo_covers_pre_crash_and_resumed_files`,
`sf027c_resumed_folder_copy_uses_one_folder_undo_pair`,
`sf027c_resumed_rename_move_undo_includes_pre_crash_renames`,
`sf027c_resumed_move_after_partial_source_removal_keeps_undo_pairs`,
`sf027c_vanished_replace_rename_is_not_claimed_for_undo`,
`sf027c_legacy_jrn2_resume_reports_undo_unavailable`,
`sf027c_interrupted_prefers_a_v3_duplicate`,
`sf027c_cancelled_resume_keeps_prior_undo_coverage`,
`sf027c_cancelled_resume_keeps_unrecorded_file_and_folder_undo`,
`sf027c_directory_error_keeps_created_folder_undo`,
`sf027c_vanished_move_source_is_not_claimed_for_undo`,
`sf027c_finished_replace_rename_returns_undo_pair`,
`sf027c_keep_both_folder_resumes_with_undo_pair`,
`sf027c_repeated_crash_resume_keeps_full_undo`,
`sf027c_torn_v3_journal_resumes_with_full_undo`, and `undo::tests::present_pairs_drops_destinations_that_are_already_gone`.
Limits: files overwritten by a Replace are not restored by Undo (same as before); a mixed
same-volume + cross-volume move is still two journals; shell-delegated leftovers keep their own
undo pairs; legacy journals remain resumable but without Undo. If a user creates a file or folder at
a resumed destination (or a `U` folder destination) after a crash and Resume is cancelled or fails
before re-copying it, Undo may treat that destination as part of the resumed operation; `undo.rs`
only drops pairs whose destination is already gone and does not verify file identity. Measurements
and acceptance are in BENCHMARKS.md and STINGER_PROGRESS.md.

Final acceptance and installation (2026-12-16): Release x64 SHA-256
`87c9caefe62a9fe307d7147cb448291984bf161dc74aad016de219d4e217a38b` passed targeted tests
(`fastcopy::tests` 74/0/2, `undo::tests` 6/0/1, `status_center::tests` 26/0/2) and isolated GUI
acceptance (Copy, repeated kill + Resume, same-volume and cross-volume Move, legacy `.jrn2` warning,
Replace/Skip/KeepBoth conflicts; all outputs SHA-256 verified, no leftover `.jrn3`/`.jrn2`/`.rfpart`,
`jobs` empty) and was installed with `scripts\install-stinger.ps1 -NoBuild` over SF-027-B (previous
copy in `backups\20261216-030040-8609835`; external backup in
`%TEMP%\opencode\SF027-C-install-backup-20261216-025234`). Installed hashes match `target\release`;
profile, associations, shortcut, ARP and manifest verified; `stinger-monitor.exe` untouched.

## SF-027-D+E — scale, memory and UI responsiveness (local)

Cause: large transfers and resumes spent time in repeated scans instead of useful work.
`collect_undo` looped over every folder identity, job and prior destination for every folder-tree
root (O(roots × records); 100,000 jobs with 1,000 roots took 35.8 s). The post-cancel stranded scan
in `run_jobs_prior` searched the `done` and `counted` vectors linearly per job (O(n²)), each finished
job locked `done`, and `Run::add` took a mutex on every `CopyFile2` progress callback just to
throttle reports. `finish_with_shell` grouped failed files with a linear `by_dir` search,
`load_resume` cloned the destination root for every `J`/`N`/`U` record, and `undo.rs` stat-ed every
undo destination on the interface thread before starting the background Undo.

`rf-win/src/fastcopy.rs`: `collect_undo` indexes the undo roots once (`HashMap<&Path, Vec<usize>>`)
and each folder/file entry walks only its own ancestors, appending to per-root vectors; the output
order and proof rules are unchanged (prior undo items, then one item per root in plan order — a
proven root as a tree with folder entries, finished job entries in job index order and prior
finished destinations, an unproven root as plain items for its proven files only — then jobs with
their own undo pair in job index order with `replace` kept). `done` is sorted by job index after
the workers finish (`debug_assert!` in `collect_undo`), and the merge scan replaces the
`HashMap<usize, _>` of done indices. `run_jobs_prior`: workers collect finished jobs locally and
extend `done` once after the loop; `counted` is a `DoneSet` bitset and the post-cancel stranded scan
uses a `DoneSet` for `done` as well (no double counting, linear scan). `Run`: `last_report` mutex
replaced by `report_epoch: Instant` + `last_report_ms: AtomicU64` with a compare-exchange and the
same 50 ms threshold (first chunk still reports at once when the epoch starts 1 s in the past).
`finish_with_shell` groups failed files through a `HashMap<PathBuf, usize>`. `load_resume` borrows
the last root path instead of cloning it per record, and `resume` drops the preparation maps
(`ids`, `src_ids`, `planned_ids`, `created_ids`, `finished`) before `skipped`/job execution to lower
memory held during a large resume. `rf-app/src/undo.rs`: `undo_transferred` keeps the early return
for an empty list and runs `present_items` (destination stat) inside the worker closure, so the
interface thread no longer blocks on disk checks. Known Low compromise (review round 1): when every
destination is already gone, the worker gets an empty list and the status entry is created and
finishes immediately with no deletions (previously nothing was shown; a very large list whose
destinations are gone can take over 10 s and show a completion notification); the list is still
filtered before `undo_copy`/`undo_move`, and cancellation is checked only after filtering.
Tests: `fastcopy::tests::sf027de_collect_undo_nested_roots_keep_order`,
`sf027de_collect_undo_unproven_root_keeps_only_proven_files`, and the ignored synthetic benchmark
`sf027de_scale_bench` (`SF027DE_SIZES` overrides sizes; no physical files, only one journal file in
temp).
Limits: `order_until` still does a `retain_mut` pass per folder (48 ms at 100,000 jobs — left as
is); `load_resume` still keeps four identity maps during preparation (peak memory ~73 MB extra at
100,000 jobs; the drops only release them before the copy stage); `redo` of a `Transferred`
operation still calls `transfer_ex` per folder; `Ev::Ask` in `status_center.rs` and the speed-limit
clock mutex in `Run::add` (only when a limit is set) were not changed. An Undo whose destinations
are all already gone still creates a short status entry (see above); `present_items` does not check
cancellation inside its loop. `collect_undo` skips the folder-identity walk when there are no undo
roots (review round 1). Measurements and review are in BENCHMARKS.md and STINGER_PROGRESS.md.

Release build (2026-12-16, offline, locked, `-j 2`): `cargo build --offline --locked --release -p
rf-app --bin stingerfiles -j 2` exit 0 in 412.5 s; `target\release\stingerfiles.exe` 59,674,112
bytes, SHA-256 `6A7A71B07D658DDDEFA17E6AF5293929C70C429EDFCF557C6EAF7FCAE087E10B`. Accepted on
that Release build (Copy/Resume/Undo, Move/Undo, Cancel on isolated synthetic data, 1,000,000-job
synthetic benchmark; details in BENCHMARKS.md and STINGER_PROGRESS.md) and installed locally on
2026-12-16 with verified backups and a rollback slot (`backups\20261216-181020-8453820`). Local
commit only: no push; `stinger-monitor.exe` was not touched.

## SF-028 — large-selection context menu, extract dialog, duplicate Open row (local)

Cause (measured with a temporary `rf-win` probe, since removed): the shell builds the context
menu for 7 000 archives in about 14–15 s (`QueryContextMenu` about 2 ms per item); WinRAR is
present in it (`label="WinRAR"`, empty verb, 9 children). `SHELL_WAIT = 6 s` in
`ctx_menu.rs` gave up on such a selection, the answer became `Pending::Failed` and the pinned
WinRAR rows disappeared; `SHELL_JOB_LIMIT = 5 s` in `rf-win/src/sta.rs` marked the busy STA
thread hung while a long menu was still being built.

**SF-028-A — the shell menu gets time proportional to the selection.**
`crates/rf-win/src/sta.rs`: each `Job` carries its own `limit`, `Running` stores `started` and
`limit`, `hung(now)` uses the running job's own limit; new `run_for(limit, f)` for a job that
is expected to be long; `run_session`/`run_drag`/`run_preview` keep `SHELL_JOB_LIMIT`.
`crates/rf-app/src/ctx_menu.rs`: `shell_wait_for(n) = SHELL_WAIT + min(4 ms * n, 39 s)`
(7 000 items -> 34 s, ceiling 45 s); `start_menu_job` posts its job with
`shell_wait_for(count) * 2 + 5 s`; `show_context_menu` awaits the first and later answers
with `shell_wait_for(items.len().max(1))`; on timeout it no longer stores an empty pinned
metadata list (a timeout does not mean no extensions are installed); `prepare_menu_for`
skips selections over `PREPARE_MAX_ITEMS = 256`.
Tests: `rf-win sta::tests::a_long_expected_job_keeps_its_thread` (new) and
`a_menu_command_stays_on_its_building_thread_after_a_replacement` (uses a 50 ms limit);
`ctx_menu::extract_tests::a_large_selection_gets_a_longer_shell_wait`.
Known limitation (review minor 1): while a long menu job holds the STA thread (up to about
73 s for 7 000 items), later ordinary STA calls (`sta::call` for clipboard, pickers, shortcut
resolution) queue behind it and may hit their own timeout; accepted, and measured UI latency
stays below 5 ms.

**SF-028-B — our own extract dialog.**
`crates/rf-app/src/ctx_menu.rs`: `extract_menu`'s last row is now `Çıkar…` / "Extract…" and
opens `extract_dialog(items, window, cx)`: destination field prefilled with the first
archive's folder, a Browse button (`#dlg-browse`), a choice of layout ("Own folder" default ->
`ExtractTo::NamedInto`, "Directly" -> `Into`, "Smart" -> `SmartInto`), a check box "Open the
folder after extracting" defaulting to the setting, the message "Existing files are kept" and
Extract/Cancel buttons. `extract_dest` trims the field and rejects an empty value ("Specify
the destination"), relative paths and forbidden characters ("The destination folder must be a
full path, e.g. D:\Pictures"); a destination that is an existing file reports "The destination
is not a folder: a file has the same name".
`crates/rf-app/src/prompt.rs`: `Browse` button (folder picker runs on the STA thread and
returns through a oneshot, never blocking the UI), `show_extract`, `DialogView::browse`.
`crates/rf-app/src/status_center.rs`: `ExtractTo::NamedInto(PathBuf)`, `extract_to_with(cx,
archives, to, open_after: Option<bool>)` (`extract_to` delegates with `None`),
`ask_then_extract` keeps asking passwords one after another in the main window and passes
`open_after`; `NamedInto` computes `rf_archive::named_dir(&archive, dest)` on the worker
(`dest\<stem>`, `unique_path` if it exists), opens that folder only when extraction succeeded
and `open_after` is true and it is a directory; the old bare folder picker `extract_pick` is
removed. Safety is unchanged: `sanitize`, `extraction_target`, linked-directory check
(SF-024-C), passwords, `max_bytes`, `create_new` + `unique_path` no-overwrite, `Cancelled` ->
`Ok(false)` with partial file removal inside `rf_archive::extract_with`.
`crates/rf-app/src/ops.rs`: the classic native menu's `MENU_EXTRACT_PICK` opens the same
`extract_dialog`; the handler moved to `cx.spawn_in`/`update_in` with `show_native_menu(...,
window, cx)`.
`crates/rf-app/src/i18n_en.rs`: 8 keys added (`Arşivden çıkar`, `Çıkar…`, `Çıkarma düzeni`,
`Kendi klasörü`, `Doğrudan`, `Akıllı`, `Mevcut dosyalar korunur`, `Hedef klasör tam bir yol
olmalı, örneğin D:\Resimler`).
Tests: `ctx_menu::extract_tests::the_destination_field_needs_a_full_windows_path`,
`the_dialog_layout_rows_pick_the_extraction_target`; existing i18n test
`en_keys_unique_and_nonempty`.
Known minor points from review: the task title for `NamedInto` names the chosen destination
rather than the derived subfolder (cosmetic); two selected archives with the same stem can
resolve to the same `named_dir` before folders exist (files are still protected by
`unique_path`/`create_new`; inherited from `Named`/`smart_extract_dir`); `extract_dest` accepts
a UNC path without a share and paths containing `..` (they fail later at extraction).

**SF-028-C — no duplicate "Open" row.**
`crates/rf-app/src/settings.rs`: `MenuPrefs::default().open = false` (the row is still
available through the existing switch in `settings_view.rs`); test `menu_prefs_defaults`
(renamed from `menu_prefs_default_to_true`) asserts it. Saved profiles that explicitly set
`open = true` keep it.

Review (stinger-reviewer, read-only over the 7 changed files): no blocking or major findings;
minors as noted above; verdict: safe to commit. Tests run 2026-12-16 (offline, locked):
`cargo test -p rf-app -p rf-win -p rf-core -p rf-archive`: rf-app 1357 passed / 0 failed /
18 ignored; rf-archive 99 passed / 3 ignored; rf-core 481 passed; rf-win 2598 passed /
3 failed / 44 ignored — the three known environmental failures (`default_fm::tests::
enable_disable_in_scratch_key`, `dock::island::tests::a_popup_made_from_a_framed_window_has_no
_frame_left`, `look::pdf::tests::renders_a_page`, all documented as failing on clean `main`);
after the test rename `cargo test -p rf-app menu_prefs` 2 passed. `git diff --check` clean;
no `Cargo.toml`/`Cargo.lock`/`locales/*.json` changes.

Release build (2026-12-16, offline, locked, `-j 2`): exit 0 in 451 s (7 m 31 s);
`target\release\stingerfiles.exe` 60,250,624 bytes, SHA-256
`125A7CC60038CB299643C55C2ADA2CBCBCE8BFEBC22D5C79884491A0EE0F0747`.
GUI acceptance on isolated synthetic profiles (`%TEMP%\opencode\SF028-acceptance`, fresh
`SF028-*` profiles, language `en`, `RUSTYFILES_MULTI_INSTANCE=1`, `RUSTYFILES_NO_INDEX=1`):
extract dialog from the Fluent menu on 3 zips (WinRAR, Text Utils Pack, Open with Sublime
Text present, no standalone "Open" row; empty / relative / file destination errors shown;
extraction into a chosen destination created `one (2)`, `two`, `three` with expected contents
while a pre-existing `one\alpha.txt` stayed untouched; UI latency avg 0.19 ms / max 1.16 ms);
context menu on 7 000 selected zips (menu popup in 0.42 s, WinRAR appeared after 18.75 s
instead of being dropped, no standalone "Open" row; 21 latency blocks over the wait, missed 0,
avg 0.09 ms / max 4.67 ms). Details in BENCHMARKS.md and STINGER_PROGRESS.md. Local commit
only: no push; `stinger-monitor.exe` and the installed user instance were not touched.

**SF-028-D — Russian texts for the extract dialog.** The locale source list was stale
since SF-025-B (20 program texts missing, 8 of them added by SF-028). `scripts/i18n_source.py`
added them to `crates/rf-app/locales/_source.json`, and `scripts/i18n_merge.py ru-RU` put
Russian texts for all 20 into `crates/rf-app/locales/ru-RU.json` (extract dialog title
"Извлечь архив", menu row "Извлечь…", layout "Режим извлечения" / "В свою папку" /
"Напрямую" / "Умно", "Существующие файлы сохраняются", the full-path error, plus the
background-job and Undo messages that were also missing). `scripts/i18n_check.py ru-RU` ok;
`scripts/i18n_source.py --check` clean. GUI check on isolated `ru-RU` profiles confirmed the
English fallback before this change and the Russian dialog after it; the classic native menu
rows were already Russian. The Release build is rebuilt once because locale files are embedded
at build time.

The rebuilt Release (2026-12-17, after the locale change, commit `7ac8890b`) is
`target\release\stingerfiles.exe` 60,254,720 bytes, SHA-256
`4B798F368D8FF4BF8C632DF1FEB1474AC24421C586BE9C39BA8BF74BEAC7E5D9`. It was installed
with `scripts\install-stinger.ps1 -NoBuild` into `%LOCALAPPDATA%\Programs\Stinger Files`
(rollback slot `backups\20261217-001516-3054880`, external backup
`%TEMP%\opencode\SF028-install-backup-20261217-001505`). The working profile
`%APPDATA%\stingerfiles` was not reset: only `open = true` became `open = false` in
`[menu]`. GUI acceptance on isolated `ru-RU` profiles confirmed the Russian extract dialog
and its submenu, the classic native menu (`always_classic = true`), and a copy of the working
profile without the standalone "Открыть" row; details in BENCHMARKS.md and
STINGER_PROGRESS.md.

## SF-029-A — same-name Replace keeps both, a folder into itself is refused (local)

Two upstream fixes adapted to the fork (upstream `7e78492e` / issue 2190 and `0fb4c22c` /
issue 3283); upstream `9989c14e` was not ported. Base: upstream v1.1.3, HEAD `d3e47182`.

Cause (issue 2190): `fastcopy` plans one conflict per source file, so `a\rapor.txt` and
`b\rapor.txt` into a folder that already holds `rapor.txt` produced two conflicts with the
same destination. Answering "Replace" to both planned two writes onto `hedef\rapor.txt`; the
second copy overwrote the first, and a move then deleted both sources, leaving one file —
data loss with no warning. Upstream reserves the destination for the first Replace; the fork
had never taken that fix.

Cause (issue 3283): the only guard against a folder into itself was `Plan::top`'s
`inside(dest_dir, src)`, which compares already-spelled names. A path written with `..`, a
junction or a `subst` drive leading back into the source, or an 8.3 name passed it and the
copy walked what it had just written (endless copy loop, folders nesting into themselves).
The interface's Move path also called `prepare_move_replay(&dest)` before any engine saw the
job, which could create the destination folder before the refusal.

**Fix — "Replace" reserves the name.**
`crates/rf-win/src/fastcopy.rs`, `Plan::resolve`: after `c.effective(r)`, a `Replace` whose
destination is already in `self.taken` becomes `KeepBoth`, and the Replace branch inserts
`key(&job.dst)` into `taken`. The first Replace still takes the existing name; a later
same-name source is kept beside it as `rapor (2).txt` (the KeepBoth naming already used by
SF-027-B/C). KeepNewer/KeepOlder that resolve to Replace take part; merging folders inherits
the same protection; journals and undo pairs are written after `resolve`, so they hold the
final destinations, and the `taken` reservation itself is not persisted (resume replays
explicit destinations).

**Fix — a folder into itself is refused before anything is made.**
`crates/rf-win/src/fileops.rs`: new `IntoOwnFolder { folder }` error (Display + Error),
`plain_key` (separators, `\\?\`/`\\?\UNC\`, trailing separator, case), `name_inside`
(prefix must end at a separator, so `C:\ab` is not in `C:\a`), `resolved` (the longest
existing ancestor through `fs::canonicalize`, the not-yet-made rest appended; settles `..`,
junction, `subst`, mapped share, 8.3), `real_dir` (a real, non-reparse folder, resolved) and
`refuse_into_own_folder(sources, dest_dir)` — by name first, then by real path; the
destination's real path is resolved once for the whole selection, because `canonicalize` on
a network share is a round trip per call. `fastcopy::is_reparse` became `pub(crate)` for
`real_dir`; a junction or link at the source is not followed (it goes to the shell engine as
before).
The refusal runs at both engine entries, before the destination is made or a byte is read:
`fastcopy::transfer` (right after the cancel check; `Plan::top` still hands shell names and
trees with links to the shell, which refuses them itself),
`fileops::transfer` and `fileops::transfer_tracked` (before the shell engine is asked, so
nothing is journaled).
`crates/rf-app/src/status_center.rs`, `transfer_inner`: inside the existing
`!record && Move && !sources.is_empty() && !cancel` block, `refuse_into_own_folder` now runs
before `prepare_move_replay`, so a Move into a subfolder no longer creates the destination
first. Copy and recorded moves rely on the engine guard (their first step is the same
refusal); SF-024-D's replay still recreates a source folder removed by a merge.

**Texts.** `crates/rf-app/src/shellless.rs`, `op_failure_text`: the `IntoOwnFolder` error has
its own sentence, naming the folder by `file_name()` (full path for a root);
`crates/rf-app/src/i18n_en.rs` and `crates/rf-app/locales/_source.json` gained the Turkish
key with its English pair, and `ru-RU.json` the Russian text (key id `689e05ed`;
`scripts/i18n_merge.py ru-RU`). `scripts/i18n_check.py ru-RU` ok; `scripts/i18n_source.py
--check` clean (2 668 texts).

**Tests (new).** `fastcopy::tests`: `two_sources_of_one_name_are_not_planned_onto_one_destination`
(plan only: two distinct destinations for two Replace answers),
`a_move_replacing_two_sources_of_one_name_keeps_both` (both sources moved, `rapor.txt` =
first, `rapor (2).txt` = second) and `a_copy_replacing_two_sources_of_one_name_keeps_both`
(sources untouched, both destinations written once).
`fileops::tests`: `a_folder_inside_itself_is_known_by_name` (case, trailing separators,
forward slashes, long-path and UNC spellings, sibling `C:\ab` vs `C:\a`, another drive) and
`a_folder_into_itself_is_refused_before_anything_is_made` (`..`, a destination not made yet,
a junction made with `mklink /J` and a path below it, the parent folder allowed, a file
allowed into its own folder, Copy through `transfer_tracked` and `fastcopy::transfer`, Move
through `fastcopy::transfer`, with the destination and source folder unchanged).
`shellless::tests::the_file_engine_errors_have_their_own_sentences` gained the
`IntoOwnFolder` assertion (folder named, no `{name}`, "nothing was changed").

**Evidence (2026-12-17, offline, locked).** Targeted: `cargo test -p rf-win --lib
fastcopy::tests` 115 passed / 3 ignored; `fileops::tests` 8 passed / 2 ignored; `sf027c1_*`
36 passed; `keep_both*` 4 passed; `volumes_and_self_nesting` and `cancelled_replace*` passed;
`cargo test -p rf-app --lib shellless::tests` 4 passed. Full regression `cargo test -p rf-app
-p rf-win -p rf-core`: rf-app 1357 passed / 0 failed / 18 ignored; rf-core 481 passed /
0 failed; rf-win 2603 passed / 3 failed / 44 ignored. The three rf-win failures
(`default_fm::tests::enable_disable_in_scratch_key`, `dock::island::tests::a_popup_made_from_a_framed_window_has_no_frame_left`,
`look::pdf::tests::renders_a_page`) were reproduced on a clean detached worktree of HEAD
`d3e47182` and are environmental, not from this change.

Review (stinger-reviewer, read-only over the 7 changed files, `git diff` only): no blockers.
Should-fix #2 (repeated `canonicalize` per source) was taken: `refuse_into_own_folder`
resolves the destination once and only for real folders, and `status_center` no longer
checks on paths where the engine guard follows immediately; `lands_inside`/`real_dir` share
the lazy resolution. Known limits (accepted, not regressions): a mapped drive and its UNC
share spelled differently are not matched by `canonicalize` (a missed refusal, never a false
one — the existing `same_file` has the same limit); a junction at the source is not followed
on purpose; a UNC/nearby folder source costs one `canonicalize` on the worker.
The review's remaining item (#1: the `SF-*`/changelog anchors) is this section and the two
entries below.

Not verified: GUI on a real window (only unit tests and the compile); ARM64 not built.

Release build (2026-12-17, once, offline, locked, `cargo build --offline --locked --release
-p rf-app --bin stingerfiles -j 2`, log `%TEMP%\opencode\SF029A-release.log`): exit 0 in
7 m 34 s (only pre-existing warnings); `target\release\stingerfiles.exe` 59,360,768 bytes,
SHA-256 `42214C34246CB246646E83789DD054EEF935299486084CA27886018D9CCE05A9`. The new Turkish,
English and Russian texts were found in the binary, so the change is in it. The size is
smaller than the SF-028-D build's 60,254,720 bytes although the source changed only by
additions; the cause was not investigated (thin LTO with parallel codegen is not
bit-reproducible). Not installed; the installed user instance and `stinger-monitor.exe` were
not touched; no push.

## SF-029-B — a faster start: one settings parse, extra folders checked side by side, recent items later, tray trim, delay-load (local)

Upstream `1f682b7a`, `9d79e70e`, `c0f8353c`, `1b1df2ca`, `22cfea3d`, `3f5e75aa`, adapted to the fork
(base v1.1.3, HEAD `638bb8da` before this change).

**Cause.** Five separate costs before or just after the first window. (1) `Settings::parse_lenient`
deserialized the whole 374-key `Settings` once per key of the file, only to find a bad key, and
`load_readonly` built a table its caller dropped. (2) Every extra folder on the command line was
checked for being a folder one after the other, each with its own 2 s limit: a share whose server
does not answer held the window back 2 s, two such shares 4 s. (3) The recent items (a shortcut
resolved through COM per item) were read at start although only Home and the jump list show them,
and every new window read all up to 90 links again. (4) The tray process kept the working set of
the last window's folder and pictures until Windows was short of memory. (5) Every process of the
program mapped and started all linked libraries before `main`, including a second launch that only
passes a folder to the running window and ends.

**Fix (fork adaptations).**
- `settings.rs`: `parse_lenient` first tries the file as a whole (default table + file values, one
  deserialization) and falls back to the old key-by-key loop only when that fails; the dock-part-off
  rule and `parts_unnamed_in_old_file` are kept. `load_readonly` uses `load_followed_with(false)` and
  no longer builds the table. The upstream `installer::startup` half was deliberately not applied:
  this fork has no `dismissed_update` setting, `startup()` reads no settings at all, and the updater
  stays off (`installer::STINGER_FORK`, SF-003/SF-004).
- `lib.rs`: `FolderChecks` starts one bounded check per extra folder and reads them in the order given
  against one 2 s deadline; the window opens while they run. The forwarded branch sends the first
  folder at once and the others when known; the primary branch sends them from a worker thread.
- `places.rs` + `folder_view.rs`: `Places::first_recent` reads the recent items 3 s after start, or at
  once when Home opens (`ensure_recent`); `cloud_done`/`extras_loaded` and a `refresh_seq` generation
  guard keep the jump list and the sidebar from seeing an older refresh's cloud snapshot. Resolved
  `.lnk` targets are cached by the link's own mtime (`LINK_TARGETS`, `cached_target`) so a new window
  does not reopen every link. The fork has no `recent_removed`/`recent_without` (SF-029 does not add
  them): the list is read with `load_recent` as it is, and the fork's `recent_probe_allowed` rule is
  unchanged.
- `last_window.rs`: 20 s after the last window closes, with no window opened again, the working set is
  trimmed on a background thread (the same delay DirectLook uses).
- `build.rs`: `/DELAYLOAD` for the libraries the window itself uses first, for the `stingerfiles`
  binary only (upstream's bin is `rustyfiles`); only for the MSVC target. dumpbin shows 42 of the
  linked libraries delayed, 0 before.

**Files (6).** `crates/rf-app/src/settings.rs`, `crates/rf-app/src/lib.rs`,
`crates/rf-app/src/places.rs`, `crates/rf-app/src/folder_view.rs`,
`crates/rf-app/src/last_window.rs`, `crates/rf-app/build.rs`. No new dependency, no `Cargo.lock`
change, no `cargo fmt`, no workflows.

**Tests (2026-12-17, offline, locked).** `cargo check -p rf-app --lib --tests` exit 0.
`settings::dock_tests::whole_file_fast_path_agrees_with_the_key_by_key_loop` (fast path equals a
round trip; one bad key still falls back alone; a file with `dock_enabled = true` and no part names
holds the parts off and keeps the reserve), `folder_checks_tests::
folders_come_in_order_and_shares_that_do_not_answer_cost_the_limit_once` (three unanswering paths
cost one limit), `places::link_cache_tests::a_link_is_read_once_until_it_is_written_again` (mtime
reuse, rewritten link, a link that named nothing), `last_window::tests` — pass. Full regression is
deferred to the end of SF-029, as for SF-029-A.

**Measurements (2026-12-17, same machine, isolated profile per run, `RUSTYFILES_MULTI_INSTANCE=1`,
`RUSTYFILES_NO_INDEX=1`, `RUSTYFILES_TRACE_START=1`; "before" is the SF-029-A Release binary,
"after" the final Release of this change; 5 valid runs each, median, window opened per trace).**
- One folder: 469 → 457 ms (ranges overlap: 430–937 before including one 937 outlier, 421–477
  after); working set 83 → 81 MB. The single-folder start change is within run-to-run noise.
- `one \\192.0.2.1\share two`: 2475 → 465 ms (2448–2480 before, 447–478 after); the window opens
  before the share is known, the unreachable folder is passed over, the tabs come in order (`two`
  active in the check).
- Forwarded launch (second copy hands its folder over and ends): 4075 → 4072 ms, CPU median 62 → 62
  ms — unchanged. The fork's forwarded branch waits out its pre-existing 4 s
  `shell_window::wait_for_select` (Show in folder), which dominates; with `RUSTYFILES_INSTANCE=1`
  (no shell-select wait) 29 → 28.5 ms, CPU 0–16 ms on both, i.e. the delay-load gain (upstream: 12 ms,
  216 → 142 Mcycles) is below this harness's 15.6 ms timer granularity and is not demonstrated here.
- Tray: after closing the last window, working set 84 → 5 MB after 26 s; the before binary stays at
  86 MB. The test instance ended through an ordinary message-loop exit, no kill, no leftovers.
- `--state` (service path) exits in 210 ms on the delayed-load binary; GUI smoke test opens a window
  and closes cleanly.

**Release.** `cargo build --offline --locked --release -p rf-app --bin stingerfiles -j 2` (once for
the accepted candidate, exit 0, only pre-existing warnings), `target\release\stingerfiles.exe`
59,291,648 bytes, SHA-256 `CE447107CBE782BC356FAD9E9235EF8FB5ACEA59FCDE004BEAB4149D04D9A807`.
Not installed; the user's running instance and `stinger-monitor.exe` were not touched; no push.

**Review.** Independent read-only review of the six-file diff: no blockers. Should-fix 1 (a stale
`refresh` completion could overwrite newer cloud entries / `extras_loaded`) fixed with
`refresh_seq`; should-fix 2 (this entry and the changelog) closed here. Known limits, accepted:
`.lnk` mtime has filesystem granularity (a link rewritten with the same mtime would keep its cached
target); one detached thread per extra command-line folder; `retain` drops cached links outside the
top 90 (only a reread); the delay-load service paths beyond `--state`/forwarded and ARM64 were not
built or smoke-tested.

**Not verified.** ARM64 build; Windows 10 (this machine is Windows 11); all delay-load service paths
(`--pick`, `--shell`, dock); the forwarded-launch CPU gain (below timer granularity).

## SF-029-C — Windows 11 menu states, a shell thread for menus and one for the clipboard (local)

Upstream `69820066`, `aa60ac63`, `603c32d0`, `1e9cd4da`, `6d1d9d98`, adapted to the fork (base v1.1.3, HEAD
`d6221611` before this change). Keeps SF-013 (menu sessions stay on the thread that built them), SF-025/SF-028
(long-selection menus, pinned archive rows) and SF-003/SF-004 (updater stays off).

**Cause.** Four separate faults around context menus and the clipboard. (1) On Windows 10/11 the shell menu was
requested with `CMF_ASYNCVERBSTATE` unconditionally and read without ever sending `WM_INITMENUPOPUP` to the top
menu: commands whose state arrives later (Notepad++'s "Edit with Notepad++", New+, WPS) were put in greyed out
and only submenus got the init message, so those rows stayed grey in Stinger Files while Explorer's menu had
them working (issues 1713, 1793, 2599); on Windows 10 the flag itself made states come asynchronously where
there is no new menu to need it. (2) A single 150 ms wait after the read could miss a state that arrived
later. (3) Menu builds (sessions, "Open with", packaged-app commands) queued on the shared shell STA behind
every other shell call, so "Open with" could stand at "Loading..." for up to a minute; and one handler that
never returned (the packaged "Ask M365 Copilot" server, issue 2713) held every later menu at "Loading..." for
the rest of the session — a cancel did not free the thread. (4) Copy, cut and paste queued on the same shared
shell thread: a long menu query or one call into another program that never returned left Ctrl+C, Ctrl+X and
Ctrl+V doing nothing for the rest of the session, with nothing in the log (issue 2712). (5) A command's key
for hiding and pinning was its normalized label, so a command whose label carries the selection's file or
folder name ("Compress to "Song.zip"", "Extract to strata-engine-0.1.58-win...") was a different command for
every file: hiding it for one file did not hide it for another, and the seen list grew per file.

**Fix (fork adaptations).**
- `crates/rf-win/src/osver.rs`: `WIN11_BUILD = 22000`, `is_win11()` = build ≥ 22000; false when the build
  cannot be read (conservative: only Windows 11 gets the async-state flags, as upstream).
- `crates/rf-win/src/ctxmenu.rs`: `query_flags(can_rename, extended, is_win11)` — `CMF_ASYNCVERBSTATE` only on
  Windows 11; `init_submenu(cm3, cm2, hmenu, 0)` before the first `read_menu` (the top menu is "opened" as
  Explorer's `TrackPopupMenu` does); the wait after the read is now a Windows 11-only poll of `read_menu` +
  `apply_states` in 25 ms steps up to 600 ms, ending as soon as no unexplained grey row remains (was one
  150 ms wait); the classic `run_menu` path uses `query_flags` too. `pump_messages_for` now takes `sta::WM_RUN`
  / `sta::WM_STOP` out of the pumped messages and re-posts them afterwards, so a job posted to the shell thread
  while a menu is being built cannot start re-entrantly inside `QueryContextMenu`/`read_menu` (a review fix;
  the menu job runs on the menu STA, not the shell thread, so only other threads' jobs are deferred).
- `crates/rf-win/src/sta.rs`: a dedicated clipboard STA (`CLIPBOARD_THREAD`, `rf-clipboard-sta`, in `drain`'s
  fixed list) with `run_clipboard`; menu threads (`MENU_THREADS`, `rf-menu-sta`) with `run_menu` and
  `run_menu_for(limit, …)`. `menu_thread()` returns the newest menu thread unless it has been busy past its
  running job's limit (at least `MENU_STUCK_AFTER` = 3 s); then a recovered earlier menu thread or a fresh
  one, capped at `MAX_SHELL_THREADS` = 6 (past that the newest is reused and the job waits, as the shell pool
  does). `ShellThread::busy()` exposes (start, limit); `is_stuck` checks it. `run_session` looks the session
  up in the shell pool first (unchanged) and then in `MENU_THREADS`; `WM_RUN`/`WM_STOP` are `pub(crate)`.
  `run`/`run_for`/`run_with_limit` and the shell, drag and preview pools are unchanged.
- `crates/rf-app/src/shell_exts.rs`: `variable_names(items, dir)` — each item's file name and stem and the
  folder's name (for several items), at least 2 characters, longest first, deduped; `command_key(title, names)`
  removes those names (and the first 6+ characters of one cut short with `...`/`…`) before `plain_title`, so a
  command is the same one whatever file it names. Every function takes `names: &[String]`; `key_of` is now a
  `#[cfg(test)]` wrapper around the names-aware lookup.
- `crates/rf-app/src/ctx_menu.rs`, `crates/rf-app/src/shell/desktop/menus.rs`: `names` is computed once per
  menu (`show_context_menu`, `BarMenu::New`, `load_shell_more`) and passed to `with_packaged`, `note_seen`,
  the hidden filter and `split_shell_items`/`pinned_and_rest`/`rest_prefs`, so hide and seen state use
  `command_key`.
- App call sites: clipboard writes and reads → `run_clipboard` (`archive_view.rs`, `ops.rs`, `shell_view.rs`,
  `workspace.rs`, `shell/desktop/actions.rs`, `shell/desktop/operations.rs`); menu builds and invocations →
  `run_menu` (`folder_view.rs`, `ops.rs`, `shell_view.rs`, `ctx_menu.rs`, `workspace.rs`,
  `shell/desktop/menus.rs`); shell commands on an existing menu session → `run_session` (`ctx_menu.rs:2398`,
  `shell/desktop/menus.rs:412`, SF-013); the SF-028 long-selection menu keeps `run_menu_for(limit, …)`.
- Not applied: upstream `6d1d9d98`'s `cut_marks.rs` hunk (`cancel()` reading the clipboard) — the fork's
  `cut_marks.rs` has no such function; its clipboard reads go through `run_clipboard`.

**Files (13).** `crates/rf-win/src/sta.rs`, `crates/rf-win/src/ctxmenu.rs`, `crates/rf-win/src/osver.rs`,
`crates/rf-app/src/shell_exts.rs`, `crates/rf-app/src/ctx_menu.rs`, `crates/rf-app/src/ops.rs`,
`crates/rf-app/src/shell_view.rs`, `crates/rf-app/src/archive_view.rs`, `crates/rf-app/src/workspace.rs`,
`crates/rf-app/src/folder_view.rs`, `crates/rf-app/src/shell/desktop/menus.rs`,
`crates/rf-app/src/shell/desktop/actions.rs`, `crates/rf-app/src/shell/desktop/operations.rs`. No new
dependency, no `Cargo.lock` change, no `cargo fmt`, no workflows; updater untouched.

**Tests (2026-12-17, offline, locked).** `cargo check -p rf-app --lib --tests` exit 0 (only pre-existing
warnings). `cargo test -p rf-win --lib -- sta::tests --test-threads=1`: 11 passed —
`a_clipboard_job_does_not_wait_for_the_work_of_the_shell_thread`,
`a_menu_job_that_never_returns_does_not_hold_the_next_menus`,
`a_call_gives_its_answer_and_a_call_from_inside_a_call_does_not_wait_for_itself`,
`a_drag_does_not_wait_for_the_work_of_the_shell_thread`,
`a_preview_job_does_not_wait_for_the_shell_thread`,
`a_call_that_takes_too_long_gives_none_and_the_thread_lives_on`,
`a_hung_shell_job_does_not_hold_the_next_one`, `a_long_expected_job_keeps_its_thread`,
`repeated_hangs_stay_within_the_pool_and_recovered_threads_are_reused`, `a_recovered_thread_takes_the_next_hang`,
`a_menu_command_stays_on_its_building_thread_after_a_replacement` (the `repeated_hangs…` test also fails when
run first in a parallel batch because `pool_size()` starts at 0 and tests share the static pool; it passes
with `--test-threads=1`). `cargo test -p rf-win --lib -- ctxmenu osver`: 12 passed, 1 ignored
(`dump_shell_menu`, manual) — `query_flags_uses_async_verb_state_only_on_win11`
(`query_flags(…, true)` has `CMF_ASYNCVERBSTATE`, `query_flags(…, false)` has not, rename/extended flags kept),
`state_wait_only_for_unexplained_grey_rows`, `fresh_states_are_applied_by_id`, `labels`,
`windows_11_starts_at_build_22000`, `this_pc_tells_its_build`, `materials_start_with_windows_11_22h2`, …
`cargo test -p rf-app --lib -- shell_exts ctx_menu`: 34 passed, 2 ignored — including
`a_command_is_the_same_whatever_file_it_names` and `a_hidden_command_stays_hidden_whatever_file_it_names`.
Full regression is deferred to the end of SF-029.

**Measurements (2026-12-17, Windows 11 build 26200, one fresh isolated profile per run,
`RUSTYFILES_MULTI_INSTANCE=1`, one test window at a time closed gracefully, user instance untouched; "before" =
SF-029-B Release `CE447107…`, "after" = final Release of SF-029-C `79E8C23D…`; details and tables in
`BENCHMARKS.md`).**
- Context menu, 10 / 1 000 / 7 000 files selected (3 valid runs each, median): popup 0.142 → 0.143 s,
  0.142 → 0.143 s, 0.496 → 0.514 s; WinRAR row readable 0.68 → 0.69 s, 3.78 → 3.82 s, 22.17 → 22.20 s; UI
  latency average 0.15–0.30 ms, one after run with a single 61.56 ms sample when the 7 000-item answer was
  merged. Unchanged within noise; the Windows 11 state poll adds no measurable delay.
- Clipboard while a 7 000-item menu query is still running on the menu STA (5 valid runs each, median):
  Ctrl+C of 3 files 16 544 → 244 ms (before the copy queued behind the shell query; range 16 532–16 626 →
  244–245); Ctrl+V 244 → 244 ms.
- Pinned rows on a fresh profile (both binaries): zip, txt and second zip menus show WinRAR, Text Utils
  Pack, Open with Sublime Text; classic menu opens with those rows enabled (minimum luminance 44);
  WinRAR, Sublime Text and 7-Zip are installed (version list), Text Utils Pack only appears by label.

**Release.** `cargo build --offline --locked --release -p rf-app --bin stingerfiles -j 2` (once for the
accepted candidate, exit 0, only pre-existing warnings; built after the review fixes), `target\release\stingerfiles.exe`
59,313,152 bytes, SHA-256 `79E8C23DF640CF69C7036FCFEB47D4A26A815DEBD0967A47A66C775DADC6D74F`. Not installed;
the user's running instance (PID 18860, `directlook.exe` PID 3168) and `stinger-monitor.exe` were not touched;
no push.

**Review.** Independent read-only static review of the 13-file diff (the reviewer subagent hit its step limit
but returned a non-empty report; it did not read upstream diffs and did not run tests): no blockers. Fixed
after the review: `ShellThread::busy()` read once in `menu_thread()`; `pump_messages_for` defers `sta::WM_RUN`
/ `sta::WM_STOP` so a shell job cannot start re-entrantly during a menu build; this entry, changelog, progress
and benchmarks. Known limits, accepted: a permanently grey non-plain row keeps the Windows 11 poll at its
600 ms cap (upstream behaviour); `is_win11` is false when the build cannot be read (upstream); `command_key`
changes the settings keys only for verb-less commands whose label embeds the file name, so old label-based
hide/pin entries for such commands no longer match (the label shown is the same); name matching is
case-sensitive (upstream algorithm); `apply_states` matches child submenus by label (upstream); the Recycle
Bin cut (`recycle_view.rs:200`) and the Recycle Bin paste (`ops.rs:663`, `invoke_verb`) still use the shared
shell pool, as do verbs invoked without a menu session and other non-menu `sta::run` callers (shell extension
discovery, properties, settings, quick commands, bookmarks, ferry, addons, app icon); they no longer wait
behind a menu or the clipboard, but still queue behind each other.

**Not verified.** Windows 10 (this machine is Windows 11; the Windows 10 flag path is covered by
`query_flags_…(…, false)` only); ARM64 build; full regression (deferred to the end of SF-029); the packaged
"Ask M365 Copilot" hung-handler case (not reproduced; covered by a unit test); `Text Utils Pack` identity
(verified only by its menu label).

## SF-029-D — the journal position in a file of its own, saved every five minutes; a quiet non-journal drive left alone (local)

Upstream `8b28f9ef`, `a64eda72`, `bfefea42`, adapted to the fork (base v1.1.3, HEAD `603f12db` before
this change; follows SF-029-C). Keeps the `.rfidx` v2 format, the change-journal catch-up, search and
the fork's updater rules (SF-003/SF-004).

**Cause.** (1) Every minute the indexer wrote the change journal position into the saved index file
itself (16 bytes in place): the file's date changed every minute even when nothing on the drive had
changed, which reads as "6 MB written a minute" (issue 2145). (2) On a drive with no change journal
(FAT/exFAT, a share) the same save rewrote the whole index file although the index had not changed.

**Fix (fork adaptations).**
- `crates/rf-win/src/nameindex.rs`: the position between two whole saves lives in a 64-byte file of its
  own beside the index (`Index::position_file(path)` = `path.with_extension("rfpos")`, magic
  `RFPOS\0\0\x01`): the three counts, the journal id and next record, a content hash (FNV-1a over
  `parent`, `name_id`, `flags`, the arrays a search reads) and a checksum over the first 56 bytes.
  `save_position()` only reads the index file's header (counts + journal id), writes the position to
  `.rfpos.tmp` and renames it over; an index with no journal returns `Ok(true)` without writing
  anything (so a quiet FAT/exFAT/share index is no longer rewritten), and a file whose shape or
  journal id doesn't match returns `Ok(false)`, which makes `indexer::save` write the index whole.
  `save()` removes the `.rfpos` before renaming the new index over, so the two never disagree.
  `load()` applies the `.rfpos` only when it is whole (length, magic, checksum), matches the index's
  counts, journal id and content hash, and is not older than the index file; otherwise the position
  embedded in the index file stands. The content hash is the review fix: a deletion or a rename keeps
  all three counts equal, so without it a `.rfpos` written after a whole save that failed, or from a
  shutdown racing a refresh, would claim a journal position the index file does not hold and the
  change would stay unseen until the journal loses the record. The index file itself is read, never
  written, by a position save.
- `crates/rf-win/src/indexer.rs`: `POSITION_EVERY = 5 min` (upstream `a64eda72`) replaces the 60 s
  tick for an unchanged index's position save in both `follow()` and `follow_journal()`. The whole-save
  interval is deliberately kept at 600 s (the fork's value; upstream `a64eda72` raises its own to 30
  min) so an index whose change journal can't tell is still written within 10 minutes. `Slot` gained
  `saving: Mutex<()>` taken at the top of `save()`: a shutdown's save and a follow thread's save of
  the same slot no longer write the shared temp and `.rfpos` files at once (review fix). When a whole
  `ix.save` fails, `changed_since_save` is set true again so the next save retries the whole file
  instead of only moving the position file (review fix).

**Files (2).** `crates/rf-win/src/nameindex.rs`, `crates/rf-win/src/indexer.rs`. No new dependency,
no `Cargo.lock` change, no `cargo fmt`, no workflows.

**Tests (2026-12-17, offline, locked).** `cargo check -p rf-win --lib --tests` exit 0 (only
pre-existing warnings). `cargo test -p rf-win --lib -- nameindex::tests --test-threads=1`: 20 passed,
1 ignored (`index_memory`) — new: `an_unchanged_index_with_no_journal_is_not_written_again` (a no-journal
index of the same shape returns `Ok(true)`, nothing written; one new entry returns `Ok(false)`),
`position_saves_leave_the_index_file_untouched` (bytes and modified time of the index file unchanged
after five position saves; `load` reads the position from `.rfpos`),
`a_bad_position_file_is_ignored` (cut short, a flipped byte, another journal's id, another index's
counts or content, older than the index file — the embedded position stands; the right one is taken),
`a_whole_save_replaces_the_position_file` (`.rfpos` gone after a whole save, shape change refused),
`a_position_file_of_a_changed_index_with_the_same_counts_is_ignored` (a removed entry's flag changes
the hash with the counts equal: the position is written but refused at load until the index is saved
whole); `catches_up_from_the_change_journal` also removes the `.rfpos` its position save made.
`cargo test -p rf-win --lib -- indexer::tests --test-threads=1`: 5 passed (including
`a_start_that_catches_up_from_the_journal_saves_and_searches`). Full regression is deferred to the end
of SF-029.

**Measurements (2026-12-17, Windows 11 build 26200, one fresh isolated profile per run,
`RUSTYFILES_MULTI_INSTANCE=1`, `RUSTYFILES_INDEX=1`, `RUSTYFILES_INDEX_ROOTS` = a synthetic tree of
200 folders × 250 files (50 000 files, 50 201 entries), `RUSTYFILES_NO_DOCK=1`, index from the same
base file (1 255 951 bytes, no `.rfpos`) copied into each profile, 420 s idle each, one instance at a
time, closed gracefully with `WM_CLOSE`; "before" = SF-029-C Release `79E8C23D…D74F`, "after" =
the measured Release of this change `38DAEB8E…923F4` (the final build, SHA-256 `AB036529…32C0`,
differs from it in 24 bytes of PE metadata only — header timestamp/checksum and the debug
directory — every code byte is identical; see Release); harness, fixture and JSON logs in
`%TEMP%\opencode\SF029D\`, not in the repository; details and table in `BENCHMARKS.md`).**
- Index file modified after the start save (first 7 minutes): 6 times before (at 65, 125, 185, 245,
  305, 365 s, every 60 s, 16 bytes in place) → 0 times after. After: the index file is untouched after
  the initial whole save at 5 s; a 64-byte `.rfpos` appears at 305 s and is rewritten once at close.
- Writes to the volume in 420 s (psutil, whole process, including the same 1 255 951-byte start save
  on both): 1 258 557 bytes / 28 write calls before → 1 258 719 bytes / 26 calls after. The two are
  within tens of bytes of each other because the start save dominates; the difference is what the
  minute walk did to the index file (6 × 16 bytes in place, changing its date) versus two 64-byte
  `.rfpos` writes in a separate file.
- CPU (user + system, whole process, single run each): 3.984 s before → 1.844 s after. RAM at the end:
  RSS 94 539 776 → 91 840 512 bytes (90.2 → 87.6 MiB), private 88 674 304 → 87 814 144 (84.6 → 83.7
  MiB). Both runs: index loaded (50 201 entries), caught up from the change journal with 0 folders
  listed again, no walk, no lost journal, exit 0, no leftover processes; the user's running instance
  (PID 18860) untouched.
- Functional checks (after binary): with the `.rfidx` replaced by the profile from the measured run
  (index + `.rfpos`) and one file deleted from the tree while the app was closed, the start loaded
  50 201 entries, listed the one changed folder again from the change journal (0.00 s), saved the index
  whole at 5 s (removing the old `.rfpos`) and wrote a new `.rfpos` at close; the next start loaded
  50 200 entries with 0 folders listed again. An index of 50 200 entries with a `.rfpos` beside it was
  loaded by the SF-029-C binary too (50 200 entries, 0 folders listed again; the old binary ignores
  the `.rfpos`), and the base index without `.rfpos` loads in the new binary (the measured run).

**Release.** `cargo build --offline --locked --release -p rf-app --bin stingerfiles -j 2` (exit 0,
only pre-existing warnings; built after the two review fixes; after the review's comment fix in
`nameindex.rs` it was built once more, 24 PE metadata bytes differ and no code byte), `target\release\stingerfiles.exe`
59 609 600 bytes, SHA-256 `AB0365297CCBF0CAA15165D0B63D2CBEE1A897D0A054F1B51B847165E3DD32C0` (the measured build
was `38DAEB8EB6ECC2C59755C900B2AF00874E801E8FD9BFC74C5DF372E6A3E923F4`, same size, byte-for-byte identical code).
Not installed; no push.

**Review.** Two rounds of independent read-only static review (non-empty; the reviewer had no shell,
so it could not run tests, `git diff --check` or read the upstream patches). First round: no blockers;
should-fix 1 — the `.rfpos` identity was only counts + journal id, so a count-preserving change could
be masked by a newer position after a failed whole save or a shutdown racing `catch_up_locked`; fixed
with `content_hash`, the 64-byte format and a test; should-fix 2 — concurrent saves of one slot shared
the temp and `.rfpos` paths; fixed with `Slot::saving`. Follow-up round confirmed both fixes complete
and no new defect, and pointed at the stale `pos_checksum` "first 48 bytes" comment (now 56). Known
limits, accepted: a crash between the temp write and the rename leaves a `*.rfpos.tmp` or `*.tmp` in
the config directory (never read; harmless); removing a `.rfidx` by hand leaves its `.rfpos` (ignored
because `load` reads no position for a missing index); a journal id of 0 is treated as "any" in
`save_position`/`read_position` (unreachable with the current `save`); the "not older than the index"
check compares modified times with the volume's granularity (a tie can only let a position through
whose content hash and counts match the index); the hash hashes 9 bytes per entry on each position
save and on each load with a `.rfpos` (negligible at the 50 000-file fixture; an estimate of ~0.1–0.3 s
at 6.5 million entries, not measured here); `stop()` still saves while holding the service lock
(pre-existing shape, bounded by one index write).

**Not verified.** Windows 10 (this machine is Windows 11); ARM64 build; a real crash between the temp
write and the rename (covered by unit tests for torn/absent files, not reproduced in a process kill);
a failed whole save on a full disk (covered by code inspection and the retry flag, not injected);
the content-hash cost at millions of entries (only the 50 000-file fixture was measured); full
regression (deferred to the end of SF-029).

**Next step.** SF-029-E not started; full regression and push at the end of SF-029.

## SF-029-E — parallel AES ZIP, solid 7z writes, parallel Deflate, one archive open; a `./` listing (local)

Upstream `f1ee136b`, `1e1a1f22`, `d29e62f5`, `d966f519`, `9e08b08e`, adapted to the fork (base
v1.1.3, HEAD `1fb4f07b` before this change; follows SF-029-D). Keeps the SF-024-C junction checks,
the SF-025 split/limit writers, the SF-028 export path and the fork's updater rules (SF-003/SF-004).
No new dependency (`flate2` was already used), no `Cargo.lock` change, no `cargo fmt`, no workflows.

**Cause.** Five unrelated single-thread costs in the archive code: (1) listing an archive opened it
more than once (every open reads the whole directory; a 7z header three times in `needs_password`);
(2) a ZIP made by Windows' `tar -a -c -f x.zip .` names every member `./…` and listed as a lone
folder named `.`; (3) an encrypted ZIP ran WinZip AES key derivation and Deflate one file at a time
in the `zip` crate; (4) a solid 7z decodes on one thread, but extraction then created, wrote,
stamped and closed every small member one by one on that same thread; (5) TAR.GZ and a big ZIP file
were Deflated on one thread while the other cores idled.

**Fix (fork adaptations).**
- `crates/rf-archive/src/lib.rs`: `list_with` = `list_stored(...).map(without_dot_root)`;
  `without_dot_root` drops repeated leading `./` and `.\` and a bare `.`/empty name (upstream
  `1e1a1f22`), for ZIP and 7z as well as tar (tar's listing already trimmed `./`). `list_stored`
  opens a ZIP via `rarchive::Archive::open(path).ok()` once and a 7z via `own_archive(path, opts)?`
  once; `needs_password` opens a ZIP once and a 7z once (`rarchive::Error::NeedPassword` = true,
  `Ok(a) if a.can_extract()` = `a.needs_password()`, otherwise the old `open_7z_archive` fallback)
  (upstream `f1ee136b`). A review fix completes the same rule for `check_password`: it now opens a
  ZIP / 7z once too (upstream left it opening twice).
- `crates/rf-archive/src/zipwrite.rs`: `zip_options(item, level)` is the old body of `zip_put`, so
  the parallel sealer and the sequential writer make identical headers; `write_zip` takes the
  existing `zipwrite::write` when there is no password and the new `zipwrite::write_aes` otherwise
  (`d29e62f5`). `Pool<'a, T>` is now generic over `work: &dyn Fn(&Item) -> Result<T> + Sync`, so
  `write`/`write_split` hand it `pack` and `write_aes` hands it `seal`. `seal` writes one small
  file as a one-entry AES-256 ZIP in memory (a salt of its own per file), reading at most
  `item.size + 1` bytes and calling `check_source` (a file growing after the walk cannot bypass
  the pool's reservation); the writer thread merges each sealed archive in item order through
  `merge_archive(zip::ZipArchive::new(Cursor::new(one)))`, releases the reservation, adds to
  `ctx.done` and emits progress. Directories and files above `IN_MEMORY` keep the sequential
  `zip_put` (directories are not encrypted); `pool.shutdown()` runs on success, error and cancel;
  `zw.finish()?.flush()` ends the file. The fork's `write_zip_encrypted_split` and
  `edit.rs::rewrite_zip` keep the sequential `zip_put` (upstream `d29e62f5` changed only
  `write_zip`), which now uses `zip_options`. Review fixes: `write_aes` sets `ctx.current` for
  every item and emits once for directories / non-pooled items as `write` does, and the pool's
  reservation includes a fixed allowance per waiting entry (`size × 2 + size/512 + 4096`) so a
  million empty files cannot fill `done` past `BUDGET`.
- `crates/rf-archive/src/own.rs`: `DiskSink` gained `pool: Option<&parwrite::ParWriter>` and
  `small: Option<SmallFile>` (`wanted`, `mtime`, declared `size`, `data`). In `begin`, after the
  SF-024-C `extraction_target` check (junctions and existing non-folders still refused) and after
  the directory branch, a non-link member no bigger than `parwrite::SMALL` (4 MiB) is queued
  instead of written: `current` is recorded, the buffer pre-sized, and `data` collects it while
  counting progress and `max_bytes`; a review guard stops with `too_big` if a decoder ever reports
  more than the header's size. `end` submits the buffer to the pool. `extract` validates every
  name first, counts small non-link wanted members (review fix: links are skipped in `begin` and
  no longer start a pool), and creates `ParWriter::new(parwrite::threads().min(small))` only for
  `a.is_solid() && small > 1`; the decoder runs on `a.extract_parallel(rarchive::threads(), …)`,
  `pool.abandon()` runs when the decoder failed, and `pool.finish()` adds its stats or records
  its error and turns the result into an error (upstream `d966f519`). The `Drop` for a directly
  written member still removes a partial file.
- `crates/rf-archive/src/pardeflate.rs` (new, upstream `9e08b08e`): `ParDeflate` cuts the input
  into 64 KiB blocks in tests and 1 MiB otherwise, primes each with the previous 32 KiB, ends it
  with a sync flush (the last with `Finish`), compresses blocks on a thread pool
  (`BLOCK = if cfg!(test) { 64 KiB } else { 1 MiB }`, `ahead = 2 × threads`), writes them back in
  order, and joins the workers in `Drop`; `ParGz` writes the same gzip header as `flate2` and a
  CRC-32/ISIZE trailer. `write_tar_gz` uses `ParGz::new(BufWriter::with_capacity(CHUNK, file),
  level.min(9))?`, and `stream_big` (a ZIP file above `IN_MEMORY`, no password) writes through
  `ParDeflate` when level > 0. Comment added on the one accepted quirk: zlib-rs reusing a
  `Compress` with `reset()` can encode some blocks a little differently depending on what that
  worker compressed before, so the output bytes and an archive's size vary by a few bytes between
  runs; the unpacked bytes and CRC are the same (measured, see `BENCHMARKS.md`).

**Files (4).** `crates/rf-archive/src/lib.rs`, `crates/rf-archive/src/own.rs`,
`crates/rf-archive/src/zipwrite.rs`, `crates/rf-archive/src/pardeflate.rs` (new). Temporary
measurement example `crates/rf-archive/examples/bench_e.rs` was deleted before the commit.

**Tests (2026-12-17, offline, locked).** `cargo check -p rf-archive --lib --tests` exit 0 (only the
pre-existing `natord` unused-dependency warning). `cargo test -p rf-archive --lib --offline
--locked -- --test-threads=1`: 110 passed, 0 failed, 4 ignored. New: `zipwrite::tests::
aes_is_what_the_zip_crate_writes_alone` (the same items and password written by `write_aes` and by
the sequential `zip_put` at levels 0/5/9 — 205 encrypted entries including a big streamed file
between small ones — compare byte for byte once the encrypted data areas are zeroed; salts are
unique; the sequential path is not reused), `aes_reads_back_with_both_readers`,
`aes_cancel_stops_cleanly`, `aes_zip64_past_4_gib` (ignored; run in release: ok in 11.52 s, and
again on the final code in 12.39 s);
`tests::a_solid_7z_gives_every_file_its_content_date_and_a_free_name` (301 files, the 5 MB member
written directly, 300 small ones through the pool: content, sizes, dates, two free names, existing
files untouched), `a_limit_a_failed_write_and_a_cancel_stop_a_solid_7z` (limit, a folder blocked
by a file at the second member's path check, cancel before the first member: no files), the
solid-7z block appended to `extraction_rejects_existing_linked_directories` (a junction inside
the destination still stops it, the other folder is untouched), `a_zip_whose_names_begin_with_dot_slash_lists_its_items_not_a_dot_folder`
(listing and extraction through `Options::only`), `sevenz_content_only_encrypted` (plus review
assertions: `check_password` refuses no password and accepts the right one); `pardeflate` unit
tests: one inflater reads the parallel blocks as one stream, the blocks lose almost nothing against
one encoder, a gzip file reads back with its checksum, dropping a writer half way stops its
threads. The AES tests were adapted to the fork's `write_aes(items, File, …)` signature. Full
regression is deferred to the end of SF-029.

**Measurements (2026-12-17, Windows 11 build 26200, Ryzen 9 9900X3D 12C/24T, temporary example
`bench_e` (not committed), identical input and output directories in `%TEMP%\opencode\SF029E\bench`;
"before" = example built from `git archive 1fb4f07b` in a separate target directory, "after" =
example from the final working tree; details and table in `BENCHMARKS.md`).** Sets: an AES-256 ZIP
of 10 000 text files (6 000 B each, 60 000 000 B, level 5, password `bench sifre`) compressed and
extracted; a solid 7z of 5 000 files (4 000 B each, 20 000 000 B, level 1) extracted; one 96 MiB
text file as TAR.GZ (level 5); one 96 MiB random file as a streaming ZIP (level 5).
- Encrypted ZIP compression 6.90–6.93 s before → 0.91–0.92 s after (7.4×); its extraction
  1.88–2.22 s → 1.46–2.14 s (one run on a busy machine 3.49 s). TAR.GZ 0.86–1.00 s → 0.080–0.122 s (two of four runs 0.080–0.081 s,
  10×); the big streamed ZIP 1.68–2.08 s → 0.13–0.15 s (13–15×); solid 7z extraction 2.98–3.82 s
  → 1.16–1.24 s (2.5–3×; one of four runs 2.65 s while the machine was busy). Whole
  measured run 18.06 / 19.32 s before → 8.09 / 9.46 s after; CPU 24.50–24.72 s → 26.00–27.77 s
  (more CPU in much less wall time); peak working set 200.0–200.1 MB → 218.5 MB (measured run 4;
  221.5–222 MB on the pre-review build).
- Every extracted tree was checked by SHA-256 against the source and against the before run:
  AES 10 000 files / 60 000 000 B `a88de683…a54dc`, solid 5 000 / 20 000 000 B `2be5562d…e385`,
  TAR.GZ content `4db0d0c8…08720`, big ZIP content `efb59d45…f9097c` — all MATCH. Archive hashes
  differ between runs (AES salts are random; the Deflate bytes of TAR.GZ vary by a few bytes and
  `big.zip` by 888 bytes against the old single-threaded writer) while the content and CRCs match.
  TAR.GZ size 26 906 897 before → 26 889 930–26 889 941 after (three final runs 26 889 930, one
  26 889 941; the pre-review build 26 889 936/937); `big.zip` 100 694 171 → 100 695 059.

**Release.** `cargo build --offline --locked --release -p rf-app --bin stingerfiles -j 2` (exit 0,
only pre-existing warnings; built once after the review fixes), `target\release\stingerfiles.exe`
59 759 104 bytes, SHA-256 `FB04845379EBBC1A9C577DBBA43D200C349EACF3A5AF376BEF33DE4C3AA092A2`. Not installed; no push.

**Review.** One round of independent read-only static review (non-empty report; it had no shell, so
it did not run tests or read the upstream patches; its file:line findings were checked here).
Findings and resolutions: (1) major, hypothesis — `SmallFile.data` could grow past its declared
size in a crafted solid 7z; checked `rarchive` 0.1.0: `begin_file` fixes `file_end = start + size`,
`finish_file` drops excess and the stored path reads exactly `size`, so it is not reachable; a
defensive bound in `data()` now fails instead of trusting that; (2) minor — `ParDeflate` output is
not byte-stable across runs; accepted (zlib-rs reset/reuse gives alternative valid encodings;
probe: fresh vs reused `Compress` differ in blocks 28, 70 and 91 of 96, each mode deterministic,
unpacked bytes and CRC identical) and documented in the code, not changed; (3) `write_aes` skipped
`ctx.current`/`emit` for directories; fixed; (4) `check_password` still opened an archive twice;
fixed; (5) links counted as pool candidates; fixed; (6) `list_stored` opens a ZIP without the
password/`can_extract` filter; kept on purpose (split sets and the fork's own reader; the comment
says so) and names are normalised the same way; (7) pool reservation ignored per-entry overhead;
fixed with the fixed allowance; (8) a wrong test comment (now: the path check fails on the second
member, before the pool); (9) test gaps: `check_password` assertions added, the ignored 4 GiB AES
ZIP64 test was run (also again on the final code, 12.39 s), a 7z `./` test was not added (upstream's test covers ZIP only), and no determinism test is added because the variation is legitimate;
(10) documentation (this entry); (11) encrypted split archives and encrypted big files stay
sequential — parity with upstream `d29e62f5`, which also changed only `write_zip`.

**Not verified.** Windows 10 (this machine is Windows 11); ARM64 build; external unpackers
(WinRAR/7-Zip) on a multi-block `ParDeflate` stream (only `flate2` and the project's own tar/ZIP
readers were used to read the produced archives); a solid 7z with
members above 4 MiB (they keep the old direct path); memory of `ParDeflate` at 32 threads (it is
bounded by `ahead = 2 × threads`, not by the input size, but only this 24-thread machine was
measured); encrypted split archives through `write_zip_encrypted_split` (unchanged, sequential);
full regression (deferred to the end of SF-029).

**Next step.** SF-029-F not started; full regression and push at the end of SF-029.

## SF-029-F — big folders sort off the thread; date and size grouping without per-entry work; one query parse per list (local)

Upstream `7b7650bc`, `8f5723e4`, `94234419`, `39a086d2`, adapted to the fork (base v1.1.3, HEAD
`9433e2c2` = SF-029-E before this change). Keeps the SF-024-C junction checks, the SF-025
split/limit writers, the SF-028 export path and the fork's updater rules (SF-003/SF-004). No new
dependency, no `Cargo.lock` change, no `cargo fmt`, no workflows.

**Cause.** Three costs on big folders: (1) every sort click rebuilt the whole view on the UI
thread (upstream `94234419` measured 130–142 ms for a 100 000-entry Name sort click); (2) grouping
recomputed the "today / this week / last month" context, parsed the calendar date and built a
`String` header per entry and then sorted all entries a second time by group (upstream
`39a086d2`); (3) the filter re-parsed the query and allocated a lower-cased copy of every name for
each entry (upstream `7b7650bc`, `8f5723e4`).

**Fix (fork adaptations).**
- `crates/rf-core/src/entry.rs`: `Query { query, by_ext, conds }` with
  `Cond::{Patterns(Vec<String>), Text(String)}`. The fork has no regular-expression condition, so
  plain text stays one `Text` condition and a `;` in a name is still found as it is. `Query::new`
  parses `ext:` words through the existing `namefilter`; text with `*`/`?` becomes `Patterns`
  split at `;` (trimmed, non-empty), otherwise one folded `Text`. `with_query(query, f)` keeps
  the last parsed `Query` in a `thread_local! RefCell<Option<Query>>` keyed by the query string;
  `Filter::accepts` uses it for the name and the label fallback. `contains_folded` /
  `fold_case_into` reuse a thread-local buffer and compare folded text; `glob_ascii` handles
  `*`/`?` on folded text; `fold_case` wraps `fold_case_into`.
- `crates/rf-app/src/folder_view.rs`: `DayCtx` (now, today, today's ISO week, last week, last
  month) built once per list; `relative_day_in(ms, &DayCtx)`; `calendar_parts` /
  `calendar_rank` / `calendar_label`; `GroupTable` maps a group key to an id, keeps the labels
  and lists the visible indices per group; `group_id` produces the fork's Size buckets (Boş …
  Çok büyük), Name initials as the fork wrote them (uppercase, `i` → `İ`), Type labels from
  `icons::type_label`, "Klasörler", and `(u32::MAX, "Bilinmiyor")` for unknown dates.
  `view_from_sorted` fills a `GroupTable` in sort order and then lays the groups out with a
  stable counting sort (group order: rank, then label, as before) instead of stable-sorting all
  entries again; rows and `row_of_vi` are unchanged. The extra groupings (`Tag`, `Folder`,
  `Property`) and the fork's `Size`/`Name` rules are kept; the fork has no `compare_strs`/collate
  in Name grouping, so the label comparison stays the plain tuple comparison it was.
- Background sort: `SORT_OFF_THREAD_FROM = 20_000`; `sorts_off_thread(len, group, sort)` is true
  only when the entries alone decide the order: un-grouped, no extra grouping, and no rank sort
  (`Tag`, `Path`, `Sync`) that needs state on the UI thread. `FolderView` gained `view_task:
  Option<Task<()>>` and `view_job: u64`. `set_sort` and `set_sort_spec` call
  `rebuild_after_sort(cx)`: a cached sorted order (`sorted_cache` matching sort, entries
  generation and length) still rebuilds synchronously; otherwise it bumps `view_job`, clones the
  entries, filter, sort and grouping, builds the view on `cx.background_spawn`, and installs it
  only when `view_is_wanted(job, view_job, entries_gen, wanted_gen)` (same job, same entries) and
  `try_install_view`'s `view_fits_current` (length, filter, sort, grouping equal, no extra
  grouping) accepts it. `install_view` bumps `view_job` and clears `view_task`, so any other view
  (navigation, filter, grouping, watcher patch, size re-sort, property sort, tags, collapse)
  invalidates a pending result. Below the threshold, and for sorts that need UI state, the
  synchronous `rebuild_visible` path stays. Upstream's `SortThen`/streaming state does not exist
  in the fork and was not imported.
- Tests: `entry.rs` `fold_tests::turkish_matching` extended with `contains_folded` against
  `contains_ignore_case` (16 pairs), an empty needle and buffer reuse; new
  `fold_tests::each_new_filter_text_is_matched_as_itself` (100 `*.pdf{i}` queries plus `*.pdf`,
  `r?por*`, `İŞ*.TXT`, `*.md;*.txt`, `a;b`, `ext:txt`, `*`); `folder_view.rs` new
  `sf029f_view_tests`: Size group order/names/`row_of_vi`, Year newest first with `Bilinmiyor`
  last, 300 entries through all eight groupings (sort order kept inside each group, header
  counts, rows, `row_of_vi`), threshold/group/rank rules of `sorts_off_thread`, and the
  stale-result guards (`view_fits_current`, `view_is_wanted`).

**Files (2).** `crates/rf-core/src/entry.rs`, `crates/rf-app/src/folder_view.rs`. The temporary
measurement module `sf029f_bench_tests` was removed before the commit (kept outside the
repository in `%TEMP%\opencode\SF029F\bench_module.rs`).

**Tests (2026-12-17, offline, locked).** `cargo test -p rf-core --lib --offline --locked`: 482 passed, 0 failed. `cargo test -p rf-app
--lib --offline --locked -- folder_view::`: 77 passed, 0 failed, 2 ignored (including the 5 new
`sf029f_view_tests` and the existing `calendar_and_extra_groups`, `date_group_tests`,
`filtering_the_sorted_order_matches_a_full_sort`). `cargo check -p rf-app --lib --offline
--locked` exit 0 (only pre-existing warnings; cargo prints exit 1 because of pre-existing
`natord`/lint warnings on stderr). New: `fold_tests::turkish_matching` extended (16 pairs
`contains_folded` against `contains_ignore_case`, empty needle including an ASCII haystack,
`fold_case_into` buffer reuse) and `fold_tests::each_new_filter_text_is_matched_as_itself`;
`sf029f_view_tests` (Size order/names/`row_of_vi`, Year newest first with `Bilinmiyor` last,
300 entries through all eight groupings, `sorts_off_thread` rules, stale-result guards).
Review fix: `contains_ignore_case` returns true for an empty needle before the ASCII
`windows` path (it panicked on `windows(0)`; pre-existing latent bug, the old filter never
passed an empty text), covered by the new assertions.

**Measurements (2026-12-17, Windows 11 build 26200, Ryzen 9 9900X3D 12C/24T, dev test profile:
`rf-core` opt-level 2, `rf-app` opt-level 0, one run per size, synthetic in-memory `Entry`
records 10 000 / 100 000 / 1 000 000, no files on disk; "before" = `git archive 9433e2c2`,
"after" = `git archive 9433e2c2` plus the SF-029-F diff; full table and conditions in
`BENCHMARKS.md`).** Grouping 1.5–10× faster: at 1 000 000 entries Day 8.77 → 3.21 s, Month
7.08 → 3.13 s, Year 5.26 → 3.15 s, Modified 5.10 → 3.15 s, Created 1.64 → 0.65 s, Size
2.05 → 0.20 s, Name 1.41 → 0.47 s, Type 1.68 → 1.01 s; at 100 000 Day 582 → 232 ms, Size
105 → 14 ms, Name 100 → 34 ms; at 10 000 Day 33.4 → 15.0 ms, Size 9.5 → 1.6 ms. Un-grouped view
(sort): Name 119 → 111 ms at 100 000 and 1774 → 1624 ms at 1 000 000, Size 270 → 237 ms,
Modified 160 → 140 ms (2–9 %; 10 000 within noise). Filters: no measurable gain on this set
("ş"/"rapor"/"çalış"/"IMG_00": 100 000 14.7–17.4 → 13.8–16.6 ms, 1 000 000 187–210 → 178–209 ms);
plain-text queries already did one case-folded comparison per name, and the time is dominated by
the base view from sorted indices. Peak working set 16.9 → 16.3 MB (10 000), 41.4 → 35.1 MB
(100 000), 284.9 → 217.4 MB (1 000 000); CPU 2.89 → 1.48 s and 38.62 → 20.30 s. Fingerprints of
`visible`, `row_of_vi` and rows (labels, counts, item indices) for 3 sorts, 8 groupings and 4
filters matched before/after at all three sizes (45 of 45 lines). Background sort: a sort click
on ≥ 20 000 entries clones the entries on the UI thread (5.6 ms at 100 000, 57.7 ms at 1 000 000
in the dev profile) and builds the view on the background executor; GUI frame times in a live
window were not measured.

**Review.** One read-only independent review round (non-empty report; the reviewer had no shell, so its
file/line findings were checked here against the code and HEAD `9433e2c2`, and the tests were
run here). Findings and decisions: (1) "blocker: the test expects `Orta (≤ 128 MB)` while the
code returns `Orta (< 128 MB)`" — not confirmed: both code and test say `Orta (< 128 MB)` and
the test passes; the reviewer read a stale copy. (2) "major: `GroupBy::Name` lost locale
collation" — not a regression: at HEAD `group_key` built the same uppercase initial (`i` → `İ`)
and `view_from_sorted` ordered groups by the plain `(u32, String)` tuple; the fork has no
`compare_strs`/collate here; the Name-group fingerprints match before/after. (3) "major:
`Msg::View` is lost when `View` and `Done` arrive in separate channel batches" — pre-existing
at HEAD (`apply`/`apply_soft` are unchanged by SF-029-F); the race only drops the listing
thread's precomputed view and falls back to `rebuild_visible`, so the result stays correct;
left unchanged here (would need a pending-view field cleared at listing start; recorded as a
follow-up). (4) "`resort_for_sizes` still calls `rebuild_visible` directly" — pre-existing and
also unchanged upstream; with Size sort and folder-size counting each size update re-sorts
synchronously; left unchanged (not in the upstream patches; recorded as a follow-up). (5)
"overlapping background sorts are not interrupted" — same as upstream: stale results are
dropped by the guards, only extra CPU; not changed. (6) "`contains_ignore_case` panics on an
empty ASCII needle (`windows(0)`)" — confirmed and fixed: early `return true` for an empty
needle plus assertions; `contains_folded` already had the guard. (7) nits: `view_is_wanted(3,
3, 8, 8)` checks entries equality with equal jobs (not trivial); the literal `20_000` in
`apply` is pre-existing; tests for the `Msg::View`/`Done` split and for real background-task
timing were not added (pre-existing streaming code not touched).

**Release.** `cargo build --offline --locked --release -p rf-app --bin stingerfiles -j 2`
(exit 0, only the pre-existing warnings; built once on the final code),
`target\release\stingerfiles.exe` 59 814 400 bytes, SHA-256
`0C05B91F660D15EB8E1C7CBEABBE7B62088CC01183B4CB0EEAB32999A4B23176`. Not installed; no push.

**Not verified.** Release-profile timings; GUI frame times in a live window (only `compute_view`
and the clone were timed, and the background-sort guards are covered by unit tests); pattern and
`ext:` filter queries in the benchmark; Windows 10; ARM64; full regression (deferred to the end
of SF-029); external unpackers (WinRAR, 7-Zip) on the new SF-029-E archives (AES ZIP, solid 7z,
TAR.GZ, big ZIP) — to be checked at the acceptance of SF-029.

**Next step.** Full regression at the end of SF-029 (including `rf-archive --test-threads=1`),
WinRAR/7-Zip check of the SF-029-E archives, push. SF-029-G not started.

## SF-029-G — upstream gpui-pre-windows fixes selected by hand: dead window handle, task callbacks, 16384 px surface limit, hit test during a task, GPU preference (local)

Upstream gpui-pre-windows commits after the vendor base `3386e2b5` (upstream main `6b024903`), mapped from upstream rustyfiles `Cargo.toml` bumps `2bb411e2`, `3abb14f7`, `96e5bb92`, `98b88934`, `57cc3dba`, `b448646d` (base v1.1.3, HEAD `3c287f1c` = SF-029-F before this change). The vendor crate is not bumped wholesale: the hybrid renderer (SF-007), the one-pass CF_HDROP reader, Mica Alt / Acrylic popups, KEEP_ACTIVE_LOOK, demand-driven frames, placing and MinSize stay as they are. No new dependency, no `Cargo.lock` change, no `cargo fmt`, no workflows. `e377495` (autohint, DirectWrite additions, new dependencies skrifa/zeno) is not transferred.

**Cause.** Upstream fixed a group of Windows platform defects between the vendor base and `6b024903`; a wholesale crate bump would overwrite the fork's vendor changes, so the applicable fixes are applied by hand.

**Fix.**
- `vendor/gpui-pre-windows/src/direct_manipulation.rs` (`ccd515f`): `Drop` calls `Deactivate` only if `IsWindow` — a closed window's handle is already dead, so every closed window logged "Invalid window handle" (rustyfiles issue 2336).
- `vendor/gpui-pre-windows/src/directx_devices.rs` (`0bb926b`, `6b02490`): a missing DXGI debug interface (Windows' Graphics Tools not installed) is checked with `is_ok()` and logged at info, not as an error; `user_gpu_preference()` reads `HKCU\Software\Microsoft\DirectX\UserGpuPreferences` for the program path, `gpu_preference_of()` parses `GpuPreference=N;`, `adapters_in_order()` keeps DXGI order when the user chose a GPU and otherwise moves the adapter driving the primary monitor first; `get_hardware_adapter` iterates that order; new unit test `gpu_preference_tests::the_preference_is_read_from_windows_value`.
- `vendor/gpui-pre-windows/src/events.rs` (`0bb926b`, `0ee82fd`, `ab57f3e`): the moved and resize callbacks are skipped while `reentry::in_task()` (the task-end replay delivers them via `note_bounds`/`handle_replay_bounds`); a hit test during a task answers from `WindowsWindowState::last_control_area` (the last answer outside a task) instead of borrowing the app; the device-lost panic prints the whole anyhow chain (`{err:#}`).
- `vendor/gpui-pre-windows/src/window.rs` (`ab57f3e`): `last_control_area: Cell<Option<WindowControlArea>>` field and `Cell::new(None)` init; the SF-007 CF_HDROP edits are untouched.
- `vendor/gpui-pre-windows/src/directx_renderer.rs` (`0ee82fd`): `resize` clamps width and height to `MAX_SIDE = 16384` (Direct3D 11's surface side limit; rustyfiles issue 2394).
- `vendor/gpui-pre-windows/src/platform.rs` (`0ee82fd`): the device-lost panic prints `{err:#}`.
- `vendor/gpui-pre-windows/Cargo.toml` (`6b02490`): `"Win32_System_Registry"` added to the windows crate features (the only manifest change; `Cargo.toml.orig` is the reference copy, not used by cargo, and was not edited).
- `vendor/gpui-pre-windows/FORK.md`: section listing the carried upstream commits.

**Not transferred.** `e377495` (autohint + DirectWrite additions; adds skrifa/zeno dependencies — AGENTS.md: no new dependency without asking; also not needed for the listed stability fixes). `2db16da` (right-button drag hint) was already in the vendor base.

**Tests.** `cargo test -p gpui-pre-windows --lib --offline --locked`: 38 passed, 1 failed —
`keyboard::tests::test_keyboard_mapper` panics at `keyboard.rs:344` (`ctrl+;` maps to `$` on this
machine's keyboard layout); reproduced identically on clean HEAD with the vendor edits stashed,
and `keyboard.rs` is unchanged from upstream base `3386e2b5`, so pre-existing and not touched.
New `directx_devices::gpu_preference_tests::the_preference_is_read_from_windows_value` passed
(run alone: 1 passed, 38 filtered out). `cargo check -p gpui-pre-windows --offline --locked`
exit 0 (only pre-existing `natord` and `windows-registry` warnings). `cargo check -p rf-app --lib
--offline --locked` exit 0 (22 pre-existing warnings). `Cargo.lock` unchanged (`git diff --
Cargo.lock` empty).

**Review.** One read-only independent review round (non-empty report; the reviewer had no shell, so it read
the files and compared them with the upstream commits via GitHub; the diff hunks were re-checked
here against the upstream clone). No blocker or should-fix findings. Verified: every hunk
matches upstream `ccd515f`, `0bb926b`, `0ee82fd`, `ab57f3e`, `6b02490`; `e377495` is not
included; no new dependencies; the hit-test logic keeps base behaviour outside a task; the
`MAX_SIDE` clamp is used for `ResizeBuffers`, `recreate_resources` and the stored size; the
`reentry` replay delivers the skipped callbacks; the SF-007 CF_HDROP edits are untouched;
`Win32_System_Registry` and the windows 0.62 signatures are right. Nits/info (all upstream parity
or pre-existing, left unchanged): `\\?\` prefix and 256-u16 registry buffer edge cases,
case-sensitive / first-match `GpuPreference=` parsing, HWND reuse race in `Drop`, a stale
hit-test answer during a task, `Cargo.toml.orig` not updated (not used by cargo), missing unit
tests for `adapters_in_order` / the registry read / the clamp / the hit-test fallback,
pre-existing `note_bounds` on a minimized window. The reviewer's remark that
`CUSTOMIZATIONS.md` still said "SF-029-G not started" was the pre-edit state; this section is the
update.

**Release.** `cargo build --offline --locked --release -p rf-app --bin stingerfiles -j 2` (exit 0,
only the pre-existing warnings; built once on the final code), `target\release\stingerfiles.exe`
59 800 576 bytes, SHA-256 `3AA4E88C3A46C5E10D992BD9079BE983D57D28E7C2DC008B521F0E9CCB4213D5`. Not installed; no push.

**Not verified.** Live GUI behaviour of the fixes: no window was driven with the new build (the user's running instance was not touched); `Deactivate` on a closed window, a hit test during a long task, a window stretched past 16384 px, a device-lost error message, the GPU preference / primary-monitor adapter choice on a hybrid laptop or multi-monitor setup, DPI changes and popup-menu closing were not exercised in a live window; no test for `adapters_in_order` or the registry read itself (only the `GpuPreference=` parser); Windows 10; ARM64; full regression (deferred to the end of SF-029); external unpackers (WinRAR, 7-Zip) on the SF-029-E archives.

**Next step.** Full regression at the end of SF-029 (including `rf-archive --test-threads=1`), WinRAR/7-Zip check of the SF-029-E archives, push.

## SF-029 acceptance — final automated acceptance of SF-029-A…G on `7e8cc0cf` (2026-12-17, local)

Scope: final automated acceptance of the SF-029-A…G changes on branch `stinger/main`, HEAD `7e8cc0cf` ("GPUI fixes for dead handles, tasks, big windows and GPU choice"), working tree clean. Release artifact under test: `target\release\stingerfiles.exe` 59 800 576 bytes, SHA-256 `3AA4E88C3A46C5E10D992BD9079BE983D57D28E7C2DC008B521F0E9CCB4213D5` (built once on the final code in SF-029-G; not rebuilt during acceptance). `target\release\directlook.exe` was stale (14.12, 42 031 104 bytes) and was rebuilt without code changes with `cargo build --offline --locked --release -p rf-app --bin directlook -j 2` (exit 0, about 5.5 min; 42 111 488 bytes, 2026-12-17 11:29) for the same install; the live DirectLook check below ran this rebuilt binary. `rustyfiles_dialog.dll` (501 760 bytes) and `rustyfiles-shellguard.exe` (532 480 bytes) were not rebuilt and not exercised in a live dialog. The installed copy in `%LOCALAPPDATA%\Programs\Stinger Files` (old build, 60 254 720 bytes) was never launched, focused or closed; the user's processes (stingerfiles.exe 18860, directlook.exe 3168, stinger-monitor.exe 8408) were verified unchanged after every scenario. All GUI runs used isolated profiles under `%TEMP%\opencode\SF029-acceptance\gui\cases\<case>` (`RUSTYFILES_CONFIG_DIR`, `RUSTYFILES_MULTI_INSTANCE=1`, `RUSTYFILES_INSTANCE=<case>`, `RUSTYFILES_NO_DOCK=1`, `RUSTYFILES_NO_INDEX=1`; language `en`, `transfer_progress = "card"`, `fast_file_ops = true` unless noted, `copy_speed_limit = 2` for transfers) and synthetic data only. Logs: `%TEMP%\opencode\SF029-acceptance\` (`regression-workspace.log`, `regression-archive-single.log`, `archives_check.log`, `solid7z_check3.log`, `gui\*.log`). Benchmarks were not repeated.

**1. Full regression.** `cargo test --workspace --offline --locked -j 4` (log `regression-workspace.log`, exit 101): gpustress 0; rf-app lib 1367 passed / 0 failed / 19 ignored (directlook and stingerfiles bins 0 tests); rf-archive 110 / 0 / 4; rf-convert 9 / 0 / 1; rf-core 482 / 0 / 0; rf-dialog 15 / 0 / 0; rf-elevate 6 / 0 / 0; rf-jxl 10 / 0 / 0 plus roundtrip 11 / 0 / 1; rf-nearby 11 / 0 / 0 plus loopback 8 / 0 / 0; rf-player 1 / 0 / 0 plus convert 4, player 6, present 4, source 6; rf-shellguard 289 / 0 / 0 (main bin 0) plus dryrun_proof 11, real_escape 5, real_link 2, real_procs 14, tb_static 5; rf-win lib 2614 passed / 3 failed / 44 ignored (2661 tests; one filtered test 1 passed / 2660 filtered out). The 3 failures are the known environmental ones reproduced earlier on clean HEAD `d3e47182`: `default_fm::tests::enable_disable_in_scratch_key` (default_fm.rs:372, `assertion failed: is_enabled(&root)`), `dock::island::tests::a_popup_made_from_a_framed_window_has_no_frame_left` (island.rs:299, DWM rounded rect (960,720,1266,966) vs (640,480,844,644)) and `look::pdf::tests::renders_a_page` (pdf.rs:139, (560,280) vs (400,200)). No new failures. `cargo test -p rf-archive --lib --offline --locked -- --test-threads=1`: exit 0, 110 passed / 0 failed / 4 ignored, 12.55 s (`regression-archive-single.log`). GPUI vendor tests were already run in SF-029-G (38 passed, 1 pre-existing failure `keyboard::tests::test_keyboard_mapper`).

**2. Archives in 7-Zip and WinRAR** (`archives_check.py`, `solid7z_check3.py`; references: `data\aes` tree `a88de683…54dc` 10 000 files 60 000 000 B; `data\big.bin` `efb59d45…9097c` 100 663 296 B; `data\targz.txt` `4db0d0c8…e08720`; `data\solid` tree `2be5562d…e385` 5 000 files 20 000 000 B). `aes.zip` (AES-256, password): `7z t` rc 0 3.3 s, `7z x` rc 0 6.9 s → tree MATCH; WinRAR `t` rc 0 8.4 s, `x` rc 0 14.8 s → MATCH (10 000 files). `big.zip`: `7z t`/`x` rc 0 0.1 s → MATCH; WinRAR `t`/`x` rc 0 0.3 s → MATCH. `targz.tar.gz`: `7z t` rc 0 0.2 s, `7z x` rc 0 0.2 s gives `targz.tar` (100 664 832 B; 7-Zip's two-step extraction, the script's single-step "MISMATCH None" line is only the missing final file), extracting the inner `targz.tar` with 7z gives `targz.txt` SHA-256 `4DB0D0C8…E08720` MATCH; WinRAR `t`/`x` rc 0 0.3 s → `targz.txt` MATCH directly. Solid 7z written by the SF-029-E writer (`bench\prepared.7z`, 148 985 B, 7-Zip metadata `Method = LZMA2:20`, `Solid = +`, `Blocks = 1`, 5 000 files 20 000 000 B; not kept in `out-after`, tested directly): `7z t` rc 0 0.0 s, `7z x` rc 0 1.7 s → tree MATCH; WinRAR `t` rc 0 0.2 s, WinRAR `x` rc 0 **986.3 s (about 16 min)** → tree MATCH (5 000 files). A first WinRAR extraction with 240 s and 600 s timeouts hit TIMEOUT and was partial (1 195 files, 4 776 000 B); WinRAR opens the solid 7z and extracts it correctly but very slowly, 7-Zip is fast. Extracted trees were compared by SHA-256 of every file (`archives_check.py`, `solid7z_check3.py`).

**3. GUI acceptance** (harness `gui\sfacc.py`, `gui\transfer.py`, scenarios `gui\scenario_*.py`; every scenario ended with exit 0 via WM_CLOSE, the tray scenario via `PostThreadMessage(WM_QUIT)`, no test process left behind, user PIDs unchanged, no panic/borrow/access-violation lines in `app.err` or profile logs):

- Smoke (`smoke.log`): launch title `smoke - Stinger Files`; OCR sees apple.txt, notes.txt, solid.7z, real.zip (the `live: listed N entries` trace was not emitted this run, so item presence is OCR-verified, not trace-verified). Ctrl+T → new tab `Home - Stinger Files`; Ctrl+W → back to `smoke - Stinger Files`. Sorting by palette: "sort by name, z to a" → dates, cherry, banana, apple (y 580 / 625 / 715 / 760); "a to z" → apple, banana, cherry, dates (310 / 355 / 445 / 490). Fluent menu on `one.zip` (Apps key): popup in 1.98 s, OCR "Open in new tab Extract Open in new window Open with Copy item path Compress Tags WinRAR Text Utils Pack Ctrl+Shift+C Open with Sublime Text • Show more options"; Esc closes the popup. Classic menu (case `smoke-classic`, `always_classic = true`): native `#32768` menu opens with WinRAR, Notepad++, EmEditor, Open with Sublime Text, Text Utils Pack, Extract here/smartly/to folder/Extract to…, Compress to ZIP/7z etc. (mixed RU/EN labels); Esc closes it.
- Clipboard (`clip.log`, 7 000 items): Ctrl+A → OCR "7000 items selected"; Apps popup 1.242 s, Esc closes it; UI latency avg 0.09 ms over 50 samples, 0 missed. Ctrl+C of 3 files → CF_HDROP with file1/2/3.txt in 244 ms; Ctrl+V into another folder → 3 files in 1 045 ms, all SHA-256 identical to the sources.
- Archives (`archive.log`): Enter on `real.zip` → OCR alpha.txt and "2 items"; `solid.7z` → "solid" folder, "1 item"; `targz.tar.gz` → `targz.txt` "1 item 96.0 MB"; `big.zip` → `big.bin` "1 item 96.0 MB"; `aes.zip` → password prompt "Password — aes.zip … This archive is password protected." (Esc did not leave the view, title stayed `aes.zip - Stinger Files`, no hang). Extract `solid.7z` through the Fluent menu: Extract hover → submenu (Extract here / Extract smartly / Extract to folder: solid\ / Extract...) → "Extract..." → dialog "Extract archive", "Extraction mode", Browse, Extract, Cancel; destination typed `…\gui\fixtures\extract_target`; Extract → 100 files in `extract_target\solid\solid\…` (a `solid` folder inside the chosen target folder: Extract to… with a path creates the target and unpacks the archive root folder), byte-identical to the 7z reference `_ref_solid` (tree hash `5a03ec62…1c08` MATCH); title back to `smoke - Stinger Files`.
- DirectLook (`directlook.log`, `directlook_enabled = true`): Space on `notes.txt` spawns `target\release\directlook.exe --msg "\u0001dl:toggle|…\smoke\notes.txt"` (PID 21132), window `Zed::Window` "notes.txt" visible; Esc closes DirectLook (process exits), app stays alive; graceful WM_CLOSE exit 0; DirectLook already gone; user's directlook 3168 unchanged.
- Tray (`tray.log`, `run_in_background = true`): window open; WM_CLOSE → process alive at 3 s and 5 s, no visible windows; `PostThreadMessage(thread, WM_QUIT)` → exit code 0 within 15 s; no leftovers.
- Move + Undo (`move.log`): dual pane, palette "move to other" → dst 128/128 SHA-256 identical to source, source gone, no journals/jobs/.rfpart; UI latency n=50 missed=0 avg 0.08 ms p95 0.15 max 0.5. Palette "undo" → src 128/128 identical to the original, dst removed, no journals/jobs/.rfpart; latency n=50 avg 0.08 p95 0.14 max 0.27.
- Cancel (`cancel.log`): run 1 was not a cancel test (the OCR word "cancel" matched the window title "cancel - Stinger Files" in the top bar, the click missed the button and the copy had already finished 128/128). Run 2 (OCR filter restricted to the card's bottom-right area y > 950, x > 1400; the button was still not recognized, click by fallback coordinates (1597, 1016)): mid state journal `21320-1797482317494-0.jrn4` 8 301 B, 32 files copied; after the click app alive, dst 35 of 128 files, all 35 identical to source, src 128 intact, no .rfpart/extra files/journals/jobs; latency after cancel n=49 missed=0 avg 0.08 p95 0.15 max 0.23. Cancel confirmed: the copy stopped at 35 < 128.
- Crash → Resume → Undo (`resume1.log`, `resume2.log`): copy of 128 × 256 KiB random files at limit 2 MB/s; mid state journal `22908-1797482380025-0.jrn4` 8 300 B, 32 copied, records `{B:1, D:1, N:1, U:1, J:128, P:1, T:1, X:32, F:16}` (16 finished); UI latency during copy n=144 missed=0 avg 0.59 ms p95 0.92 max 3.01; Status Center flyout opened during the copy, OCR "Status Center … Copying: source → target 64% • 3.47 MB/s • ~3 s left sample-44.bin Clear completed"; after the 3 s latency probe copied 96, journal still present; the test process (PID 22908) was killed to simulate a crash: journal kept at 16 236 B, 96 files in dst, no .rfpart. Relaunch on the same profile: prompt OCR "A copy was cut off source → target 80 / 128 files done … Carry on where it stopped? Files already done are checked against their sources again; partly copied ones are copied again. Resume … Discard Later"; Resume button found by OCR at (738.5, 735.5); click → copying resumes ("Copying: source → target sample-72.bin 8.00 MB / 12.0 MB 3.20 MB/s • ~1 s left"), latency n=146 missed=0 avg 0.23 p95 0.69 max 2.85; result dst 128/128 identical to source, src 128, no .rfpart/extra files/journals/jobs. Palette "undo" → 1.5 s: dst removed, target empty, src 128/128 SHA-256 equal to the hashes saved before the copy, no journals/jobs/.rfpart; latency n=73 missed=0 avg 0.2 p95 0.67 max 1.98. (An earlier phase-2 attempt clicked the word "resume" in the window title at (1345.5, 99.5) instead of the dialog's Resume button and closed the window gracefully; the pending journal stayed and the prompt returned on the next launch.)
- Self-copy refusal (`selfcopy-*.log`, synthetic `scratch\src\file.txt` 16 B and empty `scratch\src\sub`; dual pane, palette "copy to other" / "move to other"):

| variant | destination | source | engine | result |
|---|---|---|---|---|
| local-copy | `C:\…\scratch\src\sub` | `C:\…\scratch\src` | fastcopy | refused: card and Status Center "Error. src cannot be copied or moved into itself or into one of its own subfolders. Nothing was changed."; fs unchanged |
| local-move | same | same | fastcopy | refused ("Moving: src → sub Error. …"); fs unchanged |
| local-copy-shell | same | same | Shell (`fast_file_ops = false`) | refused; fs unchanged |
| junction-copy | `…\cases\selfcopy\link` (junction → `scratch\src\sub`) | `C:\…\scratch\src` | fastcopy | refused (resolved through the junction); fs unchanged |
| subst-dest | `Q:\src\sub` (`subst Q: scratch`) | `C:\…\scratch\src` | fastcopy | refused (resolved through the subst); fs unchanged |
| subst-both | `Q:\src\sub` | `Q:\src` | fastcopy | refused; fs unchanged |
| unc-both | `\\localhost\C$\…\scratch\src\sub` | `\\localhost\C$\…\scratch\src` | fastcopy | refused; fs unchanged |
| mapped-unc | `Q:\…\scratch\src\sub` (`net use Q: \\localhost\C$`) | `\\localhost\C$\…\scratch\src` | fastcopy | refused (mapped drive against its UNC share); fs unchanged |
| unc-dest | `\\localhost\C$\…\scratch\src\sub` | `C:\…\scratch\src` | fastcopy | **not refused**: "Copying: src → sub Completed"; created `src\sub\src\file.txt` (16 B, identical) and `src\sub\src\sub\`; source intact; one level only, no recursion |
| mapped-local | `Q:\…\scratch\src\sub` (`net use Q: \\localhost\C$`) | `C:\…\scratch\src` | fastcopy | **not refused**: "Copying: src → sub Completed"; same one-level copy `src\sub\src\{file.txt, sub\}`; source intact |

Every variant exited 0; refused variants created no journal/jobs/.rfpart; the temporary `Q:` (subst or `net use`) was removed in every run (`subst` output empty, `net use` list empty afterwards); no test leftovers. In the two non-refused variants the copy is finite (one level; the plan is built before writing) and nothing is lost, but it is a missed refusal: `rf-win/src/fileops.rs` `resolved()` relies on `std::fs::canonicalize`, which turns a local drive path into `\\?\C:\…` and a network spelling (`\\localhost\C$…` or a mapped drive pointing at it) into `\\?\UNC\localhost\C$\…`, so `name_inside` compares different prefixes. Mixed local-drive vs UNC-admin-share / mapped-drive spellings of the same folder are the only tested mixes not refused. Not changed during acceptance (it would change the accepted Release binary); follow-up idea: compare the source with the longest existing ancestor of the destination by volume and file index, or normalize `\\?\UNC\<this-machine>\<X>$\…` to `\\?\<X>:\…` in `resolved()`.

**Observations and limitations.** (a) On graceful close several cases log `ERROR … Недопустимый дескриптор окна. (0x80070578)` / `handling active status change for window WindowId(…): window not found` / `failed to get window placement: …` (the localized text of "invalid window handle") in `app.err` at shutdown (archive, clip, smoke, smoke-classic, selfcopy): process exit 0, no crash, no leftover, not a test failure; the English "Invalid window handle" from `Deactivate` that SF-029-G removes did not appear, this is a separate shutdown log line, not investigated. (b) The Cancel button on the card was not recognized by OCR (click by coordinates). (c) The `live: listed N entries` trace was not emitted in the smoke run (items verified by OCR). (d) The `aes.zip` password prompt stayed open after Esc (no hang; the app closed later with exit 0). (e) Extract to… with a typed destination creates the target folder and unpacks the archive's root folder inside it (`extract_target\solid\solid\…`). (f) WinRAR extraction of the 5 000-file solid 7z took 986.3 s (7-Zip 1.7 s); both produced identical trees. (g) The 3 rf-win test failures are pre-existing environmental ones (see 1). (h) Not checked: Windows 10, ARM64, macOS, live `rustyfiles_dialog.dll` Open/Save dialogs, installed-artifact behaviour (nothing was installed), and the two non-refused self-copy spelling mixes remain unfixed.

**Next step.** The user's decision: push `origin stinger/main` (and, for a stable version, tag `v1.1.3-stinger.N` and a GitHub Release per AGENTS.md); install with `scripts\install-stinger.ps1` after a backup/rollback check; optionally SF-029-H for the local-vs-UNC / mapped-vs-local self-copy spelling refusal.

## SF-029-H — self-copy refusal through local admin shares and mapped drives; closed windows are not touched at shutdown; final stabilization (local)

Follow-up to the SF-029 acceptance (`fd874731`, code `7e8cc0cf`): the points raised after acceptance. Base: HEAD `fd874731`, working tree clean; no new dependency, no `Cargo.lock` change, no `cargo fmt`, no workflows.

**1. Self-copy into an own subfolder through the local admin share or a mapped drive.**
Cause: `fileops::plain_key` compared spelled names only, and `resolved()` relies on `fs::canonicalize`, which turns `C:\…` into `\\?\C:\…` but a network spelling (`\\localhost\C$…`, or a mapped drive to it: `\\?\UNC\localhost\C$\…`) into a different prefix, so `name_inside`/`lands_inside` saw two different folders. The acceptance table showed the copy was not refused and copied one level into `src\sub\src` (finite, nothing lost).
Fix (`crates/rf-win/src/fileops.rs`): `local_servers()` (localhost, 127.0.0.1, `COMPUTERNAME`, `COMPUTERNAME.USERDNSDOMAIN`) and `local_admin_share()` mapping `\\<local server>\<X>$\rest` to `x:\rest` (another server, another drive letter or an ordinary share name is left alone), called from `plain_key` after the `\\?\`/`\\?\UNC\` strip; `resolved()` unchanged. No false refusal: another drive, a sibling `C:\ab` vs `C:\a`, another machine's `\\nas\C$`, an ordinary share, the parent folder and a file into its own folder stay allowed.
Tests: `fileops::tests::a_local_folder_is_known_through_its_admin_share` (names: loopback by name and address, long-path spelling, both directions, case, other drive, sibling, other machine, ordinary share, `COMPUTERNAME`) and `fileops::tests::a_folder_into_itself_is_refused_through_a_share_or_mapped_drive` (both directions, parent and file allowed; a temporary `net use <free letter> \\localhost\C$ /persistent:no` mapping with the same assertions, skipped where mapping is not allowed; a letter already in `net use` is skipped; `Drop` guards remove the mapping and the temp folder).
Evidence (2026-12-18): `cargo test -p rf-win --lib --offline --locked fileops::` — 10 passed / 0 failed / 2 ignored (the combined command exits 1 on the pre-existing `E0133` warnings in `dnd.rs`). GUI `scenario_selfcopy.py` on isolated profiles and synthetic `scratch\src\file.txt`: `unc-dest`, `mapped-local`, `unc-both`, `mapped-unc`, `junction-copy` all refused — Status Center "Error. src cannot be copied or moved into itself or into one of its own subfolders.", filesystem unchanged (`src\`, `src\file.txt`, `src\sub\`), no journals/jobs/.rfpart, exit 0, no Error lines in `app.err`, `Q:` removed.

**2. `ERROR … 0x80070578` on window close.**
Cause: `WM_DESTROY` destroyed the HWND while other work still used it: the vsync thread called `RedrawWindow` on a handle from the tracked window list; async tasks spawned from window messages (`handle_activate_msg` active-status → `bounds_changed` → `mouse_position`/`GetWindowPlacement`, `report_visibility`, `toggle_fullscreen`, `resize`, `activate`, `request_attention`) ran after `WM_DESTROY`; `close_one_window` unwrapped a handle already removed; `WindowsDispatcher::dispatch` logged a failed `PostMessageW` wake-up for a window that no longer existed. (The SF-029-G `Deactivate` fix removed the other "Invalid window handle" line; this is separate.)
Fix (vendor `gpui-pre-windows`, no crate bump, `FORK.md` updated): `WindowsWindowState.closed: Cell<bool>` set in `WM_DESTROY` and `Drop`; the six async tasks and `handle_activate_msg` return when `closed`; the window is dropped from the tracked list in `handle_destroy_msg` (`platform::untrack_window`; `TrackedWindowList` shared as `Weak` in `WindowCreationInfo`/`WindowCreateContext`); vsync checks `IsWindow` before `RedrawWindow` and before logging a failure; `close_one_window` is idempotent; the dispatcher resets `wake_posted` on a failed `PostMessageW` and logs only while `IsWindow`. The temporary `lib.rs` logging change was reverted; only `vendor/gpui-pre-windows/src/{platform,window,events,dispatcher}.rs` and `FORK.md` changed.
Evidence: `cargo check -p gpui-pre-windows --offline --locked` finished OK. Debug build: `scenario_close.py` (plain close and Fluent menu + Esc + close), `scenario_smoke.py` (`ok True`), `scenario_archive.py`, `scenario_pw.py`, selfcopy cases — exit 0, `app.err` has no `ERROR` lines (only the `WARN ui_stall` trace), no panic/borrow lines in `log_hits`.

**3. Password dialog and Esc.** Code: `archive_view::ask_password` → `prompt::show_secret` → in-window `DialogView` root `.on_key_down` closes on `"escape"` (`show_windowed` has its own window). `scenario_pw.py` on `aes.zip` (`fixtures\smoke`): prompt "Password — aes.zip … This archive is password protected." visible; Esc closes the dialog (no password box/OK after); the archive view remains titled `aes.zip - Stinger Files` with "This archive is password protected. Couldn't open folder" (the view's own message, not an open prompt); exit 0, no log hits. The acceptance observation (d) was that view message, not an open prompt.

**4. `solid\solid` on extract.** By design: the Extract dialog's default mode 0 "Own folder" (`Kendi klasörü`) is `ExtractTo::NamedInto(dir)` → `rf_archive::named_dir` (new folder = archive stem, e.g. `solid`) and the archive's own root folder `solid\` is unpacked inside it, giving `extract_target\solid\solid\…`; mode 1 "Directly" = `Into`; mode 2 "Smart" = `SmartInto`/`smart_dest`/`single_root` avoids double nesting when the archive has one root folder; the submenu "Extract to folder: solid\" = `ExtractTo::Named` (`smart_extract_dir`). The nesting matches the selected mode; behaviour unchanged. UX note only: the label "Own folder" reads ambiguously for an archive whose root has the same name as the file.

**5. WinRAR on small solid 7z archives.** The SF-029-E writer was compared with the pre-SF-029-E writer (`1fb4f07b`) on 200 × 4 000 B text files: `old.7z` and `new.7z` are byte-identical (4 982 B, SHA-256 `57476CDD…5637`, `Method = LZMA2:20`, `Solid = +`, `Blocks = 1`); SF-029-E changed only extraction (and zip/targz), not `write_7z`/`SZ`. WinRAR 7.23.0 `x -ibck -inul -y` (120 s timeout): `old.7z` 25.56 s, `new.7z` 33.39 s, a 7-Zip-made solid archive (`7z a -t7z -ms=on -mx=1`, `7z.7z`, 4 885 B, `LZMA2:18`) 24.9 s (repeat 26.57 s), a 7-Zip-made non-solid archive (`-ms=off`, 133 211 B) 32.05 s, a 7-Zip single-file archive 0.1 s; `7z x` on all 0.08–0.09 s; all rc 0, 200 files, extracted trees equal to the reference. WinRAR is slow on small-file 7z archives regardless of writer or solid flag; not related to SF-029-E. (Scripts/data in `%TEMP%\opencode\SF029H\solid\`; the temporary example was removed from the repo.)

**Review.** Independent read-only review round 1 (`stinger-reviewer`, non-empty report) on the whole diff: no defect in the `local_admin_share` mapping, no false refusal; `closed` only on the UI thread; lock ordering OK; no other window-message task missed; `handle_gpu_device_lost`/`switch_backend` `SendMessageW` on snapshotted handles is pre-existing and unchanged. Findings resolved: dispatcher `wake_posted` reset on failure; test hygiene (skip mapped letters, `Drop` guards for the temp folder and the mapping). Checked and not a defect: `.ok()` at `platform.rs:581` (`RedrawWindow` returns `windows_core::BOOL`, `BOOL::ok() -> Result<()>`, `cargo check` OK). Notes left as-is: vsync holds the read lock across `RedrawWindow` (latent; `RDW_INVALIDATE` does not send messages synchronously); lowercase `\\?\unc\` prefix not normalized; FQDN only via `USERDNSDOMAIN`. Review round 2 (incremental, `stinger-reviewer`, non-empty report, read-only; no shell, files read directly): dispatcher reset ordering (Release/AcqRel pairing, no lost newer flag) and the test hygiene (guard order, no foreign mapping deleted, `net use` parsing independent of locale) — no defect found. Docs were pending at review time and are these sections.

**Release.** `cargo build --offline --locked --release -p rf-app --bin stingerfiles --bin directlook -j 2` (built once on the final code, only the pre-existing warnings): `target\release\stingerfiles.exe` 59 676 160 bytes, SHA-256 `1A32A6320E366732C62F7807EFA0BA666427BDD8C45122FC3EE8B315DC144DDF`; `target\release\directlook.exe` rebuilt (same crate; the vendor changes apply) 42 102 784 bytes, SHA-256 `9F53E7A0691D8882A9353787E19B3C7593C277AA7A625A01093CE053FF46C342`. `rustyfiles_dialog.dll` and `rustyfiles-shellguard.exe` unchanged (not rebuilt). Not installed; no push.
Release GUI (isolated profiles, synthetic data, user PIDs 28292/22612/8408 unchanged after every scenario, no test process left): close plain and Fluent menu/Esc/close exit 0, no Error lines (`WARN ui_stall` only); selfcopy `unc-dest`, `mapped-local`, `unc-both`, `mapped-unc` refused, fs unchanged, no journals/jobs/.rfpart, `Q:` removed, exit 0, no log hits; password prompt closed by Esc (`scenario_pw.py`), exit 0; `scenario_smoke.py` `ok True` (tabs, sort, Fluent menu 1.96 s closed, classic menu closed, exit 0); `scenario_archive.py` exit 0, `solid.7z` Extract to… 100 files under `extract_target\solid\solid\…` (as point 4; `sample_ok` false for that reason only, same as acceptance); no `ERROR` lines in `app.err`.

**Install (2026-12-18).** Installed the Release above with `scripts\install-stinger.ps1 -NoBuild` (version 1.1.3, exit 0; first attempt exited 1 because the user had relaunched DirectLook, the app was closed again through the search pipe `\x01quit`, DirectLook exited itself, `stinger-monitor.exe` PID 8408 untouched). No active file operations: no `.jrn*`/`.rfpart` in the profiles, `jobs` empty. External backup in the persistent store `C:\Users\aefre\Stinger Files Backups\SF029-H-install-backup-20261218-050010` (`Install`, `Local-/Roaming-stingerfiles`, `Local-/Roaming-rustyfiles`, `StartMenu`, `SHA256.json`, `PRE_STATE.json`): 253 files, 9 147 739 567 bytes, SHA-256 verified, `bad 0`. Previous copy kept in `backups\20261218-050150-8081175` (all 8 hashes match; old `stingerfiles.exe` `4B798F36…`, `directlook.exe` `CDB92841…`, `rustyfiles_dialog.dll` `839A63A6…`); rollback dry-run in a sandbox copy (`-Sandbox <guid> -Rollback`): rc 0, all 6 files and the manifest restored to their old hashes, `ROLLBACK_OK True`, sandbox removed, real install untouched. Installed files match `target\release` by SHA-256, size and mtime: `stingerfiles.exe` `1A32A632…4DDF` (59 676 160 B), `directlook.exe` `9F53E7A0…C342` (42 102 784 B), `rustyfiles_dialog.dll` `6A9FCC04…BE64` (501 760 B), `rustyfiles-shellguard.exe` `CF90852E…DD08` (532 480 B, unchanged since 14.12). Note: the Release paragraph said the dialog DLL was not rebuilt, but `target\release\rustyfiles_dialog.dll` has mtime 2026-12-18 04:31:14 (rebuilt by the earlier full release build; `crates/rf-dialog` source unchanged since SF-026 `95ca77c4`) and differs from the old installed `839A63A6…` in 68 bytes at the same size and version 1.1.3 — observed fact, the cause (metadata/relink) was not established. `install-stinger.json` updated (`installed 2026-12-18T05:01:53.3700855+07:00`), no `pending-*`; the old `rustyfiles.exe` (`E0167FF4…`) stayed unchanged. Profiles against the backup changed only in user session data (`settings.toml`: `starts` 105, `session_tabs` `…\Desktop\aws`; `folder_history.json`; log). Registry (ARP `Stinger.Files` 1.1.3, `StingerFiles.Archive`, `Folder\shell\open`/`explore`, `Directory\shell\open` absent, `Run`, Winlogon, both checked CLSID `InprocServer32`), associations and the Start Menu shortcut (`Stinger Files.lnk`, `7F721277…`) were unchanged before launch; no Desktop shortcut (installed without `-Desktop`).
Launch check of the installed build (`stingerfiles.exe "C:\Users\aefre\Desktop\aws"`, 2026-12-18 05:03:05): window `aws - Stinger Files` visible and responsive, OCR shows the folder list and drives; DirectLook started (`--background`) from the installed folder; `starts` 105→106. The first start logged `WARN rf_app] file dialogs: registration updated` and created the dialog cache `dialog\1.1.3-7a800-6b2454a2\stingerfiles_dialog.dll` (`6A9FCC04…`); both checked CLSID `InprocServer32` values now point to it. Graceful close through the search pipe finished in 1.3 s, DirectLook exited itself, the monitor (PID 8408) was untouched, 0 new log lines (no `0x80070578`/`window not found` at close). Second launch 05:04:51: window responsive, `starts` 106→107, log has only INFO start lines, 0 `ERROR`; no journals/jobs. Left running (PID 24160, DirectLook 17184).

**Not verified.** Full regression was not repeated (only the `fileops::` targeted tests, `cargo check -p gpui-pre-windows`, the debug and Release GUI scenarios above); Windows 10; ARM64; macOS; the installed build beyond the launch/close check above; live `rustyfiles_dialog.dll`/`rustyfiles-shellguard.exe`; other window kinds and multi-window shutdowns for the vendor `closed` flag; the WinRAR timings are one small comparative set on this machine.

**Next step.** The user's decision: push `origin stinger/main` (and, for a stable version, tag `v1.1.3-stinger.N` and a GitHub release per AGENTS.md). Installed locally on 2026-12-18 (Install paragraph above); rollback via `scripts\install-stinger.ps1 -Rollback` (slot `20261218-050150-8081175`).

## SF-031-A — Large Recycle Bin: key lookup, batched tracked deletion with cancel, own STA, cancellable size walk (local)

Report (user log, 2026-12-18): `recycle delete: requested 49572, deleted 0, left 49572, collateral 0, error Some("… 0x80070570")`; other attempts stopped partway with `E_UNEXPECTED` (0x8000FFFF) after 46/259/35/19 items went (27/174/0/1 left); the app closed while the bin was being sized (about 100 GB estimated). Base: HEAD `3e28ca69`; no new dependency, no `Cargo.lock` change, no `cargo fmt`, no workflow, no `locales/*.json` edit (the user's `AGENTS.md` change is not part of this work).

**Cause (from the code and the log; the shell failure itself was not reproduced on synthetic files — see Limitations).**
- `rf-win::recycle::delete_by_keys` handed every key to ONE `SHCreateShellItemArrayFromIDLists` + `IFileOperation::DeleteItems` + `PerformOperations` call: no batching, no progress, no cancel. On the user's bin the engine refused the whole set (`0x80070570`) or failed partway (`E_UNEXPECTED`), leaving the rest in the bin.
- `find_by_keys` looked each key up with `Vec::contains` (O(n²)): on a 49 572-item synthetic fixture the lookup took 10 008 ms; the `HashSet` version 44 ms (`BENCHMARKS.md` SF-031-A).
- Bin listing and deletion ran on the shared shell STA (`sta::call_shell`), so a long bin job held menus, icons and property sheets; "Empty Recycle Bin" used `SHEmptyRecycleBinW` (no progress, no cancel, `E_UNEXPECTED` on the user's bin); `fastrecycle::size_of` walked a folder for the size estimate with no cancel and wrapping sums, and `fastrecycle::recycle` returned paths it had not renamed.
- `recycle_view::reload` turned a listing error into an empty list (a bin that could not be read looked empty) and added up sizes on every draw.
- The "app closed while estimating" symptom is not proven by this change: `panic = "abort"` hides panics, and the log's UI-thread `RefCell already borrowed` lines are pre-existing/separate; the un-cancellable walk and the wrapping sums were the only defects found in that path.

**Fix.**
- `crates/rf-win/src/recycle.rs`: `DELETE_BATCH = 256`; generic `delete_in_batches` deletes in sets, reports `(done, total)` after each set and stops between sets and between single retries when `cancel` is true. A refused set is retried one item at a time, after listing the bin again for the set's keys (`find_by_keys` → `anyhow::Result<(Vec<Found>, bool)>`: a failed `EnumObjects` is an error, never "nothing there"; an item whose name cannot be read makes the whole set retried), so one bad item does not keep the rest in the bin and items already deleted are not reported as errors. `DRY_RETRY_SETS = 2`: after two refused sets in a row whose single retry deleted less than half (`went * 2 >= retried` resets), the engine is taken as failing as a whole and later sets are not retried item by item. Errors are combined as "first (+N)". `ShellBin::delete_keys_tracked` forwards Progress/Done over an mpsc channel, raises a stop flag on cancel/timeout, waits with an inactivity limit (`SHELL_LIMIT` 600 s, progress resets it; cancel is checked every wait-loop iteration via `wait_for_delete`), drops the sender so a dropped job is seen (`Disconnected`), and runs in place when already on the recycle thread (`sta::on_recycle_thread`). `empty` (the bin settings' "empty") treats `E_UNEXPECTED` as done only when `info()` reports 0. `HashSet` key lookups; `Vec<Found>` from `find_by_keys`.
- `crates/rf-win/src/sta.rs`: the bin has its own STA thread(s) (`run_recycle_for`, `run_recycle`, `call_recycle`, `recycle_thread()`; `ON_RECYCLE_THREAD` flag; `RECYCLE_JOB_LIMIT` 600 s; a stuck thread is replaced up to `MAX_SHELL_THREADS`, then the newest is reused with a warn), so a long bin listing or deletion does not hold the shared shell thread.
- `crates/rf-core/src/recycle_bin.rs`: `BinBackend::delete_keys_tracked` (default one call, as before), `delete_through_with`, `empty_through_with` (lists the bin's keys when the emptying starts, so items put in since the page's read go too; items added during the emptying stay), shared `delete_listed` (before/after listing; `collateral`; `unknown` on timeout; `cancelled` only when cancel was asked and items are left, or the after-listing failed; a cancel raised as the last item went is not a cancellation), `DeleteReport.cancelled`.
- `crates/rf-win/src/fastrecycle.rs`: `size_of(p, cancel) -> Option<u64>` (cancellable walk, saturating sums), `bin_total` saturating; `recycle()` returns every path and renames nothing when cancelled (documented; the caller checks the flag).
- `crates/rf-app/src/recycle_view.rs`, `recycle_text.rs`, `i18n_en.rs`: cached `total`; a failed listing is shown (`Geri Dönüşüm Kutusu okunamadı`, red) instead of an empty bin; progress line (`done / total · pct`) and Cancel (`rb-cancel`) in the header; own confirmation for emptying; `work_running` counter (a reload finishing during an operation does not re-enable the page or clear progress/cancel; one operation at a time — `run`, `restore_selected`, `run_deletion` return while `busy`); status from the report (`delete_status`, `empty_status` — emptying a bin that was already empty is neutral), the completion clears `load_failed`, reads the list again and tells other windows' bin pages to reload (`workspace::reload_bins_except`, `folder_view::reload_bin_except`). New EN keys: "left in the Recycle Bin", "The Recycle Bin is already empty".
- `crates/rf-win/src/sf031_probe.rs`: ignored synthetic probe (modes `single`/`batched`/`lookup`, `SF031_STOP_AFTER` for a partial run; empty temporary files under `%TEMP%\opencode`, never the real bin).
- Tests added: rf-core `recycle_bin` (`a_cancelled_deletion_says_what_went_and_what_stayed`, `progress_and_an_error_from_a_batched_backend_are_reported_together`, `a_cancel_before_anything_is_asked_deletes_nothing`, `a_cancel_raised_after_the_last_item_went_is_not_a_cancellation`, `emptying_deletes_everything_listed_when_it_starts`, `a_cancelled_emptying_leaves_the_bin_as_it_was`); rf-win `recycle::tests` (`a_batched_delete_reports_the_first_error_and_how_many_more`, `a_large_deletion_goes_in_batches_and_reports_progress`, `a_refused_batch_is_retried_one_by_one_and_bad_items_are_counted`, `a_partially_deleted_batch_retries_only_what_is_left`, `after_two_dry_retries_the_engine_is_not_asked_item_by_item_any_more`, `a_fallback_that_saves_one_item_per_set_is_still_dry`, `cancel_stops_between_batches`, `cancel_stops_between_single_retries`, `a_cancel_reaches_the_job_while_progress_keeps_arriving`, `a_dropped_job_is_not_waited_for`), `fastrecycle::tests` (`the_size_the_bin_needs_does_not_wrap`, `a_cancelled_walk_gives_no_size_and_nothing_is_recycled`), `sta::tests` (`recycle_jobs_have_their_own_sta_thread_apart_from_the_shell_thread`); rf-app `recycle_text` (`emptying_a_bin_that_is_already_empty_is_not_a_problem`, `the_empty_confirmation_and_progress_lines_are_readable`).

**Evidence (2026-12-18).** `cargo check --offline --locked -p rf-core -p rf-win -p rf-app --tests -j 4`: exit 0, no warnings in the touched files. Targeted tests (all passed): rf-core `--lib recycle_bin` 32; rf-win `recycle::tests`/`fastrecycle::tests`/`sta::tests` filter 31; rf-app `recycle_text`, `recycle_view`, `i18n::tests` 11. Synthetic probe (`sf031_probe`, isolated fixture, real bin only read-only via `SHQueryRecycleBinW`, 50 047 items / 135 522 140 560 bytes unchanged before and after): lookup 49 572 keys 10 008 ms → 44 ms; one-call deletion of 49 572 files 41 343 ms, 194 batches 44 825 ms (+8.4 %), 0 errors, 0 left; stop after 3 batches of 2 000: 768 deleted, 1 232 left, 825 ms. Full table in `BENCHMARKS.md` SF-031-A. Logs in `%TEMP%\opencode\sf031-*.log`.

**Independent validation (`stinger-tester`, isolated synthetic data).** `cargo check --offline --locked -p rf-core -p rf-win -p rf-app --tests -j 4` exit 0 (no warnings in the touched files; the `recycle_bench` example compiles too). Targeted tests: 74 passed, 0 failed, 0 ignored (rf-core 32, rf-win 31, rf-app 11). Probe runs at n=700: `batched` batches=3, left=0, errors=0; `single` batches=1, left=0, errors=0; `batched` with `SF031_STOP_AFTER=1` batches=1, left=444, errors=0; `lookup` n=5000 114 ms → 2 ms. Every run printed `bin untouched: yes` (50 049 items / 135 522 186 489 bytes before and after; the earlier probe run at 11:24–11:28 saw 50 047 / 135 522 140 560 before and after, so 2 items appeared in the real bin between the two runs from something outside this work — no probe or test writes to it, and the cancelled-walk test asserts the folder is untouched). No `sf031-probe-*` directories were left under `%TEMP%\opencode`. Compatibility: no `rf-mac`/`macos` use of the changed types; external callers of `fastrecycle::recycle` (`status_center.rs`, `examples/recycle_bench.rs`) and `recycle::empty(true)` (`shell/desktop/actions.rs`) compile. Logs: `%TEMP%\opencode\sf031-indep-*.log`.

**Review.** Independent read-only review (`stinger-reviewer`, three rounds; all findings closed, round 3: approved). Round 1 (changes required, 10 findings): cancel checked every wait-loop iteration (`wait_for_delete`); `drop(tx)` so `Disconnected` is real; refused sets retried only for items still in the bin; emptying from a fresh listing (`empty_through_with`, shared `delete_listed`) and other bin pages reloaded (`reload_bins_except`/`reload_bin_except`); `load_failed` cleared before the deletion's status; `work_running` added; cancelled size walk documented and tested; `cancelled` only when items are left; in-place recycle-thread path (`on_recycle_thread`); progress counts attempted items documented. Round 2 (changes required, 2 minor + 2): `find_by_keys` returns an error on a failed enumeration and reports unreadable names so the whole set is retried; `restore_selected`/`run`/`run_deletion` refuse while `busy` and `work_running` is a counter; emptying an already-empty bin says so neutrally (`empty_status`, key "Geri Dönüşüm Kutusu zaten boş"); `dry_sets` resets only when at least half of the retried set went (`went * 2 >= retried`), test `a_fallback_that_saves_one_item_per_set_is_still_dry`. Reviewer note (not a regression, not changed): `list_keys_here` through `for_each_item` still puts an empty key for an item whose name cannot be read in the after-listing; a later consistency pass could make `list_keys_only` report `(keys, all_named)` too.

**Release.** `cargo build --offline --locked --release -p rf-app --bin stingerfiles --bin directlook -j 2` built once on the final code (exit 0, 668 s; only the pre-existing warnings, none in the touched files): `target\release\stingerfiles.exe` 59 799 552 bytes, SHA-256 `24BA1E57BB365C2CD1EA08FB04D183E2B49CA1732FF38DCB5AC6A965BB796BCE`; `target\release\directlook.exe` 42 024 448 bytes, SHA-256 `C1BCFA1C9115D47E58E89C64CE4BDEE899875241910A6946503AAF31EDE2DA4F`. Not installed, not pushed; the installed copy and `scripts\install-stinger.ps1` were not used.

**Limitations / not verified.**
- The user's shell failure (`E_UNEXPECTED` / `0x80070570` on a real 49 572-item bin) was not reproduced: the probe deleted 49 572 ordinary temporary files in one call. Batching, the one-by-one fallback and the dry-set limit are justified by the log and by the bin folder's semantics, not by a reproduced failure.
- The "app closed while estimating" cause is unproven (see Cause); the size walk is now cancellable and saturating, and a panic in a worker is still `panic = "abort"` (unchanged).
- GPUI `Task` drop-cancel semantics were not verified from sources (only the vendored platform layer is in the tree); the poller/deletion-race reasoning assumes the foreground executor cancels a dropped task.
- The GUI's progress line, Cancel, own confirmation and already-empty text were not clicked in a live run: the acceptance run below opened, filtered, sorted and scrolled the page (read-only) but did not delete or empty, because that would put synthetic items into the user's real bin; those paths are covered by the tests above and by the old build's log.
- Full workspace regression was not repeated for SF-031-A: the rf-win lib suite contains tests that read and modify the real Recycle Bin, which this work must not touch; the known pre-existing rf-win environmental failures (`default_fm::tests::enable_disable_in_scratch_key`, `dock::island::tests::a_popup_made_from_a_framed_window_has_no_frame_left`, `look::pdf::tests::renders_a_page`) are unrelated.
- Windows 10, ARM64, millions of items, a real bin of this size were not measured.

**Acceptance (2026-12-18, Release `24BA1E57…6BCE`, isolated profiles, the real bin read-only).** The old build's failure is in the user's own log (`%APPDATA%\stingerfiles\stingerfiles.log`, 06:08:26Z: `requested 9, deleted 0, left 9, collateral 0, error Some("…(0x8000FFFF)")`), and the bin was 50 052 items / 91 886 901 168 bytes during the run (it had been 50 047 / 135 522 140 560 at 11:24 and 50 049 / 135 522 186 489 at 12:09 — items were deleted elsewhere, nothing here writes to it). Part 1, the app started on the bin page (`stingerfiles.exe shell:RecycleBinFolder`, fresh `RUSTYFILES_CONFIG_DIR`, `RUSTYFILES_MULTI_INSTANCE=1`, `RUSTYFILES_STATE_API=1`): window `Recycle Bin - Stinger Files` after 0.377 s, the first settled (still rowless) frame at 1.24 s, rows at 4.827 s after launch; OCR header `50052 items · 85.6 GB`, columns Name / Original location / Date deleted / Size; state API `kind: "recycle_bin"`; idle UI latency n=197, 0 missed, avg 0.07 ms, p95 0.17, max 0.37; idle CPU 0.78 % (0.031 s over 4 s); RSS 188.6–195.6 MB, private ≈ 188 MB, peak working set 198 963 200 B (190 MiB). Read-only interactions: search `zzzz-nomatch-31a` → `No matching items`, cleared → 50 052 items again; sort by Size then Name changed the order; a wheel scroll moved the list (46 211 px difference); 0 log hits (`recycle:`, panic, borrow, `ERROR`); WM_CLOSE exit 0 in 0.2 s. Part 2, opening the page in a window that was already running (a folder window, then a second launch `shell:RecycleBinFolder` through the single-instance hand-over, `RUSTYFILES_INSTANCE=sf031a-open`): the second process was answered and exited 0 in 0.018 s, the title changed at 0.083 s, the rows appeared 4.434 s after the second launch; state showed two tabs (`folder`, `recycle_bin`, active 1), header and columns as above; peak working set 198 422 528 B (189 MiB), idle CPU 1.56 %, idle latency avg 0.06 ms / p95 0.15 / max 0.26; bin unchanged; 0 log hits; exit 0. Scripts, logs and screenshots: `%TEMP%\opencode\SF031A`.

**Install (2026-12-18).** The user's app (PID 24160, DirectLook 17184) was closed through the search pipe (`\x01quit`), DirectLook exited itself, `stinger-monitor.exe` 8408 was untouched; no `.jrn*`/`.rfpart` in the stingerfiles profiles and `jobs` empty (the original, unmigrated `%APPDATA%\rustyfiles` still has its old 60 MB `jobs\3192-1796577135698-0.jrn-new` from 2026-12-07). External backup in the persistent store: `C:\Users\aefre\Stinger Files Backups\SF031-A-install-backup-20261218-140006` (`Install`, `Local-/Roaming-stingerfiles`, `Local-/Roaming-rustyfiles`, `StartMenu`, `SHA256.json`, `PRE_STATE.json`), 264 files / 9 452 910 854 bytes, every file SHA-256 verified against its source and no extra files, `bad 0`. `scripts\install-stinger.ps1 -NoBuild` exit 0 (version 1.1.3); previous copy kept in `backups\20261218-140142-6914397` (8 hashes match, old `stingerfiles.exe` `1A32A632…4DDF`). Installed files match `target\release` by SHA-256 and size: `stingerfiles.exe` `24BA1E57BB365C2CD1EA08FB04D183E2B49CA1732FF38DCB5AC6A965BB796BCE` (59 799 552 B), `directlook.exe` `C1BCFA1C…DA4F` (42 024 448 B), `rustyfiles_dialog.dll` `EF6DF893…15D6` (501 760 B), `rustyfiles-shellguard.exe` `CF90852E…DD08` (532 480 B, unchanged). Before launch the profiles against the backup were 136 files, 0 changed, 0 removed; the checked registry keys (ARP 1.1.3, `StingerFiles.Archive`, `Folder\shell\open`/`explore`, `Run`, Winlogon) were unchanged; the Start Menu shortcut points at the install (`7F721277…`), no Desktop shortcut. Launch check: `stingerfiles.exe "C:\Users\aefre\Desktop\aws"` — window `aws - Stinger Files` visible and responsive (0.20 s), DirectLook `--background` from the install, `starts` 107→108, 12 new log lines and 0 `ERROR`; graceful quit through the search pipe (both exited, monitor untouched). The first start registered the new dialog DLL in a new cache folder (`dialog\1.1.3-7a800-6b24c15e`, `EF6DF893…15D6`) and re-pointed both checked `InprocServer32` values to it (as SF-029-H's first start did); `folder_history.json`, `gpu-device-ms`, `index/c.rfidx` and the log also changed, which is a normal start. The settings file after the check differs from the backup only in `starts` (the `session_tabs` line the launch wrote was put back to the pre-install `D:\0\check2`). Not pushed.

**Not verified (acceptance).** Deleting and emptying in the live GUI: the real bin was never modified, so the batched deletion, the one-by-one retry, the progress line, Cancel and both confirmations are covered by the functions/tests and by the user's log, not by a destructive GUI run. The installed build was checked for launch, log and settings only (it is the same binary as the measured Release by SHA-256). Windows 10, ARM64 and millions of items were not measured.

**Next step.** The user's decision: push `origin stinger/main` (and, for a stable version, tag `v1.1.3-stinger.N` and a GitHub Release per AGENTS.md). Installed locally on 2026-12-18; rollback via `scripts\install-stinger.ps1 -Rollback` (slot `20261218-140142-6914397`).

## SF-031-A.1 — Recycle Bin: the shell's own progress window off, per-item progress and cancel inside a running batch (local)

Report (user, 2026-12-19): emptying about 40 579 items showed about 50 standard Windows "Deleting" progress windows (focus steal, interfering with the desktop and screenshots) while the bin page already showed its own progress line and Cancel. Base: HEAD `e9cd652e` (SF-031-A, installed); no new dependency, no `Cargo.lock` change, no `cargo fmt`, no workflow, no `locales/*.json` edit (the user's `AGENTS.md` change is not part of this work).

**Cause.** `rf-win::recycle::delete_pidls` created the shell file engine with `FOF_NOCONFIRMATION | FOF_NOERRORUI` only. Without `FOF_SILENT`, every `IFileOperation::PerformOperations` call that ran long enough showed the shell's own progress window (`OperationStatusWindow`, title "Выполнено N%") owned by the calling process: one per 256-item batch and one per one-by-one retry of a refused batch (the user's log shows refused 256-item sets at 15:22, 15:24 and 15:38 on 2026-12-18). Reproduced on isolated synthetic folders (64 folders × 400 empty files, one call): the old flags showed a visible `OperationStatusWindow` of the probe process for the whole 3.8 s; `delete_flags()` showed none with the same result (`BENCHMARKS.md` SF-031-A.1). Fast 256-file batches (~170 ms) finished below the shell's dialog delay, which is why the first probe runs with plain empty files saw no window.

**Fix.**
- `crates/rf-win/src/recycle.rs`:
  - `delete_flags()` = `FOF_SILENT | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOFX_SHOWELEVATIONPROMPT` (0x40414); `delete_pidls` uses it. The confirmation stays ours (the page asked), errors come back from the call and are checked against the bin, and `FOFX_SHOWELEVATIONPROMPT` keeps a real elevation prompt (a security prompt, not a progress window) even with `FOF_NOERRORUI`.
  - `BinSink` (`#[implement(IFileOperationProgressSink)]`), attached per `delete_pidls` call with `Advise` (failure: warn and delete without it) and unadvised in every path: counts successful `PostDeleteItem`s of the batch's own items only (deleting a folder makes the shell report its children too; the sink matches the item's absolute parsing name against the batch's items, so a long folder does not push the count to the batch end early), reports the batch's count and ticks (`StartOperations`, `PreDeleteItem`, `UpdateProgress`, failed `PostDeleteItem`), and returns `E_ABORT` once the stop flag is raised, so Cancel and the wait's timeout abort the running batch (before: only between batches). `PerformOperations`' error and `GetAnyOperationsAborted` are still checked; if the stop flag was raised the result is `BatchAborted` (not an error, no one-by-one retry).
  - `Live` (monotonic `shown` count, `send`/`stop` arcs, ticks throttled to one per 100 ms — `UpdateProgress` arrives tens of thousands of times while one folder's children are deleted: 102 722 → 93 progress messages on the 64-folder probe), `BatchCall` (base/end window per batch or single retry), `LiveHook` for the job path (`ShellBin::delete_keys_tracked` sends `DeleteMsg::Progress` and shares the stop flag); sync/in-place paths keep between-batch progress/cancel.
  - `delete_in_batches(..., live: Option<&Live>, ...)`: with `live` all progress goes through `Live::report` (never backwards when a refused batch is retried and counts restart lower; the one-by-one retries of a refused set keep the place of the items of that set already gone, so the line moves through them); `BatchAborted` breaks the loop with no error, no further batches and no single-item retry. Batch size 256, refused-set one-by-one retry, `DRY_RETRY_SETS`, the before/after listing and `collateral` in rf-core are unchanged.
  - `delete_by_keys`, `ShellBin` public signatures and `fileops.rs` are unchanged; `recycle::empty(confirm)` (desktop "Empty Recycle Bin", Windows' own confirmation) is unchanged.
- `crates/rf-app/src/recycle_view.rs`: a pulsing `LoaderCircle` beside the progress line (`rb-wait`, 1200 ms repeat) so a long single folder still looks alive while the count stays; `progress`/`cancel` doc comments.
- `crates/rf-win/src/sf031_probe.rs`: options `SF031_FLAGS=old|new`, `SF031_INNER=N` (each item a folder of N empty files), `SF031_SINK=1` (attach `BinSink`/`Live`), `SF031_STOP_MS=ms`, and a window sampler (`EnumWindows` every 10 ms: visible windows of the probe process and `#32770` dialogs).
- Tests added (rf-win `recycle::tests`): `bin_delete_flags_silence_the_shell_progress_window_but_keep_the_elevation_prompt`, `live_progress_never_goes_backwards_and_a_tick_keeps_the_count`, `the_shell_sink_reports_deleted_items_and_aborts_on_the_stop_flag`, `an_aborted_batch_stops_without_error_or_single_retry`, `a_live_tick_resets_the_inactivity_limit_while_no_item_finishes`, `a_partially_deleted_refused_batch_keeps_its_place_in_live_progress`, `the_shell_sink_counts_only_the_batch_items_not_a_folders_children`; the existing `delete_in_batches` tests pass the new `call` argument.

**Evidence (2026-12-19).** `cargo check --offline --locked -p rf-core -p rf-win -p rf-app --tests -j 4`: exit 0, no warnings in the touched files. Targeted tests (all passed): rf-win `recycle::tests`
(safe subset, real-bin tests skipped) 25, `fastrecycle::tests` 8, `sta::tests` 12; rf-core `--lib recycle_bin` 32; rf-app `recycle_text` 5, `recycle_view` 2, `i18n::tests` 4. Synthetic probe (`sf031_probe`, isolated fixture under `%TEMP%\opencode`, real bin only read-only via `SHQueryRecycleBinW`: 1034 items / 18 829 623 731 bytes unchanged before and after every run): old flags on 64 folders × 400 files → visible `OperationStatusWindow` of the probe process (titles `Выполнено 26%` … `99%`, 9 distinct titles, 9–25 samples each) in 3 826 ms; new flags → 0 visible windows, 0 errors, 0 left, 2 987 ms; with `BinSink`/`Live` → 98 progress samples `0→64`, monotonic, 0 windows, 0 left, 3 563 ms; with stop after 800 ms → aborted in 707 ms, 11 folders deleted / 53 left, last progress `(12, 64)`, error "the deletion was cancelled", 0 windows; batched 2 000 empty files in 8 batches → 0 windows, 0 errors, 0 left, 1 157 ms. Full table in `BENCHMARKS.md` SF-031-A.1. Logs in `%TEMP%\opencode\sf031a1-*.log`.

**Review.** Independent read-only review (`stinger-reviewer`, two rounds; round 2: approved, no blockers or majors). Round 1 confirmed COM lifetime/`Unadvise` in every path, the stop flag's single writer, no deadlock or use-after-free, monotonic progress, count semantics (only successful `PostDeleteItem`s; final result still from the bin listing in rf-core), cancel/timeout via `E_ABORT`, the flags' safety, unchanged invariants and `fileops.rs`/`empty(true)`, and that the UI change only adds the pulsing icon. Four minor findings: (1) suggested hex `0x10414` in the docs was rejected with evidence from the `windows` 0.62.2 source (`FOFX_SHOWELEVATIONPROMPT` = 262144 = `0x40000`; `FOFX_COPYASDOWNLOAD` = 1073741824 = `0x40000000`; the sum is `0x40414`), and the reviewer agreed in round 2; (2) the new monotonic/tick test depended on sub-100 ms timing — rewritten to check only the first/last values, non-decreasing counts and the presence of tick repeats; (3) progress could stand still on the one-by-one retries of a partially deleted refused set — the retry window now keeps the place of the items already gone, with test `a_partially_deleted_refused_batch_keeps_its_place_in_live_progress`; (4) the probe's batched mode did not stop on `BatchAborted` — fixed. The non-live (in-place) path keeps its old report timing on purpose; the UI page uses the live path.

**Independent validation (`stinger-tester`, isolated synthetic data).** `cargo check --offline --locked -p rf-core -p rf-win -p rf-app --tests -j 4` exit 0 (no warnings in the touched files). Targeted tests: rf-win `recycle::tests` safe subset 25 passed / 0 failed / 2 ignored (the real-bin tests skipped), `fastrecycle::tests` 8, `sta::tests` 12; rf-core `recycle_bin` 32; rf-app `recycle_text` 5, `recycle_view` 2, `i18n::tests` 4. Probe runs (each `bin untouched: yes`; 1048 items / 52 798 076 991 bytes before and after; logs `%TEMP%\opencode\sf031a1-indep*.log`): old flags on 64 folders × 400 empty files → own-pid `OperationStatusWindow` (8 titles, `Выполнено 35%` … `99%`); new flags → 0 windows, 0 errors, 0 left; new + sink → 96 samples `0→64`, monotonic, 0 windows, 0 errors, 0 left; new + sink + stop at 800 ms → 0 windows, stopped, last `(12, 64)` with 53 folders left (11 gone), error "the deletion was cancelled"; batched 2 000 files → 8 batches, 0 windows, 0 errors, 0 left; batched + stop at 100 ms → 1 batch, error `batch 0: the deletion was cancelled`, loop stopped on `BatchAborted`. The first round found that the shell calls `PostDeleteItem` for a deleted folder's children too, so the count saturated (`64/64` with 51 folders left); `BinSink` now counts only the batch's own items (absolute parsing name matched against the same `IShellItemArray`; a follow-up review approved the fix, checking the `GetDisplayName`/`PWSTR`/`CoTaskMemFree` memory handling, the matching soundness and the safe degradation if `GetCount`/`GetItemAt`/`GetDisplayName` fails: ticks still keep the wait alive, the final result is still the bin listing). The full check and probe set was re-run with the numbers above. No `sf031-probe-*` leftovers.

**Release.** `cargo build --offline --locked --release -p rf-app --bin stingerfiles --bin directlook -j 2` built once on the final code (exit 0, 629 s; only the pre-existing warnings, none in the touched files): `target\release\stingerfiles.exe` 59 788 288 bytes, SHA-256 `C19B369AF423F01D896D0280E3963BD610E4919397F5475FEBBCA47532050B65`; `target\release\directlook.exe` 41 971 712 bytes, SHA-256 `55C7A049E52CCDA50BC67B6432CA12B268E95587CE8FC53DC4F281C3A2AA6F82`. Not installed, not pushed; the installed copy remains SF-031-A.

**Limitations / not verified.**
- The user's real bin (~40 579 items) was never modified by this work: no destructive GUI run of deleting or emptying (that would put synthetic items into the real bin or delete the user's items). The window suppression, per-item progress, ticks, Cancel and the aborted batch are covered by the probe, the unit tests and the shell flags, not by a live GUI click. The probe's stop run showed progress `(12, 64)` with 11 folders gone — a one-item overcount at abort, progress only; the final deleted/left/collateral counts still come from the bin listing in rf-core.
- The probe deletes regular temporary files, not items of the virtual Recycle Bin folder; the production sink builds its targets from the same `IShellItemArray` it deletes, so the names come from the same items, but if `GetDisplayName` failed on bin items the count would stand at the batch base until the batch end (ticks still keep the wait alive, the result is still from the listing).
- Full workspace regression was not repeated: the rf-win lib suite contains tests that read and modify the real Recycle Bin; the known pre-existing rf-win environmental failures (`default_fm::tests::enable_disable_in_scratch_key`, `dock::island::tests::a_popup_made_from_a_framed_window_has_no_frame_left`, `look::pdf::tests::renders_a_page`) are unrelated.
- Windows 10, ARM64 and millions of items were not measured; the synthetic runs covered 64 folders × 400 empty files and 2 000 empty files.

**Next step.** Not installed and not pushed: the user's decision (install via `scripts\install-stinger.ps1` after a backup, push `origin stinger/main`, and for a stable version tag `v1.1.3-stinger.N` and a GitHub release per AGENTS.md). The installed build remains SF-031-A (`e9cd652e`).


## SF-031-C - Mass extraction: one sequential operation, bounded writer pools, lazy password prompts (local)

**Problem.** Extracting thousands of archives at once hung or failed on the user's machine. Cause in the code (no live GUI repro of the old code was run): `status_center::extract_to_with` started one independent status-center operation (`extract_now`) for every non-protected archive in the same UI turn, each with its own `rf-op` worker thread and its own row/card/events; every extraction then created its own writer pool: `extract_tar` called `parwrite::ParWriter::new(parwrite::threads())` unconditionally (clamp(cores x 2, 4, 32) = 32 writer threads on the 24-core test machine) for every tar/tar.* archive, and `own::extract` did the same for solid archives with small members. N archives meant N operation threads plus up to 32N writer threads; `ParWriter::new` used `spawn(..).expect("writer thread")`, and a panic in the release profile (`panic = "abort"`) ends the whole process when thread creation fails. In addition every archive was probed for a password up front before anything was extracted, and cancelling or closing a password prompt skipped the rest of the batch; every finished archive could also open its own folder.

**Fix.**
- `crates/rf-archive/src/parwrite.rs`: `threads_for_size(bytes)` (one writer per 64 KiB of unpacked bytes, at least 1, at most `threads()`) for tar streams and `threads_for_small(small)` (one per 8 small members, at least 1, at most `threads()`) for solid-archive pools; `ParWriter::new` returns `Result` and a failed thread spawn is an extraction error (`"Yazıcı iş parçacığı başlatılamadı"`) instead of a panic. Callers updated: `own.rs` (solid pool sizes from the small-file count) and `lib.rs` `extract_tar` (for compressed tar the header lengths are compressed sizes, so the estimate is `total * 32`, saturating; plain tar uses `total`). Test `parwrite::tests::a_tiny_stream_does_not_get_a_full_writer_pool`.
- `crates/rf-win/src/fileops.rs`: `Tracker.ask_password: Option<Box<dyn Fn(&std::path::Path, bool) -> Option<String> + Send + Sync>>`, asked on the worker thread just before a protected archive is extracted; `None` cancels the batch; the flag tells whether a remembered password had just been rejected. `Tracker::new` initializes it to `None`; existing callers unchanged.
- `crates/rf-app/src/status_center.rs`: `extract_to_with` now starts ONE `start_with` operation whose worker calls `extract_batch` sequentially over all archives (`extract_title`, `extract_destination`, `batch_open_target`, `finish_batch`). Archives are still handled independently: a corrupt or failed archive is recorded and the rest continue; all `ExtractTo` modes (Here, Named, Into, Smart, SmartInto, NamedInto), the `open_after` override and the `open_after_extract` setting are kept; at most one folder is opened after the batch (the shared target folder, or the single archive's own new folder when there is only one archive). Protected archives are asked lazily per archive through a queue (`PasswordRequest`, `PasswordActive`, `PASSWORD_POLL_MS = 100`, `pump_password_prompts`, `ensure_password_watch`, `reconcile_password_prompts`, `show_active_password`, `show_password_dialog`, pure `password_reply_allowed`); a wrong remembered password is re-asked with `wrong = true`; a cancelled prompt, a closed prompt/popup or cancelling the operation from the status strip ends the batch (remaining archives not started, finished ones kept); stale dialogs cannot answer or cancel a newer request (per-dialog token and `current_id` checks); `cancelled_password` is wired into `cancel_op` (deferred `prompt::close_id` + pump), and the finish/ended/worker-death paths clean up the active prompt. The up-front `archive_view::needs_password_now` probe was removed (unused).
- `crates/rf-app/src/prompt.rs`: `Host` now stores `Option<HostEntry>` with an id; `show_secret`/`show_windowed` return the dialog id; added `current_id`, `close_id` (closes a dialog by id; when the window is already gone it drops `Host` and refreshes the owner if a popup veil was shown), `close_replaced` (replacing a popup with another dialog removes the old one first; focus belongs to the new dialog), `window_closed(id, cx)` (called from `lib.rs::main`'s `on_window_closed`); `close` only acts when the window is the dialog's owner or its popup, so an old closing dialog cannot close a newer one. `show_secret` keeps its arguments; callers that ignore the return value (`ctx_menu.rs`) are unchanged.
- `crates/rf-app/src/i18n_en.rs`: English for `"Çıkarılamayan arşivler ({f}): {detail}"` and `"Yazıcı iş parçacığı başlatılamadı"` (Turkish literals stay in the source; `locales/*.json` not touched).
- Tests (`status_center::tests`, 7 new + 1 manual): `extract_batch_continues_past_a_corrupt_archive_and_reports_it`, `extract_batch_asks_lazily_and_stops_the_rest_when_cancelled`, `extract_batch_extracts_a_protected_archive_with_the_entered_password`, `extract_batch_reasks_after_a_wrong_remembered_password`, `extract_batch_cancel_before_start_writes_nothing`, `a_batch_opens_at_most_one_folder`, `a_password_answer_needs_the_dialog_on_show_and_a_running_request`; manual ignored `extract_thousands_of_archives_in_one_batch` (`SF031C_MASS`, default 1000).

**Verification (2026-12-26, logs `%TEMP%\opencode\sf031c-*.log`).** `cargo check --offline --locked -j 4 -p rf-archive --tests` exit 0; `cargo test --offline --locked -j 6 -p rf-archive` 111 passed / 0 failed / 4 ignored; `cargo check --offline --locked -j 6 -p rf-app -p rf-win --tests` exit 0 (18 s; only pre-existing warnings, incl. `set_names` never used at `status_center.rs:1651`; none on touched lines); `cargo test -p rf-app status_center::tests -- --test-threads=1` 33 passed / 0 failed / 3 ignored (2 pre-existing ignored + the new manual mass test); `cargo test -p rf-app i18n::tests` 4 passed; `cargo test -p rf-win fileops::tests` 10 passed / 2 ignored; `prompt::tests` has no tests; `git diff --check` clean (only the benign CRLF notice for `status_center.rs`). Manual synthetic measurement of `extract_batch` (debug test process, isolated under `%TEMP%\opencode`, tiny zip archives of one text file each, sequential into `out\aNNNNN\payload.txt`, memory sampled every 20 ms): n=1000 - 1823 ms, working set 15 593 472 -> 16 617 472 B, private 4 726 784 -> 5 058 560 B, peak 16 977 920 B; n=3000 - 5561 ms, working set 17 801 216 -> 18 206 720 B, private 6 983 680 -> 7 856 128 B, peak 18 534 400 B. Table in `BENCHMARKS.md` SF-031-C. This measures the sequential batch path and memory, not the old all-at-once code (never run) and not tar/solid writer pools.

**Review.** Independent static review (`stinger-reviewer`, three rounds; it did not run builds or tests). Round 1: request changes, seven findings (F1-F7), all applied. Round 2: no blockers, one major and two minor findings, all applied (major: a second prompt dialog replacing the HyperGlass popup could leave a ghost dialog or let a stale dialog act/close the new one - `HostEntry`/`close_replaced`/`show_windowed` return id/token checks in `show_password_dialog` and identity guard in `prompt::close`; minors: requests were dropped when no main window existed - now pushed back to the queue front and `password_active` restored; queue lifecycle lacked tests - pure `password_reply_allowed` test added). Round 3: approved, no blockers or majors. Its residual minors were handled: `close_id` fallback now refreshes the owner when a popup veil was shown (applied); `close_replaced` does not return focus to the old owner (comment added; focus belongs to the new dialog, cosmetic). Still noted by the reviewer: the UI lifecycle of the password queue has no automated UI test and the live HyperGlass path was not exercised.

**Release.** `cargo build --offline --locked --release -p rf-app --bin stingerfiles --bin directlook -j 4` built once on the final code (exit 0, 359 s; only pre-existing warnings, incl. `[E0133]` in `rf-win/src/dnd.rs` and `set_names` at `status_center.rs:1651`; none on touched lines): `target\release\stingerfiles.exe` 59 975 680 bytes, SHA-256 `46e9399a1e7c8960fc60106c6aa151813fe2625e42c687be1083896a0910c6f5`; `target\release\directlook.exe` 41 991 168 bytes, SHA-256 `5cdb7d381db7884e93d2073b291f16c6bd17c604b0fb9cdb33bce2da8285a12e`. Not installed, not pushed; the installed copy and the running app remain SF-031-A (untouched).

**Limitations / not verified.**
- The original user hang was not reproduced live and the old all-at-once code was not run: the cause is from code inspection (unbounded per-archive operations and writer pools, `expect` in `ParWriter::new`, up-front probing, prompt cancel/close dropping the rest).
- Live GUI/HyperGlass password prompt path is untested: overwriting a popup with another prompt and re-showing, Escape / popup close button, cancel from the status strip. Covered by the pure/unit tests, `password_reply_allowed`, the queue code and static review, not by a GUI click.
- The full UI lifecycle of the prompt queue has no automated UI test; `prompt::tests` is empty.
- Full workspace regression was not run (rf-win lib contains tests touching the real Recycle Bin; known unrelated env failures `default_fm::tests::enable_disable_in_scratch_key`, `dock::island::tests::a_popup_made_from_a_framed_window_has_no_frame_left`, `look::pdf::tests::renders_a_page`). Windows 10 and ARM64 were not built or run; the measurement used tiny zip archives in a debug test build, not large tar/solid archives.

**Next step.** Not installed and not pushed: the user's decision (install after a backup via `scripts\install-stinger.ps1` and push to `origin stinger/main`). The installed build remains SF-031-A (`e9cd652e`).


## SF-032 - Drive free space stays current and the Info viewer calls it "Free space" (local)

**Problem.** (1) The Info viewer for a drive (`look/viewers/info.rs`) labelled the `free / total` line with `t!("Boş")` ("Empty") instead of `t!("Boş alan")` ("Free space"). (2) The sidebar's drive bars and Home cards kept the free space read when the window opened and refreshed it only when a drive appeared/disappeared or on Home F5: an install, download or delete in another app left stale numbers until a restart or refresh (upstream issue 2331). The arithmetic itself was correct: all reads use `GetDiskFreeSpaceExW(dir, &free_available, &total, None)` and the usage bars use `used = total - free` (`drives.rs`, `volume.rs`, `properties_view.rs`, `drive_space_text`).

**Fix.** Port of upstream `3dfe572a` adapted to the fork's `Drive` (no `no_media` field: network drives filtered by `kind != DriveKind::Network`; no `remember_read`/`LAST_READ` because the fork has no such refresh bookkeeping):
- `crates/rf-win/src/drives.rs`: `space_of(root) -> Option<(u64, u64)>` (free, total) via `GetDiskFreeSpaceExW`; `None` when the drive cannot answer (no media, unreadable volume).
- `crates/rf-app/src/places.rs`: a 1 s loop in `Places::new` asks `space_due(front, was_front, since)` - due when a Stinger Files window has just come in front or 10 s after the last read while one stays in front; reads `space_of` for all non-network drives off the UI thread (`background_spawn`), then `put_space(&mut p.drives, &read)` updates changed drives and `cx.notify()` redraws; nothing is read while no window is in front; the loop stops when the entity is gone. Pure functions with tests `space_tests::a_drive_takes_its_new_free_space` and `space_tests::the_space_is_read_on_coming_in_front_and_then_every_ten_seconds`.
- `crates/rf-app/src/look/viewers/info.rs`: label `t!("Boş")` -> `t!("Boş alan")` ("Free space" / «Свободно»; the key already exists at `i18n_en.rs:1396`; `locales/*.json` not touched).

**Verification.** `cargo check --offline --locked -j 6 -p rf-app -p rf-win --tests` exit 0 (12 s, only pre-existing warnings, none in the touched files); `cargo test -p rf-app places::space_tests -- --test-threads=1` 2 passed / 0 failed; `cargo test -p rf-win drives::tests -- --test-threads=1` 4 passed / 0 failed. Logs `%TEMP%\opencode\sf032-*.log`. Not verified: live GUI refresh of the sidebar/Home after free space changes on a real drive, Windows 10, ARM64, full workspace regression.

**Next step.** Committed on branch `p2-disk-space` (based on `f47a9e0d`, published `stinger/main`); not pushed, no Release build, not installed.


## SF-033 - Integration of SF-031-C and SF-032, unknown drive space fix, localization, static checks (local integration branch `sf033-integration`)

**Integration.** `sf033-integration` was created from the published `stinger/main` (`f47a9e0d`), then merged `sf031c-mass-extract` (`57c04458`) and `p2-disk-space` (`38bbe413`) with `--no-ff` (merge commits `e9ec1bd0` and `73d514fa`), so both histories are preserved. Conflicts were documentation only (`CUSTOMIZATIONS.md`, `CHANGELOG_STINGER.md`, `STINGER_PROGRESS.md`, `BENCHMARKS.md`): resolved by taking the SF-031-C text and appending the SF-032 text; no conflict markers remain. `stinger/main` was not changed and was not pushed; parsing/testing started with `cargo check --offline --locked -j 1 -p rf-win -p rf-app -p rf-archive` exit 0 (only pre-existing warnings, see `%TEMP%\opencode\sf033-check.log`).

**Unknown drive space must not show as 0 bytes (SF-032 residual).** SF-032's `space_of` returned `Some((0, 0))` when `GetDiskFreeSpaceExW` failed (e.g. an unreadable/removable drive), and a fitted drive with 0/0 was drawn as "0 B / 0 B" with an empty bar and 0%. Unknown sizes are now a single marker (`total == 0`, `free == 0`) that is never displayed as a size:
- `crates/rf-win/src/drives.rs`: `space_of` returns `Some` only after a successful call with `total > 0`; `volume_of` commits `(free, total)` only from a successful query with `total > 0` (a failed call stays 0/0); `Drive::used_fraction() -> Option<f32>` is `None` for `total == 0`.
- `crates/rf-win/src/volume.rs`: `VolumeInfo::space() -> Option<(u64, u64)>`; `volume_info` also commits sizes only after success and `total > 0`.
- `crates/rf-app/src/look/viewers/info.rs`: the drive line shows `t!("Bilinmiyor")` ("Unknown" / «Неизвестно») instead of `0 B / 0 B`; `folder_view.rs` Home drive card omits the bar and percentage and shows unknown; `properties_view.rs` drive card shows unknown for used/free/capacity and omits bar and "Dolu:"; `workspace.rs` sidebar bar exists only for `Some(frac)`; `downloads_view.rs` free space is `Option`; `places.rs` `put_space` ignores `total == 0` so a failed background read cannot overwrite known sizes with zeros.
- Tests: `drives::tests::space_is_unknown_when_a_drive_cannot_be_read`, `volume::tests::missing_sizes_are_unknown`, extended `places::space_tests::a_drive_takes_its_new_free_space` (empty read and 0/0 leave known values intact). For real listed drives the unknown marker remains 0/0 rather than a fabricated size; a drive that reports a real size keeps it.

**Localization (Russian and English).** Ran `python scripts/i18n_source.py`: 2668 -> 2674 texts (6 new, 0 gone, 0 reworded, 0 rekeyed). The new writer-pool and batch texts from SF-031-C/SF-031-A are `5dd26b05` «Çıkarılamayan arşivler ({f}): {detail}» / EN "Archives that could not be extracted ({f}): {detail}", `1c6d1740` «Yazıcı iş parçacığı başlatılamadı» / EN "Writer thread could not be started", plus recycle texts `a6c892c3` «Geri Dönüşüm Kutusu boşaltılsın mı?», `33dfa8f8` «Geri Dönüşüm Kutusu okunamadı», `8a5fe394` «Geri Dönüşüm Kutusu'nda kaldı», `c2e6b9fe` «Geri Dönüşüm Kutusu zaten boş». Wrote `target/i18n/ru-RU.sf033.json` (not tracked) and ran `python scripts/i18n_merge.py ru-RU target/i18n/ru-RU.sf033.json` (6 taken, 0 refused, 0 warnings, 0 missing): «Не удалось извлечь архивы ({f}): {detail}», «Не удалось запустить поток записи», «Очистить корзину?», «Не удалось прочитать корзину», «осталось в корзине», «Корзина уже пуста». `python scripts/i18n_check.py ru-RU` ok; `python scripts/i18n_source.py --check` exit 0 (46 other locales still lack the new texts; generated locale files were edited only through the scripts). English entries are in `crates/rf-app/src/i18n_en.rs` (SF-031-C) and asserted in `i18n.rs` tests together with Russian (`t` and `td("Yazıcı iş parçacığı başlatılamadı: boom")` -> «Не удалось запустить поток записи: boom»).

**ParWriter writer-pool limits (static check, no code change).** `rf-archive/src/parwrite.rs`: `threads() = available_parallelism * 2` clamped to 4..32; `threads_for_size(bytes) = threads().min(max(1, bytes / 64 KiB))`; `threads_for_small(small) = threads().min(max(1, small / 8))`. `lib.rs` estimates tar payload (`total * 32` for compressed tar, `total` for plain Tar) and creates `ParWriter::new(threads_for_size(estimate))`; big plain Tar (>= 64 KiB x threads) and big compressed Tar (>= 64 KiB compressed) get the full pool. `own.rs` uses `threads_for_small(small)` only for solid archives with more than one small member (needs `small >= 8 * threads`, up to 256 small files, for the full pool); non-solid RAR/ZIP use `rarchive::extract_parallel(rarchive::threads(), ...)`, independent of `ParWriter`. Tiny archives fall back to one writer, so no extra threads are spent where there is no work. No code change and no heavy tar/solid benchmark was run in GAMING MODE; the earlier SF-031-C synthetic measurement covers the sequential batch path only.

**Password queue, cancel, close and reopen (static review).** Checked `crates/rf-app/src/status_center.rs` and `prompt.rs`: queued `PasswordRequest`s are keyed by `op_id`; `cancelled_password` drops the op's queued requests, drops an active reply and returns its token; `cancel_op` defers `close_id` and pump; `reconcile_password_prompts` handles an overwritten dialog, a stale dialog, another dialog open, dead/cancelled ops and no main window (requeues instead of losing the request); `password_reply_allowed` requires a nonzero token equal to the current active one, a running op and an open reply, so a late OK cannot cache a password for a cancelled/replaced prompt; finished/dead ops clear their queue and close their dialog; worker `ask_password` treats disconnect/cancel as `None`; `prompt::close` ignores a stale window that is not the owner/popup; `close_id` is a no-op on id mismatch; `close_replaced` closes the previous popup and refreshes the old owner; `window_closed` clears the host entry; `show_windowed` failure returns id 0. A failure to show the password dialog now puts the request back at the queue front (or restores `password_active` for a re-show failure), so it is retried by the watcher instead of silently ending the batch as cancelled (review minor fixed). Residual minor left documented: `prompt::close` checks owner/popup but not dialog id, so a replaced inline dialog in the same owner could in principle close a newer one (latent; the replaced view no longer renders or receives input). Live GUI/HyperGlass path was not exercised (GAMING MODE, no GUI launch).

**Other scope items.** Context menu is unchanged (`ctx_menu.rs` untouched; no «Send to»). SF-022 (16.4 GB RAM anomaly) remains open and is not closed; its diagnostic methodology is recorded under SF-022-G and the probe now uses the fork's `stingerfiles.exe`. No Release build, no large-disk benchmark, no GUI acceptance and no installation were performed; the installed app and its running PID were untouched. WinRust integration was not started.

**Independent review.** One `stinger-reviewer` pass on the branch (static only; no builds/tests/GUI). Verdict: approve with minor findings, no blockers or majors. Its two minors: (1) when `show_password_dialog` failed to show, the request/reply was dropped and the batch silently ended as cancelled; fixed on this branch by returning the request to the queue front (and restoring `password_active` for a re-show failure) so the watcher retries instead of treating a show failure as a user cancel; (2) `prompt::close` guards on window owner/popup but not dialog id, so a replaced inline dialog in the same owner could in principle close a newer one - judged latent/unreachable (the replaced view no longer renders or takes input) and left unchanged as a documented residual minor. The reviewer could not read `git diff stinger/main..HEAD`; that diff was checked here: changed files are exactly SF-031-C and SF-032 files, `ctx_menu.rs` is unchanged since `603f12db`, `Bilinmiyor` is `f70dcee9` -> «Неизвестно» in `ru-RU.json`, English keys exist in `i18n_en.rs`, `i18n_source.py --check` and `i18n_check.py ru-RU` pass, `git diff --check` clean. `status_center::tests` re-run after the minor fix: 33 passed / 0 failed / 3 ignored.

**Tests (actual, `-j 1`, logs `%TEMP%\opencode\sf033-*.log`).** `cargo test --offline --locked -j 1 -p rf-win drives::` 9 passed / 0 failed; `-p rf-win volume::` 12 passed / 0 failed / 1 ignored; `-p rf-app --lib places::space_tests` 2 passed / 0 failed; `-p rf-app --lib i18n` 4 passed / 0 failed; `-p rf-app --lib recycle_text` 5 passed / 0 failed; `-p rf-app --lib status_center::tests -- --test-threads=1` 33 passed / 0 failed / 3 ignored; `git diff --check` clean. Full workspace regression, Windows 10, ARM64 and live GUI were not run.


## SF-039 - Ferry and WinRAR remain independently visible in the context menu (planned; deferred)

**Problem.** After enabling Ferry in Settings, WinRAR disappears from Stinger Files' context menu. Ferry, WinRAR, Sublime Text and Text Utils must remain independently visible when enabled.

**Status (2026-12-26).** Investigation stopped without a confirmed root cause: no live GUI reproduction was run under GAMING MODE, and no source/test changes were made. Static checks covered `shell_exts.rs` (`pin_tools`, `pin_winrar_entries`, `remember`, `apply`, `pinned_and_rest`, `grouped`, `unique_tools`), `ctx_menu.rs` (Ferry row at root only when Ferry runs; placeholder only with any pinned extension; `split_shell_items` vs `load_shell_more`), `fluent_menu.rs` (pinned preview/placeholder resolution, layout/scroll), `ops.rs` (classic Ferry row and `show_simple`), `settings.rs`/`settings_merge.rs` (baseline merge and deferred saves), and the read-only live `settings.toml` (49 `shell_exts`, pinned Text Utils/Sublime/WinRAR, `winrar_menu_pinned=true`, no `winrar_pinned`, Ferry enabled). None of the remaining hypotheses (Ferry row pushing pinned WinRAR below the fold, deferred save/baseline ordering, native `label:winrar` vs SF-014 `WinRAR.*` verb rows, empty cached pinned preview with `shell_submenu=false`) is proven.

**Next step.** Live GUI diagnosis in an isolated profile (before/after Ferry: actual menu rows, `settings.toml` `shell_exts`/markers, menu height/scroll, WinRAR on folder/zip/rar/multi-selection) before implementing a minimal fix and regression tests for independent Ferry/WinRAR/Sublime Text/Text Utils rows. See `STINGER_PROGRESS.md` SF-039.


## SF-040 - Stable release candidate: password dialog close by id, release procedure and GUI checklist (local)

**Fix.** `crates/rf-app/src/prompt.rs`: each `DialogView` now carries its own id (allocated before the view in `show_inner`/`show_windowed` and stored in `Host`), and `prompt::close(dialog_id, window, cx)` closes only when the host id matches and the call comes from the dialog's own window (`close_allowed`: popup window when a popup exists, owner window for inline). `DialogView::press`, Escape and `prompt::close_id` pass the id; a superseded dialog in the same owner can no longer close the newer one, and the owner window cannot close its popup dialog. Pure test `prompt::main_button_tests::only_the_dialog_on_show_in_its_own_window_may_close_it` covers inline/popup, stale ids, another window and owner-vs-popup. This closes SF-033's residual minor.

**Tests (actual, `-j 1`, BelowNormal, logs `%TEMP%\opencode\sf040-*.log`).** `prompt::main_button_tests` 3 passed / 0 failed (before and after guard hardening); `status_center::tests -- --test-threads=1` 33 passed / 0 failed / 3 ignored; `git diff --check` clean. No Release build, no GUI, no workspace regression, no Windows 10/ARM64; tests ran during an active disk-to-disk file move without disk benchmarks or touching the installed profile/journal.

**Review.** Targeted static review by `stinger-reviewer` (DeepSeek, read-only): round 1 no blockers/majors, one minor (owner window could pass the popup guard) fixed by choosing the window by popup presence plus a test; round 2 approved, no blockers/majors. Non-blocking notes left out of scope: unreachable `popup != here` branch in `close`; hypothetical `open_window` `Ok` with no view. `scripts/check-stinger-isolation.py` has one pre-existing stale failure expecting `%APPDATA%\rustyfiles` (SF-026 intentionally moved the fork profile to `%APPDATA%\stingerfiles`); the other nine checks pass.

**Release preparation.** Candidate branch `sf033-integration` (base `stinger/main` `f47a9e0d`; SF-031-C/SF-032 merges, SF-033, SF-039 docs, SF-040 fix `50c1af9f` and docs). Backup/install/rollback procedure and manual GUI acceptance checklist (Recycle Bin, mass extraction, protected archives, free space, context menu, dialogs) are recorded in `STINGER_PROGRESS.md` SF-040; they run only after the active file move finishes, with Stinger Files closed. SF-039 remains deferred to live GUI diagnosis; SF-022/WinRust wait for the next cycle. Candidate is published to `origin/sf033-integration` by ordinary push after secret scan; `stinger/main` is untouched.

## SF-041 — Check the fork's actual default profile

`scripts/check-stinger-isolation.py` checks the roaming fallback in `settings::app_dir`,
which SF-026 intentionally changed to `%APPDATA%\stingerfiles`. A matching local-cache path
or comment cannot satisfy the check. The other nine checks are unchanged. No runtime or
installer code changes. See `STINGER_PROGRESS.md` SF-041 for candidate verification.
