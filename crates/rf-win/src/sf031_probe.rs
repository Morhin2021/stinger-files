//! SF-031-A: opt-in reproduction and measurement on isolated synthetic data (never the real Recycle Bin).
//! Run from `rf-win`:
//!   SF031_COUNT=49572 SF031_MODE=single  cargo test --offline --locked -p rf-win --lib sf031_probe -- --ignored --nocapture
//!   SF031_COUNT=49572 SF031_MODE=batched cargo test --offline --locked -p rf-win --lib sf031_probe -- --ignored --nocapture
//!   SF031_COUNT=49572 SF031_MODE=lookup  cargo test --offline --locked -p rf-win --lib sf031_probe -- --ignored --nocapture
//! The fixture lives under `%TEMP%\opencode\sf031-probe-<pid>-<nanos>` and is made of empty files. The deletion goes through
//! the same shell engine call as the bin's (`SHCreateShellItemArray*` + `IFileOperation::DeleteItems` + `PerformOperations`)
//! without `FOF_ALLOWUNDO`, so it is a permanent delete of those temporary files; the bin's item count is read (read-only)
//! before and after to show the bin was not touched.
use std::collections::HashSet;
use std::time::Instant;

use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    FOF_NOCONFIRMATION, FOF_NOERRORUI, SHCreateShellItemArrayFromIDLists, SHParseDisplayName,
};
use windows::core::PCWSTR;

use super::DELETE_BATCH;

fn delete_abs(pidls: &[*mut ITEMIDLIST]) -> anyhow::Result<()> {
    unsafe {
        let children: Vec<*const ITEMIDLIST> = pidls.iter().map(|p| *p as *const _).collect();
        let items = SHCreateShellItemArrayFromIDLists(&children)?;
        let op = crate::fileops::new_op(FOF_NOCONFIRMATION.0 | FOF_NOERRORUI.0)?;
        op.DeleteItems(&items)?;
        op.PerformOperations()?;
        anyhow::ensure!(!op.GetAnyOperationsAborted()?.as_bool(), "the deletion was aborted");
    }
    Ok(())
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

    let mut paths = Vec::with_capacity(n);
    for i in 0..n {
        let p = items.join(format!("sample-{i:06}.dat"));
        std::fs::File::create_new(&p)?;
        paths.push(p);
    }
    anyhow::ensure!(std::fs::read_dir(&items)?.count() == n, "fixture count");
    stage("created");

    let stop_after: Option<usize> = std::env::var("SF031_STOP_AFTER").ok().and_then(|v| v.parse().ok());
    let mode_bg = mode.clone();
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
            if let Err(e) = delete_abs(&pidls) {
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
                if let Err(e) = delete_abs(chunk) {
                    errs.push(format!("batch {batches}: {e:#}"));
                }
                batches += 1;
            }
        }
        let delete_ms = t.elapsed().as_millis();
        for p in &pidls {
            unsafe { CoTaskMemFree(Some(*p as *const _)) };
        }
        Ok((batches, pidl_ms, errs, delete_ms))
    });
    let Some(report) = report else { anyhow::bail!("the recycle STA thread did not answer") };
    let (batches, pidl_ms, errs, delete_ms) = report?;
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
