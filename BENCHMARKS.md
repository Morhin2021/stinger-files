# Benchmarks and the mass drag-and-drop scenario

Numbers are from the machine the fork is developed on, a Windows 11 x64 PC. They are indicative, not a
promise: hardware moves the absolute values. What matters here is the **method** and the **before/after**
within a single machine.

## Build

| Command | Result |
|---------|--------|
| `cargo test -p rf-app --lib --no-run` (cold, deps from scratch) | ≈ 3 m 07 s |
| `cargo test -p rf-app --lib --no-run` (incremental) | ≈ 18 s |
| `cargo test -p rf-app --lib` | ≈ 10 s, 1310 passed / 1 failure (environmental, below) |
| `cargo test -p rf-win --lib` | ≈ 11 s, 2476 passed / 3 failures (all environmental, below) |

**After SF-005/SF-006/SF-007 (2026-12-06, release 1.1.3-stinger.2 build).** Same commands, same machine:
the numbers above. The only `rf-app` failure is the OneDrive-redirected Documents folder, and the three
`rf-win` ones are the scratch `HKCU` key, DWM rounding and PDF rasterization - all four were confirmed earlier
to fail on a clean upstream v1.1.3 checkout in the same conditions, and every module that touches them is
upstream's. Everything else, including the 9 new `shell_exts` tests, the 8 `dnd` tests, the 3 conflict-dialog
tests and the 28 conflict-engine tests, passes.

### The failing tests on this machine (none from the fork)

- `rf-app` `icon_theme::tests::special_folders_...`: the Windows `Documents` known folder is redirected into
  OneDrive with the localized name `Документы`, so the test's hard-coded English `Documents` path does not
  resolve. Fails the same way on a clean upstream checkout here.
- `rf-app` `transfer_view::tests::speeds_are_in_the_apps_own_sizes`: **flaky** — its own comment says another
  test walks through every interface language at the same time, and the speed's unit suffix follows the current
  language (`/s`, `/sn`, `/วินาที`). It passed in the final run.
- `rf-win` `default_fm::tests::enable_disable_in_scratch_key` (writes the real `HKCU` default-file-manager
  keys), `dock::island::tests::a_popup_..._has_no_frame_left` (depends on DWM rounding and the display
  configuration) and `look::pdf::tests::renders_a_page` (PDF/font rasterization). These modules are untouched by
  the fork, so the failures are not from it; none of them touch drag-and-drop.

## Public-release preparation (2026-12-07, `v1.1.3-stinger.2`)

Same machine, SF-011 branch. The code changed is the compile-time assets (icon, wordmark, version resources) plus
one fork example that never compiled; the affected tests are the `brand` ones.

| Command | Result |
|---------|--------|
| `cargo build --release --locked -p rf-app --bins -p rf-dialog -p rf-shellguard` | ✅ 4 m 05 s (incremental, remapped paths) |
| `cargo test -p rf-app --lib brand::` (debug) | ✅ 2 passed / 0 failed |
| `cargo test --release -p rf-app --lib brand::` | ✅ 2 passed / 0 failed |
| `cargo test --workspace --locked` | see below |

The ready icon is checked in the built files, not only in the source: all 9 frames (16–256 px) of `stinger.ico`
appear verbatim in `rustyfiles.exe`'s resource section, and its version resource reports
`ProductName = Stinger Files`, `CompanyName = Stinger Files (fork of rustyfiles by Gelen Medya)` and the MIT
copyright line. Settings, registry and single-instance names are untouched (compile-time assets only).

## Mass drag-and-drop scenario (SF-007)

**Setup.** A folder tree of **256,000 folders**, each with **one subfolder and one file** = **768,000
filesystem objects**, on one NTFS volume.

```powershell
# Representative generator (run once, on a scratch volume):
$root = 'R:\dragbench'
for ($i = 0; $i -lt 256000; $i++) {
  $d = Join-Path $root ("f{0:D6}" -f $i)
  New-Item -ItemType Directory -Force -Path (Join-Path $d 'sub') | Out-Null
  New-Item -ItemType File -Force -Path (Join-Path $d 'file.txt') | Out-Null
}
```

**Actions measured.** (1) Select all and start a drag within the same volume; (2) drop into the same volume;
(3) Ctrl+X then Ctrl+V; (4) drag the selection onto Windows Explorer. Watch: time to first paint after the
mouse moves, whether the window answers, peak working set, and whether the drop completes without data loss.

**Root cause (2026-12-06).** The drag payload is an OLE drag whose cost was paid per item:
`rf_win::dnd::data_object` builds the shell data object with one `ParseDisplayName` per item (off the UI
thread — it delays the drag, it does not freeze the window); and **`rf_win::dnd::is_invalid_drop` ran on the
UI thread on every frame the pointer was over a drop target**, walking the whole selection twice. The latter
is the freeze while hovering. The GPUI fork's own drop target also renders the whole file list on the UI
thread at `DragEnter`/`Drop` (not our crate). Full account in `CUSTOMIZATIONS.md` SF-007.

**Fix.** Two changes, both in `crates/rf-win/src/dnd.rs`:
- `is_invalid_drop_as` keeps the last verdict of the running drag (keyed by the drag's number, the selection's
  size, the target and the kind), so a hover over one target costs one scan, not one per frame.
- `data_object` serves a selection of more than `HDROP_PAST` (4096) items as a plain `CF_HDROP` file list
  (`HdropObject`) instead of a shell item list. The shell item list needs one `ParseDisplayName` per item; the
  file list is one block of memory. Ordinary drags keep the shell item list (its drag picture and formats).

**Payload cost (off the UI thread), `rf-win` example `drag_object_cost`** (builds N files, times
`dnd::data_object`, then reads the whole CF_HDROP list back and checks every path):

| Items | Before | After |
|-------|--------|-------|
| 50,000 | **2.21 s** | **0.01 s** |

**Reading the list back (2026-12-06).** The harness `drag_integration` builds the drag payload from a real
512,000-folder/256,000-file tree and reads it back both ways. `DragQueryFileW` walks the block from its start
for every index, so reading N paths is O(N²) *inside Windows*:

| Items | `DragQueryFileW` (per item) | `dnd::hdrop_paths` (one pass) |
|-------|-----------------------------|-------------------------------|
| 50,000 | 37.703 s | **0.010 s** |
| 256,000 | **1037 s** (first run) | **0.032 s** |

Building the 256,000-item payload itself: **0.047 s**. Paths identical in every run; `DragQueryFileW` still
verified the same list at 50,000. The 256,000-item full run (same volume, scratch folder): tree creation
221.5 s (SSD cache warm: 100.7 s on the second run), copy 195.0 s, same-volume move 79.8 s, cancel audit
passed with every one of the 256,000 files present exactly once after cancelling mid-run. The 50,000-item full
run: copy 48.0 s, move 22.4 s, cancel audit passed.

Where the 2.21 s went (same example run, timed in parts at 50,000 items):

| Step | Time |
|------|------|
| bind the parent folder | 0.030 s |
| one `ParseDisplayName` per item | **1.271 s** |
| `SHCreateDataObject` over all child PIDLs | 0.022 s |

So the per-item shell parse was the cost, and the `CF_HDROP` block removes it. At 256,000 items the payload
now costs well under a tenth of a second instead of the ~11 s it would have taken. The remaining cost is the
GPUI fork drop target's own read of the file list at `DragEnter`/`Drop`; that is a plain walk (no COM) and
lives in `gpui-pre-windows`, outside this crate.

> Note: generating 768,000 objects takes minutes and much disk space. The scenario lives on a scratch
> volume and is removed afterwards; it never touches the user's real files.

## Independent archives (SF-001)

**Method.** A pure check of the split maths plus a real write. `archive_ranges(82_000, 4)` must be
`[(0,20500),(20500,41000),(41000,61500),(61500,82000)]`; `archive_ranges(82_001, 4)` must put the remainder
in the **last** archive; `archive_ranges(2, 10)` must not make more archives than items. The write test makes
10 files and 4 archives and lists each archive to check the counts are `2, 2, 2, 4`.

**Result.** Both tests pass (see the commit for SF-001). Cost per extra archive is one more pass of the
normal archive core over its chunk; no extra threads and no whole-file buffering are added by the fork.

## Shell extension arrangement (SF-006)

**Method.** A release-mode ignored test (`cargo test -p rf-app --release --lib shell_exts:: -- --ignored`)
arranges a menu of **60 shell extensions**, one pinned, one hidden, a group of them, `apply` called 10,000
times over clones of the list - the work every right click adds on top of the shell's own menu.

**Result.** **16.94 µs per menu**. Registration (`remember`) of a known list is a linear pass with no
allocation for known keys; the settings file is written only when a new extension appears, 600 ms after the
menu work settles. Opening a menu costs the same as before the fork, to within microseconds.

## Upstream checker (SF-004)
**Method.** One unauthenticated request to
`https://api.github.com/repos/gelenmedya/rustyfiles/releases?per_page=10`, a 15 s timeout, off the UI thread,
once per configured interval (default 24 h) and once 30 s after start. Pure parsing is unit-tested.

**Result.** No measurable idle cost between checks; the request itself is a single small GET.

## Massive clipboard operations (SF-008)

**Setup.** Same machine. A scratch folder with `N` empty directories (simulating a huge selection). The
`clipboard_integration` example measures: time to `set_files` (copy/cut), time to `get_files` (paste), and
verifies all paths and the operation kind (Copy vs Move).

**Root cause.** The "Shell IDList Array" (CIDA) was built for every selection size. It requires one
`SHParseDisplayName` per item to create PIDLs — O(N) expensive COM calls. For 356,000 items this blocked the
clipboard (held open), consumed ~11 GB RAM, took ~17 minutes, and spiked CPU to 20–40%.

**Fix.** Skip CIDA for selections > `CIDA_PAST` (4096). A plain `CF_HDROP` list is built in one linear pass
and is sufficient for Explorer to paste files; the CIDA only adds "Paste shortcut" and the shell's drag image.

**Results (`clipboard_integration` example, release build):**

| Items | Copy to clipboard | Read back (paste) | Notes |
|-------|-------------------|-------------------|-------|
| 1,000 | 0.002 s | 0.001 s | CIDA created |
| 5,000 | 0.002 s | 0.001 s | **CIDA skipped** (first > 4096) |
| 50,000 | 0.021 s | 0.006 s | |
| 256,000 | 0.101 s | 0.054 s | |
| 356,000 | 0.135 s | 0.075 s | Original bug report size |
| 500,000 | 0.194 s | 0.103 s | |

Before the fix (estimated from the CIDA cost): 356,000 items → ~17 minutes, 11 GB RAM, clipboard locked.
After: **0.135 s**, ~MBs of RAM, clipboard never blocked. The system clipboard remains responsive to other
applications throughout.

**Cross-volume:** Verified — a cut (Move) on one volume and paste on another correctly triggers the
cross-volume copy+delete path in `fastcopy::transfer`.

**Safe cancellation:** The clipboard write is atomic (single `OpenClipboard` → `EmptyClipboard` → `SetClipboardData`
→ `CloseClipboard`); there is no partial state. A cancelled paste is handled by `fastcopy`'s tracker (same as
any move).

**Tests.** `clipboard_integration` example (manual, runs on scratch temp folders only). All existing
`clipboard::` and `cid_tests::` unit tests pass.
## SF-020 — recovered tree, 2026-12-12

Snapshot 0646f7b9, cargo 1.100.1, isolated config and multi-instance.
`cargo test --locked --offline -p rf-app -p rf-win -p rf-core`: compile 33.01 s, wall 55.39 s, exit 101.
App 1330 passed/14 ignored, core 481/0, win 2485/40 plus 4 failures:
`default_fm::tests::enable_disable_in_scratch_key`, `dock::island::tests::a_popup_made_from_a_framed_window_has_no_frame_left`,
`look::pdf::tests::renders_a_page`, `netprobe::tests::a_server_nobody_answers_is_told_within_the_limit`.
Log: `%TEMP%\opencode\sf020-20261212-125235\baseline.log`. Not a runtime memory baseline.

## SF-021 — 2026-12-12

Independent isolated rerun with `--no-fail-fast`, `%TEMP%\opencode\sf021-test.log`:
app 1332 passed (including both new tests), core 481, win 2485. Across library
summaries 4298 passed, 54 ignored, same four failures as SF-020, exit 101.
No live extension timing or visual measurement.

## SF-022 — isolated cold opens, not a before/after optimization

`cargo build --offline --locked -p rf-app --bin rustyfiles` (e0590f5d, debug).
SHA-256 `4c8f5259eb619416daac25a422f1d37795bd30b63c8874f00184c63038277768`.
`python scripts/sf022_sample.py 0 --seconds 20` and `python scripts/sf022_sample.py 100000 --seconds 30`.
Windows, RTX 4080 SUPER, fresh config each time. Python 3.14, installed psutil 7.2.2
and pywin32. One visible window, zero-length TXT, one sample per ~1 s. Windows
PrivateUsage and PagefileUsage coincided; do not sum them. Bytes, final sample:

|Files|Samples|WS / peak|Private / commit / peak commit|GPU dedicated / shared|Threads / handles / GDI / USER|
|---:|---:|---|---|---|---|
|0|19|103530496 / 107683840|79536128 / 79536128 / 83943424|42033152 / 258048|52 / 728 / 55 / 34|
|100000|29|124211200 / 142823424|104292352 / 104292352 / 126709760|46166016 / 258048|52 / 814 / 55 / 37|

Both exited normally (0) after WM_CLOSE. Last five private-byte samples identical
within each run. `%TEMP%\opencode\sf022-cujf9oek` and `sf022-gugwo5gt`: build
hash, samples.csv, manifest, config, retained fixtures. Folder history confirms the
100k directory, not the number of items rendered. No thumbnail churn, navigation,
transfers, DirectLook (multi-instance suppresses it), long soak or leak conclusion.
PowerShell script policy was not changed; initial Python probe failed on PyHANDLE
context management and closed its child normally; results above use explicit Close.

## SF-024-A — 2026-12-12

Before fix, two pooled TAR members (3 and 5 bytes) extracted successfully under
a 7-byte cap. After fix, focused regression passed. Logs under
`%TEMP%\opencode\sf024-131334`. Independent isolated `cargo test --offline
--locked --no-fail-fast -p rf-archive -p rf-app -p rf-core -p rf-win` after
adding selective extraction: 69 + 1332 + 481 + 2485 = 4367 library tests passed,
55 ignored, same 4 SF-020 failures, exit 101. Do not double-count the nested
one-test subprocess. Log `%TEMP%\opencode\sf024a-verify\cargo-test.log`.

## SF-024-B — 2026-12-12

Both original collision cases failed before the patch. During review a duplicate
exclusive open broke four tests, fixed before the final run. All five focused
tests passed, including concurrent writers, Unicode path over 260 characters,
an archive inside the source, a late destination, existing edit part and `.002`.
Logs `%TEMP%\opencode\sf024b-133218\`. Same isolated four-crate command as A:
1332 + 74 + 481 + 2485 = 4372 library tests passed, 55 ignored, same 4 SF-020
failures, exit 101 (`%TEMP%\opencode\sf024b-20261212-134420\test.log`).
Windows only. No external RAR, macOS or network filesystem validation.

## SF-024-C — 2026-12-12

Before fix, one ZIP member reached the isolated junction target. After fix it
remained empty for ZIP, pooled TAR and a TAR directory entry (focused logs
`%TEMP%\opencode\sf024c-134703`). Tester ran B's command plus `--workspace`.
Unfiltered summaries: 5157 passed, 4 failed, 60 ignored, exit 101. Of those,
app 1332, archive 75, core 481 and win 2485 passed; only rf-win failed (SF-020
four). Log `%TEMP%\opencode\sf024c-verify-20261212-134945\test.log`. No forced
changes to system settings, no external archive engine validation.

## SD-001 — upstream HTTP engine only

`%TEMP%\opencode\sd001-engine-135440`: extracted HyperDownload v0.2.1.
Offline locked workspace resolution blocked by missing axum; standalone
unseeded resolution rejected yanked serde_derive; original lock needed missing
bytes 1.12.2. A standalone manifest with upstream engine dependencies and a
copy of Stinger's lock as seed resolved offline (ureq 3.5.1, serde 1.0.229,
sha2 0.10.9). Local resolved lock SHA-256
`eb9cf253b3045334cf60e29b2b1459d3b345dd5094a03272af4013cd3a6f4c67`.
Unchanged `src` and `tests`; `local-deps.log`: 11 unit + 10 loopback HTTP
tests passed, including ranges, single stream, lost connections, changed file,
restart, cancellation, checksum, internet marking and occupied names. This is
not verification of the released binary or a Stinger Download build.

## SF-024-D — 2026-12-12

Tester three-crate run `%TEMP%\opencode\sf024d-20261212-140023\test.log`:
merge replay passed. Four baseline failures plus `speeds_are_in_the_apps_own_sizes`
(`44,0 МБ/sn` vs ASCII MB assertion) and `torn_and_corrupt_tails_are_dropped`
(`!in_use` immediately after close). Both passed isolated in
`sf024d-rerun-140157\isolated.log` and in fresh full three-crate repeat
`sf024d-confirm-140209\confirm.log` (same temp parent). Repeat: app 1333, core
481, win 2485 passed, 54 ignored; exit 101 with four baseline failures. No
test relaxed. Intermittent failures remain unresolved; no clean upstream reproduction.

## SF-028 — 2026-12-12 synthetic Windows debug example

`crates/rf-win/examples/sf028_integrity.rs`. 356000 synthetic Unicode paths,
in-process HDROP only. 10000 real 32-byte files, fresh unique directory, SHA-256
manifest. Only verified copies were passed to `fastdelete::delete_without_shell`.
All sources rechecked afterward. Neither system clipboard nor Explorer touched.

|Run under `%TEMP%\opencode`|HDROP build / through decode|Copy|Delete|Exit|
|---|---|---|---|---|
|sf028-integrity-20261212-140814|1.366 / 2.001 s|1.802 s|0.668 s|0|
|sf028-peak-kx8_9bx9|1.207 / 1.772 s|1.887 s|0.646 s|0|

First manifest SHA-256 `A103E43471AE21D56AF7B591214B911711C24DEB6487A51F9704566228E536A6`.
The post-exit process counters were unavailable, so a second run sampled the
live example (`memory.csv`, 260 samples). OS peak WS 341131264 bytes, peak
commit 344080384 bytes, last sampled private 9494528 bytes. These are **not**
the GPUI process. CIDA is skipped above 4096 by `clipboard.rs:69,102`.
Retained synthetic fixtures and logs; no broad deletion.

## SF-022 — deletion baseline, 2026-12-13

`python -B scripts/sf022_delete.py COUNT MODE`, isolated debug rf-win test process,
real nonrecursive watcher, Touched map, tracker and four delete workers. Manifest
of relative paths and logical lengths, raw `metrics.csv` + stage timestamps under
`%TEMP%\opencode\sf022-delete-<suffix>`. Each row is a separate process. CPU is
cumulative seconds including setup. MiB, peak WS/commit from OS high-water marks;
private at completed and ~2 s after releasing collections. No GPU instance reported
(not measured as zero). GDI 0, USER peak 1. No forced working-set changes.

|Suffix|Mode / files|Operation s|Peak WS / commit|Private completed / settled|CPU s|Peak handles / threads|Watch batches|
|---|---|---:|---|---|---:|---|---:|
|mjifk56z|flat 10000|0.614|21.0 / 9.3|7.3 / 4.3|1.88|233 / 11|1|
|uedd65f4|sparse 10000|0.602|19.9 / 9.3|7.2 / 4.1|2.20|227 / 11|1|
|b9buyvjd|flat 100000|9.461|63.8 / 55.8|40.4 / 4.5|24.58|227 / 11|8|
|6s7u10p4|300 directories × 1000|12.684|79.3 / 76.7|4.6 / 4.6|49.94|228 / 11|1|
|fcoxuw2a|flat 700000|69.778|359.0 / 377.2|268.8 / 5.7|184.80|229 / 8|53|
|txydqt4n|mock bin 10000|3.357|24.8 / 14.4|11.4 / 4.8|3.89|227 / 7|5|
|z45hby5a|mock bin 100000|33.184|110.9 / 104.4|76.1 / 3.8|41.78|227 / 7|45|

Sparse = 100 GB decimal logical only (FSCTL_SET_SPARSE), not physical IO.
`bin` uses internal recycle_one with a private mock directory; no real Recycle
Bin query, shell notification, UI, COM fallback or shell restore. Generated
records retained for inspection. 100k: selection 25.1 MiB, Touched 40.0,
results 76.1, **cloning results 104.4**, retained undo alone 33.8, released 3.8.
Counted 100000 named progress callbacks; no GUI queue modeled. Real undo/redo
history, view reloads, icon lifetimes and allocator retention in a long-lived
process are not covered. The reported 16.4 GB is not reproduced.

## SF-022-B — 100000 mock-bin paths, same probe, 2026-12-13

|Case / suffix|Peak commit MiB|Private retained / settled MiB|Operation s|
|---|---:|---|---:|
|baseline z45hby5a|104.4|33.8 / 3.8|33.184|
|move results icdabc5u|76.3|41.0 / 3.6|35.801|
|move and reserve exact bin paths uhvrjlbg|70.3|35.8 / 4.0|35.792|

Last run peak WS 81252352 bytes, commit 73682944, 227 handles, 7 threads,
GDI/USER 0/1, CPU 44.125 s including setup, no GPU instance. All 100000
pairs retained in order; Vec capacity 131072, zero unused path bytes. Reduced
transient peak, **not** an improvement in retained memory or elapsed time.
One run per variant, no application-level RAM or speed claim. Also independently
verified 10000 nested (`hat7qppf`, 0.277 s) and 17 targeted safe tests across
rf-app/rf-win/rf-core. No full rf-win rerun: some tests query the real bin.

## SF-024-E — isolated decoder verification

50 passed in seven nonempty positive filters (4 PSD, 7 design, 13 decode,
2 package vector, 7 package verbs, 10 image cache, 7 thumbnail cache).
`%TEMP%\opencode\sf024e-verify-20261213-130446\test.log`. Initial invocation
with misplaced filters failed at argument parsing; separate suites succeeded.
`parse_icon` matched zero and is not counted. No GUI or speed claim.

## SF-024-F — Nearby integrity

Initial compile failed (moved `resume`); corrected ownership and counted actual
received bytes for speed estimates. Final independent `cargo test --offline
--locked --no-fail-fast -p rf-nearby --lib --test loopback -- --test-threads=1`:
11 unit and 8 loopback passed, 0 failed or ignored, exit 0. Loopback 16.09 s,
discovery disabled, temporary state and inbox. Log:
`%TEMP%\opencode\sf-024f-verify-20261213-132106\cargo-test.log`.
No physical devices, cancellation, mixed-version peers or GUI tested.

## SF-022-C — stalled progress consumer

Fresh debug test processes, 700,000 synthetic named events, no consumer until
after the second sample. Private commit delta in bytes (not peak RSS):

| Queue | Run 1 | Run 2 | Independent |
|---|---:|---:|---:|
| Old unbounded channel | 68,464,640 | 68,468,736 | 68,460,544 |
| New EventSender | 4,096 | 4,096 | 4,096 |

Set `SF022_QUEUE=old` or `new` for `cargo test --offline --locked -p rf-app
--lib stalled_window_private_commit -- --ignored --nocapture`. First two pairs:
`%TEMP%\opencode\sf022c-132756\bench.log`. Independent verification also passed
5 targeted tests (4 rf-app, 1 rf-win, no rf-core match), including 4 concurrent
producers and the wake-before-drain interval. No real GUI, disk deletion or
bin activity. This measures only queue retention, not the reported 16.4 GB.

## SF-022-D — selection ownership

Independent isolated run: 5 rf-app and 1 rf-win passed, no rf-core match.
`%TEMP%\opencode\sf022d-verify-20261213-133407\test.log`. The helper returned
the original 10,000-path vector allocation once, then None. Pin tests exercise
`pins_after`, not the live settings update. No GUI double-click, real deletion
or memory measurement in this stage.

## SF-024-G — isolated restore

Independent run: 1 rf-app and 2 rf-win passed, no rf-core match.
`%TEMP%\opencode\sf024g-run\test-run.log`. Checked occupied destination,
preserved mock data and info, missing source, parent recreation, blocked
parent and early cancellation. No live bin, notification or shell fallback.

## SF-024-H — recycle history transitions

Independent isolated run: 7 rf-app, 2 rf-win passed; no rf-core match.
`%TEMP%\opencode\sf024h-verify-20261213-135046\cargo-test.log`.
Four synthetic history tests cover fresh paths, unrelated redo, cancellation,
missing/conflicting entries, invalidation, dropped work and capacity. No real
thread launch failure, GUI, live bin or shell conflict dialog exercised.

## SF-022-E — listing snapshots and history (debug, private commit)

Run each filter alone in a fresh process with isolated TEMP/TMP and profile:
`cargo test --offline --locked -p rf-app --lib FILTER -- --ignored --exact --nocapture --test-threads=1`.
Use `folder_view::tile_tests::listing_snapshot_private_commit` or
`undo::tests::recycle_history_private_commit`. Never run unfiltered ignored
tests. Each independent run passed one test. Deltas from process baseline
in bytes, not additive and not sampled peaks:

| Synthetic state | Local | Independent |
|---|---:|---:|
| 700k entries + computed view | 101507072 | 101502976 |
| + selected indices and names | 124628992 | 124624896 |
| + one cloned entry vector, shared names | 180740096 | 180736000 |
| View data dropped / idle 2 s | 37515264 / 389120 | 37511168 / 389120 |
| Local history, 100k pairs | 19480576 | 19476480 |
| 200k | 38887424 | 38879232 |
| 300k | 58368000 | 58359808 |
| 400k, before and after moving one batch to redo | 77770752 | 77762560 |
| History dropped / idle 2 s | 64942080 / 667648 | 64933888 / 659456 |

Logs under `%TEMP%\opencode`: `sf022e-135247\measure.log`,
`sf022e-probe1-view\probe1.log`, `sf022e-probe2-history\probe2.log`.
No live rendering, shell, actual files or global history. Idle samples do not
identify the allocator's behavior or rule out a leak in the application.

## SF-022-F — private working set in isolated windows

`cargo build --offline --locked -p rf-app --bin rustyfiles` at d2066c24,
debug SHA-256 `ab8afecb775b478d6e6da30654fa018a7578bf38cfae93feb9d227c049222344`.
`python -B scripts/sf022_sample.py COUNT --seconds SECONDS` in separate
fresh profiles. Both ended via WM_CLOSE, exit 0. Bytes for one PID:

| Files / s | Valid samples | Max sampled private WS | Final private WS | Final private commit | Peak total WS | Peak commit |
|---|---:|---:|---:|---:|---:|---:|
| 0 / 15 | 15/15 | 33071104 | 28471296 | 79638528 | 108138496 | 84295680 |
| 100000 / 30 | 29/29 | 61026304 | 46899200 | 106876928 | 146878464 | 130752512 |

`%TEMP%\opencode\{sf022-x3270m6w,sf022-vn550zb9}\samples.csv`. Verified
PROCESS_QUERY_INFORMATION alone returned private WS for a separate child
and both app PIDs. No extra VM_READ permission needed on this machine.
Sample maxima can miss transient peaks. Folder open only, not deletion,
navigation, preview or a reproduction of the reported workload.

## SF-024-I — pause, resume and cancel

Initial test build hit E0716 (temporary callback); bound it locally. Before
the fix, both pause and skipped-reader tests failed, and the separate TAR
case returned success without polling. Logs under `%TEMP%\opencode`:
`sf024i-before-142512\before.log`, `sf024i-tar-143044\tar.log`.
After review, independent `sf024i_verify_1801245928\log.txt`: 10 passed,
0 failed (2 rf-app, 7 rf-archive, 1 rf-win, no rf-core match). Includes
TAR/GZip/Zstd, selection, budget, cancellation cleanup and progress barriers.
No live UI, two-window operation or external compressor exercised.

## SF-023-B — mechanical index validation

Default mode regenerated SHA-256 `d2bf8fbef946e7b2dcd37210c22152ccb4e0b262978fe4992e6bd28aaa1c26f2`
matching the checked-in JSONL. Extended runs matched the digest in UPSTREAM_AUDIT.
Independent run `%TEMP%\opencode\sf023b-val-20261213-143626-fd9a9a`:
1135 rows, hunk/character hashes, 25 binary rows and overlap flags verified.
Pre-existing destination rejected with exit 2; 31 output digests unchanged.
Word diff content and semantic review not validated by these checks.

## SF-025 — limited independent archives

Windows 11 Pro 26200, Ryzen 9 9900X3D, 61.4 GiB. Debug test build (`cargo test`,
no `--release`), working tree on 6c2e2a21. Command:
`cargo test -p rf-archive --lib one_ten_hundred -- --ignored --nocapture`.

| Files | Archives at 64 KiB each | Bytes written | Time |
|---:|---:|---:|---:|
| 1 | 1 | 378 | — |
| 10 | 1 | 1642 | — |
| 100 | 1 | 14332 | — |
| 1000 | 3 | 142502 | — |
| 10000 | 22 | 1433074 | — |

The whole run (11111 files, each archive extracted again and every file
compared by SHA-256) finished in 6.36 s. 10000 files at 64 KiB per archive
produced 22 archives, none over the limit; 1000 files fitted in 3. An archive
that is split by count (1 file each) and by size is checked in the other SF-025
tests with a few files, a 120000-byte limit, an exact-size limit and a
password. No release-build throughput, live window, pause during a real GUI run
or network path measured here.

Independent runs on the final commit (stinger-tester, logs under
`%TEMP%\opencode\sf025-verify-20261213-175539` and `...-180435`): rf-archive 90
passed / 2 ignored, rf-app 1345 passed / 17 ignored, rf-core 481 passed, rf-win
2491 passed / 3 failed (the same three tests fail on the parent 6c2e2a21),
`i18n_source.py --check` 0 new / 0 gone, `cargo check -p rf-app --all-targets`
with no errors. One parallel rf-app run failed
`transfer_view::tests::speeds_are_in_the_apps_own_sizes` (language-dependent
unit word); it passed alone and on the repeated run, and that file is untouched
by SF-025.

### SF-025-A — Windows acceptance, 2026-12-13

Working tree based on 00cbee56. `cargo build --locked --release -p rf-archive
--example sf025_probe`, then `python scripts/sf025_probe.py` with TEMP/TMP
under `%TEMP%\opencode\accept025-182557`. 24 logical CPUs. One run per
fixture, fresh process each, compression level 5, max 1000 files, no password.
Wall time includes enumeration and publication, excludes synthesis and
independent Python zipfile/SHA-256 verification. All paths, hashes, counts and
caps checked. Timings are not a comparison or a cold-cache throughput claim.

| Input / cap | Parts / ZIP bytes | Wall s / process CPU s | Working set start / peak / end (bytes) | Read / write ops | Read / write bytes |
|---|---:|---:|---:|---:|---:|
| 10000 x 4096 random / 8 MiB | 10 / 42241280 | 0.719284 / 3.203125 | 5791744 / 22761472 / 10055680 | 20001 / 51 | 40960002 / 42241321 |
| 3 x 96 MiB random / 160 MiB | 3 / 302082891 | 7.094513 / 7.000000 | 5169152 / 8069120 / 5611520 | 486 / 494 | 503316482 / 503471506 |
| 4294967297 zeros / 64 MiB | 1 / 4174795 | 1.830624 / 1.828125 | 5169152 / 8069120 / 5611520 | 4099 / 7 | 4294967299 / 4174910 |

`GetProcessTimes`, `K32GetProcessMemoryInfo` (peak since process start),
`GetProcessIoCounters` deltas including pipe handshakes, not physical disk
traffic. The second fixture reads about 480 MiB for 288 MiB input because
two streamed files cross boundaries and are retried. Not a memory leak test.
`cargo test --locked --release -p rf-archive --lib sf025_zip64_aes -- --ignored
--nocapture`: 4294967297 zero bytes, exact cap 4174713 bytes, decrypted and
verified all bytes, 5.20 s for the entire test including both writes. This
exercises a ZIP64 member, not an output file larger than 4 GiB.

`%TEMP%\opencode\accept025-182557`: before.log (4 failures), new.log (9
focused passes), aes64.log, metrics.txt, app-release.log, pdf.log. Independent
`%TEMP%\opencode\sf025-test-7216`: `run1-full.log` exit 101 (rf-archive
99/0/3, rf-app 1345/0/17, rf-core 481/0/0, rf-win 2491/3/41, passed/failed/
ignored); `run2-ignored.log` exit 0, 7.82 s, same 1/1/1/3/22 distribution.
See STINGER_PROGRESS for isolated GUI observations and unrelated failures.

### SF-025-B — dialog and shell acceptance on e9edbbfb + UI changes

Windows 11, system scale **150% throughout**. Temporary debug instrumentation
opened the Russian dialog directly, measured GPUI layout and was removed before
the clean builds. No mouse or keyboard automation. Logical window sizes model
1440×900 at five scale factors; only the 150% case is a native DPI match.
Logs under `%TEMP%\opencode\sf025-ui-200318\layout-*\rustyfiles.log`.

| Model | Logical viewport | ZIP limits vertical scroll range | Create bottom gap |
|---|---|---:|---:|
| 100% | 1440×900 | 0 | 190.7 |
| 125% | 1152×720 | 0 | 100.7 |
| 150% | 960×600 | 0 | 40.7 |
| 175% | 822.7×514 | 64.67 | 30 |
| 200% | 720×450 | 128.67 | 30 |

Also measured ZIP single, ZIP volumes, 7z count and TAR single. All nine
windows exited 0. Both footer buttons inside viewport, all measured choice
bounds inside the reachable area, horizontal scroll range 0. Not a pixel or
glyph comparison. Release smoke: isolated main window responded and exited 0.

`%TEMP%\opencode\sf025ui-val-20261213-203044\logs`: `01` locked regression
exit 101, rf-app 1349/0/18, rf-archive 99/0/3, rf-core 481/0/0, rf-win
2491/3/41 (pass/fail/ignored); `02` and `06` same three failures on repeat
and clean e9edbbfb. `05` live shell: three queries per synthetic TXT, ZIP and
folder, preview labels matched and stable. No commands invoked. No live
two-window flicker measurement. `03`/`04` RU and catalog passed. Full locale
audit: 3215 problems in 47 locales before, 4401 in 46 after; RU complete,
26 new source IDs untranslated in each of 46 other locales.

### SF-025-C — context menu under a delayed shell answer

Windows 11, system scale 150%. Temporary probe (removed before the clean
builds, no mouse or keyboard automation): it selected a file in a synthetic
folder, opened the menu, closed it and moved on every 450 ms — 36–38 opens per
run over TXT, ZIP, EXE, a folder, the background and a two-item selection.
Debug build, so absolute times are not the release's.

`%TEMP%\opencode\sf025c-215315`, `before`/`before2` = b0e18cf1, `after` = this
change, same probe:

| | opens | popup recreated mid-menu | in-place resizes | open p50 | p95 |
|---|---:|---:|---:|---:|---:|
| before (b0e18cf1) | 38 | 22 | 0 | 243 ms | 255 ms |
| before, second run | 36 | 19 | 0 | 167 ms | 186 ms |
| after (SF-025-C) | 35 | **0** | 2 | 170 ms | 180 ms |
| after, final tree | 36 | **0** | 2 | — | — |

"Open" is the synchronous part of `show_context_menu` (our rows, the cached
preview, the popup window), measured in the probe; it did not change. What
changed is that no level window is closed and reopened while a menu is open:
the two resizes are the first menu of two kinds in that run (345→377 px and
313→377 px), i.e. a cold kind still grows once, in place. Every later menu of
a kind opened at its final height (33 of the 35). No grey frame, focus
and hover kept; a menu flipped up near the bottom edge is still rebuilt, as a
made window cannot be moved.

Locked regression, `%TEMP%\opencode\sf025c-test-222611\full.log` exit 101:
rf-app 1349/0/18, rf-archive 99/0/3, rf-core 481/0/0, rf-win 2491/3/41 — the
same three pre-existing failures (default_fm, dock/island at 150%, look/pdf
1.4×). `archive_tools_live_shell --ignored` exit 0: TXT and ZIP give WinRAR,
Text Utils Pack, Open with Sublime Text three times each, a folder gives
WinRAR. Not measured: two windows in one process (no automation for Ctrl+N),
pixel comparison, a real mouse, and the release binary's menu (release build
smoke only started and closed it).

Final tree, locked regression `%TEMP%\opencode\sf025c-final-224831\full.log`
exit 101: rf-app 1349/0/18, rf-archive 99/0/3, rf-core 481/0/0, rf-win
2491/3/41, the same three failures. Release build
`%TEMP%\opencode\sf025c-rel-225159\rustyfiles.exe`, SHA-256
`D16F52A681EC70CCB96A0E0DC2C6B04B9EF15033F9C41E7374808F536A147EAD`:
isolated main window responded and exited 0, log without ERROR or panic.

### SF-025-D — menu material default, 2026-12-13

No performance change. The visual difference was the material, not the
renderer: `liquid::metrics` gives 34 px rows, 8/6 px padding, a 29 px hover
capsule and a 10 px separator inset in the liquid look, and 32 px rows, 4/4 px
padding with the plain hover fill in the classic one. A fresh profile now
defaults to `MicaAlt` (classic); the owner's installed profile already had
`micaalt`, while the isolated SF-025-C build had `automatic`. Verified by the
settings tests and `cargo check --locked -p rf-app --all-targets`; not verified
by a pixel screenshot (the SF-025-C probe did not create menu windows while a
second instance was running). Full locked regression
`%TEMP%\opencode\sf025d-final-232337\full.log` exit 101: rf-app 1349/0/18,
rf-archive 99/0/3, rf-core 481/0/0, rf-win 2491/3/41 — the same three
pre-existing failures (`default_fm`, `dock/island` at 150%, `look/pdf` 1.4x).
Release build `%TEMP%\opencode\sf025d-rel-232529\rustyfiles.exe`, SHA-256
`128078BAFF9F4EB27CE36CA7BF59EDE4DF993CA859AB73CA789F9533145CAA80`: a fresh
profile wrote `menu_material = "micaalt"`; the isolated main window responded
and exited 0, log without ERROR or panic.

### SF-026 — identity / migration, 2026-12-14

One isolated `cargo test --locked --no-fail-fast -p rf-app -p rf-win -p rf-core
-p rf-dialog -p rf-shellguard -p rf-elevate -p rf-archive -- --test-threads=1`:
4764 passed, 8 failed, 62 ignored, exit 101 (`%TEMP%\opencode\sf026-regression.log`).
App 1346/5/18, Win 2491/3/41, archive 99/0/3, core 481, dialog 15, elevate 6,
shellguard 289 + 37 integration. Both migration tests, Mica Alt defaults, pinned
rows and nine named SF-025 archive tests passed. The 4 GiB ignored test was not run.

Five app failures: branded Turkish presentation vs raw translation keys, old
warning text and erroneous branding of the guard filename. Preserve that helper
name, compare the rendered Turkish keys and retain the full warning assertion.
Only those five tests rerun: **5 passed**, 1364 filtered. No second full run.

Known rf-win failures (not fixed): `default_fm::tests::enable_disable_in_scratch_key`
heals to the test process rather than the application; `dock::island` gets
960/720/1266/966 vs 640/480/844/644; `look::pdf::tests::renders_a_page` gets
560x280 vs 400x200. See SF-025-A for the pre-existing measurements.
No controlled RAM, CPU, startup or folder latency comparison; no speed claim.

Standalone shortcut reproduction `%TEMP%\opencode\sf026-link-test.log`:
`STGM_READ` -> `IPropertyStore::SetValue` failed with `0x80030005`
(`STG_E_ACCESSDENIED`). The writer alone now uses `STGM_READWRITE`.
`cargo test --locked -p rf-win --lib shortcut::tests::sf026_shortcut_stamp
-- --nocapture`: 1 passed, 2535 filtered. Debug CLI: twice exit 0, persisted
`System.AppUserModel.ID = Stinger.Files`, same target, arguments and description.
Foreign target unchanged byte-for-byte, missing link rejected (`0x80070002`).
These were scratch links only; not a test of installation or system pins.

### SF-026 — transition rehearsal, 2026-12-14

Debug sandbox: clean install, migration with separate synthetic roaming/local
roots, existing-profile conflict, updated guard fixture, blocked rollback while
DLL held, rollback, removal preserving user data. Separate legacy rehearsal:
SF-025-D isolated EXE SHA-256 `128078BAFF9F4EB27CE36CA7BF59EDE4DF993CA859AB73CA789F9533145CAA80`,
synthetic manifest and Start shortcut. A modified backup manifest was refused.
Retargeting alone left `Stinger.Files` on a legacy shortcut. After correction,
original shortcut and legacy EXE matched byte-for-byte. Two intermediate
failures (exclusive access, then replacement of the unchanged EXE) led to
write-access preflight and skipping identical files. Both scenarios passed
afterwards. No real HKCU uninstall entry, associations or user profile tested.

Restart test: two CLI folders persisted and reopened without arguments.
The test checked language, theme, hidden files, DirectLook, restore session,
Mica Alt, keybindings, pins, background mode and menu.shell_submenu after each
exit. Both debug processes exited 0; one `0x80070578` invalid window handle
message at shutdown, not attributed to migration. The tester's initial full
run did not reach tests: `sf026-final-regression.log:137`, Windows error 1455
mapping the windows rlib. Retry uses one build job; no system changes.

Final `cargo test --locked -j 1 --no-fail-fast` (same seven packages,
`--test-threads=1`), `%TEMP%\opencode\sf026-final-j1.log`: **4770 passed,
3 failed, 62 ignored**. App 1351/0/18, archive 99/0/3, core 481, dialog 15,
elevate 6, shellguard 289 + 37, Win 2492/3/41. Both migration tests and the
shortcut regression passed. Nonzero exit only for rf-win: default_fm:372
`is_enabled`, island:299 (960,720,1266,966 vs 640,480,844,644), pdf:139
(560x280 vs 400x200). No exclusions added or assertions relaxed.

### SF-027-A — isolated Windows measurements, 2026-12-15

`cargo test --offline -p rf-win --lib sf027_baseline -- --ignored --nocapture`.
Debug, 512 synthetic files of 4096 bytes, 4 workers, one local temp volume,
fresh destination each pass. Timed `copy` only, no journal directory set.
606ff2f5 plus timing harness: 96.692, 92.192, 88.436, 86.295, 177.718 ms
(median 92.192). Candidate: 96.732, 85.053, 78.025, 78.777, 85.143 ms
(median 85.053). Not evidence about multi-million moves or removal overhead.

Focused offline library tests (`-j 1 --test-threads=1`, filters fastcopy,
fastdelete, engine_guard, fileops, status_center, conflict_dialog, last_window,
transfer_view): rf-app 47 passed / 2 ignored; rf-win 54 passed / 3 ignored;
zero failures. Same counts after adding a parallel stop, copy contents checks
and 32 start/timeout races. Final synthetic stop-to-view model 12.4 µs,
observer 58.1 µs (one sample, not a rendered frame or safe drain time).
Release x64 `cargo build --offline --locked --release -p rf-app --bin stingerfiles -j 2`
passed. No GUI timing, live shell abort, real cross-drive run, full suite or ARM64.

Follow-up fixes (2026-12-15, after review of `2b8f0408`): move reports
`MoveIncomplete` when sources stay; skipped conflicts are excluded by path and
journalled as `K`; shell-delegated failed files keep undo pairs. Focused
offline tests after the fixes: rf-win fastcopy 40 passed / 1 ignored, fastdelete
1 / 0, fileops 6 / 2 ignored, engine_guard 11 / 0; rf-app lib shellless 4 / 0,
status_center 26 / 2 ignored, conflict_dialog 14 / 0, last_window 2 / 0,
transfer_view 5 / 0, i18n 4 / 0; zero failures. Independent review found the
plan-wide skip flag could hide an unrelated stayed folder; fixed by tracking
skipped paths and covered by a new test. Release x64 SHA-256
`8f150a826719db1504721b6c412c2eed68087645dfc861aeeab3741d4b1cfa5e`.

Automated GUI acceptance (isolated `SF027_SMOKE=1` profile, synthetic 128 ×
256 KiB, `copy_speed_limit=2`, same test build): panel-to-panel copy via command
palette showed Copying 8.25/32 MB → Completed, 128/128 SHA-256 identical, source
128 intact; cancel showed Stopping… → Cancelled, 33 complete copies, no temp or
partial files, source intact; closing the window mid-copy waited 6.22 s, finished
128/128 identical, journal folder empty, process exited; second window open on
target updated to show the new `source` folder without refresh; move to the
other pane deleted the 128-file source and wrote 128/128 identical files, and
command-palette Undo restored the source folder and removed the destination
copy. Not verified in
GUI: tray/background mode, system Windows dialog, cross-drive real move,
shell-delegated file undo path (unit test only), manual acceptance.

### SF-027-A final audit after 51e50635 — 2026-12-15

Release x64, same offline locked build command as above. SHA-256 of both
`target/release/stingerfiles.exe` and the isolated `audit-4584644b` copy:
`4584644b34d118a1afc8635a5088632bde91f6cd2eceba8b9d9d15abec2a2c49`.
Targeted tests: rf-win fastcopy/fastdelete/fileops/engine_guard 44/1/6/11
passed, 3 ignored; rf-app shellless/status_center/last_window/transfer_view/i18n
4/26/2/5/4 passed, 2 ignored. No failures. Scan cancelled after 3/32 jobs
planned, no destination created. H3 uses a simulated non-aborted shell reply.

Extra `SF027_TEST_VOLUME=D:\` run of `sf027_worker_stop` (distinct NTFS
volumes): first attempt stopped too early, failing the nonempty-target
assertion (0 complete). Triggering pause at >=50% progress, then cancelling,
twice left 24/64 complete files on D:, all 64 originals on C: unchanged;
all contents checked. Only newly created synthetic directories used.

GUI via existing smoke harness, 128 × 256 KiB, background disabled. Before
the fix, closing while paused left a windowless process beyond 15 s; only
that test process was terminated with consent. Final Release:

| Action | Complete copies matching source SHA-256 | Process exit |
|---|---:|---|
| Pause → Cancel (card: Cancelled), then close | 32 | code 0 |
| Close last window while paused | 32 | code 0, 1.05 s |
| Close last window during active copy | 128 | code 0, 6.59 s |

128 originals present, no extra destination entries or journal jobs in each
case. Explicit Exit and tray policy tested in logic, not via a live tray.
No live shell partial-failure dialog, full regression or ARM64 run.

### SF-027-B — journal size, scan and resume, 2026-12-15/16

`cargo test --offline --locked --release -p rf-win --lib sf027b_journal_bench -- --ignored --nocapture`
(synthetic 200,000-job plan, 4 KiB jobs, no source files created; `resume` therefore times streaming
load + plan preparation with missing sources, not the copy itself; the copy row is a separate
2,000 × 4 KiB end-to-end copy with journaling enabled, three passes on one local temp volume).
Before: `37120aba`; after: final SF-027-B tree.

| Metric | Before (`37120aba`) | After |
|---|---:|---:|
| Plan journal bytes (200,000 jobs) | 76,600,221 | 17,400,223 |
| Plan write | 151.3 ms | 155.4 ms |
| `interrupted()` startup scan | 177.4 ms | 14.1 ms |
| `resume()` load+prepare (sources absent) | 9.755 s | 9.767 s |
| Copy 2,000 × 4 KiB with journal | 373.1 / 402.1 / 337.6 ms | 253.4 / 243.2 / 290.8 ms |

Earlier after-Roots passes: 17,400,223 bytes, write 138.5–155.9 ms, interrupted 14.1–14.5 ms,
resume 9.657–9.767 s; run-to-run noise on this machine is a few ms. `sf027b_journal_bench` does not
measure a real resume copy; the GUI crash/resume check below does.

Tests after review fixes: `journal::tests` 2 passed; `fastcopy::tests` 51 passed / 2 ignored / 0
failed (old-journal test also 5/5 alone); rf-win targeted (`fastcopy fastdelete fileops engine_guard`)
69 passed / 4 ignored; rf-app targeted (`status_center shellless conflict_dialog last_window
transfer_view i18n`) 55 passed / 2 ignored; full rf-app 1,352 passed / 0 failed / 18 ignored; full
rf-win 2,514 passed / 3 known environmental failures / 43 ignored (the same `default_fm`, dock island
and PDF rasterization failures listed above, none in changed files). `cargo check --offline --locked
-p rf-app --all-targets` and `-p rf-win --examples` passed with pre-existing warnings only.
`git diff --check` clean; no manifest/dependency changes. Release x64
`cargo build --offline --locked --release -p rf-app --bin stingerfiles -j 2` passed (6 m 39 s);
SHA-256 of `target/release/stingerfiles.exe` and the isolated copy
`%TEMP%\opencode\SF027-B-acceptance\bin\stingerfiles.exe`:
`e7406c69ce384dcdf53eb8092cb4677d802ff5d0f59e79b6e097be570bcc7b2a`.

Automated GUI acceptance (isolated `SF027_SMOKE=1`, synthetic 128 × 256 KiB, `copy_speed_limit=2`):
dual-pane copy 128/128 SHA-256 identical and job folder empty; move to the other pane removed the
source and wrote 128/128 identical, command-palette Undo restored 128 source files and removed the
destination; killing the isolated test process mid-copy (16 files done) left a 5,266-byte `.jrn2`
with compact `@root:rel` tokens, and `resumecopy` on that journal folder found 0/128 done (no batch
flushed yet), completed 128/128 SHA-256 identical, kept the source intact, left no extra/temp files
and emptied the journal folder. Not verified on this build: cross-process resume race during
`load_resume` (in-process guarded by `RUNNING`), ARM64 build, live shell partial-failure dialogs,
tray/explicit-exit matrix.

### SF-027-B final pre-release audit — 2026-12-16

Profiling `sf027b_journal_bench` (Release x64, 200,000 synthetic jobs, sources absent) showed
`resume()` 9.57 s: `read_head`+`claim` 0.08 ms, `load_resume` 109 ms, `append_at` 0.12 ms,
preparation loop 8.79 s, `threads_for` 0.7 ms, `run_jobs` 3.6 ms, `finish` <0.1 ms. Inside the
preparation loop, 600,000 filesystem lookups (one `symlink_metadata` for source, one for
destination, one `remove_file` of `.rfpart` per job) took 8.64 s: source 2.71 s, destination
2.75 s, temporary removal 3.18 s.

Fix: `DirPresence` caches missing parent folders; destination is statted only for Copy after the
source exists (Rename does not use it); temporary cleanup is skipped when its parent folder is
missing or the job is recorded finished (finished replace jobs still remove a stale `.rfpart`);
the redundant preparation `remove_file` for jobs that will run was removed (run_job removes a
stale temporary before copying).

After (same bench, Release): resume 248.6 ms, plan journal 17,400,223 bytes, write 156.2 ms,
interrupted 14.3 ms, copy 2000×4KiB [247.5, 243.7, 229.7] ms. (Previous after-SF-027-B pass:
resume 9.767 s, write 155.4 ms, interrupted 14.1 ms, copy [253.4, 243.2, 290.8] ms.)

Cross-process check: temporary two-process harness (two child processes call `resume` on the same
`.jrn2`, 4 × 1 MiB, 1 MiB/s limit, started 150 ms apart): one `OK true` in 1.017 s, the other
`ERR Bu işlem zaten çalışıyor` in 0.000 s; destination 4/4 identical, no `.rfpart`, journal gone.

Environmental tests on base `37120aba` in an isolated detached worktree (separate target dir,
removed after): `default_fm::tests::enable_disable_in_scratch_key` failed at `default_fm.rs:372`
(`assertion failed: is_enabled(&root)`), `dock::island::tests::a_popup_made_from_a_framed_window_has_no_frame_left`
failed at `dock/island.rs:299` (`(960, 720, 1266, 966)` vs `(640, 480, 844, 644)`),
`look::pdf::tests::renders_a_page` failed at `look/pdf.rs:139` (`(560, 280)` vs `(400, 200)`).
Same three fail on the changed tree; no new failures.

Tester after the fix: journal 2/0/0; fastcopy 59/0/2 (8 new tests included); rf-win targeted
fastdelete 1/0, fileops 6/0/2 ignored, engine_guard 11/0; rf-app targeted status_center 26/0/2,
conflict_dialog 14/0, last_window 2/0, transfer_view 5/0, i18n 4/0; full rf-app 1,352/0/18;
full rf-win 2,522/3/43 (the three environmental failures above); checks rf-app all-targets and
rf-win examples exit 0 with pre-existing warnings; `git diff --check` clean, no manifest changes.
Release x64 `cargo build --offline --locked --release -p rf-app --bin stingerfiles -j 2` passed
(6 m 42 s); SHA-256 of `target/release/stingerfiles.exe`:
`79761d5033ac2cd2d7f1effe01e156fc7749bf1f6335a452f746e0d9edfa260a`.

Reviewer follow-up: no high/medium findings. Low notes kept: a third-party reader without
`FILE_SHARE_WRITE` can make `Writer::lock`/`in_use` report busy (same best-effort sharing probe as
before; retry later); the `DirPresence` missing-folder cache can miss best-effort `.rfpart` cleanup
if another process recreates the folder during the same preparation; resumed jobs still do not
restore undo pairs for files skipped as already finished (pre-existing, journal has no undo
records).

### SF-027-C — full Undo after Resume, 2026-12-16

Base: `cc7b93a0`. Same Release benchmark command as SF-027-B (`sf027b_journal_bench`, synthetic
200,000-job plan, sources absent; separate 2,000 × 4 KiB copy with journaling, three passes).

| Metric | SF-027-B final | SF-027-C |
|---|---:|---:|
| Plan journal bytes (200,000 jobs) | 17,400,223 | 17,400,223 |
| Plan write | 156.2 ms | 157.9 ms |
| `interrupted()` startup scan | 14.3 ms | 14.2 ms |
| `resume()` load+prepare (sources absent) | 248.6 ms | 277.2 ms |
| Copy 2,000 × 4 KiB with journal | 247.5 / 243.7 / 229.7 ms | 290.6 / 329.6 / 353.7 ms |

Journal size is unchanged (`.jrn3` keeps the v2 token encoding and batched `F` records; `U` adds one
pair per new folder root and `J` records carry `c`/`r`/`C`/`R`). The resume pass is 28.6 ms slower
on this run (additional undo-coverage proof checks); the copy pass shows run-to-run machine noise
plus the v3 bookkeeping. Both remain far below the pre-SF-027-B resume (9.7 s).

Targeted tests after the review fixes: `fastcopy::tests` 74 passed / 0 failed / 2 ignored (15
`sf027c_*` tests included), `undo::tests` 6 passed / 0 failed / 1 ignored, `status_center::tests`
26 passed / 0 failed / 2 ignored. `cargo check --offline --locked -p rf-win --tests --examples -j 2`
and `-p rf-app -j 2` passed with pre-existing warnings only; `git diff --check` clean; no
manifest/dependency changes.

Reviewer: first round found one Major (cancelled Resume lost Undo coverage for pre-crash copies
without `F` and for `U` folder pairs) and one Minor (cancel/error in `create_dir` lost `U` pairs);
both fixed and confirmed in the second round. Follow-up fixes also close cancellation during the
preparation loop and narrow the unrecorded-destination check to regular files. Residual Low/Minor
risks recorded in STINGER_PROGRESS.md and CUSTOMIZATIONS.md.

GUI acceptance (isolated `SF027_SMOKE=1`, synthetic 128 × 256 KiB, Release x64 SHA-256
`87c9caef…a38b`): Copy kill → Resume → Undo (128/128 SHA-256, source intact, destination removed);
repeated kill during Resume → Resume → Undo (128/128); same-volume rename Move kill → Resume → Undo
and cross-volume C: → D: Move kill → Resume → Undo (both 128/128, source restored); legacy `.jrn2`
shows the Undo-unavailable warning and resumes 128/128 without creating an undo record; Replace,
Skip and KeepBoth conflicts before a crash resume correctly (Skip keeps the original conflicting
file and Undo leaves it untouched; KeepBoth keeps the original and Undo removes only the new copy;
Replace does not restore the overwritten original, as documented). Every scenario ended with
`jobs` empty and no `.jrn3`/`.jrn2`/`.rfpart`. Details and screenshots are in STINGER_PROGRESS.md
and `%TEMP%\opencode\SF027-C-acceptance`. Release x64
`cargo build --offline --locked --release -p rf-app --bin stingerfiles -j 2` passed (7 m 16 s);
SHA-256 of `target/release/stingerfiles.exe`:
`87c9caefe62a9fe307d7147cb448291984bf161dc74aad016de219d4e217a38b`. Installed over SF-027-B
with `scripts\install-stinger.ps1 -NoBuild`; installed hashes match `target\release`, profile and
registry checks passed (details in STINGER_PROGRESS.md).

### SF-027-C.1 — safe Resume/Undo by object identity, 2026-12-16

Base: `d3162984` (SF-027-C final). Same Release benchmark command as SF-027-B/C
(`sf027b_journal_bench`, synthetic 200,000-job plan, sources absent; separate 2,000 × 4 KiB copy
with journaling, three passes).

| Metric | SF-027-C final | C.1 after review fixes (before root cache) | C.1 after review round 4 | C.1 after delta (`X`/per-job `F`) | C.1 after round 5 fixes (final) |
|---|---:|---:|---:|---:|---:|
| Plan journal bytes (200,000 jobs) | 17,400,223 | 17,400,223 | 17,400,221–223 | 17,400,223 | 17,400,223 |
| Plan write | 157.9 ms | 159.4–166.4 ms | 161.2–164.9 ms | 157.4–161.8 ms | 151.5–151.7 ms |
| `interrupted()` startup scan | 14.2 ms | 14.1–14.9 ms | 14.0–14.7 ms | 13.8–14.3 ms | 13.8–13.9 ms |
| `resume()` load+prepare (sources absent) | 277.2 ms | 284.4–305.3 ms | 270.9–274.9 ms | 296.8–302.8 ms | 260.1–262.1 ms |
| Copy 2,000 × 4 KiB with journal | 290.6 / 329.6 / 353.7 ms | 829.8–995.0 ms | 416.8–491.7 ms | 424.0–507.5 ms | 360.4–467.3 ms |

The first C.1 pass showed the copy pass regressed by ~500–650 ms on 2,000 small files
(≈ 0.25–0.3 ms/file): `strength_of_volume` called `drives::is_network_path` (a `GetDriveTypeW`
per call, 3–4 times per file) before using the cached volume answer. Fix: a cached strong answer
for the drive-letter root is checked first and only accepted when its cached volume serial matches
the handle's serial (a remapped letter misses), and `is_network_path`/`GetVolumePathNameW` run only
on a cache miss; the `ROOTS` cache is keyed by mount point and caches only strong answers. The
final copy pass is 417–492 ms, ~+100–140 ms over SF-027-C (≈ 0.05–0.07 ms/file): the remaining
cost is the per-file verified handle (`open_exclusive` with `DELETE` access and deny delete
sharing, identity read, `delete_handle`). Resume and journal size are back at the SF-027-C level.

After the tester's finding the v4 journal writes `X` (created destination/temporary identity)
right after `create_exclusive` with an immediate flush and writes `F` per finished file instead of
per 64-entry batch; resume preparation allocates the temporary path only for replace jobs. The
delta benchmarks (2 runs) are in the fourth column: plan write 157.4–161.8 ms, `interrupted()`
13.8–14.3 ms, resume 296.8–302.8 ms (slightly above the pre-delta 270.9–274.9 ms because of the
extra `X`/`F` records and identity checks in preparation), copy 424.0–507.5 ms (within the
pre-delta range, so the per-file `F` flush and mutex serialization did not add measurable cost at
this size). After the review round 5 fixes (2 runs): plan 151.5–151.7 ms, `interrupted()`
13.8–13.9 ms, resume 260.1–262.1 ms, copy 360.4–467.3 ms (machine variance; no regression from
the weak-FS fallback, which only runs when no identity is available). No meaningful regression
beyond the existing verified-handle cost.

Targeted tests after the final fixes: `fastcopy::tests` 95 passed / 0 failed / 2 ignored (×2 runs),
`fileid::tests` 10 passed / 0 failed / 0 ignored, `undofs::tests` 12 passed / 0 failed / 0 ignored.
After the delta: `fastcopy::tests` 99 passed / 0 failed / 2 ignored (×2 runs). After review round
5: `fastcopy::tests` 103 passed / 0 failed / 2 ignored (×3 runs), `fileid::tests`
10 passed / 0 failed / 0 ignored, `undofs::tests` 12 passed / 0 failed / 0 ignored;
`cargo check --offline --locked -p rf-win --tests --examples -j 2` and `-p rf-app --tests -j 2`
passed; `git diff --check` clean.
Reviewer: 5 rounds; rounds 1–3 findings fixed (TOCTOU and path-based claiming, `copy_back_verified`,
`remove_tree`, `Unverified` mapping and counters, `unc_root`/strong-only cache, `remove_old` on
resume branches, weak-FS-only delete without identity); round 4 found 2 Low items (`remove_created`
`None` branch now deletes only on a weak file system; rename with no planned source identity on a
strong file system is `Unverified`), both fixed. Round 5 reviewed the `X`/per-job-`F` delta and
found 1 High (`remove_old` deleted a displaced original in branches where the replacement was not
proven), 2 Medium (stale `tmp_there` after `clean_part` in the vanished-source branch and
non-replace calls; weak file systems blocked all v4 finished/partial resume work and `clean_part`
lost its weak fallback) and 4 Low (replace cancel removed the temporary by path; cancelling a
resumed big replace copy left its `.rfpart` orphan and closed the journal; a flaky worker test;
missing tests for the `j.resume` branch and the `copy_or_resume` identity check). All fixed; new
tests cover the preserved displaced original, the vanished-source replace, the direct
`copy_or_resume` resume identity check and the big-partial resume branch; the worker test now
synchronizes through a test-only hook after the first flushed `F` record.

Review round 6 confirmed the seven round 5 items closed and found 3 new items (1 Medium
`Op::Rename` vanished-source replace with a displaced original dropped the job and closed the
journal; 1 Medium/Low cancelling a resumed replace job whose original was already moved aside
removed its temporary and closed the journal, stranding the original; 1 Low legacy v1-v3 replace
`old` cleanup never fires on a strong file system). All fixed: the rename branch skips with
`UnverifiedDestination` and keeps the journal; `old_displaced`/`stranded_old` keep the temporary
and count the job as left on cancel during preparation, folder creation and after the workers
(`SkippedFiles`, journal kept); legacy `old` non-removal is documented as a deliberate limit.
`fileid::strength` now returns `Option<Strength>` with `is_weak` true only for a confirmed weak
volume. After round 6 (2 runs): plan 153.6-155.4 ms, `interrupted()` 13.9 ms, resume
257.0-258.1 ms, copy 367.1-403.6 ms. Tests: `fastcopy::tests` 107 passed / 0 failed / 2 ignored
(x3), `fileid::tests` 10/0/0, `undofs::tests` 12/0/0; `cargo check` for rf-win tests/examples and
rf-app tests passed; `git diff --check` clean.

Review round 7 confirmed the three round 6 items closed and raised 6 Low/observations, all
addressed: a `counted` index list stops a task that already failed as unverified from being counted
again after a late cancel; `old_displaced` recognizes a displaced `-old.rfpart` even when `dst` is
occupied; `discard()` not restoring the displaced original is documented as an explicit Limit;
`T` records for folders created before an early return are written; the non-resume
`copy_or_resume` cancel branch uses the same `old_displaced` guard; tests added for cancelling
before folder creation, the legacy `.jrn3` vanished-source rename and a repeated cancelled resume.
After round 7 (2 runs): plan 156.0-168.3 ms, `interrupted()` 13.8-14.9 ms, resume 257.6-261.9 ms,
copy 356.9-397.7 ms. Tests: `fastcopy::tests` 109 passed / 0 failed / 2 ignored (x3),
`fileid::tests` 10/0/0, `undofs::tests` 12/0/0; `cargo check` rf-win tests/examples and rf-app
tests passed; `git diff --check` clean.

Review round 8 confirmed the round 7 fixes correct (no High/Medium findings) and noted only test
gaps; a test for a displaced original with a foreign destination was added. After round 8:
`fastcopy::tests` 110 passed / 0 failed / 2 ignored, `fileid::tests` 10/0/0,
`undofs::tests` 12/0/0.

Final Release build (offline, locked): `cargo build --offline --locked --release -p rf-app --bin
stingerfiles -j 2` exit 0, 376.6 s; `stingerfiles.exe` 59,540,480 bytes, SHA-256
`9115C9B086BBDC5ACAE83EF173CF1678008463DA64E4C5A21C4305ACA8A362D1`. Isolated GUI acceptance on
fresh profiles (en, 2 MB/s speed limit): all 6 scenarios PASS (kill+Resume+Undo 128/128 SHA-256;
foreign destination skipped with partial-Undo warning and left untouched; replace on resume with
Undo removing the new file and reporting `ReplacedOriginal`; legacy `.jrn3`/`.jrn2` warning and
no automatic Undo; Cancel during Resume stopping cleanly; regular NTFS Replace+Undo). No defects
found. Evidence and scripts: `%TEMP%\opencode\SF027-C.1-acceptance2\`.

### SF-027-D+E — scale, memory and UI responsiveness, 2026-12-16

Base: `c7345a2e` (SF-027-C.1). Command (Release, offline, locked, `-j 2`, run alone):

```
cargo test --offline --locked --release -p rf-win --lib sf027de_scale_bench -j 2 -- --ignored --nocapture
```

The benchmark is synthetic (in-memory plans/jobs; it creates only the two temp root folders and one
journal file, never thousands of files). `SF027DE_SIZES=10000,100000,1000000` overrides sizes.
Baseline run: 146.9 s total (including 109 s compile), log `%TEMP%\opencode\sf027de-baseline.log`.
After the change: 155.1 s total (including 2 m 34 s compile; test itself 0.75 s), log
`%TEMP%\opencode\sf027de-after.log`.

| Metric | Before n=10,000 | After n=10,000 | Before n=100,000 | After n=100,000 |
|---|---:|---:|---:|---:|
| `order_until` | 5.5 ms | 6.0 ms | 48.4 ms | 48.1 ms |
| `collect_undo` | 225.0 ms | 13.5 ms | 35,849.7 ms | 126.4 ms |
| `collect_undo` extra memory | +0.8 MB | +0.9 MB | +15.4 MB | +11.3 MB |
| `Run::add` from 4 threads | 1.1 ms | 0.3 ms | 13.8 ms | 2.5 ms |
| Journal bytes | 650,223 B | 650,223 B | 6,500,223 B | 6,500,223 B |
| Journal write | 10.3 ms | 9.7 ms | 113.6 ms | 80.9 ms |
| `interrupted()` scan | 0.9 ms | 1.0 ms | 7.5 ms | 6.9 ms |
| `resume()` load+prepare | 65.1 ms | 71.1 ms | 210.2 ms | 159.8 ms |
| `resume()` extra memory | +8.8 MB | +8.0 MB | +73.1 MB | +73.6 MB |

`collect_undo` at 100,000 jobs (1,000 folder roots) dropped from 35.8 s to 126 ms (~284×) with the
same output order and proof rules; the 10,000-job case dropped from 225 ms to 13.5 ms. The
`resume()` difference at 10,000 jobs is within run-to-run noise; at 100,000 jobs the preparation
maps are dropped earlier (memory at that point unchanged, as preparation is the peak). Journal size
and format are identical.

Targeted tests after the change (debug, offline, locked): `fastcopy::tests` 112 passed / 0 failed /
3 ignored (the ignored one is `sf027de_scale_bench`), `fileid::tests` 10/0/0, `undofs::tests`
12/0/0, `journal::tests` 2/0/0, `fileops::tests` 6/0/2 ignored, `undo::tests` 7/0/1 ignored,
`status_center::tests` 26/0/2 ignored; `cargo check --offline --locked -p rf-win --tests -j 2` and
`-p rf-app --tests -j 2` exit 0; `git diff --check` clean.

Independent tester re-run on the final tree (after the review round 1 guard `if roots_len > 0` in
`collect_undo`; Release test binary compiled in 3 m 02 s, benchmark body 0.83 s): n=10,000
order=5.8 ms, collect_undo=11.7 ms (+0.6 MB), run_add=0.5 ms, journal=650,223 B, write=12.3 ms,
interrupted=0.9 ms, resume=92.2 ms (+8.2 MB), ok=true, left=false; n=100,000 order=62.5 ms,
collect_undo=120.5 ms (+11.0 MB), run_add=3.6 ms, journal=6,500,223 B, write=89.2 ms,
interrupted=7.1 ms, resume=185.3 ms (+74.4 MB), ok=true, left=false. All commands exit 0, all
targeted tests pass, `git diff --check` clean, no Cargo.toml/Cargo.lock changes, journal sizes
byte-identical to baseline.

Review round 1 (stinger-reviewer): no High/Medium findings; 2 Low — (1) an Undo whose destinations
are all gone now creates a short status entry (and may show a completion notification after >10 s
of filtering); kept as an accepted compromise and documented in CUSTOMIZATIONS.md, (2) `collect_undo`
walked `dir_ids` even when `undo_dirs` was empty; fixed by the `if roots_len > 0` guard. The tester
independently confirmed the final tree (compilation, targeted tests, Release benchmark, contracts).

Final Release build (offline, locked, `-j 2`): `cargo build --offline --locked --release -p rf-app
--bin stingerfiles -j 2` exit 0 in 412.5 s; `stingerfiles.exe` 59,674,112 bytes, SHA-256
`6A7A71B07D658DDDEFA17E6AF5293929C70C429EDFCF557C6EAF7FCAE087E10B`.

Acceptance on that Release build (2026-12-16, isolated synthetic profiles, logs in
`%TEMP%\opencode\SF027-DE-acceptance`): synthetic 1,000,000-job benchmark (`SF027DE_SIZES=1000000`,
test body 6.6 s, compile 0.45 s, log `%TEMP%\opencode\sf027de-1m.log`): `order=492.4 ms`,
`collect_undo=1288.6 ms` (+114.5 MB), `roots=10000 items=10000`, `run_add_4threads=17.3 ms`,
`journal=65000225 B write=813.1 ms interrupted=72.4 ms resume=1149.2 ms` (+687.8 MB), `ok=true
left=false`. GUI latency (`WM_NULL` + `SendMessageTimeoutW`, ms, avg/p95/max): Copy n=144,
missed=0, 0.53/0.81/1.29; Resume n=147, 0.19/0.96/2.79; Undo after Resume n=74, 0.17/0.61/2.76;
Move n=50, 0.06/0.10/0.21; Undo after Move, avg 0.07, max 0.23; after Cancel n=50, avg 0.07,
max 0.33. Copy killed at 96 of 128 files left a 16,240 B `.jrn4` and no `.rfpart`; Resume
prompt appeared, finished 128/128 with identical SHA-256, no leftovers; Undo after Resume removed
the destination (1.52 s) and the source stayed 128/128 identical. Move + Undo: 128/128 identical,
source restored, destination gone. Cancel at 32 files: 32 identical, source 128 intact, no
`.rfpart`/journal/job leftovers, app alive. Full acceptance and installation record:
STINGER_PROGRESS.md (SF-027-D+E — приёмка и установка).

### SF-028 — context menu for 7 000 archives and extract dialog, 2026-12-16

Cause probe (temporary `rf-win` example, removed after measuring): the shell builds the
context menu for 7 000 archives in about 14–15 s (`QueryContextMenu` about 2 ms per item);
WinRAR is present in it (`label="WinRAR"`, empty verb, 9 children). The fixed
`SHELL_WAIT = 6 s` timed out and turned the answer into `Pending::Failed` (pinned WinRAR rows
gone), and `SHELL_JOB_LIMIT = 5 s` in `sta.rs` marked the busy STA thread hung.

Tests (debug, offline, locked, `-j 2`):
`cargo test --offline --locked -p rf-app -p rf-win -p rf-core -p rf-archive -j 2`:
rf-app 1357 passed / 0 failed / 18 ignored; rf-archive 99 passed / 0 failed / 3 ignored;
rf-core 481 passed / 0 failed; rf-win 2598 passed / 3 failed / 44 ignored. The three
failures are the known environmental ones (`default_fm::tests::enable_disable_in_scratch_key`,
`dock::island::tests::a_popup_made_from_a_framed_window_has_no_frame_left`,
`look::pdf::tests::renders_a_page`), documented above as failing on a clean `main` as well.
After the test rename: `cargo test --offline --locked -p rf-app menu_prefs -j 2` — 2 passed
(`menu_prefs_defaults`, `classic_menu_follows_menu_prefs`). `git diff --check` clean.

Release build (offline, locked, `-j 2`): exit 0 in 451 s (7 m 31 s);
`target\release\stingerfiles.exe` 60,250,624 bytes, SHA-256
`125A7CC60038CB299643C55C2ADA2CBCBCE8BFEBC22D5C79884491A0EE0F0747`.

GUI acceptance on isolated synthetic profiles (`%TEMP%\opencode\SF028-acceptance`, fresh
`SF028-*` profiles, language `en`, `RUSTYFILES_MULTI_INSTANCE=1`, `RUSTYFILES_NO_INDEX=1`,
scripts `scenario_extract.py`, `scenario_menu7000.py`; logs `extract.log`, `menu7000.log`):

- Extract dialog (3 zips `one.zip`, `two.zip`, `three.zip` in `scratch\source`): the Fluent
  menu listed `Extract`, `Open with`, `Copy item path Ctrl+Shift+C`, `Compress`, `Tags`,
  `Bulk rename...`, `WinRAR`, `Text Utils Pack`, `Open with Sublime Text`, `Show more
  options`; standalone `Open` rows: none. The `Extract…` row opened the dialog with
  `Extract archive`, `3 items`, `Existing files are kept`, `Extraction mode`
  (`Own folder`/`Directly`/`Smart`), destination field prefilled with the archive folder,
  `Browse`, `Open the folder after extracting`, `Extract`, `Cancel`. Validation:
  empty field -> "Specify the destination"; `relative\folder` -> "The destination folder must
  be a full path, e.g. D:\Pictures"; a path to a file -> "The destination is not a folder: a
  file has the same name". Extracting into `scratch\target` (with `target\one\alpha.txt` =
  `keep` created beforehand) produced `one (2)\alpha.txt` = `one`, `two\beta.txt` = `two`,
  `three\sub\gamma.txt` = `three`, and left `one\alpha.txt` = `keep` untouched. UI latency
  during extraction (`WM_NULL` + `SendMessageTimeoutW`, ms): n=49, missed=0, avg 0.19,
  p95 0.61, max 1.16.
- Context menu on 7 000 selected zips (`scratch\big`): selecting all showed `7000 items /
  7000 items selected`; the Fluent menu popup appeared 0.417 s after VK_APPS with our own
  rows, and WinRAR appeared 18.75 s later (the wait for 7 000 items is 34 s). Final menu
  lines: `Extract`, `Open with`, `Copy item path Ctrl+Shift+C`, `Compress`, `Tags`,
  `Bulk rename...`, `WinRAR`, `Show more options`; standalone `Open` rows: none. UI latency
  sampled over the wait: 21 blocks of 0.5 s, missed=0, hung=false, avg 0.09 ms, max 4.67 ms;
  idle before the menu: n=25, avg 0.08, p95 0.12, max 0.27 ms.

Limits: the long menu job holds the STA thread while it builds (ordinary STA calls queue
behind it; accepted and documented in CUSTOMIZATIONS.md); the classic native menu path was
not exercised in the GUI run (only the Fluent menu and its dialog); ARM64 was not built.

### SF-028-D — Russian extract dialog, classic menu and installed Release, 2026-12-17

`scripts/i18n_source.py` refreshed `crates/rf-app/locales/_source.json` (20 new texts, 8 of
them from SF-028; 2647 -> 2667 keys) and `scripts/i18n_merge.py ru-RU` accepted 20 Russian
translations (0 rejected, 0 warnings, 0 missing); `scripts/i18n_check.py ru-RU` ok;
`scripts/i18n_source.py --check` clean (46 locales without the new texts). Commit `7ac8890b`.
Release rebuilt once after the locale change (`cargo build --offline --locked --release -p
rf-app --bin stingerfiles -j 2`, exit 0 in 6 m 10 s, log
`%TEMP%\opencode\SF028-rebuild.log`): `target\release\stingerfiles.exe` 60,254,720 bytes,
SHA-256 `4B798F368D8FF4BF8C632DF1FEB1474AC24421C586BE9C39BA8BF74BEAC7E5D9`;
`rustyfiles_dialog.dll` SHA-256 `839A63A630A97FFD072EEBB5DEA74365F5FCCF8C0A7134E0949B5148F2928D3F`
(version 1.1.3); `directlook.exe` `CDB92841...` and `rustyfiles-shellguard.exe` `CF90852E...`
unchanged.

GUI acceptance on isolated profiles (`%TEMP%\opencode\SF028-acceptance`, installed
`stingerfiles.exe`, logs `ru_before.log`, `ru_after.log`, `classic_before.log`,
`classic_after.log`, `profile.log`):

- Russian extract dialog (`language = "ru-RU"`): before the fix 8 SF-028 strings fell back to
  English ("Extract archive", "Extraction mode", "Own folder", "Directly", "Smart",
  "Existing files are kept", the full-path hint, the menu row "Extract…"); after the fix the
  dialog reads "Извлечь архив", "3 элементов • Существующие файлы сохраняются", "Режим
  извлечения", "В свою папку", "Напрямую", "Умно", "Обзор", "Открыть папку после извлечения",
  "Извлечь", "Отмена". Validation errors: "Укажите место назначения", "Папка назначения должна
  быть полным путём, например D:\Pictures", "Место назначения не является папкой: файл с таким
  именем уже существует". Extracting into `target` created `one\alpha.txt`, `two\beta.txt`,
  `three\sub\gamma.txt`; the Fluent submenu shows "Извлечь сюда", "Умное извлечение", "Извлечь
  каждый в отдельную папку", "Извлечь…".
- Classic native menu (`#32768`, `always_classic = true`, `ru-RU`): opens; on 3 zips the rows
  are "Извлечь сюда", "Умное извлечение", "Извлечь каждый в отдельную папку", "Извлечь в…"
  (then system/third-party rows); on 1 zip "Извлечь в папку: one\". Clicking "Извлечь в…"
  opens the Russian extract dialog; Escape closes it without a crash.
- Copy of the working profile (installed binary, `multi-instance`, `directlook_enabled=false`,
  `run_in_background=false`; `language = "system"`, `[menu] open = false`,
  `always_classic = false`, WinRAR/Text Utils Pack/Sublime pinned): the Fluent menu shows
  "Извлечь", "Открыть с помощью", "Копировать путь", "Сжать", "Метки", "Массовое
  переименование...", Text Utils Pack, "Open with Sublime Text", WinRAR, "Показать больше
  вариантов"; standalone "Открыть" row: none.

Installation (2026-12-17): external pre-install backup
`%TEMP%\opencode\SF028-install-backup-20261217-001505` (22 files, `SHA256.json`,
`PRE_STATE.json`); user instance closed via `\x01quit` on the search pipe (only
`stinger-monitor.exe` PID 8408 remained); `install-stinger.ps1 -NoBuild` exit 0, rollback slot
`backups\20261217-001516-3054880` (all 8 hashes verified, previous `stingerfiles.exe`
`6A7A71B0...` and `rustyfiles_dialog.dll` `2D19C0F5...`); installed 4/4 files match
`target\release`; `install-stinger.json` installed `2026-12-17T00:15:18+07:00`, no
`pending-*`; ARP `Stinger.Files` 1.1.3 and Start-menu shortcut target verified. Working
profile: `open = true` -> `open = false` pointwise (only change before first launch); after the
user app launched on the new binary only `starts` (100 -> 101), `session_tabs` and
`session_panes` changed. Limits: desktop shortcut not verified; ARM64 not built; the user's
running instance (PID 18860, `directlook.exe` PID 3168) was not closed or restarted.

## SF-029-B — start, settings, RAM, CPU (2026-12-17)

Conditions for every run: one fresh isolated profile `RUSTYFILES_CONFIG_DIR`, `RUSTYFILES_MULTI_INSTANCE=1`,
`RUSTYFILES_NO_INDEX=1`, `RUSTYFILES_TRACE_START=1`; one run at a time; each test window closed with
`CloseMainWindow` and its exit confirmed before the next run; the user's running instance (PID 18860,
installed path) untouched and not counted. "Before" = SF-029-A Release binary (`42214C34…`), "after" =
final Release of SF-029-B (`CE447107…`). Times are milliseconds since process creation at the
`window opened` trace mark, then the process counters 4.5 s after start; median of 5 valid runs.
Harness scripts and JSON logs: `%TEMP%\opencode\SF029B\` (not in the repository).

| Case | Before | After | Note |
|---|---|---|---|
| One folder, window opened | 469 (430–937; 472 without the 937 outlier) | 457 (421–477) | ranges overlap: within noise |
| One folder, working set / private | 83 / 76 MB | 81 / 75 MB | |
| `one \\192.0.2.1\share two`, window opened | 2475 (2448–2480) | 465 (447–478) | unreachable share no longer delays the window; tabs in order |
| `one \\192.0.2.1\share two`, CPU to 4.5 s | 750 | 656 | |
| Forwarded launch: second copy ends | 4075 (4068–4087) | 4072 (4066–4080) | dominated by the fork's 4 s `wait_for_select` |
| Forwarded launch, CPU | 62 (31–78) | 62 (47–78) | unchanged |
| Forwarded launch, `RUSTYFILES_INSTANCE=1` (no shell-select wait) | 29 (28–30), CPU 0–16 | 28–29, CPU 0–16 | below 15.6 ms timer granularity; delay-load gain not shown |
| Tray after last window closed: working set open → closed → +26 s | 90 → 86 → 86 MB | 87 → 84 → 5 MB | before stays at its peak; after trimmed at 20 s |

Other checks: dumpbin `/imports` — 42 delayed-loaded DLLs in the after binary, 0 before; `--state` exits in
210 ms; GUI smoke opens and closes cleanly; `one \\192.0.2.1\share two` shows `two - Stinger Files` (tabs in
order, unreachable folder passed over). Not measured: CPU to first window separately from the 4.5 s total;
settings parse in isolation (Release `app running` → `settings loaded` was 14–15 ms both before and after;
the fork's `startup()` never read settings, so upstream's double parse did not exist here).

## SF-029-C — context menu on Windows 11, menu STA, clipboard STA (2026-12-17)

Conditions: Windows 11 build 26200, one fresh isolated profile per run (`RUSTYFILES_CONFIG_DIR`,
`RUSTYFILES_MULTI_INSTANCE=1`, no pinned flags and no shell-extension keys: the first menu discovers and pins,
the second draws them, as on a fresh install); one run at a time; every test window closed with
`CloseMainWindow` and its exit confirmed; the user's running instance (PID 18860, `directlook.exe` PID 3168)
untouched and not counted (the only entries in `leftovers` in every run). "Before" = SF-029-B Release binary
(`CE447107…`), "after" = final Release of SF-029-C (`79E8C23D…`). Harness scripts, screenshots and JSON logs:
`%TEMP%\opencode\SF029C\gui\` (not in the repository). Fixtures: 10, 1 000 and 7 000 copied files; the popup
is found by window class and its rows read by OCR (English UI).

Context menu (Apps key on the selection; popup = time from the key to the popup window; WinRAR = time until the
`WinRAR` row is readable in the popup; UI = interface-thread latency sampled every 0.25 s while the popup is
open (`SendMessageTimeout` round-trip); median of 3 valid runs, range in parentheses):

| Case | Before popup | After popup | Before WinRAR | After WinRAR | Before UI max | After UI max |
|---|---|---|---|---|---|---|
| 10 files selected | 0.142 s (0.142–0.143) | 0.143 s (0.142–0.143) | 0.68 s (0.67–0.68) | 0.69 s (0.68–0.69) | 0.39–5.73 ms | 0.55–3.84 ms |
| 1 000 files selected | 0.142 s (0.142–0.143) | 0.143 s (0.143–0.143) | 3.78 s (3.78–3.79) | 3.82 s (3.77–4.50) | 0.72–5.39 ms | 1.42–10.50 ms |
| 7 000 files selected | 0.496 s (0.495–0.518) | 0.514 s (0.494–0.516) | 22.17 s (22.13–22.21) | 22.20 s (22.16–22.39) | 0.93–9.72 ms | 2.69–61.56 ms |

Menu timings are unchanged within run-to-run noise: the popup still opens at once and the shell's own
`QueryContextMenu` (22 s for 7 000 files, on the menu STA) still decides when WinRAR appears; the Windows 11 state
poll adds no measurable delay. UI average while the 7 000-item menu was open: 0.16–0.30 ms, 35 samples per run,
0 missed. One after run had a single 61.56 ms UI sample when the 7 000-item answer was merged into the menu;
the other two after runs peaked at 2.69 and 14.86 ms.

Clipboard while a 7 000-item menu query is still running (Apps key on 7 000 files, Esc after 0.5 s; the query
keeps the menu thread for ~22 s; clipboard emptied; Ctrl+C on 3 files in another folder, CF_HDROP polled; then
Ctrl+V into an empty folder); median of 5 valid runs (range):

| Case | Before | After |
|---|---|---|
| Ctrl+C of 3 files (CF_HDROP holds 3) | 16 544 ms (16 532–16 626) — queued behind the menu's shell query | 244 ms (244–245) |
| Ctrl+V of 3 files | 244 ms (243–245) | 244 ms (243–246) |

Pinned rows (functional check, fresh profile on both binaries): the zip, txt and second zip menus show
`WinRAR`, `Text Utils Pack` and `Open with Sublime Text` after the first menu discovered and pinned them; the
classic menu (`#32768`) opens with the same rows enabled (minimum pixel luminance 44 on `WinRAR`, `Text`,
`Utils`, `Pack`, `Sublime` — enabled text; greyed rows are lighter). `Text Utils Pack` appears in the menus by
that label only; it is not in the Uninstall registry list, so its identity was not verified further.

Not measured: Windows 10 (this machine is Windows 11; the Windows 10 flag path is covered by a unit test only),
ARM64 build, full regression (deferred to the end of SF-029). A permanently grey non-plain row keeps the
Windows 11 poll at its 600 ms cap per menu (upstream behaviour), and a hung packaged-app handler was not
reproduced here (covered by unit test).

## SF-029-D — the index file untouched by position saves, position in `.rfpos`, quiet non-journal drives (2026-12-17)

Conditions: Windows 11 build 26200; one fresh isolated profile per run (`RUSTYFILES_CONFIG_DIR`,
`RUSTYFILES_MULTI_INSTANCE=1`, `RUSTYFILES_INDEX=1`, `RUSTYFILES_INDEX_ROOTS` = a synthetic tree under
`%TEMP%\opencode\SF029D\fixture\tree`: 200 folders × 250 files = 50 000 files, 50 201 entries;
`RUSTYFILES_INDEX_IDLE_SECS=1`, `RUSTYFILES_NO_DOCK=1`, unique `RUSTYFILES_INSTANCE`, `RUST_LOG=info`);
the same base index (1 255 951 bytes, no `.rfpos`) copied into each profile before the start; 420 s
idle each; one instance at a time; closed with `WM_CLOSE` and exit confirmed; the user's running
instance (PID 18860) untouched and not counted. "Before" = SF-029-C Release (`79E8C23D…D74F`), "after" =
the measured Release of SF-029-D (`38DAEB8E…923F4`; the final build `AB036529…32C0` differs only in 24
bytes of PE metadata — header timestamp/checksum and debug directory — code byte-for-byte identical). Harness `%TEMP%\opencode\SF029D\index_bench.py` and JSON
logs (`pre.log`, `run-before.log`, `run-after.log`, `run-func.log`, `run-func2.log`, `run-oldcompat.log`),
not in the repository. One run each.

| Case (420 s, count of the index dir watched every second) | Before | After |
|---|---|---|
| Index file (1 255 951 bytes) modified after the start save | 6 times (65, 125, 185, 245, 305, 365 s; 16-byte in-place writes) | 0 times |
| `.rfpos` (64 bytes) created/rewritten | — | 1 at 305 s, 1 at close |
| Process write volume / write calls (incl. the same start save of 1 255 951 bytes) | 1 258 557 B / 28 | 1 258 719 B / 26 |
| CPU (user+system, process) | 3.984 s | 1.844 s |
| RSS / private (end of run) | 94 539 776 / 88 674 304 B | 91 840 512 / 87 814 144 B |
| Log: loaded / catch-up 0 folders / walk / lost journal | 50 201 / yes / no / no | 50 201 / yes / no / no |
| Exit / killed / leftovers | 0 / no / none | 0 / no / none |

The write volumes are close because both runs write the whole index once at 5 s (the existing start
save after catch-up); the measured change is the minute tick: 6 × 16 bytes in place in the index file
before (its date changed every minute) versus two 64-byte `.rfpos` writes in a separate file after.
CPU and RAM are single runs and include the same UI startup; the CPU difference (2.1 s) is larger than
the tick's own cost and is not claimed as a causal gain. The `.rfpos` saves fall at 305 s (5 minutes
after the follow thread starts) and at close.

Functional checks (after binary, same harness, 45 s / 20 s runs): profile from the measured run (index
+ `.rfpos`) with one file deleted from the tree while closed → loaded 50 201 entries, caught up from the
change journal with 1 folder listed again (0.00 s), whole save at 5 s removed the old `.rfpos`, close
wrote a new `.rfpos`; the next start loaded 50 200 entries, 0 folders listed again. The SF-029-C binary
started on that profile (index + `.rfpos`): loaded 50 200 entries, caught up 0 folders, ignored the
`.rfpos`, no walk. The base index without `.rfpos` loaded in the new binary in the measured run.

Not measured: other filesystems (the non-journal no-rewrite path is covered by the unit test
`an_unchanged_index_with_no_journal_is_not_written_again` only), a failed whole save, the content-hash
cost at millions of entries, Windows 10, ARM64, full regression (deferred to the end of SF-029).

## SF-029-E — parallel AES ZIP, solid 7z writes, parallel Deflate (2026-12-17)

Conditions: Windows 11 build 26200, Ryzen 9 9900X3D (12 cores / 24 threads), 173.8 GB free, no
other heavy work from this session; the user's running instance (PID 18860) untouched and not
counted. Temporary example `crates/rf-archive/examples/bench_e.rs` (not committed), data and output
in `%TEMP%\opencode\SF029E\bench`. "Before" = the same example built from `git archive 1fb4f07b`
(SF-029-D) in a separate target directory; "after" = the final working tree. One process at a time.

Input sets (identical for both sides): an AES-256 ZIP of 10 000 text files (6 000 B each,
60 000 000 B, 20 folders, level 5, password `bench sifre`), compressed and extracted; a solid 7z of
5 000 text files (4 000 B each, 20 000 000 B, 10 folders, level 1, prepared once and reused),
extracted; one 96 MiB text file to TAR.GZ (level 5); one 96 MiB xorshift-random file to a streamed
ZIP (level 5; above the 64 MiB in-memory threshold). Extraction of every output was checked against
the source bytes.

| Case (one run; before = range of 2, after = run 4; full ranges in the text) | Before | After |
|---|---|---|
| AES ZIP 10 000 files, compress | 6.90–6.93 s | 0.92 s (0.91–0.92 in the three runs with an idle machine) |
| AES ZIP extract | 1.88–2.22 s | 2.14 s (1.46–2.14; one busy-machine run 3.49 s) |
| TAR.GZ 96 MiB text, compress | 0.86–1.00 s | 0.080 s (0.080–0.122 in four runs) |
| Streamed ZIP 96 MiB random, compress | 1.68–2.08 s | 0.134 s (0.130–0.145) |
| Solid 7z 5 000 files, extract | 2.98–3.82 s | 1.24 s (1.16–1.24; one busy-machine run 2.65 s) |
| Whole run (wall clock) | 18.06 / 19.32 s | 9.46 s (clean runs 8.09–9.46; two busy-machine runs 14.13 / 16.13) |
| CPU (user + system, process) | 24.50–24.72 s | 27.77 s (clean runs 26.00–27.77) |
| Peak working set | 200.0–200.1 MB | 218.5 MB (pre-review build 221.5–222 MB) |
| AES archive | 18 113 954 B | 18 113 954 B |
| TAR.GZ archive | 26 906 897 B | 26 889 930–26 889 941 B |
| Streamed ZIP archive | 100 694 171 B | 100 695 059 B |

Four after runs; the extra CPU with much less wall time is the parallel threads. Runs 1 and 3 ran
while other work used the machine (their verify-only phases, pure read/hash, were 3–4× slower than
run 2's), so their phase times are excluded from the ranges but counted in the whole-run range; the
before runs were both clean. Peak working set was sampled every 100 ms during run 4. The after figure
is ~18 MB above before: `ParDeflate` holds `ahead = 2 × threads` blocks plus the blocks being
compressed and the sealed AES entries waiting to be merged; it is bounded by the thread count, not by
the size of the input.

Content checks (`%TEMP%\opencode\SF029E\verify.py`, tree hash over every file's relative path, size
and SHA-256): AES source, before and after `a88de683eb8d27c5a0941d654ace0332f89fbb93a8090a10901c022cfd2a54dc`
(10 000 files, 60 000 000 B) — MATCH; solid source, before and after
`2be5562d621cdc6f972f8f561ca66dc10db10d2814319fafffd7900acf2ae385` (5 000 files, 20 000 000 B) —
MATCH; TAR.GZ content `4db0d0c88ae4bb1f16230c39691dc4700af44481fb7b50425b4ffff3c5e08720`
(100 663 296 B) — MATCH; streamed ZIP content
`efb59d4582f706a73ff953883fc6d45089165b550b3a794f00dcfb5429f9097c` (100 663 296 B) — MATCH.
The archive files themselves differ between before and after, and between after runs: AES salts are
random, and `ParDeflate`'s reuse of a zlib-rs `Compress` (`reset` + `set_dictionary`) gives an
alternative valid encoding for some blocks depending on what that worker compressed before (probe:
fresh vs reused encoder differ in blocks 28, 70 and 91 of 96; each mode is deterministic, the
decompressed bytes and CRC-32 are identical). Three TAR.GZ runs gave 26 889 930 B, one 26 889 941 B;
the pre-review build gave 26 889 936/937 B. `big.zip` was 100 695 059 B in every after run.

Not measured: Windows 10, ARM64, other filesystems, a solid 7z with members above 4 MiB (the old
direct path), encrypted split archives (`write_zip_encrypted_split` stays sequential), `ParDeflate`
at 32 threads, external unpackers (WinRAR/7-Zip) on the parallel streams, full regression (deferred
to the end of SF-029).

## SF-029-F — query cache, date/size grouping, big folders sort off the thread (2026-12-17)

Conditions: Windows 11 build 26200, Ryzen 9 9900X3D (12 cores / 24 threads), 173.8 GB free, one
process at a time, the user's running instance (PID 18860) untouched. Synthetic in-memory `Entry`
records only (no files on disk): temporary ignored tests `sf029f_bench_{10k,100k,1m}` appended to
`crates/rf-app/src/folder_view.rs` for the measurement and removed before the commit (the module
stays outside the repository in `%TEMP%\opencode\SF029F\bench_module.rs`). "Before" = the same
module appended to `git archive 9433e2c2` (SF-029-E) extracted to `%TEMP%\opencode\SF029F\before-tree`;
"after" = `git archive 9433e2c2` plus the SF-029-F diff in `%TEMP%\opencode\SF029F\after-tree`.
Both built as the dev test profile (`rf-core` opt-level 2, `rf-app` opt-level 0) with the shared
`CARGO_TARGET_DIR`; one run per size and side, peak working set polled every 50 ms. Names: every
fifth `Rapor Şubat {i}.PDF`, `IMG_{i:06}.JPG`, `notes-{…}-{i}.txt`, `Çalışma_{i}.docx`,
`Photo {i}.png`; every 400th a folder; sizes `(i × 2654435761) % 5 000 000`; modified times over
five years and created times over 900 000 s ending 2027-01-15T08:00:00Z; no labels. Each sort case
is a full `compute_view`; the grouped and filter cases call `view_from_sorted` on the already
sorted Name order (so their times do not include the Name sort).

| Case (ms, one run per size) | 10 000 | 100 000 | 1 000 000 |
|---|---|---|---|
| Sort Name (un-grouped view) | 7.6 → 8.0 | 119.3 → 111.4 | 1774.3 → 1623.6 |
| Sort Size | 0.8 → 0.7 | 11.8 → 12.8 | 270.2 → 237.1 |
| Sort Modified | 0.9 → 0.7 | 8.0 → 8.6 | 159.5 → 140.3 |
| Clone of entries (what a sort click pays on the UI thread) | 0.7 → 0.5 | 5.8 → 5.6 | 62.9 → 57.7 |
| Group Modified | 27.9 → 12.0 | 445.8 → 238.1 | 5097.3 → 3148.9 |
| Group Created | 10.8 → 5.0 | 119.2 → 49.6 | 1637.3 → 650.1 |
| Group Day | 33.4 → 15.0 | 582.0 → 232.3 | 8765.1 → 3205.9 |
| Group Month | 35.1 → 11.8 | 535.1 → 230.2 | 7076.5 → 3129.8 |
| Group Year | 23.5 → 12.1 | 447.8 → 232.8 | 5259.2 → 3146.6 |
| Group Type | 9.9 → 7.5 | 116.9 → 76.8 | 1682.1 → 1014.4 |
| Group Size | 9.5 → 1.6 | 104.6 → 14.0 | 2046.1 → 203.6 |
| Group Name | 8.0 → 4.4 | 99.9 → 34.3 | 1414.5 → 472.8 |
| Filter "ş" (kept 4 000 / 40 000 / 400 000) | 1.4 → 1.4 | 17.4 → 16.6 | 210.3 → 208.9 |
| Filter "rapor" (2 000 / 20 000 / 200 000) | 1.3 → 1.8 | 15.0 → 15.1 | 190.7 → 178.2 |
| Filter "çalış" (2 000 / 20 000 / 200 000) | 1.3 → 1.3 | 16.6 → 15.0 | 209.5 → 197.8 |
| Filter "IMG_00" (2 000 / 2 000 / 2 000) | 1.3 → 1.7 | 14.7 → 13.8 | 187.0 → 202.2 |
| Peak working set (MB) | 16.9 → 16.3 | 41.4 → 35.1 | 284.9 → 217.4 |
| CPU (user + system, process) | 0.22–0.25 → 0.09–0.16 s | 2.89 → 1.48 s | 38.62 → 20.30 s |

A first pass of the same harness had a bug in the filter loop (it passed the unfiltered `Filter`
to `view_from_sorted`, so every filter kept all entries); the numbers above are from the corrected
harness (the filter lines keep 4 000 / 40 000 / 400 000 etc. as listed), rerun on both trees.

Content checks: each run printed 15 fingerprints (`FP …`: a `DefaultHasher` hash of `visible`,
`row_of_vi` and the rows — header labels and counts and item indices — for the three sorts, eight
groupings and four filters). `Compare-Object` between before and after: MATCH at all three sizes
(45 of 45 lines). Grouping was 1.5–10× faster: the date groups (Modified/Created/Day/Month/Year)
and Size gained most (per-entry date work and a second stable sort of all entries were removed);
at 1 000 000 entries every date grouping is now ~3.1–3.2 s (before 5.1–8.8 s), Size 0.20 s
(before 2.05 s), Name 0.47 s (before 1.41 s), Type 1.01 s (before 1.68 s). The un-grouped view
(sort) is 2–9 % faster at 100 000 / 1 000 000 and within noise at 10 000. The filters show no
measurable gain on this set: plain-text queries already did one case-folded comparison per name
before, and the time is dominated by the base view from sorted indices (~15 ms at 100 000); the
query cache and the ASCII glob path are covered by unit tests, and pattern or `ext:` queries were
not timed here.

Background sort: the benchmark times `compute_view` (what the background task runs) and the
clone, not GUI frame times. With `SORT_OFF_THREAD_FROM = 20 000`, a sort click on a bigger folder
clones the entries on the UI thread (5.6 ms at 100 000, 57.7 ms at 1 000 000 in this dev
profile) and builds the view on the background executor; a stale result is dropped by the
`view_job` / `entries_gen` and `view_fits_current` guards (unit tests), and a cached sorted order
still rebuilds synchronously. The GUI itself was not instrumented in a running window.

Not measured: Release profile timings, GUI frame times in a live window, pattern/`ext:` filter
queries, Windows 10, ARM64, full regression (deferred to the end of SF-029), external unpackers
(WinRAR/7-Zip) on the SF-029-E archives (deferred to the acceptance of SF-029).

## SF-029-H — WinRAR and 7-Zip on small solid 7z archives (2026-12-18)

Question: is WinRAR's slow extraction of the SF-029-E solid 7z archives (986.3 s for 5 000 files, against
1.7 s in 7-Zip) related to the SF-029-E writer? Set: 200 text files of 4 000 B each (`data\solid\` under
`%TEMP%\opencode\SF029H\solid\`, reference tree SHA-256 `125e0b92557e1a5d…`, 200 files). "old" = the writer
before SF-029-E (commit `1fb4f07b`, built in a separate target directory), "new" = the current working tree.
Tools: 7-Zip 26.06 `x -y -bso0 -bsp0` and WinRAR 7.23.0 `x -ibck -inul -y`, 120 s timeout, one at a time,
extracted trees compared file by file to the reference.

| Archive | Size | Method / Solid | 7-Zip `x` | WinRAR `x` |
|---------|------|----------------|-----------|------------|
| `old.7z` (fork writer before SF-029-E) | 4 982 B | `LZMA2:20`, solid, 1 block | 0.08 s | 25.56 s |
| `new.7z` (fork writer, SF-029-E tree) | 4 982 B | `LZMA2:20`, solid, 1 block | 0.08 s | 33.39 s |
| `7z.7z` (`7z a -t7z -ms=on -mx=1`) | 4 885 B | `LZMA2:18`, solid, 1 block | 0.09 s | 24.90 s (repeat 26.57 s) |
| non-solid 7z (`7z a -t7z -ms=off`, 7-Zip) | 133 211 B | not solid | — | 32.05 s |
| single-file 7z (7-Zip) | — | — | — | 0.1 s |

`old.7z` and `new.7z` are byte-identical (SHA-256 `57476CDDFB30D54C97CFAD27852029E47E2E126124D48D901E3B2BECE7A05637`):
SF-029-E did not change `write_7z`/`SZ`, only extraction (and zip/targz). All runs rc 0, 200 files extracted,
trees equal to the reference. WinRAR is slow on small-file 7z archives regardless of writer and of the solid
flag (even a 7-Zip-made non-solid archive takes 32 s; a single-file archive 0.1 s), while 7-Zip extracts all
of them in under 0.1 s: not related to SF-029-E. Not measured: larger archives beyond the acceptance's
5 000-file solid 7z (986.3 s in WinRAR, 1.7 s in 7-Zip), other WinRAR versions, other machines.

## SF-031-A — huge Recycle Bin: key lookup, batched shell deletion, cancel (2026-12-18)

Isolated synthetic probe (`crates/rf-win/src/sf031_probe.rs`, ignored test; fixture under
`%TEMP%\opencode\sf031-probe-<pid>-<nanos>`, empty files only; logs `%TEMP%\opencode\sf031-probe-*.log`).
The real Recycle Bin was only queried read-only (`SHQueryRecycleBinW`: 50 047 items / 135 522 140 560 bytes
before and after every run; unchanged). The shell deletion used the same engine call as the bin's
(`SHCreateShellItemArrayFromIDLists` + `IFileOperation::DeleteItems` + `PerformOperations`,
`FOF_NOCONFIRMATION | FOF_NOERRORUI`, no `FOF_ALLOWUNDO`, so the temporary files were deleted for good and never
entered the bin).

| Measurement | n | Result |
|---|---|---|
| Old `find_by_keys` style lookup (`Vec::contains` per key) | 49 572 keys | 10 008 ms |
| Current `HashSet` lookup | 49 572 keys | 44 ms |
| Same lookup, 20 000 keys | 20 000 keys | 1 012 ms vs 9 ms |
| `SHParseDisplayName` of the fixture files (probe setup only) | 49 572 files | 114 617 ms (single run) / 114 723 ms (batched run) |
| Fixture creation (empty files, probe setup only) | 49 572 files | 7 754 ms / 6 007 ms |
| Shell `DeleteItems` in ONE call | 49 572 files | 41 343 ms, 0 errors, 0 left |
| Shell `DeleteItems` in batches of 256 (194 calls) | 49 572 files | 44 825 ms (+8.4 %), 0 errors, 0 left |
| Batched deletion stopped after 3 batches (`SF031_STOP_AFTER=3`) | 2 000 files | 825 ms, 768 deleted (3 × 256), 1 232 left, 0 errors |

Note: the user's Recycle Bin failure (`E_UNEXPECTED` / `0x80070570`, 49 572 bin items in one call, 0 deleted)
was **not** reproduced on plain temporary files: the shell deleted 49 572 ordinary files in one call here.
The bin's items are the special `$R`/`$I` pairs of the bin folder, so the batching is justified by the user's
log and the bin's folder semantics, not by a reproduced single-call error on synthetic files. The batch size
(256) keeps each engine call short, lets a refused set be retried one item at a time, and costs about 8 % more
wall time on this fixture. Not measured: a real bin of this size (it was never modified), millions of items,
the bin folder's own enumeration time on the user's machine, Windows 10, ARM64.

### GUI, real bin read-only (Release `24BA1E57…6BCE`, isolated profiles, 2026-12-18)

The bin held 50 052 items / 91 886 901 168 bytes before and after every run (it is only listed and sized;
nothing writes to it). Readings: OCR of the window, the read-only state pipe (`--state`), window-message
latency (`SendMessageTimeoutW`), process CPU/RSS (`psutil`). Release, one run each; not a benchmark of the
user's disk.

| Measurement | Start on the bin page | Hand-over into a running window |
|---|---|---|
| Window appears after launch | 0.377 s | 0.20 s (folder window, first launch) |
| Bin tab active (window title) | started on the page | 0.083 s after the second launch |
| First settled frame | 1.24 s after launch | — (rows measured directly) |
| Rows listed | 4.827 s after launch | 4.434 s after the second launch |
| UI latency, idle (n≈150–200) | avg 0.07 ms, p95 0.17, max 0.37, 0 missed | avg 0.06 ms, p95 0.15, max 0.26, 0 missed |
| Idle CPU (4 s window) | 0.78 % | 1.56 % |
| Working set (peak) | 198 963 200 B (190 MiB) | 198 422 528 B (189 MiB) |
| RSS at the end | 195 559 424 B (187 MiB) | 193 810 432 B (185 MiB) |
| Private bytes | ≈ 188 MB | ≈ 188 MB |
| Close (`WM_CLOSE`) | exit 0 in 0.2 s | exit 0 |

Read-only interactions in the first run: the search filter `zzzz-nomatch-31a` showed `No matching items` and
clearing it brought the 50 052 items back; sorting by Size then Name changed the order; a wheel scroll moved
the list (46 211 pixel difference); 0 log hits (`recycle:`, panic, borrow, `ERROR`). The second run confirms
the single-instance hand-over (second process acknowledged and exited in 0.018 s; two tabs `folder` and
`recycle_bin`). Not measured: deleting/emptying (the real bin is never modified), a cold disk cache, Windows 10,
ARM64.

## SF-031-A.1 — Recycle Bin: shell progress window off, per-item progress and cancel in the running batch (2026-12-19)

Isolated synthetic probe (`crates/rf-win/src/sf031_probe.rs`, ignored test; fixture under
`%TEMP%\opencode\sf031-probe-<pid>-<nanos>`: temporary folders of empty files only; logs
`%TEMP%\opencode\sf031a1-*.log`). Deletion through the same shell engine call as the bin's
(`SHCreateShellItemArrayFromIDLists` + `IFileOperation::DeleteItems` + `PerformOperations`, no `FOF_ALLOWUNDO`).
A sampler (`EnumWindows` every 10 ms) recorded visible windows of the probe process and `#32770` dialogs during
the deletion. The real Recycle Bin was only queried read-only (`SHQueryRecycleBinW`): unchanged before and after
every run (1034 items / 18 829 623 731 bytes in the first runs; later runs saw 1045 and 1048 items /
36 591 235 378 and 52 798 076 991 bytes — the bin changed between sessions from outside, never by the probe).

| Measurement | Flags / sink | Fixture | Result |
|---|---|---|---|
| Shell `DeleteItems`, one call | old `FOF_NOCONFIRMATION \| FOF_NOERRORUI` | 64 folders × 400 empty files (25 600 files) | 3 826 ms; visible `OperationStatusWindow` of the probe process (titles `Выполнено 26%` … `99%`, 9 distinct titles, 9–25 samples each) |
| Same, `delete_flags()` (`+FOF_SILENT`, `FOFX_SHOWELEVATIONPROMPT`) | new, no sink | 64 folders × 400 files | 2 987 ms; 0 visible windows of the process, 0 dialogs; 0 errors, 0 left |
| Same + `BinSink`/`Live` (`SF031_SINK=1`) | new, sink | 64 folders × 400 files | 3 563 ms; 98 progress samples `0→64`, monotonic; 0 visible windows; 0 errors, 0 left |
| Same + sink, stop after 800 ms (`SF031_STOP_MS=800`) | new, sink | 64 folders × 400 files | aborted in 707 ms; 11 folders deleted, 53 left; error `the deletion was cancelled`; progress monotonic, last `(12, 64)`; 0 visible windows |
| Batched, 256 per batch | old | 1 000 empty files, 4 batches | 675 ms; no window seen (finished below the shell's dialog delay) |
| Batched, 256 per batch | new | 2 000 empty files, 8 batches | 1 157 ms; 0 visible windows; 0 errors, 0 left |

Notes: the shell's `OperationStatusWindow` only appeared when a call ran long enough (about 3 s here; the
fast 256-file batches finished in ~170 ms and showed none). `BinSink::UpdateProgress` is called tens of
thousands of times while one folder's children are deleted: before the 100 ms tick throttle the 64-folder run
sent 102 722 progress samples (still monotonic); with the throttle it sent 98. Deleting a folder also makes the
shell call `PostDeleteItem` for the folder's children: when the sink counted every successful call, the
stop-after-800 ms run showed `(64, 64)` with 51 folders still left; it now counts only the batch's own items
(matched by absolute parsing name) and showed `(12, 64)` with 53 folders left. Not measured: the user's real
bin (never modified), a live GUI deletion/emptying, Windows 10, ARM64.


## SF-031-C — Mass extraction of thousands of archives in one operation (2026-12-26)

Manual synthetic measurement (`status_center::tests::extract_thousands_of_archives_in_one_batch`,
`#[ignore]`, env `SF031C_MASS`, run with `cargo test --offline --locked -j 6 -p rf-app
extract_thousands_of_archives_in_one_batch -- --ignored --nocapture --test-threads=1`; debug test
profile). Fixture under `%TEMP%\opencode` (`rf-sf031c-mass-<pid>`): `n` tiny zip archives, each one
text file (`payload.txt`, 14 bytes), created with `rf_archive::compress_with`, extracted sequentially by
`extract_batch` into `out\aNNNNN\payload.txt`; destination folder `NamedInto`. Working set and
private bytes from `rf_win::bench::process_memory(std::process::id())`, peak sampled every 20 ms
during the batch by a background thread; the batch call itself timed with `Instant`. Logs:
`%TEMP%\opencode\sf031c-mass-1000.log`, `sf031c-mass-3000.log`.

| Archives (n) | Elapsed | Working set before → after | Private bytes before → after | Peak (max of WS/private) |
|---|---|---|---|---|
| 1000 | 1823 ms | 15 593 472 → 16 617 472 B | 4 726 784 → 5 058 560 B | 16 977 920 B |
| 3000 | 5561 ms | 17 801 216 → 18 206 720 B | 6 983 680 → 7 856 128 B | 18 534 400 B |

Notes: the batch opened `out` (`NamedInto`); the first and last archives' `payload.txt` were read back
with the expected content. This measures the new sequential batch path and its memory (one operation,
one worker thread, one archive at a time); the old all-at-once code (one `rf-op` thread per archive
plus up to 32 `ParWriter` writer threads per tar/solid archive) was not run, so there is no before/after
timing comparison, and the tiny zips do not exercise the tar/solid writer pools or the new password
queue in a live GUI. Not measured: large archives, Windows 10, ARM64.


## SF-033 — no new benchmark (2026-12-26)

No heavy disk/tar/solid benchmark and no Release build were run in GAMING MODE on the
`sf033-integration` branch. The ParWriter pool limits (`threads_for_size`, `threads_for_small`)
were checked statically only; the SF-031-C synthetic batch numbers above remain the latest
measurement. The SF-022 diagnostic procedure (SF-022-G) was prepared but not run; no memory
numbers are claimed for it.

## SF-041 — synthetic batch regression (2026-12-26)

`rf-app::status_center::tests::extract_thousands_of_archives_in_one_batch`, Debug test
binary, `SF031C_MASS=1000`, isolated temp directory: **1,855 ms** inside `extract_batch`;
peak sampled max(working set, private bytes) **16,175,104 B**. Test passed: first and last
payloads matched, and one destination folder was selected. This is a regression check,
not a performance comparison; the old high-thread scenario was not run.
