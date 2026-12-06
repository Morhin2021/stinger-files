# Benchmarks and the mass drag-and-drop scenario

Numbers are from the machine the fork is developed on, a Windows 11 x64 PC. They are indicative, not a
promise: hardware moves the absolute values. What matters here is the **method** and the **before/after**
within a single machine.

## Build

| Command | Result |
|---------|--------|
| `cargo test -p rf-app --lib --no-run` (cold, deps from scratch) | ≈ 3 m 07 s |
| `cargo test -p rf-app --lib --no-run` (incremental) | ≈ 18 s |
| `cargo test -p rf-app --lib` | ≈ 7 s, 1298 passed / 1 environmental failure (see below) |

### The one failing test

`icon_theme::tests::special_folders_get_their_own_icon_names_without_leaking_to_subfolders` fails **on this
machine only**: the Windows `Documents` known folder is redirected into OneDrive with the localized name
`Документы`, so the test's hard-coded English `Documents` path does not resolve. It is unrelated to the fork
and fails the same way on a clean upstream checkout here.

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

| Action | Before (upstream 1.1.3) | After (fork) |
|--------|-------------------------|--------------|
| Select all + start drag | *pending* | *pending* |
| Same-volume drop | *pending* | *pending* |
| Ctrl+X / Ctrl+V | *pending* | *pending* |
| Drag to Explorer | *pending* | *pending* |

**Root cause.** *Pending the SF-007 investigation; recorded in `CUSTOMIZATIONS.md` when found.*

> Note: generating 768,000 objects takes minutes and much disk space. The scenario lives on a scratch
> volume and is removed afterwards; it never touches the user's real files.

## Independent archives (SF-001)

**Method.** A pure check of the split maths plus a real write. `archive_ranges(82_000, 4)` must be
`[(0,20500),(20500,41000),(41000,61500),(61500,82000)]`; `archive_ranges(82_001, 4)` must put the remainder
in the **last** archive; `archive_ranges(2, 10)` must not make more archives than items. The write test makes
10 files and 4 archives and lists each archive to check the counts are `2, 2, 2, 4`.

**Result.** Both tests pass (see the commit for SF-001). Cost per extra archive is one more pass of the
normal archive core over its chunk; no extra threads and no whole-file buffering are added by the fork.

## Upstream checker (SF-004)

**Method.** One unauthenticated request to
`https://api.github.com/repos/gelenmedya/rustyfiles/releases?per_page=10`, a 15 s timeout, off the UI thread,
once per configured interval (default 24 h) and once 30 s after start. Pure parsing is unit-tested.

**Result.** No measurable idle cost between checks; the request itself is a single small GET.
