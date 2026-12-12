# Stinger Files — local validation, 2026-12-12

**Not a release candidate.** Product source through `3c36e8d6`. Later
documentation and `sf028_integrity` do not change the application binary.
See BENCHMARKS for run directories and failures. No installation, push, tag,
system association change, browser registration or mouse/keyboard automation.

|Scenario|Evidence|Limit|
|---|---|---|
|Recovered development state|backup/sf020-20261212, snapshot 0646f7b9|local only|
|Menu|cache payload, session separation, bounded signature, generation tests|no live WinRAR/Text Utils Pack/GUI coverage|
|100000 directory entries|real isolated debug launch, manifest and folder history, clean exit|30 s, no rendering completeness or leak proof|
|356000 paths|in-memory `IDataObject` HDROP encode/decode, all ordered paths equal|no system clipboard, no physical drag, no CIDA|
|10000 files|real fastcopy, verified copies, fastdelete without shell, SHA-256 sources before/after|same local volume, 32 bytes per file|
|Undo|actual merging move, tracked file pair, parent recreation, reverse move|no live Undo UI|
|TAR cap|failure before fix; both writer orders, selection and exact limit after|no external RAR extraction|
|Creation|occupied parts, concurrent writers, late destination, volume collision, long Unicode, self-exclusion|no live adversarial path swaps|
|Extraction|Windows junction in destination, ZIP + TAR file and directory cases|user root trusted; no simultaneous substitution coverage|
|HyperDownload 0.2.1|standalone upstream HTTP engine, 11 unit + 10 local integration tests|cached dependencies, not full add-on or Stinger Download|

## Test outcomes

* Workspace through SF-024-C: 5157 passed, 4 failed, 60 ignored. Exit 101.
* SF-024-D: first 3-crate run had 2 additional intermittent failures.
  Both passed separately and on repeat. Repeat 4299 passed, 4 failed, 54 ignored.
* Persistent failures: default file manager scratch registry test, Dock window
  frame, PDF page dimensions and netprobe timeout. No tests disabled or relaxed.
* `cargo build --offline --locked -p rf-app --bin rustyfiles`: exit 0.
  Development executable: `C:\Users\aefre\stinger-files\target\debug\rustyfiles.exe`
  SHA-256 `DF6D02397C3CB9C91C081597CB4D27E7106AC74BD80C0DE748520C830988F526`.
  This path is mutable on rebuild. PE still says 1.1.3, not 1.2.0-stinger.1.
* `cargo build --offline --locked -p rf-win --example sf028_integrity` passed.
  Two runs with fresh TEMP/TMP, RUSTYFILES_CONFIG_DIR, RUSTYFILES_MULTI_INSTANCE=1;
  both exited 0. Do not run clipboard-writing integration examples in a user session.

## Remaining release gates

* Reproduce sustained memory growth with navigation, preview, indexing, GPU
  textures, queues, closed tabs and cancelled operations; sample helpers too.
* Manual extension matrix: one/three/many TXT, archive(s), mixed items, background,
  Unicode, network, changed selection, missing extension, multiple windows.
* Cross-volume and SMB transfers, pause/cancel and cleanup, live clipboard and
  drag/drop in a disposable profile. No forcing CIDA beyond the configured cap.
* Full recursive independent-archive modes and readback at requested scales.
* Finish upstream semantic review, downstream migration, RU/EN and helper checks,
  Stinger Download integration and controlled failure tests. MEGA is optional.
* Separate release build, ARM64, portable and installer validation, licenses,
  signed/verified distribution design. No preview ZIP or installer produced.
