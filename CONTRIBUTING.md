# Contributing to Stinger Files

Stinger Files is a small fork of [rustyfiles](https://github.com/gelenmedya/rustyfiles), not its home. Before you
write code, pick the right place:

- **A fix or feature that is really upstream's** (a file-manager, archive, copy-engine or interface change):
  send it to [gelenmedya/rustyfiles](https://github.com/gelenmedya/rustyfiles) — it will reach every rustyfiles
  user, and this fork picks it up on the next merge. Its [CONTRIBUTING.md](https://github.com/gelenmedya/rustyfiles/blob/main/CONTRIBUTING.md)
  is the guide there.
- **Stinger Files itself** — packaging, the installer, SF-003/SF-004 update handling, and anything already under
  an `SF-*` id — belongs here: [open an issue](../../issues/new/choose) or a pull request.
- **Security problems:** never in a public issue; see [SECURITY.md](SECURITY.md).

## Building and testing

Requires [Rust](https://rustup.rs) (stable) and the Visual Studio Build Tools with "Desktop development with C++".

```powershell
cargo run --release -p rf-app --bin rustyfiles                  # run it
cargo test -p rf-app -p rf-win -p rf-core                       # the main suites
$env:RUSTYFILES_CONFIG_DIR = "$env:TEMP\rf-test"; $env:RUSTYFILES_MULTI_INSTANCE = "1"   # without your own settings
```

## Rules

- **[AGENTS.md](AGENTS.md)** is the complete rule set (also for AI tools): one change per commit, comments say
  why, tests for logic, and every finished change ends with tests, `CHANGELOG_STINGER.md`, an `SF-*` entry in
  [CUSTOMIZATIONS.md](CUSTOMIZATIONS.md), a commit and a push. Do not reformat files you did not change.
- **New settings are off by default**, each with its own switch in Settings.
- **Keep it compatible:** the settings folder, registry keys and single-instance names are shared with upstream on
  purpose (see [CUSTOMIZATIONS.md](CUSTOMIZATIONS.md)).

By sending a pull request you agree that your contribution is released under the MIT license of [LICENSE](LICENSE).
