# For AI coding agents working on Stinger Files

Short rules for a tool that writes code here (and for the person driving it). The human version is
[CONTRIBUTING.md](CONTRIBUTING.md); where the two differ, this file is the stricter one.

## This checkout is the Stinger Files fork

This repository is a **local fork** of rustyfiles called **Stinger Files** (branch `stinger/main`). It builds
and runs beside the official app and must never be replaced by it. For a new task, check git status, the applicable project instructions and the current checkpoint in
[STINGER_PROGRESS.md](STINGER_PROGRESS.md). Search [CUSTOMIZATIONS.md](CUSTOMIZATIONS.md) for the
affected SF-* entries and consult [UPSTREAM.md](UPSTREAM.md), [CHANGELOG_STINGER.md](CHANGELOG_STINGER.md)
and [BENCHMARKS.md](BENCHMARKS.md) only where relevant. Read targeted sections rather than entire growing
histories. After compaction, resume from the checkpoint and reused evidence.

Fork rules that add to the ones below:

- **Never re-enable the upstream updater.** `installer::STINGER_FORK` must stay on: Velopack must find no
  source and must not auto-apply, so an official `rustyfiles.exe` can never overwrite this build (SF-003).
- **Upstream releases are reported, not installed** (SF-004, `crates/rf-app/src/stinger.rs`). Keep it
  notification-only and one request per interval.
- **Keep the fork's changes modular** and anchored in `CUSTOMIZATIONS.md`; a change without an `SF-*` entry is
  incomplete.
- **Use Stinger Workflow 3.0 risk-based validation.** Documentation/cosmetic changes need self-review
  and targeted validation. Ordinary changes need affected tests. Architecture, concurrency and
  performance-sensitive changes need independent review and relevant tests; benchmark performance claims.
  File deletion, move, overwrite, Undo, recovery, data integrity and security need independent review
  and independent testing on isolated synthetic data, including relevant failure paths and cancellation.
  Run full regression before public release or when the scope/risk requires it.
- Reuse existing test harnesses and valid evidence. Save verbose logs locally; return bounded summaries.
  Build Release once for an accepted candidate when required; do not rebuild for comments/docs alone.
- Update the relevant SF-* entry in CUSTOMIZATIONS.md, CHANGELOG_STINGER.md and the current checkpoint
  in STINGER_PROGRESS.md. Record measurements in BENCHMARKS.md when applicable. Keep updates concise.
- Commit a completed authorized change locally (one coherent change per commit), unless the user asks
  for no commit. Do not assume push, tags, releases or installation are authorized.
- For an explicitly authorized stable release, use the fork tag (`v1.1.3-stinger.N`), release notes
  in `docs/RELEASE_<tag>.md`, and the Windows package (Stinger executable, DirectLook, dialog DLL,
  ShellGuard, installer, VERSION, licence and notes). Publish SHA-256 for every asset. Never release
  unfinished or experimental work. Verify remotes and candidate identity before pushing/publishing.
- The general rules below (one change per commit, no `cargo fmt`, comments say why, tests for logic) apply
  here too.

## Before you write anything

1. **Work from the authorized Stinger fork revision.** Do not automatically fetch, merge, rebase, reset
   or replace the fork. For an upstream audit or selective port, follow UPSTREAM.md, verify official
   upstream and inspect relevant commits and existing fork customizations. Any integration of upstream
   must be explicit and preserve Stinger-specific behavior.
2. **Check for existing fixes where relevant.** For upstream issues or ports, inspect relevant issue
   comments, PRs and commits. For local work, search the affected code, tests and SF-* documentation.
3. **Find the cause before the fix.** Reproduce the problem, or measure it, and say in the pull request
   what the cause was. A change that makes the symptom go away without a named cause is not taken.

## What goes into a pull request

- **One change.** No refactoring, renaming or tidying beside it.
- **Never run `cargo fmt`** and do not reformat lines you did not change: the tree is not formatted
  with rustfmt, and a reformatted file cannot be reviewed.
- **Only the files of the change.** Keep your own files out: screenshot folders
  (`.agent-screenshots/`), plans, notes, tool settings. No version bumps, no edits to
  `.github/workflows/`, `vendor/` or `Cargo.lock` unless the change is about exactly that.
- **No new dependency** without asking in the issue first.
- **A new setting is off by default** (unless it fixes something) and has its own switch in Settings.

## The code

- **Layout.** `crates/rf-app` is the interface (GPUI), `rf-win` everything that talks to Windows,
  `rf-core`, `rf-archive` and `rf-nearby` are shared with the macOS app, `rf-dialog` is the DLL that
  runs inside other programs for Open/Save, `rf-shellguard` watches the Explorer replacement,
  `rf-convert` is the converter's core (pure Rust: what turns into what, and the writing). The
  macOS app (`macos/`, `crates/rf-mac`) is outside the Windows workspace and builds on a Mac only:
  if you change a public type in a shared crate, search `crates/rf-mac` for its uses.
- **Nothing waits on the interface thread.** Disk, shell and network calls run on a background
  executor; a slow or failing part must not freeze or take down another one.
- **Comments say why**, in plain English, with the applicable SF-* or issue number, the way the code around them does.
- **Interface texts** are written in Turkish inside `t!("...")`, with the English in
  `crates/rf-app/src/i18n_en.rs`. If you do not know Turkish, put the English in both places and say
  so in the pull request. Do not edit `crates/rf-app/locales/*.json`: the maintainer runs the
  translations.

## Building and trying

```
cargo test -p rf-win fileops::
cargo run -p rf-app --bin stingerfiles -- C:\some\folder
```

- Commands above are examples; choose the affected crate/test filter and only run a GUI when needed.
- **Try it in a copy with its own settings**, never on the user's real ones. Confirm the current
  fork's profile and multi-instance environment flags in the source before launching isolated GUI
  tests. Check that the isolated profile is effective and close only the test instance.
- Do not end `explorer.exe`, change the shell in the registry, or do anything that asks for
  administrator rights as part of a test.
- Add a test for logic that can break (parsing, sorting, file operations). Tests that measure speed
  depend on the machine: if one fails, run it alone before believing it, and never loosen its limit.
- **A test fails?** Investigate the failure. If it may be pre-existing, reuse valid baseline evidence
  for the same failure and conditions or reproduce on an isolated baseline worktree at the pre-change
  fork revision. Never reset or clean the user's checkout, and never skip, delete or weaken failing tests.
- **What CI runs on a pull request:** `cargo test --workspace`, a release build
  (`cargo build --release -p rf-app -p rf-dialog`), and a release build for Windows on ARM with
  `--locked` (`--target aarch64-pc-windows-msvc`). So the code has to compile for ARM64 too (no
  x86-only code without a `cfg`), and `Cargo.lock` has to be committed whenever a dependency changed.

## Commits and the pull request's text

- **Commit titles** are short, plain English, under 72 characters, and describe the user-visible change.
  Do not rewrite existing history or squash commits without explicit authorization.
- **Title of the pull request:** the same style.
- **Body:** what was wrong and why, what you changed, and how you tried it (Windows version, the
  steps, a picture for anything visible). Link the issue.
- **Say what you did not try.** "Compiles and the tests pass" is not "works": if the change was never
  run on a real window, write that. An honest "untested on Windows 10" is worth more than a
  confident summary.
