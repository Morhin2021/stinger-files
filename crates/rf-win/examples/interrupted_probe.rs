//! What the app's own resume list would show for a folder of journals.
//!
//!   cargo run --release -p rf-win --example interrupted_probe -- <jobs folder>
//!
//! `fastcopy::interrupted()` is the exact function the status centre calls when the window opens, so the number it prints is
//! the number of resume cards the user would see. Duplicate journals of one operation must count once.

use std::path::PathBuf;

fn main() -> anyhow::Result<()> {
    let dir = PathBuf::from(std::env::args().nth(1).expect("jobs folder"));
    println!("journals in the folder: {}", std::fs::read_dir(&dir)?.flatten().count());
    rf_win::fastcopy::set_journal_dir(dir.clone());
    let jobs = rf_win::fastcopy::interrupted();
    println!("resume entries: {}", jobs.len());
    for j in &jobs {
        println!("  {:?} {} -> {} ({}/{} done)", j.kind, j.sources.len(), j.dest.display(), j.done, j.files);
    }
    assert_eq!(jobs.len(), 1, "three or more journals of one operation are one resume entry");
    println!("DEDUPE PASSED");
    Ok(())
}
