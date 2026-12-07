# GitHub Actions in this fork

This fork runs only two of upstream's workflows:

- **`ci.yml`** — tests and a release build on pull requests and on demand. No upstream secret is needed.
- **`cache.yml`** — the dependency caches `ci.yml` restores, on pushes that change the manifests and daily.

Removed on purpose when the fork went public:

- `release.yml` and `sign-test.yml` — they publish Velopack installers **as upstream** (`-u rustyfiles`,
  `--packTitle rustyfiles`, authors "Ozer Guzel") and would need upstream's SignPath organization, project and token.
  A Stinger Files release cannot come out of them; it is built and packaged by hand (see
  `docs/RELEASE_v1.1.3-stinger.1.md` and `scripts/install-stinger.ps1`).
- `virustotal.yml` — needs upstream's `VT_API_KEY`.
- `badges.yml` — writes a download badge switch to a `badges` branch of upstream's repository.

If a release workflow is wanted here later, add one that is Stinger Files' own (its name, its icon
`crates/rf-app/assets/stinger.ico`, the four binaries in the release zip) and give it its own signing credentials.
Nothing upstream's will be reused.