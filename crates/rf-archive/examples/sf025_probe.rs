//! A single compression run; the caller owns the synthetic tree and samples the process
//! counters on either side of the two stdin barriers, outside setup and verification.
use std::path::PathBuf;
use rf_archive::{compress_zip_parts, SplitLimits};

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args_os().skip(1);
    let root = PathBuf::from(args.next().expect("synthetic run directory"));
    let max = args.next().expect("byte cap").to_string_lossy().parse()?;
    let limits = SplitLimits { max_files: Some(1000), max_bytes: Some(max) };
    let dest = root.join("output");
    std::fs::create_dir(&dest)?;
    println!("ready");
    std::io::stdin().read_line(&mut String::new())?;
    let start = std::time::Instant::now();
    let parts = compress_zip_parts(&[root.join("input")], &dest.join("run.zip"), 5, &Default::default(), limits, &mut |_| {}, &|| false)?;
    println!("seconds={:.6} parts={} bytes={}", start.elapsed().as_secs_f64(), parts.len(), parts.iter().map(|p| p.archive_bytes).sum::<u64>());
    std::io::stdin().read_line(&mut String::new())?;
    Ok(())
}
