# SF-023 - pinned comparison, first pass only

## SF-023-B — extended inventory (2026-12-13)

`python -B scripts/sf023_index.py --through-121 <absent-directory>` writes
`UPSTREAM_AUDIT_121.jsonl` and per-span evidence outside the checkout.
Same merge base, updated fork **52028977**. The first two upstream spans
retain their original boundaries; all overlap flags use the updated fork.
The release endpoint is the commit, not a required local tag.

| Span | Commits | File rows | Added / removed | Text hunks | Binary rows | Overlap rows |
|---|---:|---:|---:|---:|---:|---:|
| base → fork 52028977 | 82 | 218 | 32161 / 2412 | 460 | 9 | — |
| base → 1.2.0 7a0a0c8d | 658 | 517 | 88890 / 4066 | 3308 | 15 | 96 |
| 1.2.0 → 344c7b88 | 94 | 192 | 11966 / 986 | 574 | 1 | 20 |
| 344c7b88 → 1.2.1 b8cf0b58 | 16 | 132 | 3817 / 535 | 439 | 0 | 55 |
| 1.2.1 → main 4ce9b34c | 51 | 76 | 2653 / 225 | 197 | 0 | 26 |

Upstream only: 819 commits (194 merges), 917 file-span rows, 4518 text
hunks, 16 binary rows, 607 distinct destination paths, 102 unique overlaps.
Repeated changes count in each span. The direct base → main diff instead
has 599 file rows, +106728 / -5235, 3067 text hunks and 16 binary rows.
Across all five spans: 1135 rows, 4978 text hunks, 25 binary rows, no empty
path histories. These counts do not represent semantic approval. Decisions
below take precedence over the generated pending/defer triage defaults.

Git 2.56.1.windows.1, SHA-256 of extended JSONL:
`81147d0a3327f086f32719d85b41d0ed7c57907db46cd6b084844855ee7c55ba`.
Evidence in `%TEMP%\opencode\sf023-final-143507-current`. No-flag mode
still reproduces the checked-in 899-row index byte for byte.

## Original frozen comparison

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
