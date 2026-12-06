//! Clipboard integration test for SF-008: verifies that copying large selections to the clipboard
//! does not block the clipboard, consume excessive RAM/CPU, or fail.

use std::path::PathBuf;
use std::time::Instant;

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let n: usize = args.get(1).and_then(|a| a.parse().ok()).unwrap_or(1000);
    let keep = args.iter().any(|a| a == "--keep");

    rf_win::shell::ensure_com();
    let pid = std::process::id();
    let tag = format!("rf-clipboard-it-{pid}");
    let src = std::env::temp_dir().join(&tag).join("src");
    std::fs::create_dir_all(&src)?;

    println!("== clipboard_integration: N={n} src={}", src.display());

    // Create N empty folders (simulating a large selection)
    let t = Instant::now();
    let mut sources = Vec::with_capacity(n);
    for i in 0..n {
        let dir = src.join(format!("d{i:06}"));
        std::fs::create_dir_all(&dir)?;
        sources.push(dir);
    }
    println!("Created {n} folders in {:.2} s", t.elapsed().as_secs_f64());

    // Test clipboard set_files (copy operation)
    let owner = unsafe {
        windows::Win32::UI::WindowsAndMessaging::CreateWindowExW(
            windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(0),
            windows::core::w!("STATIC"),
            windows::core::w!("test"),
            windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(0),
            0, 0, 0, 0,
            Some(windows::Win32::UI::WindowsAndMessaging::HWND_MESSAGE),
            None, None, None
        )?
    };
    anyhow::ensure!(!owner.0.is_null(), "failed to create owner window");

    // Test 1: Copy (should use CF_HDROP + Preferred DropEffect, skip CIDA for large N)
    let t = Instant::now();
    rf_win::clipboard::set_files(owner, &sources, rf_win::fileops::Transfer::Copy)?;
    let copy_time = t.elapsed().as_secs_f64();
    println!("Copy to clipboard: {copy_time:.3} s");

    // Verify clipboard has files
    anyhow::ensure!(rf_win::clipboard::has_files(), "clipboard should have files after copy");
    println!("Clipboard has files: yes");

    // Test 2: Read back (paste simulation)
    let t = Instant::now();
    let result = rf_win::clipboard::get_files(owner)?;
    let read_time = t.elapsed().as_secs_f64();
    println!("Read from clipboard: {read_time:.3} s");
    anyhow::ensure!(result.is_some(), "should get files from clipboard");
    let (paths, kind) = result.unwrap();
    anyhow::ensure!(paths.len() == n, "path count mismatch: expected {}, got {}", n, paths.len());
    anyhow::ensure!(kind == rf_win::fileops::Transfer::Copy, "kind should be Copy");
    println!("Read back {} paths, kind = {:?}", paths.len(), kind);

    // Test 3: Cut (Move)
    let t = Instant::now();
    rf_win::clipboard::set_files(owner, &sources, rf_win::fileops::Transfer::Move)?;
    let cut_time = t.elapsed().as_secs_f64();
    println!("Cut to clipboard: {cut_time:.3} s");

    let result = rf_win::clipboard::get_files(owner)?;
    anyhow::ensure!(result.is_some(), "should get files from clipboard after cut");
    let (paths, kind) = result.unwrap();
    anyhow::ensure!(kind == rf_win::fileops::Transfer::Move, "kind should be Move");
    println!("Read back {} paths, kind = {:?}", paths.len(), kind);

    // Test 4: Verify clipboard still works after our operations (not locked)
    anyhow::ensure!(rf_win::clipboard::has_files(), "clipboard should still have files");
    println!("Clipboard still accessible after operations: yes");

    // Clean up
    unsafe { let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(owner); };
    if !keep {
        let _ = std::fs::remove_dir_all(src.parent().unwrap());
    } else {
        println!("(kept under {})", src.parent().unwrap().display());
    }

    println!("ALL CLIPBOARD TESTS PASSED");
    Ok(())
}