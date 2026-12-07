# Following upstream (rustyfiles)

Stinger Files is a fork of **rustyfiles** by Gelen Medya:
`https://github.com/gelenmedya/rustyfiles`. The fork lives on the branch `stinger/main`, based on upstream's
release tags. `CUSTOMIZATIONS.md` lists everything the fork changes.

## The rule

**The fork never installs the upstream project's updates.** `installer::STINGER_FORK` (see
`crates/rf-app/src/installer.rs`) turns Velopack's updater off, so an official build can never replace this
one. Upstream releases are only *reported* (SF-004). A newer upstream release is merged **by hand**.

## Repository layout

```
stinger-files/
  branch stinger/main          ← the fork (build this)
  remote upstream → https://github.com/gelenmedya/rustyfiles
  tags v1.1.3, v1.1.2, …        ← the upstream base of each merge
```

`Cargo.toml`'s `version` stays equal to the upstream base until an upstream merge bumps it; the About page
shows the fork's commit and build time next to it (`installer::version_full`).

## Seeing what upstream has (no change to the fork)

```powershell
git fetch upstream --tags
git log --oneline stinger/main..v<newest-tag>       # what is missing
git diff --stat v1.1.3 v<newest-tag>                # size of the merge
```

Or just start the app: the About page reports a newer upstream release, its version and a link to the
release notes (SF-004). That is the notification-only system — it downloads nothing.

## Merging a new upstream release

Work in a **separate worktree or branch** so the working fork keeps building while you try the merge:

```powershell
git switch -c stinger/merge-v1.2.0
git merge v1.2.0            # or: git rebase v1.2.0
# resolve conflicts with CUSTOMIZATIONS.md open: each SF-* must survive
cargo test -p rf-app -p rf-win -p rf-core
cargo build --release -p rf-app --bin rustyfiles
```

Then re-check each customization:

| ID | Re-check after a merge |
|----|------------------------|
| SF-001 | The "Number of independent archives" choice is still in `create_archive_dialog`; the split helpers still exist; both tests pass. |
| SF-002 | `stinger::NAME`, the About name card, and `rustyfiles.rc` still say "Stinger Files". |
| SF-003 | `STINGER_FORK` still guards `manager()` and `startup()`. |
| SF-004 | `stinger.rs`, the settings fields, the card and `stinger::spawn_checks` are still wired in `lib.rs`. |
| SF-007 | `dnd::is_invalid_drop_as` still keeps the running drag's verdict (`DropVerdict`), `dnd::hdrop_paths` is still the one-pass reader of `CF_HDROP` (clipboard and the harness), and the tests pass. |
| SF-005 | `fastcopy` still has `Resolve::KeepNewer`/`KeepOlder`, `Conflict::effective` and the file-vs-folder rule; `conflict_dialog.rs` still builds its list with `uniform_list` and has the compare and bulk header. |
| SF-006 | `settings::MenuPrefs.shell_exts` exists, `shell_exts::apply`/`remember` are called from `split_shell_items`, `load_shell_more` and the "New" submenu, while the SF-006 tests pass. |
| SF-011 | Resource 1 of both .rc files still points at `assets/stinger.ico`, `brand::WORDMARK` at `stinger-wordmark.svg`, and `directlook.rc` says "Stinger Files"; re-point `tools/make_icon.py` and `make_wordmark.py` if upstream renamed their assets. |

Update `UPSTREAM_BASE` in `crates/rf-app/src/stinger.rs` to the merged tag, then commit:

```
git switch stinger/main
git merge --no-ff stinger/merge-v1.2.0
# commit the UPSTREAM_BASE bump and any CUSTOMIZATIONS.md notes
```

## Version numbers

- **Fork version** = the upstream tag the branch is based on (`Cargo.toml`), shown with the branch commit and
  build time in About.
- **Upstream version** = the newest release reported by the checker.

## Rollback

The fork is a normal git repository; every stage is a commit (`git log --oneline`). To go back:

```powershell
git log --oneline                 # find the last good commit
git switch -c stinger/rollback <commit>
cargo build --release -p rf-app --bin rustyfiles
```

For the **installed** build, `scripts/install-stinger.ps1` keeps the previous executable beside the new one
and a small `install-stinger.json` records what was installed, so the previous build can be restored by
copying it back (see the script's `-Rollback`).

## The initial base

The fork was cloned from upstream and branched from tag **v1.1.3** (2026-12-06). The earlier 1.1.2
modification (archives, context-menu and status-center work) is preserved in
`%LOCALAPPDATA%\rustyfiles\backup\patch-1.1.2\`; the independent-archives part has been re-applied to 1.1.3
(SF-001).
