//! SF-028: bounded transfer and in-memory HDROP check, no real clipboard or drag.
//! Leaves the source and SHA-256 manifest for inspection. No path arguments.
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, atomic::AtomicBool};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Result, ensure};
use rf_win::fileops::{Tracker, Transfer};
use sha2::{Digest, Sha256};
use windows::Win32::System::Ole::ReleaseStgMedium;
use windows::Win32::UI::Shell::HDROP;

fn tracker() -> Arc<Tracker> {
    Arc::new(Tracker::new(Box::new(|_, _, _| {}), Arc::new(AtomicBool::new(false))))
}

fn roundtrip(root: &Path) -> Result<()> {
    let paths: Vec<_> = (0..356_000).map(|i| root.join(format!("資料-{i:06}.txt"))).collect();
    rf_win::shell::ensure_com();
    let start = Instant::now();
    let object = rf_win::dnd::data_object(&paths)?;
    let built = start.elapsed();
    // The local data object returns a caller-owned HGLOBAL for CF_HDROP.
    let decoded = unsafe {
        let mut medium = object.GetData(&rf_win::dnd::hdrop_format())?;
        let result = rf_win::dnd::hdrop_paths(HDROP(medium.u.hGlobal.0));
        ReleaseStgMedium(&mut medium);
        result
    };
    let elapsed = start.elapsed();
    ensure!(decoded.as_ref() == Some(&paths), "HDROP mismatch");
    println!("HDROP {} paths: build {built:?}, build+decode {elapsed:?}", paths.len());
    Ok(())
}

fn verify(dir: &Path, paths: &[PathBuf], expected: &[[u8; 32]]) -> Result<()> {
    ensure!(fs::symlink_metadata(dir)?.is_dir());
    ensure!(paths.len() == expected.len() && fs::read_dir(dir)?.count() == paths.len());
    for (p, hash) in paths.iter().zip(expected) {
        ensure!(p.parent() == Some(dir) && fs::symlink_metadata(p)?.is_file());
        let actual: [u8; 32] = Sha256::digest(fs::read(p)?).into();
        ensure!(&actual == hash, "checksum mismatch: {}", p.display());
    }
    Ok(())
}

fn main() -> Result<()> {
    const N: usize = 10_000;
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let root = std::env::temp_dir().join(format!("sf028-{}-{stamp}", std::process::id()));
    fs::create_dir(&root)?;
    println!("fixture: {}", root.display());
    roundtrip(&root)?;
    let src = root.join("source");
    let dst = root.join("copies");
    fs::create_dir(&src)?;
    fs::create_dir(&dst)?;
    let mut manifest = File::create_new(root.join("sha256.txt"))?;
    let mut sources = Vec::with_capacity(N);
    let mut copies = Vec::with_capacity(N);
    let mut hashes = Vec::with_capacity(N);
    for i in 0..N {
        let name = format!("sample-{i:05}.bin");
        let data = Sha256::digest(name.as_bytes());
        let hash = Sha256::digest(data);
        let p = src.join(&name);
        File::create_new(&p)?.write_all(&data)?;
        writeln!(manifest, "{hash:x}  {name}")?;
        hashes.push(hash.into());
        sources.push(p);
        copies.push(dst.join(name));
    }
    manifest.sync_all()?;
    verify(&src, &sources, &hashes)?;
    let start = Instant::now();
    ensure!(rf_win::fastcopy::transfer(Transfer::Copy, &sources, &dst, tracker())?);
    println!("copy {N}: {:?}", start.elapsed());
    verify(&src, &sources, &hashes)?;
    verify(&dst, &copies, &hashes)?;
    // Only the exact verified destination files, never a directory or user selection.
    let start = Instant::now();
    ensure!(rf_win::fastdelete::delete_without_shell(&copies, tracker(), 4)?);
    println!("delete {N}: {:?}", start.elapsed());
    ensure!(fs::read_dir(&dst)?.next().is_none());
    verify(&src, &sources, &hashes)?;
    println!("all source and destination SHA-256 checks passed");
    Ok(())
}
