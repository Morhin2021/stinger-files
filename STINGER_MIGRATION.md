# SF-026 — Stinger Files / Windows

Before **first launch**, close both file managers, their tray processes and DirectLook.
Only if you trust the old profile (it can contain commands, rules and shortcuts),
run `.\install-stinger.ps1 -MigrateProfile` from the package. Without this option,
the installer does not import anything. `stingerfiles.exe` does not search for an old
profile on normal startup. No import with a portable or explicit test profile.

The importer stages selected data under each AppData root, checks TOML/JSON and
SHA-256, then publishes by directory rename, local history first, roaming profile last.
`%APPDATA%\stingerfiles` contains settings and `stingerfiles.log`;
`%LOCALAPPDATA%\stingerfiles` contains histories and rebuilt caches. An existing
roaming destination stops import; an existing local directory is never merged.
Each rename is independent: if interrupted, keep both original folders, inspect
`.stinger-import-*` and retry before launching. Never replace a populated profile.
No automatic recovery of transfers, add-ons, credentials or shell registrations.
Absolute paths in settings still refer to the original files. Keep those files.
The installer does not change Windows defaults. Re-pin the new app manually.
Rollback restores binaries and shortcuts, not profile contents.

## Original design notes (historical, not instructions)

## Current identity

Windows debug build from 3c36e8d6: FileDescription and ProductName = Stinger
Files, OriginalFilename = rustyfiles.exe, ProductVersion = 1.1.3. See
`crates/rf-app/rustyfiles.rc:16–23`. The installed name and `.lnk` labels
are Stinger Files, but `scripts/install-stinger.ps1:19–24` still expects
rustyfiles.exe, directlook.exe, rustyfiles_dialog.dll and rustyfiles-shellguard.exe.
`settings.rs:2489–2509` resolves isolated config first, portable data second,
otherwise the original roaming/local rustyfiles directories. A path alone
cannot identify ownership of a shared legacy profile.

## Order of changes and rollback

1. Build an unregistered copy in a new directory. Update Cargo binary target,
   PE OriginalFilename/InternalName and packaging expectations together for
   `stinger-files.exe`. Give `stinger-download.exe` its own PE identity.
   Keep helper filenames until every launcher, DLL/export, manifest and guard
   consumer has a compatible path. Preserve MIT copyright and notices.
2. Resolve explicit test and portable overrides before migration. Never migrate
   in test mode. On first installed start offer **copy** from a user-confirmed
   legacy profile only if the Stinger profile does not exist. Never move or
   merge the official profile automatically. Require both writers to be closed.
3. Use a single-user migration lock and a fresh sibling staging directory.
   Include settings, tabs, bookmarks, pinned folders, histories and layout.
   Reject links escaping the source. Never copy credentials, RPC files, caches,
   logs or active transfer journals implicitly. Offer recovery of interrupted
   work separately; never start the same operation from two profiles.
4. Validate schema and SHA-256 per copied file, flush the manifest and publish
   only into an absent destination. On conflict, crash or low space retain
   originals; recover only a stage identified by its own manifest. No automatic
   reset on parse failure. Verify repeat startup is idempotent.
5. Separate AppUserModelID, mutex, pipes, tray sign, browser host, log folder,
   ProgIDs, App Paths, COM registration and uninstall identity. Inventory
   shortcuts, taskbar pins and startup entries by canonical target and owner,
   not display name. No association changes until explicit acceptance. Use
   Windows supported default-app selection. Restore only entries still owned
   by this installation; retain a before-image and never rewrite UserChoice.
6. Preserve `installer.rs:20,43,254–258`: `STINGER_FORK=true`, no auto-apply
   and no upstream update manager. Keep upstream checks notification-only.
   A signed independent channel is not verified; no fallback or version bump.
7. Test side-by-side start, mixed-version IPC rejection, RU/EN windows, taskbar,
   shortcuts, shell dialogs, install, upgrade, rollback and uninstall in an
   isolated Windows test profile. Roll back by selecting the retained binary
   and its profile, not by downgrading an updated profile in place.

## Background visibility

`background.rs:68–97` currently couples the tray icon with the process presence
signal. Do not call `sync_tray(false)` merely to hide the icon. Separate visibility
from background lifetime and forwarding. Default to visible; allow a reversible
opt-in only with an accessible way to reopen settings and quit. Keep real
foreground windows on the taskbar. Test Explorer restart, last-window close,
Win+E forwarding, notifications and manual quit. No setting implemented here.
