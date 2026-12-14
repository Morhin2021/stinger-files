//! SF-026: explicit, offline import only. Never infer ownership from a legacy path.
use anyhow::{Result, ensure};
use sha2::{Digest, Sha256};
use std::{fs, io::{self, Write}, os::windows::fs::{MetadataExt, OpenOptionsExt}, path::Path};

const ROAMING: &[&str] = &[
    "settings.toml", "directlook.toml", "bookmarks.json", "tags.json", "layouts.json",
    "folder-columns.json", "quicksearch.json", "quicksearch-picks.json", "organizer.json",
    "arrivals.json", "tray-order.json", "start-pins.json", "dock-pins.json", "desktop-layout.json",
    "dock-parts.txt", "themes", "wallpapers", "icon-themes", "dock-pins",
];
const LOCAL: &[&str] = &["folder_history.json", "hyperdownload-history.json", "dialog-windows-apps.txt"];

pub fn import() -> i32 {
    let (roaming, local) = match std::env::var("STINGER_IMPORT_CONFIRMED").as_deref() {
        // Known folders ignore APPDATA overrides. A sandbox must never fall back to them.
        Ok("sandbox") => {
            let Some(root) = std::env::var_os("RUSTYFILES_CONFIG_DIR").map(std::path::PathBuf::from) else { return 2 };
            let Some(id) = root.file_name().and_then(|n| n.to_str()).and_then(|s| s.strip_prefix("sf026-")) else { return 2 };
            if id.len() != 36 || !id.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-')
                || root.parent() != Some(std::env::temp_dir().join("opencode").as_path())
                || std::env::var_os("RUSTYFILES_MULTI_INSTANCE").is_none()
                || [&root, &root.join("Roaming"), &root.join("Local")].iter().any(|d| !matches!(exists(d), Ok(true))) {
                return 2;
            }
            (root.join("Roaming"), root.join("Local"))
        }
        Ok("1") if std::env::var_os("RUSTYFILES_CONFIG_DIR").is_none()
            && std::env::var_os("RUSTYFILES_MULTI_INSTANCE").is_none()
            && rf_win::portable::data_dir().is_none() => {
            let (Some(roaming), Some(local)) = (dirs::config_dir(), dirs::data_local_dir()) else { return 2 };
            (roaming, local)
        }
        _ => return 2,
    };
    match migrate(&roaming, &local) {
        Ok(true) => 0,
        Ok(false) => 3,
        Err(e) => { eprintln!("{e:#}"); 1 }
    }
}

fn exists(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(m) => {
            ensure!(m.file_attributes() & 0x400 == 0, "reparse point: {}", path.display());
            Ok(true)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

fn hash(path: &Path) -> Result<String> {
    let mut sha = Sha256::new();
    io::copy(&mut fs::File::open(path)?, &mut sha)?;
    Ok(format!("{:x}", sha.finalize()))
}

fn copy(source: &Path, stage: &Path, rel: &Path, manifest: &mut fs::File) -> Result<()> {
    let from = source.join(rel);
    let to = stage.join(rel);
    ensure!(exists(&from)?);
    if from.is_dir() {
        fs::create_dir(&to)?;
        for entry in fs::read_dir(from)? {
            copy(source, stage, &rel.join(entry?.file_name()), manifest)?;
        }
    } else {
        let mut input = fs::OpenOptions::new().read(true).share_mode(1).open(&from)?;
        let mut output = fs::File::create_new(&to)?;
        io::copy(&mut input, &mut output)?;
        output.sync_all()?;
        let digest = hash(&to)?;
        ensure!(hash(&from)? == digest);
        if rel == Path::new("settings.toml") {
            toml::from_str::<crate::settings::Settings>(&fs::read_to_string(&to)?)?;
        } else if rel == Path::new("directlook.toml") {
            toml::from_str::<toml::Table>(&fs::read_to_string(&to)?)?;
        } else if rel.components().count() == 1 && rel.extension().is_some_and(|e| e == "json") {
            serde_json::from_reader::<_, serde_json::Value>(fs::File::open(&to)?)?;
        }
        writeln!(manifest, "{digest}  {}", rel.display())?;
    }
    Ok(())
}

fn stage(root: &Path, names: &[&str]) -> Result<std::path::PathBuf> {
    let from = root.join("rustyfiles");
    ensure!(exists(&from)? && from.is_dir());
    let dir = root.join(format!(".stinger-import-{}-{}", std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_nanos()));
    fs::create_dir(&dir)?;
    let mut manifest = fs::File::create_new(dir.join("SF-026.sha256"))?;
    for name in names {
        if exists(&from.join(name))? {
            copy(&from, &dir, Path::new(name), &mut manifest)?;
        }
    }
    manifest.sync_all()?;
    Ok(dir)
}

fn migrate(roaming: &Path, local: &Path) -> Result<bool> {
    let dest = roaming.join("stingerfiles");
    if exists(&dest)? { return Ok(false); }
    let _lock = fs::OpenOptions::new().write(true).create(true).truncate(false).share_mode(0)
        .open(roaming.join(".stinger-import.lock"))?;
    if exists(&dest)? { return Ok(false); }
    let combined;
    let names = if local == roaming {
        combined = [ROAMING, LOCAL].concat();
        combined.as_slice()
    } else { ROAMING };
    let profile = stage(roaming, names)?;
    ensure!(profile.join("settings.toml").is_file(), "missing settings");
    // Publish the profile last. A retry after interruption never replaces local history.
    let history = local.join("stingerfiles");
    if local != roaming && !exists(&history)? && exists(&local.join("rustyfiles"))? {
        let tmp = stage(local, LOCAL)?;
        fs::rename(tmp, history)?;
    }
    // On Windows a directory rename cannot replace an existing directory.
    fs::rename(profile, dest)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sf026_concurrent_import_never_replaces_existing_history() {
        let root = std::env::temp_dir().join(format!("sf026-race-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let local = root.join("local");
        fs::create_dir_all(local.join("stingerfiles")).unwrap();
        fs::create_dir_all(local.join("rustyfiles")).unwrap();
        fs::create_dir(root.join("rustyfiles")).unwrap();
        fs::write(root.join("rustyfiles/settings.toml"), "restore_session = true").unwrap();
        fs::write(local.join("rustyfiles/folder_history.json"), "[]").unwrap();
        let history = local.join("stingerfiles/folder_history.json");
        fs::write(&history, "[1]").unwrap();
        std::thread::scope(|s| {
            let a = s.spawn(|| migrate(&root, &local));
            let b = s.spawn(|| migrate(&root, &local));
            let outcomes = [a.join().unwrap(), b.join().unwrap()];
            assert_eq!(outcomes.iter().filter(|r| matches!(r, Ok(true))).count(), 1);
        });
        assert_eq!(fs::read_to_string(history).unwrap(), "[1]");
        assert!(!migrate(&root, &local).unwrap());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn sf026_copy_once_without_merging() {
        let root = std::env::temp_dir().join(format!("sf026-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let local = root.join("local");
        let old = root.join("rustyfiles");
        let new = root.join("stingerfiles");
        fs::create_dir_all(old.join("themes/test")).unwrap();
        fs::create_dir_all(local.join("rustyfiles")).unwrap();
        fs::write(old.join("settings.toml"), "invalid = [").unwrap();
        assert!(migrate(&root, &local).is_err());
        assert!(!new.exists());
        let settings = "menu_material = \"micaalt\"\nrestore_session = true\n";
        fs::write(old.join("settings.toml"), settings).unwrap();
        fs::write(old.join("bookmarks.json"), "[]").unwrap();
        fs::write(old.join("themes/test/theme.toml"), "name='test'").unwrap();
        fs::write(old.join("rpc.json"), "secret").unwrap();
        fs::write(local.join("rustyfiles/folder_history.json"), "[]").unwrap();
        assert!(migrate(&root, &local).unwrap());
        assert_eq!(fs::read_to_string(new.join("settings.toml")).unwrap(), settings);
        assert!(new.join("themes/test/theme.toml").exists() && new.join("bookmarks.json").exists());
        assert!(local.join("stingerfiles/folder_history.json").exists());
        assert!(!new.join("rpc.json").exists());
        fs::write(new.join("settings.toml"), "new").unwrap();
        assert!(!migrate(&root, &local).unwrap());
        assert_eq!(fs::read_to_string(new.join("settings.toml")).unwrap(), "new");
        assert_eq!(fs::read_to_string(old.join("settings.toml")).unwrap(), settings);
        fs::remove_dir_all(root).unwrap();
    }
}
