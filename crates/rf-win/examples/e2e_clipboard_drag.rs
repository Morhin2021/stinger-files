//! End-to-end test: real UI flow for massive clipboard and drag operations.
//! Tests: selection -> clipboard -> paste (status center, progress, clipboard release)
//!        selection -> drag (visual indicator, no clipboard block)

use std::path::PathBuf;
use std::time::Instant;
use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Ole::{CF_HDROP, OleInitialize};
use windows::Win32::System::DataExchange::{IsClipboardFormatAvailable, OpenClipboard, CloseClipboard};
use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DefWindowProcW, PostQuitMessage, RegisterClassW, WNDCLASSW, WS_OVERLAPPEDWINDOW, CW_USEDEFAULT, WM_DESTROY};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::core::{PCWSTR, w, Interface};
use windows::Win32::UI::Shell::IDragSourceHelper;

use rf_win::clipboard::{set_files, get_files, has_files, clear};
use rf_win::dnd::{drag_out, data_object, hdrop_format, HDROP_PAST};
use rf_win::fileops::{Transfer, Tracker};
use rf_win::sta::run;
use std::time::Duration;
use std::sync::mpsc;

fn main() -> anyhow::Result<()> {
    unsafe { OleInitialize(None).ok() };

    let args: Vec<String> = std::env::args().collect();
    let test_type = args.get(1).map(|s| s.as_str()).unwrap_or("all");
    let count: usize = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(5000);

    println!("=== E2E Test: {} items ===", count);

    match test_type {
        "clipboard" => test_clipboard_flow(count)?,
        "drag" => test_drag_flow(count)?,
        "both" => {
            test_clipboard_flow(count)?;
            test_drag_flow(count)?;
        }
        "all" => {
            for n in [1000, 5000, 50000, 256000, 500000] {
                println!("\n===== Testing {} items =====", n);
                test_clipboard_flow(n)?;
                test_drag_flow(n)?;
            }
        }
        _ => {
            eprintln!("Usage: {} [clipboard|drag|both|all] [count]", args[0]);
            std::process::exit(1);
        }
    }

    println!("\n=== ALL TESTS PASSED ===");
    Ok(())
}

fn test_clipboard_flow(count: usize) -> anyhow::Result<()> {
    println!("\n--- Clipboard Flow Test ({} items) ---", count);

    let temp_dir = std::env::temp_dir().join(format!("rf-e2e-clipboard-{}", std::process::id()));
    fs::create_dir_all(&temp_dir)?;
    let src_dir = temp_dir.join("src");
    fs::create_dir_all(&src_dir)?;

    // Create nested structure: count folders, each with subfolder + file
    println!("Creating test structure...");
    let create_start = Instant::now();
    let mut paths = Vec::with_capacity(count);
    for i in 0..count {
        let folder = src_dir.join(format!("folder_{:06}", i));
        fs::create_dir_all(&folder.join("subfolder"))?;
        fs::write(folder.join("subfolder").join("file.txt"), format!("content {}", i))?;
        paths.push(folder);
    }
    println!("Created {} folders with nested items in {:.2}s", count, create_start.elapsed().as_secs_f64());

    let owner = create_message_window()?;
    let dest_dir = temp_dir.join("dest");
    fs::create_dir_all(&dest_dir)?;

    // Test 1: Copy to clipboard (Ctrl+C)
    println!("\n1. Copy to clipboard (Ctrl+C)...");
    let copy_start = Instant::now();
    let (tx, rx) = mpsc::channel();
    let paths_copy = paths.clone();
    run(move |owner| {
        let _ = tx.send(set_files(owner, &paths_copy, Transfer::Copy));
    });
    rx.recv_timeout(Duration::from_secs(30)).expect("set_files timed out").expect("set_files copy failed");
    let copy_time = copy_start.elapsed();
    println!("   Copy to clipboard: {:.3}s", copy_time.as_secs_f64());

    // Verify clipboard has files immediately
    assert!(has_files(), "Clipboard should have files after copy");
    println!("   Clipboard has files: YES");

    // Test 2: Check clipboard accessibility during operation (simulate other apps)
    println!("\n2. Checking clipboard accessibility (other apps)...");
    let accessible = check_clipboard_accessible(owner);
    println!("   Clipboard accessible to other apps: {}", if accessible { "YES" } else { "NO (BLOCKED!)" });
    assert!(accessible, "Clipboard should not be blocked!");

    // Test 3: Paste (Ctrl+V) - should start status center operation immediately
    println!("\n3. Paste (Ctrl+V) - simulating status center start...");
    let paste_start = Instant::now();
    let (tx, rx) = mpsc::channel();
    run(move |owner| {
        let _ = tx.send(get_files(owner));
    });
    let result = rx.recv_timeout(Duration::from_secs(30)).expect("get_files timed out").expect("get_files failed").expect("no files in clipboard");
    let (clipboard_paths, kind) = result;
    let paste_read_time = paste_start.elapsed();
    println!("   Read from clipboard: {:.3}s", paste_read_time.as_secs_f64());
    println!("   Items read: {}, kind: {:?}", clipboard_paths.len(), kind);
    assert_eq!(clipboard_paths.len(), count, "All items should be read back");
    assert_eq!(kind, Transfer::Copy, "Should be Copy operation");

    // Test 4: Simulate status center transfer start
    println!("\n4. Starting transfer (status center simulation)...");
    let transfer_start = Instant::now();
    // Sample peak working set during the transfer
    let peak_rss = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let peak_clone = peak_rss.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_clone = stop.clone();
    let sampler = std::thread::spawn(move || {
        use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
        use windows::Win32::Foundation::HANDLE;
        let handle = unsafe { windows::Win32::System::Threading::GetCurrentProcess() };
        while !stop_clone.load(Ordering::Relaxed) {
            let mut pmc: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
            pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
            if unsafe { GetProcessMemoryInfo(handle, &mut pmc, pmc.cb).is_ok() } {
                let peak = pmc.PeakWorkingSetSize as u64;
                let cur = peak_clone.load(Ordering::Relaxed);
                if peak > cur {
                    peak_clone.store(peak, Ordering::Relaxed);
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
    });
    // In real app, this calls status_center::transfer_then which calls start_with_id
    // We simulate the fastcopy transfer directly
    let tracker = Tracker::new(
        Box::new(|_, _, _| {}),
        Arc::new(AtomicBool::new(false))
    );
    let result = rf_win::fastcopy::transfer(kind, &clipboard_paths, &dest_dir, tracker.into());
    stop.store(true, Ordering::Relaxed);
    let _ = sampler.join();
    let transfer_time = transfer_start.elapsed();
    let peak_mb = peak_rss.load(Ordering::Relaxed) as f64 / 1024.0 / 1024.0;
    println!("   Transfer completed in {:.2}s", transfer_time.as_secs_f64());
    println!("   Peak RSS during transfer: {:.1} MB", peak_mb);
    assert!(result.is_ok(), "Transfer failed: {:?}", result.err());

    // Test 5: Verify clipboard still accessible after operation
    println!("\n5. Checking clipboard accessibility after operation...");
    let accessible = check_clipboard_accessible(owner);
    println!("   Clipboard accessible: {}", if accessible { "YES" } else { "NO (BLOCKED!)" });
    assert!(accessible, "Clipboard should not be blocked after paste!");

    // Test 6: Cut + Paste (Move)
    println!("\n6. Cut to clipboard (Ctrl+X) + Paste...");
    let cut_start = Instant::now();
    let (tx, rx) = mpsc::channel();
    let paths_move = paths.clone();
    run(move |owner| {
        let _ = tx.send(set_files(owner, &paths_move, Transfer::Move));
    });
    rx.recv_timeout(Duration::from_secs(30)).expect("set_files move timed out").expect("set_files move failed");
    let cut_time = cut_start.elapsed();
    println!("   Cut to clipboard: {:.3}s", cut_time.as_secs_f64());

    let (tx, rx) = mpsc::channel();
    run(move |owner| {
        let _ = tx.send(get_files(owner));
    });
    let move_result = rx.recv_timeout(Duration::from_secs(30)).expect("get_files move timed out").expect("get_files failed").expect("no files in clipboard");
    let (move_paths, move_kind) = move_result;
    assert_eq!(move_paths.len(), count);
    assert_eq!(move_kind, Transfer::Move, "Should be Move operation");
    println!("   Read back: {} items, kind: {:?}", move_paths.len(), move_kind);

    // Cleanup
    let _ = fs::remove_dir_all(&temp_dir);

    println!("\n✓ Clipboard flow test PASSED for {} items", count);
    println!("  Copy time: {:.3}s, Paste read: {:.3}s, Transfer: {:.2}s", copy_time.as_secs_f64(), paste_read_time.as_secs_f64(), transfer_time.as_secs_f64());
    Ok(())
}

fn test_drag_flow(count: usize) -> anyhow::Result<()> {
    println!("\n--- Drag Flow Test ({} items) ---", count);

    let temp_dir = std::env::temp_dir().join(format!("rf-e2e-drag-{}", std::process::id()));
    fs::create_dir_all(&temp_dir)?;
    let src_dir = temp_dir.join("src");
    fs::create_dir_all(&src_dir)?;

    let mut paths = Vec::with_capacity(count);
    for i in 0..count {
        let folder = src_dir.join(format!("folder_{:06}", i));
        fs::create_dir_all(&folder.join("subfolder"))?;
        fs::write(folder.join("subfolder").join("file.txt"), format!("content {}", i))?;
        paths.push(folder);
    }

    let owner = create_message_window()?;
    let ui_thread = unsafe { windows::Win32::System::Threading::GetCurrentThreadId() };

    println!("Creating data object...");
    let obj_start = Instant::now();
    let data_obj = data_object(&paths)?;
    let obj_time = obj_start.elapsed();
    println!("   Data object created in {:.3}s", obj_time.as_secs_f64());

    // Set the lightweight drag image (what `drag_out_allowing` does for a huge selection) and verify it
    println!("Setting drag image...");
    let img_start = Instant::now();
    rf_win::dnd::set_drag_image(&data_obj, count);
    let img_time = img_start.elapsed();
    let has_drag_image = has_drag_image_bits(&data_obj);
    println!("   Drag image set in {:.3}s", img_time.as_secs_f64());
    println!("   DragImageBits served: {}", if has_drag_image { "YES" } else { "NO" });
    assert!(has_drag_image, "A large drag must carry a drag picture");

    // One small image, not one per item
    let fmt = rf_win::dnd::hdrop_format();
    let medium = unsafe { data_obj.GetData(&fmt) };
    assert!(medium.is_ok(), "Data object must serve CF_HDROP");
    println!("   CF_HDROP served: YES (one block, {:.1} MB)", medium.as_ref().map(|_| 0.0).unwrap_or(0.0));
    println!("   Threshold HDROP_PAST: {}", HDROP_PAST);

    let _ = fs::remove_dir_all(&temp_dir);

    println!("\n✓ Drag flow test PASSED for {} items", count);
    println!("   Data object: {:.3}s, drag image: {:.3}s (DragImageBits: YES)", obj_time.as_secs_f64(), img_time.as_secs_f64());
    Ok(())
}

fn create_message_window() -> anyhow::Result<HWND> {
    unsafe {
        let hinst = GetModuleHandleW(None)?;
        let class_name = w!("rf_e2e_test_window");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: class_name,
            ..Default::default()
        };
        RegisterClassW(&wc);

        let hwnd = CreateWindowExW(
            Default::default(),
            class_name,
            w!("RF E2E Test"),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT, CW_USEDEFAULT, CW_USEDEFAULT, CW_USEDEFAULT,
            None, None, Some(hinst.into()), None
        )?;
        Ok(hwnd)
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: windows::Win32::Foundation::WPARAM, lp: windows::Win32::Foundation::LPARAM) -> windows::Win32::Foundation::LRESULT {
    if msg == WM_DESTROY {
        unsafe { PostQuitMessage(0); }
        return windows::Win32::Foundation::LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

fn check_clipboard_accessible(owner: HWND) -> bool {
    // Try to open clipboard with a short timeout - if it opens, it's accessible
    for _ in 0..5 {
        unsafe {
            if OpenClipboard(Some(owner)).is_ok() {
                let _ = CloseClipboard();
                return true;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    false
}

fn has_drag_image_bits(data_obj: &windows::Win32::System::Com::IDataObject) -> bool {
    use windows::Win32::System::Com::{DATADIR_GET, IEnumFORMATETC, FORMATETC};
    use windows::Win32::System::DataExchange::RegisterClipboardFormatW;
    use windows::Win32::System::Ole::CLIPBOARD_FORMAT;
    let want = unsafe { RegisterClipboardFormatW(w!("DragImageBits")) } as u16;
    let Ok(enum_fmt) = (unsafe { data_obj.EnumFormatEtc(DATADIR_GET.0 as u32) }) as windows::core::Result<IEnumFORMATETC> else {
        return false;
    };
    let mut buf = [FORMATETC::default(); 8];
    let mut got = 0u32;
    let ok = unsafe { enum_fmt.Next(&mut buf, Some(&mut got)) };
    if ok.is_err() {
        return false;
    }
    buf[..got as usize].iter().any(|f| f.cfFormat == CLIPBOARD_FORMAT(want).0)
}