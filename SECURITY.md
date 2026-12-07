# Security policy

Stinger Files is an **unofficial fork** of [rustyfiles](https://github.com/gelenmedya/rustyfiles). Please report
problems to the project that owns the code they are in:

- **Stinger Files itself** (its packaging, installer, SF-003/SF-004 update handling, SF-007/SF-008/SF-010
  instance, clipboard and drag code): use this repository's private security advisories —
  **Security → Advisories → Report a vulnerability**.
- **The program as a whole** (archives, the copy engine, Ferry, DirectLook, the Open/Save dialog, HyperDownload and
  everything else inherited from upstream): also tell upstream, at
  [gelenmedya/rustyfiles](https://github.com/gelenmedya/rustyfiles/security/advisories/new), because that is where
  the fix will be made and then merged here.

Tell us what an attacker can do, on which version, and how to reproduce it. Include the `Stinger Files` version
from **Settings → About** and your Windows version.

## Supported versions

Only the latest published Stinger Files release gets fixes. The upstream updater is disabled in this fork (SF-003),
so installing a new release or rollback (`install-stinger.ps1 -Rollback`) is a manual step.

| Version | Supported |
|---|---|
| Latest Stinger Files release | Yes |
| Anything older | No: update first |

## Scope

In scope: the Stinger Files binaries and the `install-stinger.ps1` installer as published in this repository's
releases. Out of scope: what you build from source yourself, and anything that needs an attacker who already runs
code as your user (or as an administrator).
