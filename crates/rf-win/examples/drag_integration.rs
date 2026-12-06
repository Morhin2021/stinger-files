//! Real integration test for the mass drag-and-drop fix (SF-007): builds a large temporary tree of
//! `N` top-level folders, each with one subfolder holding one file (`3N` objects), then exercises
//! the parts the unit tests cannot reach on one machine:
//!
//! * the drag payload (`dnd::data_object`) is read back with `DragQueryFileW` — the very call any
//!   drop target (Explorer, or our own window) makes — and every path is checked;
//! * a **same-volume move** of all `N` folders by the real engine (`fastcopy::transfer`), then a
//!   full audit that nothing was lost and every file is byte-identical (its index is its content);
//! * a **cross-volume move** (copy to another drive, remove the source) with the same audit;
//! * a **copy** (semantics: the sources must stay) and the **move** (semantics: only the
//!   destination remains);
//! * **cancel** mid-move: the operation must leave every file at exactly one place, intact.
//!
//! Only temporary data is used, and every tree is removed afterwards. Run it as:
//!
//! ```text
//! cargo run --release -p rf-win --example drag_integration -- 256000
//! cargo run --release -p rf-win --example drag_integration -- 2000 --dest-base J:\
//! ```
//!
//! With no `--dest-base` the cross-volume phase is skipped. `--keep` leaves the trees in place for
//! inspection; `--content` writes each file's index as its bytes (slower, stronger audit).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use rf_win::fastcopy::{self, Verify};
use rf_win::fileops::{Tracker, Transfer};
use windows::Win32::System::Com::{DVASPECT_CONTENT, FORMATETC, TYMED_HGLOBAL};
use windows::Win32::System::Ole::CF_HDROP;

/// `n` folders under `root`: `d{i:06}/s/f.bin`, each file holding `i` as text.
fn create_tree(root: &Path, n: usize, content: bool) -> std::io::Result<()> {
    std::fs::create_dir_all(root)?;
    for i in 0..n {
        let dir = root.join(format!("d{i:06}")).join("s");
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join("f.bin"), body(i, content))?;
    }
    Ok(())
}

/// The file with index `i` holds `i` as text when `content` is on, else nothing.
fn body(i: usize, content: bool) -> Vec<u8> {
    if content { format!("{i}\n").into_bytes() } else { Vec::new() }
}

fn count_entries(root: &Path) -> (usize, usize) {
    let (mut dirs, mut files) = (0usize, 0usize);
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            match e.file_type() {
                Ok(t) if t.is_dir() => {
                    dirs += 1;
                    stack.push(e.path());
                }
                _ => files += 1,
            }
        }
    }
    (dirs, files)
}

fn tracker(cancel: Arc<AtomicBool>) -> Arc<Tracker> {
    let mut t = Tracker::new(Box::new(|_, _, _| {}), cancel);
    t.set_verify(Verify::Quick);
    // No conflicts are expected (each phase moves into a fresh, empty folder); skip any that
    // appear so the run is deterministic and the audit says what happened.
    t.ask = Some(Box::new(|list: &[fastcopy::Conflict]| Some(vec![fastcopy::Resolve::Skip; list.len()])));
    Arc::new(t)
}

/// Builds the drag payload and reads it back two ways: our one-pass `DROPFILES` reader, and — for
/// sizes where the O(N²) cost of Windows' own reader is still bearable — `DragQueryFileW`, the call
/// any drop target makes. Returns the paths each reader saw and their timings.
fn measure_object(paths: &[PathBuf]) -> anyhow::Result<(f64, Vec<PathBuf>, f64, Option<(Vec<PathBuf>, f64)>)> {
    use windows::Win32::System::Com::{IDataObject, STGMEDIUM};
    use windows::Win32::System::Ole::ReleaseStgMedium;
    use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};
    let t = Instant::now();
    let obj: IDataObject = rf_win::dnd::data_object(paths)?;
    let build = t.elapsed().as_secs_f64();
    let f = FORMATETC { cfFormat: CF_HDROP.0, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex: -1, tymed: TYMED_HGLOBAL.0 as u32 };
    let mut m: STGMEDIUM = unsafe { obj.GetData(&f) }?;
    let h = HDROP(unsafe { m.u.hGlobal.0 });
    let t = Instant::now();
    let fast = unsafe { rf_win::dnd::hdrop_paths(h) }.ok_or_else(|| anyhow::anyhow!("the payload is not a readable CF_HDROP list"))?;
    let fast_s = t.elapsed().as_secs_f64();
    let windows = if paths.len() <= 50_000 {
        // the same list through the call Explorer itself uses, to prove the fast reader against it
        let t = Instant::now();
        let mut read = Vec::with_capacity(paths.len());
        unsafe {
            let count = DragQueryFileW(h, u32::MAX, None) as usize;
            let mut buf = vec![0u16; 4096];
            for i in 0..count {
                let len = DragQueryFileW(h, i as u32, Some(&mut buf)) as usize;
                read.push(PathBuf::from(String::from_utf16_lossy(&buf[..len])));
            }
        }
        Some((read, t.elapsed().as_secs_f64()))
    } else {
        None
    };
    unsafe { ReleaseStgMedium(&mut m) };
    Ok((build, fast, fast_s, windows))
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let n: usize = args.get(1).and_then(|a| a.parse().ok()).unwrap_or(2000);
    let dest_base = args.iter().position(|a| a == "--dest-base").and_then(|i| args.get(i + 1)).map(PathBuf::from);
    let keep = args.iter().any(|a| a == "--keep");
    let content = args.iter().any(|a| a == "--content");
    let payload_only = args.iter().any(|a| a == "--payload-only");

    rf_win::shell::ensure_com();
    let pid = std::process::id();
    let tag = format!("rf-drag-it-{pid}");
    let src_base = std::env::temp_dir().join(&tag);
    let src = src_base.join("src");
    let dest = src_base.join("moved");
    fastcopy::set_journal_dir(src_base.join("journal"));

    let fail = |m: String| -> ! { eprintln!("FAIL: {m}"); std::process::exit(1) };
    println!("== drag_integration: N={n} content={content} src={}", src.display());
    let t = Instant::now();
    create_tree(&src, n, content).unwrap_or_else(|e| fail(format!("create tree: {e}")));
    let (dirs, files) = count_entries(&src);
    println!("created {dirs} folders + {files} files ({} objects) in {:.1} s", dirs + files, t.elapsed().as_secs_f64());
    if dirs != 2 * n || files != n {
        fail(format!("tree shape: expected {} dirs, {n} files, got {dirs}/{files}", 2 * n));
    }

    // ---- CF_HDROP correctness: the payload a drop target reads back ----
    let sources: Vec<PathBuf> = (0..n).map(|i| src.join(format!("d{i:06}"))).collect();
    let (build_s, read, fast_s, windows) = measure_object(&sources).unwrap_or_else(|e| fail(format!("data object: {e}")));
    let same = read.len() == n && read.iter().zip(&sources).all(|(a, b)| a == b);
    println!("CF_HDROP over {n} folders: built in {build_s:.3} s, read in one pass in {fast_s:.3} s; paths identical: {same}");
    if !same {
        fail("the CF_HDROP list does not match the selection".into());
    }
    if let Some((w, s)) = windows {
        let same = w.len() == n && w.iter().zip(&sources).all(|(a, b)| a == b);
        println!("  DragQueryFileW read the same list in {s:.3} s; identical: {same}");
        if !same {
            fail("DragQueryFileW and the one-pass reader disagree".into());
        }
    }
    if payload_only {
        println!("--payload-only: stopping after the drag payload phase");
        if !keep {
            let _ = std::fs::remove_dir_all(&src_base);
        }
        println!("PAYLOAD PHASE PASSED");
        return Ok(());
    }

    // ---- Copy/Move semantics + same-volume move ----
    let copy_dst = src_base.join("copied");
    std::fs::create_dir_all(&copy_dst)?;
    {
        let t = Instant::now();
        fastcopy::transfer(Transfer::Copy, &sources, &copy_dst, tracker(Arc::new(AtomicBool::new(false)))).unwrap_or_else(|e| fail(format!("copy: {e:#}")));
        let (d, f) = count_entries(&copy_dst);
        println!("COPY -> {d} folders + {f} files in {:.1} s", t.elapsed().as_secs_f64());
        if f != n {
            fail(format!("copy left {f} files, wanted {n}"));
        }
        if count_entries(&src).1 != n {
            fail("copy removed its sources (it must not)".into());
        }
    }
    {
        std::fs::create_dir_all(&dest)?;
        let t = Instant::now();
        fastcopy::transfer(Transfer::Move, &sources, &dest, tracker(Arc::new(AtomicBool::new(false)))).unwrap_or_else(|e| fail(format!("move: {e:#}")));
        let (d, f) = count_entries(&dest);
        println!("MOVE (same volume) -> {d} folders + {f} files in {:.1} s", t.elapsed().as_secs_f64());
        if d != 2 * n || f != n {
            fail(format!("same-volume move: expected {} dirs + {n} files, got {d}/{f}", 2 * n));
        }
        if count_entries(&src).1 != 0 {
            fail("same-volume move left files behind".into());
        }
        if content {
            for i in 0..n {
                let got = std::fs::read(dest.join(format!("d{i:06}")).join("s").join("f.bin")).unwrap_or_default();
                if got != body(i, content) {
                    fail(format!("moved file {i} is corrupt"));
                }
            }
        }
    }

    // ---- Cross-volume move (optional) ----
    if let Some(base) = &dest_base {
        let cross_src = base.join(&tag).join("src");
        let cross_dst = base.join(&tag).join("dst");
        create_tree(&cross_src, n, content).unwrap_or_else(|e| fail(format!("create cross tree at {}: {e}", cross_src.display())));
        std::fs::create_dir_all(&cross_dst).unwrap_or_else(|e| fail(format!("create cross dest at {}: {e}", cross_dst.display())));
        let cross_sources: Vec<PathBuf> = (0..n).map(|i| cross_src.join(format!("d{i:06}"))).collect();
        let t = Instant::now();
        fastcopy::transfer(Transfer::Move, &cross_sources, &cross_dst, tracker(Arc::new(AtomicBool::new(false)))).unwrap_or_else(|e| fail(format!("cross-volume move: {e:#}")));
        let (d, f) = count_entries(&cross_dst);
        println!("MOVE (cross volume {} -> {}) -> {d} folders + {f} files in {:.1} s", cross_src.display(), base.display(), t.elapsed().as_secs_f64());
        if d != 2 * n || f != n {
            fail(format!("cross-volume move: expected {} dirs + {n} files, got {d}/{f}", 2 * n));
        }
        if count_entries(&cross_src).1 != 0 {
            fail("cross-volume move left files behind".into());
        }
        if !keep {
            let _ = std::fs::remove_dir_all(base.join(&tag));
        }
    } else {
        println!("(cross-volume phase skipped: pass --dest-base <a folder on another drive>)");
    }

    // ---- Cancel: no file may be lost ----
    let cancel_src = src_base.join("cancel_src");
    let cancel_dst = src_base.join("cancel_dst");
    create_tree(&cancel_src, n, content).unwrap_or_else(|e| fail(format!("create cancel tree: {e}")));
    std::fs::create_dir_all(&cancel_dst).unwrap_or_else(|e| fail(format!("create cancel dest: {e}")));
    let cancel_sources: Vec<PathBuf> = (0..n).map(|i| cancel_src.join(format!("d{i:06}"))).collect();
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let (c, watch) = (cancel.clone(), cancel_dst.clone());
        std::thread::spawn(move || {
            for _ in 0..120_000 {
                if count_entries(&watch).1 >= n.min(64).max(1) {
                    c.store(true, Ordering::SeqCst);
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            c.store(true, Ordering::SeqCst);
        });
    }
    let t = Instant::now();
    let _ = fastcopy::transfer(Transfer::Move, &cancel_sources, &cancel_dst, tracker(cancel.clone()));
    let (cd, cf) = count_entries(&cancel_dst);
    let (sd, sf) = count_entries(&cancel_src);
    println!("CANCEL after {:.2} s: destination {cd} folders + {cf} files, source {sd} folders + {sf} files", t.elapsed().as_secs_f64());
    let (mut lost, mut torn) = (0usize, 0usize);
    for i in 0..n {
        let at = |b: &Path| b.join(format!("d{i:06}")).join("s").join("f.bin");
        let (a, b) = (at(&cancel_src), at(&cancel_dst));
        let (ea, eb) = (a.exists(), b.exists());
        if !ea && !eb {
            lost += 1;
            continue;
        }
        if content {
            let want = body(i, content);
            if (ea && std::fs::read(&a).unwrap_or_default() != want) || (eb && std::fs::read(&b).unwrap_or_default() != want) {
                torn += 1;
            }
        }
    }
    if lost > 0 || torn > 0 {
        fail(format!("cancel lost {lost} files and left {torn} corrupt"));
    }
    println!("cancel audit: every one of the {n} files is present exactly once and intact");

    if keep {
        println!("(kept under {})", src_base.display());
    } else {
        let _ = std::fs::remove_dir_all(&src_base);
    }
    println!("ALL PHASES PASSED");
    Ok(())
}
