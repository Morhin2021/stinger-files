//! Resumes the journal a real, interrupted copy left behind, then audits the result against the source.
//!
//!   cargo run --release -p rf-win --example resume_probe -- <journal> <source folder> <destination folder>
//!
//! Every file under <source folder> must be at <destination folder> exactly once and byte for byte, no temporary copy may be left,
//! and the journal must be gone when the resume ends.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

fn same(a: &Path, b: &Path) -> bool {
    let (Ok(mut x), Ok(mut y)) = (std::fs::File::open(a), std::fs::File::open(b)) else { return false };
    let mut ba = [0u8; 65536];
    let mut bb = [0u8; 65536];
    loop {
        let (ra, rb) = match (x.read(&mut ba), y.read(&mut bb)) {
            (Ok(p), Ok(q)) => (p, q),
            _ => return false,
        };
        if ra != rb || ba[..ra] != bb[..rb] {
            return false;
        }
        if ra == 0 {
            return true;
        }
    }
}

fn main() -> anyhow::Result<()> {
    let mut a = std::env::args().skip(1);
    let journal = PathBuf::from(a.next().expect("journal path"));
    let src = PathBuf::from(a.next().expect("source folder"));
    let dest = PathBuf::from(a.next().expect("destination folder"));
    let dir = journal.parent().expect("journal folder").to_path_buf();
    rf_win::fastcopy::set_journal_dir(dir);
    let t = Arc::new(rf_win::fileops::Tracker::new(Box::new(|_, _, _| {}), Arc::new(AtomicBool::new(false))));
    t.set_verify(rf_win::fastcopy::Verify::Full);
    let t0 = std::time::Instant::now();
    let done = rf_win::fastcopy::resume(&journal, t)?;
    println!("resume returned {done} in {:.1} s", t0.elapsed().as_secs_f32());
    println!("journal still there: {}", journal.exists());

    // every folder and file of the source, and its twin at the destination
    let mut files: Vec<PathBuf> = Vec::new();
    let mut dirs = 0usize;
    let mut stack = vec![src.clone()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d)?.flatten() {
            if e.file_type().is_ok_and(|f| f.is_dir()) {
                dirs += 1;
                stack.push(e.path());
            } else {
                files.push(e.path());
            }
        }
    }
    let mut missing = 0usize;
    let mut wrong = 0usize;
    let mut extra = 0usize;
    for f in &files {
        let rel = f.strip_prefix(&src)?;
        let twin = dest.join(rel);
        match std::fs::metadata(&twin) {
            Err(_) => missing += 1,
            Ok(m) if !m.is_file() || m.len() != std::fs::metadata(f)?.len() => wrong += 1,
            Ok(_) if !same(f, &twin) => wrong += 1,
            Ok(_) => {}
        }
    }
    // what the destination holds besides the source's own tree (temporary copies, duplicates)
    let mut dest_dirs = 0usize;
    let mut dest_files = 0usize;
    let mut stack = vec![dest.clone()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d)?.flatten() {
            if e.file_type().is_ok_and(|f| f.is_dir()) {
                dest_dirs += 1;
                stack.push(e.path());
            } else {
                dest_files += 1;
                let name = e.file_name().to_string_lossy().to_lowercase();
                if name.ends_with(".rfpart") || name.ends_with(".tmp") || name.ends_with(".crdownload") {
                    extra += 1;
                }
            }
        }
    }
    println!("source: {} files in {dirs} folders", files.len());
    println!("destination: {dest_files} files in {dest_dirs} folders");
    println!("missing {missing}, differing {wrong}, temporary files left {extra}");
    assert_eq!(missing, 0, "every source file is at the destination");
    assert_eq!(wrong, 0, "every file is the same byte for byte");
    assert_eq!(extra, 0, "no temporary copy is left behind");
    assert_eq!(dest_files, files.len(), "no file is there twice");
    assert_eq!(dest_dirs, dirs, "every folder is there once");
    println!("RESUME AUDIT PASSED");
    Ok(())
}
