//! Opt-in measurement, not a shell integration test. Never call recycle(), notify_bin
//! or a shell fallback here: only the record writer and rename into our own directory.
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::os::windows::io::AsRawHandle;
use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};
use std::time::{Duration, Instant};
use crate::fileops::Tracker;

fn sparse(f: &File, len: u64) -> anyhow::Result<()> {
    use windows::Win32::{Foundation::HANDLE, System::{IO::DeviceIoControl, Ioctl::FSCTL_SET_SPARSE}};
    let mut returned = 0;
    // Fail rather than allocating the logical size if sparse files aren't supported.
    unsafe {
        DeviceIoControl(HANDLE(f.as_raw_handle()), FSCTL_SET_SPARSE, None, 0, None, 0, Some(&mut returned), None)?;
    }
    f.set_len(len)?;
    Ok(())
}

#[test]
#[ignore = "bounded mass-deletion measurement; run scripts/sf022_delete.py"]
fn measure() -> anyhow::Result<()> {
    let n: usize = std::env::var("SF022_COUNT")?.parse()?;
    let mode = std::env::var("SF022_MODE")?;
    anyhow::ensure!(matches!(n, 10_000 | 100_000 | 300_000 | 700_000));
    anyhow::ensure!(matches!(mode.as_str(), "flat" | "tree" | "bin" | "sparse"));
    let tmp = std::env::temp_dir();
    anyhow::ensure!(tmp.file_name().is_some_and(|p| p.to_string_lossy().starts_with("sf022-delete-")));
    let root = tmp.join("fixture");
    fs::create_dir(&root)?;
    let src = root.join("source");
    let bin = root.join("mock-bin");
    fs::create_dir(&src)?;
    fs::create_dir(&bin)?;
    let start = Instant::now();
    let stage = |phase: &str| {
        println!("stage {phase} {}", start.elapsed().as_millis());
        std::io::stdout().flush().unwrap();
        std::thread::sleep(Duration::from_millis(450));
    };
    stage("before");
    let mut manifest = BufWriter::new(File::create_new(root.join("manifest.txt"))?);
    let mut paths = Vec::new();
    let tree = mode == "tree";
    let logical = if mode == "sparse" { 100_000_000_000u64 / n as u64 } else { 0 };
    let mut parent = src.clone();
    for i in 0..n {
        if tree && i % 1000 == 0 {
            parent = src.join(format!("dir-{:04}", i / 1000));
            fs::create_dir(&parent)?;
            paths.push(parent.clone());
        }
        let p = parent.join(format!("sample-{i:06}.dat"));
        let f = File::create_new(&p)?;
        if logical != 0 {
            sparse(&f, logical)?;
        }
        writeln!(manifest, "{}\t{logical}", p.strip_prefix(&root)?.display())?;
        if !tree {
            paths.push(p);
        }
    }
    manifest.flush()?;
    drop(manifest);
    anyhow::ensure!(fs::read_dir(&src)?.count() == paths.len());
    if tree {
        for dir in &paths {
            anyhow::ensure!(fs::symlink_metadata(dir)?.is_dir() && fs::read_dir(dir)?.count() == 1000);
        }
    }
    stage("selected");
    let events = Arc::new(AtomicUsize::new(0));
    let counter = events.clone();
    let watch = crate::watch::watch_dir_changes(&src, Duration::from_millis(150), move |_| {
        counter.fetch_add(1, Ordering::Relaxed);
    })?;
    let touched = rf_core::touched::Touched::by_delete(&paths, Default::default(), |_| false);
    let calls = Arc::new(AtomicUsize::new(0));
    let progress = calls.clone();
    let tracker = Arc::new(Tracker::new(Box::new(move |_, _, _| {
        progress.fetch_add(1, Ordering::Relaxed);
    }), Default::default()));
    stage("prepared");
    let begin = Instant::now();
    if mode == "bin" {
        let mut seed = 41;
        let deleted = super::now_filetime();
        for (i, p) in paths.iter().enumerate() {
            (tracker.on_progress)(n as u32, i as u32, Some(p.file_name().unwrap().to_string_lossy().into_owned()));
            let moved = super::recycle_one(p, &p.to_string_lossy(), 0, deleted, &bin, &mut seed)
                .ok_or_else(|| anyhow::anyhow!("mock recycle failed at {i}"))?;
            tracker.results.lock().unwrap().push(crate::fileops::UndoItem::plain(p.clone(), moved.path, None, false));
        }
    } else {
        anyhow::ensure!(crate::fastdelete::delete_without_shell(&paths, tracker.clone(), 4)?);
    }
    println!("operation_ms {}", begin.elapsed().as_millis());
    stage("completed");
    anyhow::ensure!(fs::read_dir(&src)?.next().is_none());
    let undo = tracker.take_finished_results();
    if mode == "bin" {
        anyhow::ensure!(undo.len() == n && fs::read_dir(&bin)?.count() == 2 * n);
        println!("undo_capacity {} path_slack_bytes {}", undo.capacity(), undo.iter().map(|it| {
            it.src.capacity() - it.src.as_os_str().len() + it.dst.capacity() - it.dst.as_os_str().len()
        }).sum::<usize>());
        stage("undo_take");
    }
    drop((tracker, touched, paths, watch));
    stage("retained");
    drop(undo);
    println!("callbacks {} watch_batches {}", calls.load(Ordering::Relaxed), events.load(Ordering::Relaxed));
    stage("released");
    std::thread::sleep(Duration::from_secs(2));
    stage("settled");
    Ok(())
}
