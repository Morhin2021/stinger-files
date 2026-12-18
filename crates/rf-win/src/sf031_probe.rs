//! SF-031-A: opt-in reproduction and measurement on isolated synthetic data (never the real Recycle Bin).
//! Run from `rf-win`:
//!   SF031_COUNT=49572 SF031_MODE=single  cargo test --offline --locked -p rf-win --lib sf031_probe -- --ignored --nocapture
//!   SF031_COUNT=49572 SF031_MODE=batched cargo test --offline --locked -p rf-win --lib sf031_probe -- --ignored --nocapture
//!   SF031_COUNT=49572 SF031_MODE=lookup  cargo test --offline --locked -p rf-win --lib sf031_probe -- --ignored --nocapture
//! SF-031-A.1 (the shell's own progress window): `SF031_FLAGS=new|old` picks the bin's `delete_flags()` or the old
//! `FOF_NOCONFIRMATION | FOF_NOERRORUI`; `SF031_INNER=N` makes each item a folder of N empty files (long enough for the
//! shell to show its progress window); a sampler records visible windows of this process and dialogs while the deletion
//! runs. `SF031_SINK=1` attaches the bin's `BinSink`/`Live` (per-item progress, stop flag) and `SF031_STOP_MS=ms` raises the
//! stop flag during the batch (cancel aborts the running batch). Example:
//!   SF031_COUNT=64 SF031_INNER=400 SF031_MODE=single SF031_FLAGS=old cargo test ... sf031_probe -- --ignored --nocapture
//! The fixture lives under `%TEMP%\opencode\sf031-probe-<pid>-<nanos>` and is made of empty files. The deletion goes through
//! the same shell engine call as the bin's (`SHCreateShellItemArray*` + `IFileOperation::DeleteItems` + `PerformOperations`)
//! without `FOF_ALLOWUNDO`, so it is a permanent delete of those temporary files; the bin's item count is read (read-only)
//! before and after to show the bin was not touched.
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    FOF_NOCONFIRMATION, FOF_NOERRORUI, IFileOperationProgressSink, SHCreateShellItemArrayFromIDLists, SHParseDisplayName,
};
use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetClassNameW, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible};
use windows::core::{BOOL, PCWSTR};

use super::DELETE_BATCH;
use super::super::{BatchAborted, BatchCall, BinSink, Live, item_parsing_name};

fn delete_abs(pidls: &[*mut ITEMIDLIST], flags: u32, call: Option<&BatchCall>) -> anyhow::Result<()> {
    unsafe {
        let children: Vec<*const ITEMIDLIST> = pidls.iter().map(|p| *p as *const _).collect();
        let items = SHCreateShellItemArrayFromIDLists(&children)?;
        let op = crate::fileops::new_op(flags)?;
        let sink: Option<IFileOperationProgressSink> = call.map(|c| {
            let targets: HashSet<String> = (0..items.GetCount().unwrap_or(0))
                .filter_map(|i| items.GetItemAt(i).ok())
                .filter_map(|item| item_parsing_name(&item))
                .collect();
            BinSink { call: c.clone(), done: std::sync::atomic::AtomicUsize::new(0), targets: Arc::new(targets) }.into()
        });
        let cookie = match &sink {
            Some(s) => op.Advise(s).ok(),
            None => None,
        };
        let r = (|| -> anyhow::Result<()> {
            op.DeleteItems(&items)?;
            let performed = op.PerformOperations();
            if call.is_some_and(|c| c.stopped()) {
                return Err(anyhow::Error::new(BatchAborted));
            }
            performed?;
            anyhow::ensure!(!op.GetAnyOperationsAborted()?.as_bool(), "the deletion was aborted");
            Ok(())
        })();
        if let Some(c) = cookie {
            let _ = op.Unadvise(c);
        }
        r
    }
}

/// One visible top-level window seen while the deletion ran: pid, class, title.
#[derive(Clone, PartialEq, Eq)]
struct Sighting {
    pid: u32,
    class: String,
    title: String,
    seen: usize,
}

struct Collect {
    own_pid: u32,
    out: Vec<Sighting>,
}

unsafe extern "system" fn collect_window(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: lparam is the &mut Collect on the sampler thread's stack, alive for the whole EnumWindows call.
    let c = unsafe { &mut *(lparam.0 as *mut Collect) };
    if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
        return BOOL(1);
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    let mut cls = [0u16; 128];
    let n = unsafe { GetClassNameW(hwnd, &mut cls) }.max(0) as usize;
    let class = String::from_utf16_lossy(&cls[..n.min(cls.len())]);
    // (read a title only for dialogs and our own process: a hung window of another process could block GetWindowTextW)
    if class != "#32770" && pid != c.own_pid {
        return BOOL(1);
    }
    let mut title = [0u16; 256];
    let m = unsafe { GetWindowTextW(hwnd, &mut title) }.max(0) as usize;
    let title = String::from_utf16_lossy(&title[..m.min(title.len())]);
    if let Some(s) = c.out.iter_mut().find(|s| s.pid == pid && s.class == class && s.title == title) {
        s.seen += 1;
    } else {
        c.out.push(Sighting { pid, class, title, seen: 1 });
    }
    BOOL(1)
}

/// Samples visible windows every 10 ms until stopped (SF-031-A.1: proves whether the shell's own progress dialog shows).
fn start_sampler() -> (Arc<AtomicBool>, std::thread::JoinHandle<Vec<Sighting>>) {
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = stop.clone();
    let own_pid = std::process::id();
    let h = std::thread::spawn(move || {
        let mut all: Vec<Sighting> = Vec::new();
        while !stop_bg.load(Ordering::Relaxed) {
            let mut c = Collect { own_pid, out: Vec::new() };
            // SAFETY: lparam points at `c`, alive for the call; the callback only reads window state.
            let _ = unsafe { EnumWindows(Some(collect_window), LPARAM(&mut c as *mut Collect as isize)) };
            for s in c.out {
                if let Some(prev) = all.iter_mut().find(|p| p.pid == s.pid && p.class == s.class && p.title == s.title) {
                    prev.seen += 1;
                } else {
                    all.push(s);
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        all
    });
    (stop, h)
}

/// Old `find_by_keys` lookup (`Vec::contains` per item) against the `HashSet` it uses now, on synthetic keys.
fn lookup(n: usize) -> (u128, u128) {
    let wanted: Vec<String> = (0..n).map(|i| format!("C:\\$Recycle.Bin\\S-1-5-21-1234567890-1234567890-1234567890-1001\\$R{:08x}.dat", i * 2654435761usize)).collect();
    let t0 = Instant::now();
    let mut found = 0usize;
    for k in &wanted {
        if wanted.iter().position(|w| w == k).is_some() {
            found += 1;
        }
    }
    let old = t0.elapsed().as_millis();
    let t1 = Instant::now();
    let set: HashSet<&str> = wanted.iter().map(String::as_str).collect();
    let mut found_new = 0usize;
    for k in &wanted {
        if set.contains(k.as_str()) {
            found_new += 1;
        }
    }
    let new = t1.elapsed().as_millis();
    assert_eq!((found, found_new), (n, n));
    (old, new)
}

#[test]
#[ignore = "SF-031-A synthetic reproduction/measurement; run explicitly with SF031_COUNT/SF031_MODE"]
fn measure() -> anyhow::Result<()> {
    let n: usize = std::env::var("SF031_COUNT").unwrap_or_else(|_| "49572".into()).parse()?;
    let mode = std::env::var("SF031_MODE").unwrap_or_else(|_| "batched".into());
    anyhow::ensure!(matches!(mode.as_str(), "single" | "batched" | "lookup"), "unknown SF031_MODE {mode}");
    anyhow::ensure!(n > 0 && n <= 100_000, "SF031_COUNT out of range");

    if mode == "lookup" {
        let lk: usize = std::env::var("SF031_LOOKUP_N").ok().and_then(|v| v.parse().ok()).unwrap_or(n);
        let (old, new) = lookup(lk);
        println!("lookup n={lk} old_vec_contains_ms={old} hash_set_ms={new}");
        return Ok(());
    }

    let base = std::env::temp_dir().join("opencode");
    anyhow::ensure!(base.is_dir(), "expected the approved temp dir {}", base.display());
    let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_nanos();
    let root = base.join(format!("sf031-probe-{}-{nonce}", std::process::id()));
    anyhow::ensure!(!root.exists(), "fixture already exists");
    let items = root.join("items");
    std::fs::create_dir_all(&items)?;
    let start = Instant::now();
    let stage = |phase: &str| {
        println!("stage {phase} {}", start.elapsed().as_millis());
        use std::io::Write;
        let _ = std::io::stdout().flush();
    };
    let bin_before = crate::recycle::info().ok();
    println!("bin before: {bin_before:?}");
    stage("before");

    let inner: usize = std::env::var("SF031_INNER").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
    let mut paths = Vec::with_capacity(n);
    for i in 0..n {
        if inner == 0 {
            let p = items.join(format!("sample-{i:06}.dat"));
            std::fs::File::create_new(&p)?;
            paths.push(p);
        } else {
            let d = items.join(format!("dir-{i:06}"));
            std::fs::create_dir(&d)?;
            for j in 0..inner {
                std::fs::File::create_new(d.join(format!("f-{j:04}.dat")))?;
            }
            paths.push(d);
        }
    }
    anyhow::ensure!(std::fs::read_dir(&items)?.count() == n, "fixture count");
    stage("created");

    let stop_after: Option<usize> = std::env::var("SF031_STOP_AFTER").ok().and_then(|v| v.parse().ok());
    let flags_mode = std::env::var("SF031_FLAGS").unwrap_or_else(|_| "new".into());
    let flags = match flags_mode.as_str() {
        "old" => (FOF_NOCONFIRMATION.0 | FOF_NOERRORUI.0) as u32,
        "new" => super::delete_flags(),
        other => anyhow::bail!("unknown SF031_FLAGS {other}"),
    };
    let sink_on = std::env::var("SF031_SINK").is_ok_and(|v| v == "1");
    let stop_ms: Option<u64> = std::env::var("SF031_STOP_MS").ok().and_then(|v| v.parse().ok());
    let progress_seen = Arc::new(std::sync::Mutex::new(Vec::<(usize, usize)>::new()));
    let progress_seen_bg = progress_seen.clone();
    let live_stop = Arc::new(AtomicBool::new(false));
    let live = sink_on.then(|| {
        Live::new(
            Arc::new(move |d: usize, t: usize| {
                progress_seen_bg.lock().unwrap().push((d, t));
            }),
            live_stop.clone(),
            n,
        )
    });
    let stop_thread = stop_ms.map(|ms| {
        let stop = live_stop.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(ms));
            stop.store(true, Ordering::Relaxed);
        })
    });
    let mode_bg = mode.clone();
    let (sample_stop, sampler) = start_sampler();
    let report = crate::sta::call_recycle(std::time::Duration::from_secs(1200), move || -> anyhow::Result<(usize, u128, Vec<String>, u128)> {
        let mut pidls: Vec<*mut ITEMIDLIST> = Vec::with_capacity(n);
        let t = Instant::now();
        for p in &paths {
            let w = crate::wide::wide(p.as_os_str());
            let mut pidl = std::ptr::null_mut();
            unsafe { SHParseDisplayName(PCWSTR(w.as_ptr()), None, &mut pidl, 0, None)? };
            pidls.push(pidl);
        }
        let pidl_ms = t.elapsed().as_millis();
        let t = Instant::now();
        let mut errs: Vec<String> = Vec::new();
        let mut batches = 0usize;
        if mode_bg == "single" {
            let call = live.as_ref().map(|l| l.batch(0, n));
            if let Err(e) = delete_abs(&pidls, flags, call.as_ref()) {
                errs.push(format!("{e:#}"));
            }
            batches = 1;
        } else {
            for chunk in pidls.chunks(DELETE_BATCH) {
                if let Some(k) = stop_after {
                    if batches >= k {
                        break;
                    }
                }
                let base = batches * DELETE_BATCH;
                let call = live.as_ref().map(|l| l.batch(base, (base + chunk.len()).min(n)));
                let r = delete_abs(chunk, flags, call.as_ref());
                batches += 1;
                if let Err(e) = r {
                    let aborted = e.downcast_ref::<BatchAborted>().is_some();
                    errs.push(format!("batch {}: {e:#}", batches - 1));
                    if aborted {
                        break;
                    }
                }
            }
        }
        let delete_ms = t.elapsed().as_millis();
        for p in &pidls {
            unsafe { CoTaskMemFree(Some(*p as *const _)) };
        }
        Ok((batches, pidl_ms, errs, delete_ms))
    });
    sample_stop.store(true, Ordering::Relaxed);
    let sightings = sampler.join().unwrap_or_default();
    if let Some(t) = stop_thread {
        let _ = t.join();
    }
    let seen = progress_seen.lock().unwrap().clone();
    let Some(report) = report else { anyhow::bail!("the recycle STA thread did not answer") };
    let (batches, pidl_ms, errs, delete_ms) = report?;
    let own: Vec<&Sighting> = sightings.iter().filter(|s| s.pid == std::process::id()).collect();
    let dialogs: Vec<&Sighting> = sightings.iter().filter(|s| s.class == "#32770").collect();
    println!("flags={flags_mode} visible_windows_own_pid={} dialogs_seen={} (all visible sampled: {})", own.len(), dialogs.len(), sightings.len());
    for s in own.iter().chain(dialogs.iter()).take(20) {
        println!("window: pid={} class={:?} title={:?} samples={}", s.pid, s.class, s.title, s.seen);
    }
    println!(
        "sink={sink_on} stopped={} progress_samples={} last={:?} monotonic={}",
        live_stop.load(Ordering::Relaxed),
        seen.len(),
        seen.last(),
        seen.windows(2).all(|w| w[0].0 <= w[1].0)
    );
    stage("deleted");
    let left = std::fs::read_dir(&items)?.count();
    let bin_after = crate::recycle::info().ok();
    println!("mode={mode} n={n} batches={batches} pidls_ms={pidl_ms} delete_ms={delete_ms} left={left} errors={}", errs.len());
    for e in errs.iter().take(5) {
        println!("error: {e}");
    }
    println!("bin after: {bin_after:?}");
    if bin_before.is_some() && bin_before == bin_after {
        println!("bin untouched: yes");
    }
    // Clean up the fixture (only the synthetic directory this test made).
    anyhow::ensure!(root.starts_with(&base) && root.file_name().is_some_and(|f| f.to_string_lossy().starts_with("sf031-probe-")));
    let _ = std::fs::remove_dir_all(&root);
    Ok(())
}
