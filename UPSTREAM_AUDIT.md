# SF-023 — pinned comparison, first pass only

No merge or rebase. GitHub latest checked 2026-12-12: v1.2.0. Upstream main
advanced one commit past `8f605bc8`. Exact refs are constants in `scripts/sf023_index.py`.
Base `3f13bb8be7c3707d4b20d65c67608128aff89357` verified with merge-base.
The fork endpoint includes recovery, menu and measurement commits, not this index.

|Span|End|Commits|Files|+ / −|Text hunks|Binary rows|Fork overlap|
|---|---|---:|---:|---:|---:|---:|---:|
|base → fork|5bb76294|62|190|28677 / 2208|338|9|—|
|base → release|7a0a0c8d|658|517|88890 / 4066|3308|15|84|
|release → main|344c7b88|94|192|11966 / 986|574|1|14|

579 distinct upstream destination paths, 84 overlapping fork paths including
old names. Overlap is not a proven conflict. No rf-archive overlap. Totals use
rename and copy detection. Original fork at e0d97a34: 59 commits, 187 files.

## Reproduction and limits

Run `python scripts/sf023_index.py <new-directory>` at repository root.
Local evidence: `%TEMP%\opencode\sf023-index-v2\{fork,release,main}.*`:
stat, numstat, name-status and full line, porcelain word and character diffs.
`UPSTREAM_AUDIT.jsonl` (899 file-span rows) has SHA-256 per line hunk, ranges,
character patch digest, binary blob hashes before/after, status and candidate
commits touching each path. Unchanged-content moves may have zero hunks.
Commit lists are path history, not hunk attribution. Filter by span and path;
use `git show`, `git blame` for the relevant ranges and `git range-diff` for
related series. The archive range-diff showed four release-side commits only.

Category is a path-based triage hint, not a semantic check. `defer` means no
integration until reviewed. 56 release and 31 main rows lack even a path hint.
Mechanical coverage does **not** mean all characters were reviewed. Outstanding:
manual hunk classification, dependencies, tests, binary provenance/licensing,
cross-file conflicts, already implemented work, security and performance review.

## First decisions

* **SF-024-A / data integrity and security / adapt**: `da9fddb9` in
  `crates/rf-archive/src/lib.rs` adds a pooled byte counter checked on small TAR
  entries. The direct writer checks only `Extractor.written_all`, so a subsequent
  large entry misses the prior pool reservation. Use one budget for both orders;
  final stats still come from `ParWriter::finish`. High priority for preview.
  No need to import the unrelated rename change or translation framework.
  Test both orders, two small entries, exact cap and unlimited extraction.
* **SF-024-B / creation / adapted**: `ebd3d795` (`edit.rs`, `lib.rs`, `zipwrite.rs`)
  uses exclusive opens but removes an existing `.part` before creating a new one.
  Stinger instead reserves a new part and passes the handle to writers. Windows
  publication does not replace existing output. See BENCHMARKS. External RAR,
  active path substitution and concurrent replacement during intentional edits
  are outside this change. JSONL remains the frozen pre-integration index.
* **SF-024-C / extraction / adapted**: `07a82817` (`lib.rs`, `own.rs`,
  `i18n_en.rs`). Refuse pre-existing linked directories rather than remapping
  member names. The user-chosen root is trusted. External engines, WSL reparse
  behavior and concurrent path changes require separate validation.
* **Distribution**: reject official updater activation (SF-003/004). Defer
  macOS, experimental shell/Dock and converters until justified independently.
* **SF-024-D / integrity / adapted**: `669eaca5` in `rf-win/src/fastcopy.rs`
  overlaps fork conflict handling. Do not apply a blanket create at every transfer:
  use the replay marker from `undo.rs` in `status_center.rs` on the worker, apply
  only to local moves, surface errors. Does not reconstruct renamed conflict names
  or address live path substitution. Test actual merge pairs and replay.
* **SF-024-E / security and RAM / adapted**: post-1.2.1 `50919ba1` (PSD,
  EPS) and `94e266c5` (SVG). Applied the former against identical source,
  tightened RLE row bounds and DIB offsets. Adapted the latter without importing
  the newer viewer: shared embedded-only image resolver, no minimum scale, bounded
  axes for both thumbnail and package commands. No new dependency. External
  images in SVG no longer appear; embedded data remains supported. Not proof
  that any of these decoders caused the reported mass deletion memory growth.
* **SF-024-F / data integrity / adapted**: Nearby portions of `f0f1ed9a`,
  `a42cee4b`, `6a7c9cc2`. Share per-file bounds, check totals and hashes,
  fold link paths once per offer and reject link parents. Claim each index
  before writing rather than only checking after the tasks finish. No named
  pipe or PEB changes in this stage. Unix filesystem checks not run on Windows.
* **SF-024-I / cancellation / adapted**: `fafe394d` and test follow-up
  `af5ebabd` (#1951). Poll the worker's pause/cancel state at progress and
  extraction callbacks. Also cover selection in archive_view and explicitly
  drain unselected regular TAR members in chunks, retaining SF-024-A limits.
  Does not interrupt a blocking read or suspend an external process.
