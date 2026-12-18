//! Recycle Bin through the shell namespace (list / restore / empty / info).
//! Blocking + COM: call off the UI thread.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{E_ABORT, E_UNEXPECTED, HWND, PROPERTYKEY, S_OK};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::Common::{ITEMIDLIST, STRRET};
use windows::Win32::System::SystemServices::{SFGAO_FOLDER, SFGAO_STREAM};
use windows::Win32::System::Variant::{PSTF_UTC, VARIANT, VariantToFileTime, VariantToStringAlloc, VariantToUInt64};
use windows::Win32::UI::Shell::{
    CMF_NORMAL, CMINVOKECOMMANDINFO, FOLDERID_RecycleBinFolder, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
    FOFX_SHOWELEVATIONPROMPT, IContextMenu, IEnumIDList, IFileOperationProgressSink, IFileOperationProgressSink_Impl,
    IShellFolder2, IShellItem, KF_FLAG_DEFAULT, SHBindToObject, SHCONTF_FOLDERS, SHCONTF_INCLUDEHIDDEN,
    SHCONTF_NONFOLDERS, SHEmptyRecycleBinW, SHERB_NOCONFIRMATION, SHERB_NOPROGRESSUI, SHERB_NOSOUND,
    SHGDN_FORPARSING, SHGDN_NORMAL, SHCreateShellItemArray, SHGetKnownFolderIDList, SHQUERYRBINFO, SHQueryRecycleBinW,
    SIGDN_DESKTOPABSOLUTEPARSING, StrRetToBufW,
};
use windows::Win32::UI::WindowsAndMessaging::{CreatePopupMenu, DestroyMenu, SW_SHOWNORMAL};
use windows::core::{GUID, PCSTR, PCWSTR, s};
use windows_core::{HRESULT, Ref, implement};

use crate::shell::ensure_com;

/// One item in the Recycle Bin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecycleItem {
    /// Original file name as shown by Explorer.
    pub name: String,
    /// Folder the item was deleted from.
    pub original_location: String,
    /// Deletion time, Unix milliseconds (UTC); 0 when unknown.
    pub deleted_ms: i64,
    pub size: u64,
    /// Real location inside `$Recycle.Bin\<SID>\$R...`; also the key used by [`restore`].
    pub parsing_path: String,
    pub is_dir: bool,
}

// {9B174B33-40FF-11D2-A27E-00C04FC30871}: pid 2 = original location, pid 3 = date deleted.
const FMTID_DISPLACED: GUID = GUID::from_u128(0x9B174B33_40FF_11D2_A27E_00C04FC30871);
const PKEY_DELETED_FROM: PROPERTYKEY = PROPERTYKEY { fmtid: FMTID_DISPLACED, pid: 2 };
const PKEY_DATE_DELETED: PROPERTYKEY = PROPERTYKEY { fmtid: FMTID_DISPLACED, pid: 3 };
// System.Size
const PKEY_SIZE: PROPERTYKEY =
    PROPERTYKEY { fmtid: GUID::from_u128(0xB725F130_47EF_101A_A5F1_02608C9EEBAC), pid: 12 };

struct Pidl(*mut ITEMIDLIST);
impl Drop for Pidl {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CoTaskMemFree(Some(self.0 as *const _)) }
        }
    }
}

/// The lowercased absolute parsing name of a shell item, for matching the batch's own items in the shell's progress
/// sink (SF-031-A.1).
fn item_parsing_name(item: &IShellItem) -> Option<String> {
    let raw = unsafe { item.GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING) }.ok()?;
    let s = unsafe { raw.to_string().ok() };
    unsafe { CoTaskMemFree(Some(raw.0 as *const _)) };
    s.map(|s| s.to_lowercase())
}

fn bin_folder() -> anyhow::Result<IShellFolder2> {
    ensure_com();
    unsafe {
        let pidl = Pidl(SHGetKnownFolderIDList(&FOLDERID_RecycleBinFolder, KF_FLAG_DEFAULT.0 as u32, None)?);
        Ok(SHBindToObject::<_, _, IShellFolder2>(None, pidl.0, None)?)
    }
}

/// Calls `f(folder, relative_pidl)` for each item in the bin.
fn for_each_item(folder: &IShellFolder2, mut f: impl FnMut(&IShellFolder2, *mut ITEMIDLIST)) -> anyhow::Result<()> {
    unsafe {
        let mut en: Option<IEnumIDList> = None;
        let flags = (SHCONTF_FOLDERS.0 | SHCONTF_NONFOLDERS.0 | SHCONTF_INCLUDEHIDDEN.0) as u32;
        let hr = folder.EnumObjects(HWND::default(), flags, &mut en);
        if hr != S_OK {
            hr.ok()?; // S_FALSE with no enumerator = empty bin
            return Ok(());
        }
        let Some(en) = en else { return Ok(()) };
        loop {
            let mut item = [std::ptr::null_mut::<ITEMIDLIST>()];
            let mut fetched = 0u32;
            if en.Next(&mut item, Some(&mut fetched)) != S_OK || fetched == 0 {
                break;
            }
            let p = Pidl(item[0]);
            f(folder, p.0);
        }
    }
    Ok(())
}

fn display_name(folder: &IShellFolder2, pidl: *mut ITEMIDLIST, flags: windows::Win32::UI::Shell::SHGDNF) -> String {
    unsafe {
        let mut sr = STRRET::default();
        if folder.GetDisplayNameOf(pidl as *const _, flags, &mut sr).is_err() {
            return String::new();
        }
        let mut buf = [0u16; 1024];
        if StrRetToBufW(&mut sr, Some(pidl as *const _), &mut buf).is_ok() {
            crate::wide::from_wide(&buf)
        } else {
            String::new()
        }
    }
}

fn detail(folder: &IShellFolder2, pidl: *mut ITEMIDLIST, key: &PROPERTYKEY) -> Option<VARIANT> {
    unsafe { folder.GetDetailsEx(pidl as *const _, key).ok() }
}

fn read_item(folder: &IShellFolder2, pidl: *mut ITEMIDLIST) -> RecycleItem {
    // The bin reports the full original path as the "normal" name; keep only the file name.
    let full = display_name(folder, pidl, SHGDN_NORMAL);
    let name = full.rsplit('\\').next().unwrap_or(&full).to_string();
    let parsing_path = display_name(folder, pidl, SHGDN_FORPARSING);
    let original_location = detail(folder, pidl, &PKEY_DELETED_FROM)
        .and_then(|v| unsafe { VariantToStringAlloc(&v).ok() })
        .map(|p| unsafe {
            let s = p.to_string().unwrap_or_default();
            CoTaskMemFree(Some(p.0 as *const _));
            s
        })
        .unwrap_or_default();
    let deleted_ms = detail(folder, pidl, &PKEY_DATE_DELETED)
        .and_then(|v| unsafe { VariantToFileTime(&v, PSTF_UTC).ok() })
        .map(|ft| rf_core::format::filetime_to_unix_ms(((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64))
        .unwrap_or(0);
    let size = detail(folder, pidl, &PKEY_SIZE).and_then(|v| unsafe { VariantToUInt64(&v).ok() }).unwrap_or(0);
    // A compressed (zip) folder is a folder to the shell but also a stream (a file); only a folder the file system agrees is one is
    // drawn as one. The file system is asked only for what the shell calls a folder (the rest cost no extra call).
    let mut attrs: u32 = SFGAO_FOLDER.0 | SFGAO_STREAM.0;
    let shell_ok = unsafe { folder.GetAttributesOf(&[pidl as *const _], &mut attrs) }.is_ok();
    let shell_folder = shell_ok && attrs & SFGAO_FOLDER.0 != 0;
    let shell_stream = shell_ok && attrs & SFGAO_STREAM.0 != 0;
    // (a junction or a directory link is not a directory to a look that does not follow links: for those the shell decides)
    let fs_is_dir = if shell_folder {
        std::fs::symlink_metadata(&parsing_path).ok().and_then(|m| rf_core::recycle_bin::fs_dir_answer(m.is_dir(), m.file_type().is_symlink()))
    } else {
        None
    };
    let is_dir = shell_folder && rf_core::recycle_bin::is_real_folder(shell_folder, shell_stream, fs_is_dir);
    RecycleItem { name, original_location, deleted_ms, size, parsing_path, is_dir }
}

/// Counts of what the shell says about the bin's items against what the file system says (a read-only probe, counts only):
/// `(items, shell says folder, shell says folder and stream, file system says directory, shell says folder but the file system a file)`.
pub fn attribute_survey() -> anyhow::Result<(usize, usize, usize, usize, usize)> {
    let folder = bin_folder()?;
    let mut s = (0usize, 0usize, 0usize, 0usize, 0usize);
    for_each_item(&folder, |f, p| {
        s.0 += 1;
        let mut attrs: u32 = SFGAO_FOLDER.0 | SFGAO_STREAM.0;
        let ok = unsafe { f.GetAttributesOf(&[p as *const _], &mut attrs) }.is_ok();
        let (shell_folder, stream) = (ok && attrs & SFGAO_FOLDER.0 != 0, ok && attrs & SFGAO_STREAM.0 != 0);
        let fs_dir = std::fs::symlink_metadata(display_name(f, p, SHGDN_FORPARSING)).ok().map(|m| m.is_dir());
        s.1 += usize::from(shell_folder);
        s.2 += usize::from(shell_folder && stream);
        s.3 += usize::from(fs_dir == Some(true));
        s.4 += usize::from(shell_folder && fs_dir == Some(false));
    })?;
    Ok(s)
}

/// The keys ([`rf_core::recycle_bin::key_of`]) of everything in the bin, and nothing else is read from the items (no sizes, dates or
/// attributes): the deletion lists the bin before and after, and a full listing of a big bin on the shared shell thread is costly.
pub fn list_keys_only() -> anyhow::Result<Vec<String>> {
    crate::sta::call_recycle(SHELL_LIMIT, list_keys_here).unwrap_or_else(|| Err(anyhow::Error::new(rf_core::recycle_bin::TimedOut)))
}

fn list_keys_here() -> anyhow::Result<Vec<String>> {
    let folder = bin_folder()?;
    let mut out = Vec::new();
    for_each_item(&folder, |f, p| out.push(rf_core::recycle_bin::key_of(&display_name(f, p, SHGDN_FORPARSING))))?;
    Ok(out)
}

/// The bin's own verbs (restore, delete) are carried out by the shell's file engine; with no shell window they are refused with a true
/// message (`engine_guard::NoShellEngine`) instead of being started. There is no time limit on the verb itself once it runs: it has no
/// sign of life to wait for, and its conflict prompts wait for the user.
fn refuse_without_shell(op: crate::engine_guard::Op) -> anyhow::Result<()> {
    use crate::engine_guard::{NoShellEngine, Plan, plan, shell_present};
    match plan(op, shell_present()) {
        Plan::Shell => Ok(()),
        _ => Err(NoShellEngine { op }.into()),
    }
}

/// Lists everything in the Recycle Bin (all drives), in shell order.
pub fn list() -> anyhow::Result<Vec<RecycleItem>> {
    crate::sta::call_recycle(SHELL_LIMIT, list_here).unwrap_or_else(|| Err(anyhow::Error::new(rf_core::recycle_bin::TimedOut)))
}

fn list_here() -> anyhow::Result<Vec<RecycleItem>> {
    let folder = bin_folder()?;
    let mut out = Vec::new();
    for_each_item(&folder, |f, p| out.push(read_item(f, p)))?;
    Ok(out)
}

/// Restores `items` to their original locations by invoking the shell's "undelete" verb
/// (name-collision prompts come from the shell). Items no longer in the bin are ignored;
/// errors if none matched.
pub fn restore(items: &[RecycleItem]) -> anyhow::Result<()> {
    if items.is_empty() {
        return Ok(());
    }
    // the bin's verb runs the shell's file engine: with no shell window it would sit in its own progress window for ever
    refuse_without_shell(crate::engine_guard::Op::RestoreFromBin)?;
    let items = items.to_vec();
    crate::sta::call_recycle(SHELL_LIMIT, move || invoke_on(&items, s!("undelete")))
        .unwrap_or_else(|| Err(anyhow::Error::new(rf_core::recycle_bin::TimedOut)))
}

/// What [`restore_moved`] did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Restored {
    /// Put back where they were deleted from.
    pub done: usize,
    /// No longer in the bin (emptied, restored, or deleted for good meanwhile).
    pub gone: usize,
    /// Name conflicts and other direct restore failures left for the shell (original, item in the bin).
    pub taken: Vec<(std::path::PathBuf, std::path::PathBuf)>,
}

/// Puts items the app itself deleted back where they were, by moving each one's `$R` entry back to its old path and removing the
/// `$I` record beside it: what the bin's "undelete" does, without the shell's engine. `pairs` are (original path, path in the bin), as
/// the delete recorded them. Checked between items, `cancel` stops it.
///
/// Issue 571: the undo of a delete ran the shell's verb, which never came back when the items were no longer in the bin (it waited on
/// something nobody saw), and Cancel could not reach into it; the Status Center showed the restore running for ever.
pub fn restore_moved(pairs: &[(std::path::PathBuf, std::path::PathBuf)], cancel: &dyn Fn() -> bool) -> Restored {
    let out = restore_files(pairs, cancel);
    if out.done > 0 {
        // (the bin may be empty now: its icon and views are told, as after a fast recycle)
        crate::fastrecycle::notify_bin();
    }
    out
}

fn restore_files(pairs: &[(std::path::PathBuf, std::path::PathBuf)], cancel: &dyn Fn() -> bool) -> Restored {
    let mut out = Restored::default();
    for (orig, bin) in pairs {
        if cancel() {
            break;
        }
        if let Err(e) = std::fs::symlink_metadata(bin) {
            if e.kind() == std::io::ErrorKind::NotFound {
                out.gone += 1;
            } else {
                log::warn!("restore metadata {}: {e}", bin.display());
                out.taken.push((orig.clone(), bin.clone()));
            }
            continue;
        }
        if let Some(dir) = orig.parent()
            && let Err(e) = std::fs::create_dir_all(dir)
        {
            log::warn!("restore parent {}: {e}", dir.display());
            out.taken.push((orig.clone(), bin.clone()));
            continue;
        }
        // Checking the name first cannot protect a file created just before the move.
        match crate::fileops::rename_no_replace(bin, orig) {
            Ok(()) => {
                out.done += 1;
                if let Some(info) = info_record_of(bin) {
                    let _ = std::fs::remove_file(info);
                }
            }
            // (another volume, a lock: the shell's restore may still manage it)
            Err(e) => {
                if e.kind() != std::io::ErrorKind::AlreadyExists {
                    log::warn!("restore {}: {e}", orig.display());
                }
                out.taken.push((orig.clone(), bin.clone()));
            }
        }
    }
    out
}

/// The `$I` record of a bin entry `$R…` (same folder, same rest of the name).
fn info_record_of(bin: &std::path::Path) -> Option<std::path::PathBuf> {
    let name = bin.file_name()?.to_string_lossy().into_owned();
    let rest = name.strip_prefix("$R")?;
    Some(bin.with_file_name(format!("$I{rest}")))
}

/// Cuts `items` to the clipboard with the bin's own "cut" verb, as Explorer's Ctrl+X in the bin does: a paste then restores them into
/// the folder pasted into, under their own names, and the bin forgets them (a Discord request, 2026-11-29: "use Ctrl + X on a file or
/// folder directly in the Recycle Bin, rather than having to restore it, locate it in its original folder, and then move it"). The
/// paste must be the shell's too (`ctxmenu::invoke_verb` "paste" on the folder): the clipboard holds the bin's `$R` names.
pub fn cut(items: &[RecycleItem]) -> anyhow::Result<()> {
    if items.is_empty() {
        return Ok(());
    }
    let items = items.to_vec();
    crate::sta::call_recycle(SHELL_LIMIT, move || invoke_on(&items, s!("cut")))
        .unwrap_or_else(|| Err(anyhow::Error::new(rf_core::recycle_bin::TimedOut)))
}

/// Whether `path` lies inside a Recycle Bin (`X:\$Recycle.Bin\...`): what the bin's "cut" puts on the clipboard.
pub fn in_bin(path: &std::path::Path) -> bool {
    path.to_string_lossy().to_lowercase().contains("\\$recycle.bin\\")
}

/// Invokes the bin's verb `verb` on the items of the bin that are `items`.
fn invoke_on(items: &[RecycleItem], verb: PCSTR) -> anyhow::Result<()> {
    let folder = bin_folder()?;
    // (a set: tens of thousands of items with a linear search took minutes on the shell thread — SF-031-A)
    let wanted: HashSet<String> = items.iter().map(|i| i.parsing_path.to_lowercase()).collect();
    // Keep the matching pidls alive past enumeration.
    let mut found: Vec<Pidl> = Vec::new();
    unsafe {
        let mut en: Option<IEnumIDList> = None;
        let flags = (SHCONTF_FOLDERS.0 | SHCONTF_NONFOLDERS.0 | SHCONTF_INCLUDEHIDDEN.0) as u32;
        let hr = folder.EnumObjects(HWND::default(), flags, &mut en);
        if let (S_OK, Some(en)) = (hr, en) {
            loop {
                let mut item = [std::ptr::null_mut::<ITEMIDLIST>()];
                let mut fetched = 0u32;
                if en.Next(&mut item, Some(&mut fetched)) != S_OK || fetched == 0 {
                    break;
                }
                let p = Pidl(item[0]);
                if wanted.contains(&display_name(&folder, p.0, SHGDN_FORPARSING).to_lowercase()) {
                    found.push(p);
                }
            }
        }
        anyhow::ensure!(!found.is_empty(), "Öğeler Geri Dönüşüm Kutusu'nda bulunamadı");
        let raw: Vec<*const ITEMIDLIST> = found.iter().map(|p| p.0 as *const _).collect();
        let cm: IContextMenu = folder.GetUIObjectOf(HWND::default(), &raw, None)?;
        let menu = CreatePopupMenu()?;
        let res = (|| -> anyhow::Result<()> {
            cm.QueryContextMenu(menu, 0, 1, 0x7FFF, CMF_NORMAL).ok()?;
            let info = CMINVOKECOMMANDINFO {
                cbSize: std::mem::size_of::<CMINVOKECOMMANDINFO>() as u32,
                lpVerb: verb,
                nShow: SW_SHOWNORMAL.0,
                ..Default::default()
            };
            cm.InvokeCommand(&info)?;
            Ok(())
        })();
        let _ = DestroyMenu(menu);
        res
    }
}

/// A bin item found by its key: the key and its ID list in the bin's folder (kept alive while the deletion uses it).
struct Found {
    key: String,
    pidl: Pidl,
}

/// The items of the bin whose key (`rf_core::recycle_bin::key_of` of the parsing path) is in `wanted`, and whether every item's
/// name could be read (when not, an item of the bin may be missing from the result without having been deleted). Keeps the
/// matching ID lists alive for the caller; nothing is changed. A failed enumeration is an error, never "nothing there".
fn find_by_keys(folder: &IShellFolder2, wanted: &[String]) -> anyhow::Result<(Vec<Found>, bool)> {
    let wanted: HashSet<&str> = wanted.iter().map(String::as_str).collect();
    let mut found: Vec<Found> = Vec::new();
    let mut all_named = true;
    unsafe {
        let mut en: Option<IEnumIDList> = None;
        let flags = (SHCONTF_FOLDERS.0 | SHCONTF_NONFOLDERS.0 | SHCONTF_INCLUDEHIDDEN.0) as u32;
        let hr = folder.EnumObjects(HWND::default(), flags, &mut en);
        if hr != S_OK {
            hr.ok()?; // S_FALSE with no enumerator = empty bin
            return Ok((found, all_named));
        }
        let Some(en) = en else { return Ok((found, all_named)) };
        loop {
            let mut item = [std::ptr::null_mut::<ITEMIDLIST>()];
            let mut fetched = 0u32;
            if en.Next(&mut item, Some(&mut fetched)) != S_OK || fetched == 0 {
                break;
            }
            let p = Pidl(item[0]);
            let key = rf_core::recycle_bin::key_of(&display_name(folder, p.0, SHGDN_FORPARSING));
            if key.is_empty() {
                all_named = false;
                continue;
            }
            if wanted.contains(key.as_str()) {
                found.push(Found { key, pidl: p });
            }
        }
    }
    Ok((found, all_named))
}

/// How many bin items one shell file-engine call gets. A single `SHCreateShellItemArray` + `DeleteItems` with tens of thousands of
/// items failed with `E_UNEXPECTED` / `ERROR_FILE_CORRUPT` and deleted nothing (SF-031-A: 49 572 items, 0 deleted). Small sets
/// keep each call short and let a bad item fail only its own set (which is then retried one by one).
const DELETE_BATCH: usize = 256;

/// Flags for deleting bin items through the shell file engine (SF-031-A.1). `FOF_SILENT` keeps the shell's own progress
/// dialog away: without it every `PerformOperations` call - each 256-item batch and each one-by-one retry - showed
/// Windows' "Deleting..." window (about 50 of them during one emptying of 40 579 items), which took the focus and
/// interfered with the desktop and screenshots. The confirmation is ours (the page asked), errors come back from the
/// call and are checked against the bin (`FOF_NOERRORUI`), and `FOFX_SHOWELEVATIONPROMPT` keeps the elevation prompt
/// on even with `FOF_NOERRORUI`: an item that really needs administrator rights still asks the user (a security prompt
/// is not a progress window).
fn delete_flags() -> u32 {
    (FOF_SILENT.0 | FOF_NOCONFIRMATION.0 | FOF_NOERRORUI.0 | FOFX_SHOWELEVATIONPROMPT.0) as u32
}

/// The shell call stopped because the caller's stop flag was raised (the user cancelled): not a deletion failure, so
/// the batch loop stops without noting an error and without retrying the items one by one (SF-031-A.1).
#[derive(Debug)]
struct BatchAborted;

impl std::fmt::Display for BatchAborted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the deletion was cancelled")
    }
}

impl std::error::Error for BatchAborted {}

/// The live connection from a running deletion to the waiting caller (SF-031-A.1): item progress and liveness go
/// through `send`, and `stop` (raised by the caller's cancel) makes the shell engine's progress sink abort the running
/// batch.
#[derive(Clone)]
struct Live {
    send: Arc<dyn Fn(usize, usize) + Send + Sync>,
    stop: Arc<AtomicBool>,
    total: usize,
    shown: Arc<AtomicUsize>,
    last_tick: Arc<std::sync::Mutex<Instant>>,
}

impl Live {
    fn new(send: Arc<dyn Fn(usize, usize) + Send + Sync>, stop: Arc<AtomicBool>, total: usize) -> Self {
        let live = Self {
            send,
            stop,
            total,
            shown: Arc::new(AtomicUsize::new(0)),
            last_tick: Arc::new(std::sync::Mutex::new(Instant::now())),
        };
        live.emit(0);
        live
    }

    fn emit(&self, done: usize) {
        (self.send)(done.min(self.total), self.total);
    }

    /// Reports items dealt with so far. The count never goes backwards: a refused batch's one-by-one retry may report
    /// a lower count than the sink already did before the batch was listed again.
    fn report(&self, done: usize) {
        let done = done.min(self.total);
        let mut prev = self.shown.load(Ordering::Relaxed);
        while done > prev {
            match self.shown.compare_exchange_weak(prev, done, Ordering::Relaxed, Ordering::Relaxed) {
                Ok(_) => {
                    self.emit(done);
                    return;
                }
                Err(p) => prev = p,
            }
        }
    }

    /// The engine is working (one large folder can take long without a finished item): resets the caller's
    /// inactivity limit and keeps the progress line alive without moving the count. At most one tick per 100 ms: the
    /// engine calls `UpdateProgress` tens of thousands of times while it deletes one folder's children (SF-031-A.1).
    fn tick(&self) {
        let now = Instant::now();
        let mut last = self.last_tick.lock().unwrap_or_else(|e| e.into_inner());
        if now.saturating_duration_since(*last) < Duration::from_millis(100) {
            return;
        }
        *last = now;
        drop(last);
        self.emit(self.shown.load(Ordering::Relaxed));
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    fn batch(&self, base: usize, end: usize) -> BatchCall {
        BatchCall { live: self.clone(), base, end }
    }
}

/// What one batch hands to the shell engine: its progress sink reports items of this batch done and its ticks, and
/// checks the caller's stop flag to abort the batch mid-way (SF-031-A.1).
#[derive(Clone)]
struct BatchCall {
    live: Live,
    base: usize,
    end: usize,
}

impl BatchCall {
    fn report(&self, in_batch: usize) {
        self.live.report((self.base + in_batch).min(self.end));
    }

    fn tick(&self) {
        self.live.tick();
    }

    fn stopped(&self) -> bool {
        self.live.stopped()
    }
}

/// The shell engine's progress sink for one batch: counts deleted items (a successful `PostDeleteItem`), reports the
/// count and liveness, and aborts the batch when the caller's stop flag is raised. Without it the first batch of a
/// huge emptying could run long with no progress at all, cancel only acted between batches, and the wait's
/// inactivity limit saw nothing (SF-031-A.1).
#[implement(IFileOperationProgressSink)]
struct BinSink {
    call: BatchCall,
    done: AtomicUsize,
    /// Absolute parsing names of the batch's own items: deleting a folder makes the shell report its children too, and
    /// only the batch's items move the progress line (SF-031-A.1).
    targets: Arc<HashSet<String>>,
}

impl BinSink {
    fn check(&self) -> windows_core::Result<()> {
        if self.call.stopped() { Err(E_ABORT.into()) } else { Ok(()) }
    }

    /// Counts one of the batch's own items as deleted.
    fn record_deleted(&self) {
        let k = self.done.fetch_add(1, Ordering::Relaxed) + 1;
        self.call.report(k);
    }

    /// Whether the shell's item is one of this batch's own items (not a child of a deleted folder).
    fn is_batch_item(&self, item: &Ref<IShellItem>) -> bool {
        item.as_ref().and_then(item_parsing_name).is_some_and(|name| self.targets.contains(&name))
    }
}

#[allow(non_snake_case)]
impl IFileOperationProgressSink_Impl for BinSink_Impl {
    fn StartOperations(&self) -> windows_core::Result<()> {
        self.check()?;
        self.call.tick();
        Ok(())
    }
    fn FinishOperations(&self, _hr: HRESULT) -> windows_core::Result<()> {
        Ok(())
    }
    fn PreRenameItem(&self, _f: u32, _i: Ref<IShellItem>, _n: &PCWSTR) -> windows_core::Result<()> {
        self.check()
    }
    fn PostRenameItem(&self, _f: u32, _i: Ref<IShellItem>, _n: &PCWSTR, _hr: HRESULT, _c: Ref<IShellItem>) -> windows_core::Result<()> {
        self.check()
    }
    fn PreMoveItem(&self, _f: u32, _i: Ref<IShellItem>, _d: Ref<IShellItem>, _n: &PCWSTR) -> windows_core::Result<()> {
        self.check()
    }
    fn PostMoveItem(
        &self,
        _f: u32,
        _i: Ref<IShellItem>,
        _d: Ref<IShellItem>,
        _n: &PCWSTR,
        _hr: HRESULT,
        _c: Ref<IShellItem>,
    ) -> windows_core::Result<()> {
        self.check()
    }
    fn PreCopyItem(&self, _f: u32, _i: Ref<IShellItem>, _d: Ref<IShellItem>, _n: &PCWSTR) -> windows_core::Result<()> {
        self.check()
    }
    fn PostCopyItem(
        &self,
        _f: u32,
        _i: Ref<IShellItem>,
        _d: Ref<IShellItem>,
        _n: &PCWSTR,
        _hr: HRESULT,
        _c: Ref<IShellItem>,
    ) -> windows_core::Result<()> {
        self.check()
    }
    fn PreDeleteItem(&self, _f: u32, _i: Ref<IShellItem>) -> windows_core::Result<()> {
        self.check()?;
        self.call.tick();
        Ok(())
    }
    fn PostDeleteItem(&self, _f: u32, i: Ref<IShellItem>, hr: HRESULT, _c: Ref<IShellItem>) -> windows_core::Result<()> {
        if self.call.stopped() {
            return Err(E_ABORT.into());
        }
        if hr.is_ok() {
            if self.is_batch_item(&i) {
                self.record_deleted();
            }
        } else {
            self.call.tick();
        }
        self.check()
    }
    fn PreNewItem(&self, _f: u32, _d: Ref<IShellItem>, _n: &PCWSTR) -> windows_core::Result<()> {
        self.check()
    }
    fn PostNewItem(
        &self,
        _f: u32,
        _d: Ref<IShellItem>,
        _n: &PCWSTR,
        _t: &PCWSTR,
        _a: u32,
        _hr: HRESULT,
        _c: Ref<IShellItem>,
    ) -> windows_core::Result<()> {
        self.check()
    }
    fn UpdateProgress(&self, _total: u32, _done: u32) -> windows_core::Result<()> {
        self.check()?;
        self.call.tick();
        Ok(())
    }
    fn ResetTimer(&self) -> windows_core::Result<()> {
        Ok(())
    }
    fn PauseTimer(&self) -> windows_core::Result<()> {
        Ok(())
    }
    fn ResumeTimer(&self) -> windows_core::Result<()> {
        Ok(())
    }
}

/// Deletes one set of bin items through the shell's file engine (built from the bin's ID list and theirs), so the item's `$R`
/// data and `$I` record go together. `call` is the batch's live progress/cancel link (SF-031-A.1); without it the set is
/// deleted with the same flags and no progress sink.
fn delete_pidls(root: &Pidl, pidls: &[&Pidl], call: Option<&BatchCall>) -> anyhow::Result<()> {
    unsafe {
        let children: Vec<*const ITEMIDLIST> = pidls.iter().map(|p| p.0 as *const _).collect();
        let items = SHCreateShellItemArray(Some(root.0), None, Some(&children))?;
        // The bin's "delete" verb asked again in a window of its own whatever the flags said (seen 2026-12-03: SEE_MASK_FLAG_NO_UI
        // did not keep it away), with no owner, so it could open behind rustyfiles and look like an empty, frozen dialog (issue 870).
        // The engine's own progress window is off now (`delete_flags`, SF-031-A.1): our page shows the progress and cancel.
        let op = crate::fileops::new_op(delete_flags())?;
        let sink: Option<IFileOperationProgressSink> = call.map(|c| {
            let targets: HashSet<String> = (0..items.GetCount().unwrap_or(0))
                .filter_map(|i| items.GetItemAt(i).ok())
                .filter_map(|item| item_parsing_name(&item))
                .collect();
            BinSink { call: c.clone(), done: AtomicUsize::new(0), targets: Arc::new(targets) }.into()
        });
        let cookie = match &sink {
            Some(s) => match op.Advise(s) {
                Ok(c) => Some(c),
                Err(e) => {
                    log::warn!("recycle: the shell progress sink could not be attached ({e}); deleting without it");
                    None
                }
            },
            None => None,
        };
        let r = (|| -> anyhow::Result<()> {
            op.DeleteItems(&items)?;
            let performed = op.PerformOperations();
            if call.is_some_and(|c| c.stopped()) {
                return Err(anyhow::Error::new(BatchAborted));
            }
            performed?;
            anyhow::ensure!(!op.GetAnyOperationsAborted()?.as_bool(), "the deletion was cancelled");
            Ok(())
        })();
        if let Some(cookie) = cookie {
            let _ = op.Unadvise(cookie);
        }
        r
    }
}

/// The error of a batched deletion: the first failure, and how many more there were.
fn delete_error(first: Option<String>, count: usize) -> anyhow::Result<()> {
    match first {
        None => Ok(()),
        Some(first) if count <= 1 => Err(anyhow::anyhow!("{first}")),
        Some(first) => Err(anyhow::anyhow!("{first} (+{})", count - 1)),
    }
}

/// Deletes exactly the items whose keys are given, for good: the shell's file engine deletes the bin's own items (built from the
/// bin's ID list and theirs), so the item's `$R` data and `$I` record go together, and its scope is only the items found by key.
/// The items go in batches of [`DELETE_BATCH`]; a batch the engine refuses is retried one item at a time so one bad item does not
/// keep the rest in the bin, and the errors of what could not go are returned together. No keys, or none found: an error, nothing
/// is deleted.
pub fn delete_by_keys(keys: &[String]) -> anyhow::Result<()> {
    anyhow::ensure!(!keys.is_empty(), "no items to delete");
    refuse_without_shell(crate::engine_guard::Op::DeleteFromBin)?;
    let keys = keys.to_vec();
    crate::sta::call_recycle(SHELL_LIMIT, move || delete_by_keys_here(&keys, &mut |_, _| {}, &|| false, None))
        .unwrap_or_else(|| Err(anyhow::Error::new(rf_core::recycle_bin::TimedOut)))
}

/// The job's side of [`Live`]: where item progress goes and the stop flag the waiting caller raises on cancel/timeout.
struct LiveHook {
    send: Arc<dyn Fn(usize, usize) + Send + Sync>,
    stop: Arc<AtomicBool>,
}

/// The body of [`delete_by_keys`], run on the Recycle Bin's STA thread. With `hook` the shell engine's progress sink
/// reports each item and aborts a running batch on the stop flag; without it (the caller waits in place) progress is
/// reported at batch boundaries and cancel is checked between batches (SF-031-A.1).
fn delete_by_keys_here(
    keys: &[String],
    progress: &mut dyn FnMut(usize, usize),
    cancel: &dyn Fn() -> bool,
    hook: Option<LiveHook>,
) -> anyhow::Result<()> {
    let folder = bin_folder()?;
    let (found, _) = find_by_keys(&folder, keys)?;
    anyhow::ensure!(!found.is_empty(), "Öğeler Geri Dönüşüm Kutusu'nda bulunamadı");
    let root = Pidl(unsafe { SHGetKnownFolderIDList(&FOLDERID_RecycleBinFolder, KF_FLAG_DEFAULT.0 as u32, None)? });
    let live = hook.map(|h| Live::new(h.send, h.stop, found.len()));
    let mut delete = |batch: &[Found], call: Option<&BatchCall>| {
        let pidls: Vec<&Pidl> = batch.iter().map(|f| &f.pidl).collect();
        delete_pidls(&root, &pidls, call)
    };
    // (a refused set may have lost part of its items before the engine failed: list the bin again for the keys of that set and
    // retry only the ones still there, so items already deleted are not reported as errors — SF-031-A; the ID lists of the
    // remaining items are still valid: a bin item's PIDL is its name, not a handle that a sibling's deletion frees)
    let mut remaining = |batch: &[Found]| -> Vec<usize> {
        let batch_keys: Vec<String> = batch.iter().map(|f| f.key.clone()).collect();
        match find_by_keys(&folder, &batch_keys) {
            Ok((present, true)) => {
                let present: HashSet<String> = present.into_iter().map(|f| f.key).collect();
                batch.iter().enumerate().filter(|(_, f)| present.contains(&f.key)).map(|(i, _)| i).collect()
            }
            // (a name could not be read: an item of the set may be missing from the listing without being gone — try the whole set)
            Ok((_, false)) => {
                log::warn!("recycle: a bin item's name could not be read after a refused set; retrying the whole set");
                (0..batch.len()).collect()
            }
            Err(e) => {
                log::warn!("recycle: listing the bin after a refused set failed ({e:#}); retrying the whole set");
                (0..batch.len()).collect()
            }
        }
    };
    delete_in_batches(&found, progress, cancel, live.as_ref(), &mut remaining, &mut delete)
}

/// How many refused sets in a row may have their one-by-one retry delete less than half of what was retried before the engine is
/// taken as failing as a whole (no tens of thousands of single calls then — SF-031-A).
const DRY_RETRY_SETS: usize = 2;

/// Deletes `found` in sets of [`DELETE_BATCH`]. A set the engine refuses is retried one item at a time, so one bad item does not
/// keep the rest in the bin; `remaining` says which items of a refused set are still in the bin, so items the engine already
/// deleted before it failed are not asked again (nor reported as errors). When [`DRY_RETRY_SETS`] refused sets in a row have
/// their one-by-one retry delete less than half of what was retried, the engine is failing as a whole and later refused sets are
/// not retried item by item any more. The errors of what could not go are returned together (the first, and how many more there
/// were). Stops between sets (and between the single retries of a refused set) once `cancel` says so; with `live` the shell
/// engine's sink also reports each item inside a set and aborts the running set when the stop flag is raised (SF-031-A.1).
fn delete_in_batches<T>(
    found: &[T],
    progress: &mut dyn FnMut(usize, usize),
    cancel: &dyn Fn() -> bool,
    live: Option<&Live>,
    mut remaining: impl FnMut(&[T]) -> Vec<usize>,
    mut delete: impl FnMut(&[T], Option<&BatchCall>) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let total = found.len();
    // (with `live` every report goes through it: the sink may already have counted items of a set that then failed, and the
    // count must never go backwards)
    let mut report = |done: usize| match live {
        Some(l) => l.report(done),
        None => progress(done, total),
    };
    report(0);
    let (mut first_err, mut err_count) = (None::<String>, 0usize);
    let note = |e: anyhow::Error, first: &mut Option<String>, count: &mut usize| {
        if first.is_none() {
            *first = Some(format!("{e:#}"));
        }
        *count += 1;
    };
    let mut processed = 0usize;
    let mut dry_sets = 0usize;
    // (progress counts the items dealt with — gone or failed — so a bad item does not hold the line back; the status line says
    // afterwards what is left)
    'outer: while processed < total {
        if cancel() {
            break;
        }
        let end = (processed + DELETE_BATCH).min(total);
        let batch = &found[processed..end];
        let call = live.map(|l| l.batch(processed, end));
        match delete(batch, call.as_ref()) {
            Ok(()) => {
                processed = end;
                report(processed);
            }
            Err(e) if e.downcast_ref::<BatchAborted>().is_some() => break 'outer,
            Err(e) if batch.len() > 1 && dry_sets < DRY_RETRY_SETS => {
                log::warn!("recycle: deleting a set of {} failed ({e:#}); retrying the ones still in the bin one by one", batch.len());
                let still = remaining(batch);
                // (items of the refused set that are already gone keep their place: the sink may have counted them, and
                // the line must not stand still while the rest is retried one by one — SF-031-A.1)
                let gone = batch.len() - still.len();
                let (mut went, mut retried) = (0usize, 0usize);
                for &i in &still {
                    if cancel() {
                        break 'outer;
                    }
                    retried += 1;
                    let at = (processed + gone).min(end - 1);
                    let call = live.map(|l| l.batch(at, (at + 1).min(end)));
                    match delete(std::slice::from_ref(&batch[i]), call.as_ref()) {
                        Ok(()) => went += 1,
                        Err(e) if e.downcast_ref::<BatchAborted>().is_some() => break 'outer,
                        Err(e) => note(e, &mut first_err, &mut err_count),
                    }
                    processed += 1;
                    report(if live.is_some() { (processed + gone).min(end) } else { processed });
                }
                // (the items of the set that were already gone count as done)
                processed += batch.len() - retried;
                if retried == 0 || went * 2 >= retried {
                    dry_sets = 0;
                } else {
                    dry_sets += 1;
                }
                report(processed);
            }
            Err(e) if batch.len() > 1 => {
                // (the engine refuses set after set and its single calls deleted nothing: do not try each item of this one)
                log::warn!("recycle: deleting a set of {} failed ({e:#}); not retrying it one by one (the engine keeps failing)", batch.len());
                note(e, &mut first_err, &mut err_count);
                processed = end;
                report(processed);
            }
            Err(e) => {
                note(e, &mut first_err, &mut err_count);
                processed = end;
                report(processed);
            }
        }
    }
    report(processed);
    delete_error(first_err, err_count)
}

/// [`rf_core::recycle_bin::BinBackend`] on the real bin. Every call goes through the Recycle Bin's own STA thread
/// ([`crate::sta::call_recycle`]).
pub struct ShellBin;

/// How long a listing or a deletion may keep the caller waiting.
const SHELL_LIMIT: Duration = Duration::from_secs(600);

enum DeleteMsg {
    Progress(usize, usize),
    Done(Result<(), String>),
}

impl rf_core::recycle_bin::BinBackend for ShellBin {
    fn list_keys(&self) -> anyhow::Result<Vec<String>> {
        list_keys_only()
    }
    fn delete_keys(&self, keys: &[String]) -> anyhow::Result<()> {
        delete_by_keys(keys)
    }
    /// Runs the batched deletion on the Recycle Bin's STA thread and forwards its progress to the caller's thread while it waits;
    /// the cancel flag is passed on to the job: checked between batches, and with the shell engine's progress sink it also
    /// aborts the batch that is running (SF-031-A.1).
    fn delete_keys_tracked(
        &self,
        keys: &[String],
        progress: &mut dyn FnMut(usize, usize),
        cancel: &dyn Fn() -> bool,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(!keys.is_empty(), "no items to delete");
        refuse_without_shell(crate::engine_guard::Op::DeleteFromBin)?;
        // (called from a recycle job already: run here, not on the same thread's queue where waiting would wait for itself)
        if crate::sta::on_recycle_thread() {
            return delete_by_keys_here(keys, progress, cancel, None);
        }
        let keys = keys.to_vec();
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel::<DeleteMsg>();
        let (job_tx, job_stop) = (tx.clone(), stop.clone());
        // (only the job holds a sender now: a job that is dropped without an answer shows as Disconnected at once)
        drop(tx);
        crate::sta::run_recycle_for(SHELL_LIMIT, move |_| {
            let mut p = |d: usize, t: usize| {
                let _ = job_tx.send(DeleteMsg::Progress(d, t));
            };
            let c = || job_stop.load(Ordering::Relaxed);
            // (the engine's sink reports items and ticks inside a running batch through the same channel, and aborts the
            // batch on the stop flag `wait_for_delete` raises)
            let progress_tx = job_tx.clone();
            let hook = LiveHook {
                send: Arc::new(move |d: usize, t: usize| {
                    let _ = progress_tx.send(DeleteMsg::Progress(d, t));
                }),
                stop: job_stop.clone(),
            };
            let r = delete_by_keys_here(&keys, &mut p, &c, Some(hook)).map_err(|e| format!("{e:#}"));
            let _ = job_tx.send(DeleteMsg::Done(r));
        });
        wait_for_delete(&rx, &stop, progress, cancel, SHELL_LIMIT, Duration::from_millis(100))
    }
}

/// Waits for the deletion job: passes its progress on and sets `stop` once `cancel` says so — checked on every turn of the loop,
/// not only when the channel goes quiet, so a job reporting progress faster than `tick` still stops (SF-031-A). The wait is for
/// silence, not for the whole run: a huge bin deleted in batches keeps reporting progress and may take longer than `limit`; a
/// batch that does not finish within `limit` is the timeout. `tick` is how often the wait wakes to check the flag.
fn wait_for_delete(
    rx: &std::sync::mpsc::Receiver<DeleteMsg>,
    stop: &AtomicBool,
    progress: &mut dyn FnMut(usize, usize),
    cancel: &dyn Fn() -> bool,
    limit: Duration,
    tick: Duration,
) -> anyhow::Result<()> {
    let mut last = Instant::now();
    let mut stopped = false;
    loop {
        if !stopped && cancel() {
            stop.store(true, Ordering::Relaxed);
            stopped = true;
        }
        let left = (last + limit).saturating_duration_since(Instant::now());
        if left.is_zero() {
            // (the caller stopped waiting: tell the job to stop — between batches, or inside the running batch through its sink)
            stop.store(true, Ordering::Relaxed);
            return Err(anyhow::Error::new(rf_core::recycle_bin::TimedOut));
        }
        match rx.recv_timeout(left.min(tick)) {
            Ok(DeleteMsg::Progress(d, t)) => {
                last = Instant::now();
                progress(d, t);
            }
            Ok(DeleteMsg::Done(r)) => return r.map_err(|s| anyhow::anyhow!("{s}")),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            // (the job's sender is gone without an answer: the thread could not be started or dropped the job)
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                return Err(anyhow::anyhow!("the Recycle Bin's shell thread did not answer"));
            }
        }
    }
}

/// Empties the bin on all drives. With `confirm == false` no confirmation dialog, progress UI or
/// sound is shown (the caller is expected to have asked already).
pub fn empty(confirm: bool) -> anyhow::Result<()> {
    ensure_com();
    let flags = if confirm { 0 } else { SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND };
    match unsafe { SHEmptyRecycleBinW(None, PCWSTR::null(), flags) } {
        Ok(()) => Ok(()),
        // Windows' call says E_UNEXPECTED for an already empty bin (documented behavior of the shell API, not a failure): say so
        // only when something is really still there.
        Err(e) if e.code() == E_UNEXPECTED && info().map(|(n, _)| n == 0).unwrap_or(false) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// `(item_count, total_bytes)` across all drives.
pub fn info() -> anyhow::Result<(u64, u64)> {
    let mut i = SHQUERYRBINFO { cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32, ..Default::default() };
    unsafe { SHQueryRecycleBinW(PCWSTR::null(), &mut i)? };
    Ok((i.i64NumItems.max(0) as u64, i.i64Size.max(0) as u64))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cut in the bin, paste into a folder: the item arrives there under its own name and leaves the bin. Changes the user's bin
    /// (one file of this test goes in and out), so it runs only when asked: `cargo test -p rf-win --lib cut_from_the_bin -- --ignored`.
    #[test]
    #[ignore]
    fn cut_from_the_bin_and_paste_restores_it_there() {
        let root = std::env::temp_dir().join(format!("rf-bincut-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (from, to) = (root.join("from"), root.join("to"));
        std::fs::create_dir_all(&from).unwrap();
        std::fs::create_dir_all(&to).unwrap();
        let name = format!("rf-bincut-{}.txt", std::process::id());
        std::fs::write(from.join(&name), b"cut me").unwrap();
        crate::fileops::delete(&[from.join(&name)], false).unwrap();
        let item = list().unwrap().into_iter().find(|i| i.name == name).expect("the file is in the bin");
        // (on the shell thread, as the app does: the clipboard wants a thread that pumps messages)
        let (ctx, crx) = std::sync::mpsc::channel();
        crate::sta::run(move |_| {
            let _ = ctx.send(cut(&[item]).map_err(|e| format!("{e:#}")));
        });
        crx.recv_timeout(std::time::Duration::from_secs(20)).unwrap().unwrap();
        let target = crate::ctxmenu::ShellTarget::Background(to.clone());
        let (tx, rx) = std::sync::mpsc::channel();
        crate::sta::run(move |owner| {
            let _ = tx.send(crate::ctxmenu::invoke_verb(owner, &target, "paste", (0, 0)).map_err(|e| format!("{e:#}")));
        });
        rx.recv_timeout(std::time::Duration::from_secs(20)).unwrap().unwrap();
        let landed = to.join(&name);
        for _ in 0..50 {
            if landed.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert!(landed.exists(), "pasted under its own name");
        assert_eq!(std::fs::read(&landed).unwrap(), b"cut me");
        assert!(!list().unwrap().iter().any(|i| i.name == name), "gone from the bin");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Hundreds of items deleted from the bin as the page does, with no second question from the shell (issue 870: the verb asked
    /// again and waited for a click; this route ends in well under a second). Changes the user's bin (its own files go in and out),
    /// so it runs only when asked: `cargo test -p rf-win --lib many_deleted_from_the_bin -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn many_deleted_from_the_bin_at_once() {
        let root = std::env::temp_dir().join(format!("rf-binmany-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let tag = format!("rf-binmany-{}-", std::process::id());
        let files: Vec<std::path::PathBuf> = (0..300).map(|i| root.join(format!("{tag}{i}.txt"))).collect();
        for f in &files {
            std::fs::write(f, b"x").unwrap();
        }
        crate::fileops::delete(&files, false).unwrap();
        let all = list().unwrap();
        let keys: Vec<String> = all.iter().filter(|i| i.name.starts_with(&tag)).map(|i| rf_core::recycle_bin::key_of(&i.parsing_path)).collect();
        eprintln!("{} in the bin, {} of them ours; deleting", all.len(), keys.len());
        let t = std::time::Instant::now();
        let r = rf_core::recycle_bin::BinBackend::delete_keys(&ShellBin, &keys);
        eprintln!("delete_keys: {r:?} after {:?}", t.elapsed());
        let after = list().unwrap();
        eprintln!("{} in the bin after", after.len());
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(after.iter().filter(|i| i.name.starts_with(&tag)).count(), 0);
    }

    #[test]
    fn items_are_put_back_without_the_shell_and_missing_ones_are_counted() {
        let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("rf-restore-{}-{nonce}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        // one in the bin with its record, one gone, one whose old place is taken, one into a folder that is gone too
        std::fs::write(bin.join("$RA1.txt"), b"a").unwrap();
        std::fs::write(bin.join("$IA1.txt"), b"info").unwrap();
        std::fs::write(bin.join("$RC3.txt"), b"c").unwrap();
        std::fs::write(bin.join("$IC3.txt"), b"info c").unwrap();
        std::fs::create_dir_all(root.join("here")).unwrap();
        std::fs::write(root.join("here").join("c.txt"), b"new c").unwrap();
        std::fs::write(bin.join("$RD4.txt"), b"d").unwrap();
        let pairs = vec![
            (root.join("here").join("a.txt"), bin.join("$RA1.txt")),
            (root.join("here").join("b.txt"), bin.join("$RB2.txt")),
            (root.join("here").join("c.txt"), bin.join("$RC3.txt")),
            (root.join("gone").join("d.txt"), bin.join("$RD4.txt")),
        ];
        let r = restore_files(&pairs, &|| false);
        assert_eq!((r.done, r.gone), (2, 1));
        assert_eq!(r.taken, vec![(root.join("here").join("c.txt"), bin.join("$RC3.txt"))]);
        assert_eq!(std::fs::read(root.join("here").join("a.txt")).unwrap(), b"a");
        assert!(!bin.join("$IA1.txt").exists(), "the record goes with it");
        assert_eq!(std::fs::read(root.join("gone").join("d.txt")).unwrap(), b"d", "its folder is made again");
        assert_eq!(std::fs::read(root.join("here").join("c.txt")).unwrap(), b"new c", "a taken place is left alone");
        assert_eq!(std::fs::read(bin.join("$RC3.txt")).unwrap(), b"c");
        assert_eq!(std::fs::read(bin.join("$IC3.txt")).unwrap(), b"info c");
        // cancelled before the first item: nothing moves
        std::fs::write(bin.join("$RE5.txt"), b"e").unwrap();
        let r = restore_files(&[(root.join("here").join("e.txt"), bin.join("$RE5.txt"))], &|| true);
        assert_eq!(r, Restored::default());
        assert_eq!(std::fs::read(bin.join("$RE5.txt")).unwrap(), b"e");
        let blocked = (root.join("here/c.txt/child"), bin.join("$RE5.txt"));
        let r = restore_files(std::slice::from_ref(&blocked), &|| false);
        assert_eq!(r, Restored { taken: vec![blocked], ..Restored::default() });
        assert_eq!(std::fs::read(bin.join("$RE5.txt")).unwrap(), b"e");
        assert_eq!(std::fs::read(root.join("here/c.txt")).unwrap(), b"new c");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn info_works() {
        let (count, bytes) = info().unwrap();
        println!("recycle bin: {count} items, {bytes} bytes");
    }

    #[test]
    fn list_is_ok_and_consistent() {
        let items = list().unwrap();
        for i in &items {
            assert!(!i.parsing_path.is_empty() && !i.name.contains('\\'));
        }
        println!("{items:#?}");
    }

    /// The keys-only listing the deletion uses sees exactly the items the full listing sees (read-only; counts only).
    #[test]
    fn the_keys_only_listing_matches_the_full_one() {
        let mut full: Vec<String> = list().unwrap().iter().map(|i| rf_core::recycle_bin::key_of(&i.parsing_path)).collect();
        let mut keys = list_keys_only().unwrap();
        full.sort();
        keys.sort();
        assert_eq!(keys, full);
        println!("bin keys: {}", keys.len());
    }

    #[test]
    fn restore_empty_slice_is_noop() {
        restore(&[]).unwrap();
    }

    /// With no shell window the bin's verbs are refused before anything is looked up or invoked (the real bin is not touched).
    #[test]
    fn without_a_shell_restoring_and_deleting_in_the_bin_are_refused() {
        use crate::engine_guard::{NoShellEngine, Op, with_no_shell};
        let item = RecycleItem { name: "x".into(), original_location: String::new(), deleted_ms: 0, size: 0, parsing_path: "no-such-item".into(), is_dir: false };
        let e = with_no_shell(|| restore(&[item])).expect_err("refused");
        assert_eq!(e.downcast_ref::<NoShellEngine>().map(|n| n.op), Some(Op::RestoreFromBin));
        let e = with_no_shell(|| delete_by_keys(&["no-such-key".to_string()])).expect_err("refused");
        assert_eq!(e.downcast_ref::<NoShellEngine>().map(|n| n.op), Some(Op::DeleteFromBin));
        let e = with_no_shell(|| {
            rf_core::recycle_bin::BinBackend::delete_keys_tracked(&ShellBin, &["no-such-key".to_string()], &mut |_, _| {}, &|| false)
        })
        .expect_err("refused");
        assert_eq!(e.downcast_ref::<NoShellEngine>().map(|n| n.op), Some(Op::DeleteFromBin));
    }

    /// A batched deletion says the first failure and how many more there were (one line for the status line).
    #[test]
    fn a_batched_delete_reports_the_first_error_and_how_many_more() {
        assert!(delete_error(None, 0).is_ok());
        assert_eq!(format!("{:#}", delete_error(Some("first".into()), 1).unwrap_err()), "first");
        assert_eq!(format!("{:#}", delete_error(Some("first".into()), 3).unwrap_err()), "first (+2)");
    }

    /// SF-031-A: a big set goes to the engine in sets of DELETE_BATCH and progress follows each set.
    #[test]
    fn a_large_deletion_goes_in_batches_and_reports_progress() {
        let found: Vec<usize> = (0..600).collect();
        let sizes = std::cell::RefCell::new(Vec::new());
        let mut seen = Vec::new();
        let r = delete_in_batches(&found, &mut |d, t| seen.push((d, t)), &|| false, None, |b: &[usize]| (0..b.len()).collect(), |b: &[usize], _: Option<&BatchCall>| {
            sizes.borrow_mut().push(b.len());
            Ok(())
        });
        assert!(r.is_ok());
        assert_eq!(*sizes.borrow(), vec![DELETE_BATCH, DELETE_BATCH, 600 - 2 * DELETE_BATCH]);
        assert_eq!(seen.first(), Some(&(0, 600)));
        assert_eq!(seen.last(), Some(&(600, 600)));
        assert!(seen.contains(&(DELETE_BATCH, 600)) && seen.contains(&(2 * DELETE_BATCH, 600)), "{seen:?}");
    }

    /// A refused set is tried one by one: the good ones go, the bad ones are counted, the error names the first.
    #[test]
    fn a_refused_batch_is_retried_one_by_one_and_bad_items_are_counted() {
        let found = ["a", "bad", "c", "worse"];
        let gone = std::cell::RefCell::new(Vec::new());
        let mut seen = Vec::new();
        let r = delete_in_batches(
            &found,
            &mut |d, t| seen.push((d, t)),
            &|| false,
            None,
            |b: &[&str]| (0..b.len()).collect(),
            |b: &[&str], _: Option<&BatchCall>| {
                if let Some(bad) = b.iter().find(|x| x.starts_with("bad") || x.starts_with("worse")) {
                    anyhow::bail!("locked {bad}");
                }
                gone.borrow_mut().extend_from_slice(b);
                Ok(())
            },
        );
        let e = r.expect_err("two items could not go");
        assert_eq!(format!("{e:#}"), "locked bad (+1)");
        assert_eq!(*gone.borrow(), vec!["a", "c"]);
        assert_eq!(seen.last(), Some(&(4, 4)));
    }

    /// A refused set that already lost part of its items before the engine failed retries only the ones still in the bin: the
    /// items already gone are not asked again and not reported as errors.
    #[test]
    fn a_partially_deleted_batch_retries_only_what_is_left() {
        let found = ["a", "b", "bad", "d"];
        let gone = std::cell::RefCell::new(Vec::new());
        let tried = std::cell::RefCell::new(Vec::new());
        let r = delete_in_batches(
            &found,
            &mut |_, _| {},
            &|| false,
            None,
            // (the engine deleted "a" and "b" before it failed: only "bad" and "d" are still there)
            |b: &[&str]| b.iter().enumerate().filter(|(_, x)| **x != "a" && **x != "b").map(|(i, _)| i).collect(),
            |b: &[&str], _: Option<&BatchCall>| {
                tried.borrow_mut().push(b.join(","));
                if b.len() > 1 {
                    anyhow::bail!("the set was refused");
                }
                if b[0] == "bad" {
                    anyhow::bail!("locked bad");
                }
                gone.borrow_mut().extend_from_slice(b);
                Ok(())
            },
        );
        assert_eq!(format!("{:#}", r.unwrap_err()), "locked bad");
        assert_eq!(*gone.borrow(), vec!["d"]);
        assert_eq!(*tried.borrow(), vec!["a,b,bad,d", "bad", "d"], "the items already gone are not asked again");
    }

    /// SF-031-A.1: when a refused set already lost part of its items, the retries' live windows keep their place, so
    /// the progress line moves while the remaining items are retried one by one.
    #[test]
    fn a_partially_deleted_refused_batch_keeps_its_place_in_live_progress() {
        let seen = Arc::new(std::sync::Mutex::new(Vec::<(usize, usize)>::new()));
        let s = seen.clone();
        let live = Live::new(Arc::new(move |d, t| s.lock().unwrap().push((d, t))), Arc::new(AtomicBool::new(false)), 4);
        let found = ["a", "b", "bad", "d"];
        let windows = std::cell::RefCell::new(Vec::new());
        let r = delete_in_batches(
            &found,
            &mut |_, _| {},
            &|| false,
            Some(&live),
            // (the engine deleted "a" and "b" before it failed: only "bad" and "d" are still there)
            |b: &[&str]| b.iter().enumerate().filter(|(_, x)| **x != "a" && **x != "b").map(|(i, _)| i).collect(),
            |b: &[&str], call: Option<&BatchCall>| {
                if let Some(c) = call {
                    windows.borrow_mut().push((c.base, c.end));
                }
                if b.len() > 1 {
                    if let Some(c) = call {
                        c.report(1);
                        c.report(2);
                    }
                    anyhow::bail!("the set was refused");
                }
                if b[0] == "bad" {
                    anyhow::bail!("locked bad");
                }
                Ok(())
            },
        );
        assert_eq!(format!("{:#}", r.unwrap_err()), "locked bad");
        assert_eq!(*windows.borrow(), vec![(0, 4), (2, 3), (3, 4)], "the retries keep the place of the items already gone");
        let seen = seen.lock().unwrap();
        assert_eq!(*seen, vec![(0, 4), (1, 4), (2, 4), (3, 4), (4, 4)], "the line moves through the retries: {seen:?}");
    }

    /// When set after set the engine's single retries delete nothing, later refused sets are not tried item by item any more.
    #[test]
    fn after_two_dry_retries_the_engine_is_not_asked_item_by_item_any_more() {
        let found: Vec<usize> = (0..600).collect();
        let (singles, sets) = (std::cell::Cell::new(0usize), std::cell::Cell::new(0usize));
        let r = delete_in_batches(
            &found,
            &mut |_, _| {},
            &|| false,
            None,
            |b: &[usize]| (0..b.len()).collect(),
            |b: &[usize], _: Option<&BatchCall>| {
                if b.len() == 1 {
                    singles.set(singles.get() + 1);
                } else {
                    sets.set(sets.get() + 1);
                }
                anyhow::bail!("the engine fails");
            },
        );
        assert_eq!(sets.get(), 3, "all three sets were tried");
        assert_eq!(singles.get(), 2 * DELETE_BATCH, "only the first two refused sets were retried item by item");
        assert_eq!(format!("{:#}", r.unwrap_err()), "the engine fails (+512)");
    }

    /// One saved item per refused set is not a working fallback either: after two such sets the engine is not asked item by item.
    #[test]
    fn a_fallback_that_saves_one_item_per_set_is_still_dry() {
        let found: Vec<usize> = (0..600).collect();
        let (singles, sets) = (std::cell::Cell::new(0usize), std::cell::Cell::new(0usize));
        let r = delete_in_batches(
            &found,
            &mut |_, _| {},
            &|| false,
            None,
            |b: &[usize]| (0..b.len()).collect(),
            |b: &[usize], _: Option<&BatchCall>| {
                if b.len() == 1 {
                    singles.set(singles.get() + 1);
                    if singles.get() % DELETE_BATCH == 1 {
                        return Ok(());
                    }
                } else {
                    sets.set(sets.get() + 1);
                }
                anyhow::bail!("the engine fails");
            },
        );
        assert_eq!(sets.get(), 3, "all three sets were tried");
        assert_eq!(singles.get(), 2 * DELETE_BATCH, "only the first two refused sets were retried item by item");
        assert_eq!(format!("{:#}", r.unwrap_err()), "the engine fails (+510)");
    }

    /// Cancel stops between sets: the rest is not asked of the engine.
    #[test]
    fn cancel_stops_between_batches() {
        let found: Vec<usize> = (0..600).collect();
        let stop = std::cell::Cell::new(false);
        let asked = std::cell::RefCell::new(Vec::new());
        let mut seen = Vec::new();
        let r = delete_in_batches(
            &found,
            &mut |d, t| seen.push((d, t)),
            &|| stop.get(),
            None,
            |b: &[usize]| (0..b.len()).collect(),
            |b: &[usize], _: Option<&BatchCall>| {
                asked.borrow_mut().push(b.len());
                stop.set(true);
                Ok(())
            },
        );
        assert!(r.is_ok());
        assert_eq!(*asked.borrow(), vec![DELETE_BATCH]);
        assert_eq!(seen.last(), Some(&(DELETE_BATCH, 600)));
    }

    /// Cancel also stops between the single retries of a refused set.
    #[test]
    fn cancel_stops_between_single_retries() {
        let found = ["bad", "ok", "ok2"];
        let stop = std::cell::Cell::new(false);
        let tried = std::cell::RefCell::new(Vec::new());
        let r = delete_in_batches(
            &found,
            &mut |_, _| {},
            &|| stop.get(),
            None,
            |b: &[&str]| (0..b.len()).collect(),
            |b: &[&str], _: Option<&BatchCall>| {
                tried.borrow_mut().push(b.join(","));
                if b.len() == 1 && b[0] == "bad" {
                    stop.set(true);
                    anyhow::bail!("locked bad");
                }
                if b.len() > 1 {
                    anyhow::bail!("the set was refused");
                }
                Ok(())
            },
        );
        assert_eq!(format!("{:#}", r.unwrap_err()), "locked bad");
        assert_eq!(*tried.borrow(), vec!["bad,ok,ok2", "bad"], "nothing after the cancel was tried");
    }

    /// SF-031-A review finding: cancel is seen even when the job keeps reporting progress faster than the wait's tick.
    #[test]
    fn a_cancel_reaches_the_job_while_progress_keeps_arriving() {
        let (tx, rx) = std::sync::mpsc::channel();
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let job_stop = stop.clone();
        let producer = std::thread::spawn(move || {
            for i in 0..300usize {
                if job_stop.load(Ordering::Relaxed) {
                    break;
                }
                if tx.send(DeleteMsg::Progress(i, 300)).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            let _ = tx.send(DeleteMsg::Done(Ok(())));
        });
        let asked = AtomicBool::new(false);
        let cancel = || asked.load(Ordering::Relaxed);
        let start = Instant::now();
        let r = wait_for_delete(
            &rx,
            &stop,
            &mut |_, _| asked.store(true, Ordering::Relaxed),
            &cancel,
            Duration::from_secs(60),
            Duration::from_millis(100),
        );
        assert!(r.is_ok());
        assert!(stop.load(Ordering::Relaxed), "the job was told to stop");
        assert!(start.elapsed() < Duration::from_secs(10), "stopped promptly, not after the whole progress stream: {:?}", start.elapsed());
        producer.join().unwrap();
    }

    /// A job whose sender is gone without an answer fails at once instead of waiting out the limit.
    #[test]
    fn a_dropped_job_is_not_waited_for() {
        let (tx, rx) = std::sync::mpsc::channel::<DeleteMsg>();
        drop(tx);
        let stop = AtomicBool::new(false);
        let start = Instant::now();
        let e = wait_for_delete(&rx, &stop, &mut |_, _| {}, &|| false, Duration::from_secs(600), Duration::from_millis(100)).expect_err("no answer");
        assert!(format!("{e:#}").contains("did not answer"), "{e:#}");
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    /// SF-031-A.1: the shell's own progress window stays away (`FOF_SILENT`), no confirmation or error UI of the shell,
    /// but a real elevation prompt still shows.
    #[test]
    fn bin_delete_flags_silence_the_shell_progress_window_but_keep_the_elevation_prompt() {
        let f = delete_flags();
        assert_eq!(f, (FOF_SILENT.0 | FOF_NOCONFIRMATION.0 | FOF_NOERRORUI.0 | FOFX_SHOWELEVATIONPROMPT.0) as u32);
        assert_ne!(f & FOF_SILENT.0, 0, "without FOF_SILENT the shell shows its own progress window");
        assert_ne!(f & FOF_NOCONFIRMATION.0, 0);
        assert_ne!(f & FOF_NOERRORUI.0, 0);
        assert_ne!(f & FOFX_SHOWELEVATIONPROMPT.0, 0, "a needed elevation prompt is a security prompt, not a progress window");
    }

    /// SF-031-A.1: the live count never goes backwards (a refused batch retried item by item may report lower numbers) and
    /// a tick reports the same count again. The exact number of tick messages depends on how fast the machine runs, so
    /// only the monotonic sequence, the count and the presence of tick repeats are checked.
    #[test]
    fn live_progress_never_goes_backwards_and_a_tick_keeps_the_count() {
        let seen = Arc::new(std::sync::Mutex::new(Vec::<(usize, usize)>::new()));
        let s = seen.clone();
        let live = Live::new(Arc::new(move |d, t| s.lock().unwrap().push((d, t))), Arc::new(AtomicBool::new(false)), 10);
        live.report(4);
        live.report(2);
        live.report(4);
        live.tick();
        std::thread::sleep(Duration::from_millis(110));
        live.tick();
        live.tick();
        live.report(11);
        let seen = seen.lock().unwrap();
        assert_eq!(seen.first(), Some(&(0, 10)), "{seen:?}");
        assert_eq!(seen.last(), Some(&(10, 10)), "the count is held at the total: {seen:?}");
        assert!(seen.windows(2).all(|w| w[0].0 <= w[1].0), "never goes backwards: {seen:?}");
        assert!(seen.iter().all(|&(d, t)| d <= 10 && t == 10), "{seen:?}");
        assert!(seen.iter().filter(|&&x| x == (4, 10)).count() >= 2, "a tick reports the count again after 100 ms: {seen:?}");
    }

    /// SF-031-A.1: the shell's progress sink counts only successful deletes of the batch's own items, reports through
    /// the batch's live link, and aborts as soon as the stop flag is raised.
    #[test]
    fn the_shell_sink_reports_deleted_items_and_aborts_on_the_stop_flag() {
        let seen = Arc::new(std::sync::Mutex::new(Vec::<(usize, usize)>::new()));
        let s = seen.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let live = Live::new(Arc::new(move |d, t| s.lock().unwrap().push((d, t))), stop.clone(), 4);
        let sink_obj = BinSink {
            call: live.batch(2, 4),
            done: AtomicUsize::new(0),
            targets: Arc::new(HashSet::new()),
        };
        sink_obj.record_deleted();
        sink_obj.record_deleted();
        sink_obj.record_deleted();
        let sink: IFileOperationProgressSink = sink_obj.into();
        unsafe {
            sink.StartOperations().expect("start");
            // (no item, or an item that is not one of the batch's own: not counted)
            sink.PostDeleteItem(0, None::<&IShellItem>, S_OK, None::<&IShellItem>).expect("an item not in the batch is ignored");
            sink.PostDeleteItem(0, None::<&IShellItem>, windows::Win32::Foundation::E_FAIL, None::<&IShellItem>).expect("a failed item is not counted");
            sink.UpdateProgress(0, 0).expect("a tick");
        }
        {
            let seen = seen.lock().unwrap();
            assert_eq!(seen.last(), Some(&(4, 4)), "{seen:?}");
            assert!(seen.windows(2).all(|w| w[0].0 <= w[1].0), "never goes backwards: {seen:?}");
        }
        let before = seen.lock().unwrap().len();
        stop.store(true, Ordering::Relaxed);
        unsafe {
            assert_eq!(sink.PreDeleteItem(0, None::<&IShellItem>).unwrap_err().code(), E_ABORT);
            assert_eq!(sink.UpdateProgress(0, 0).unwrap_err().code(), E_ABORT);
            assert_eq!(sink.PostDeleteItem(0, None::<&IShellItem>, S_OK, None::<&IShellItem>).unwrap_err().code(), E_ABORT);
        }
        assert_eq!(seen.lock().unwrap().len(), before, "nothing more is counted after the stop");
    }

    /// SF-031-A.1: deleting a folder makes the shell report its children too; only the batch's own items count.
    #[test]
    fn the_shell_sink_counts_only_the_batch_items_not_a_folders_children() {
        ensure_com();
        let root = std::env::temp_dir().join(format!(
            "rf-sink-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        let folder = root.join("folder");
        std::fs::create_dir_all(&folder).unwrap();
        let child = folder.join("child.txt");
        let other = root.join("other.txt");
        std::fs::write(&child, b"child").unwrap();
        std::fs::write(&other, b"other").unwrap();
        let wide_other = crate::wide::wide(other.as_os_str());
        let wide_child = crate::wide::wide(child.as_os_str());
        let child_item: IShellItem =
            unsafe { windows::Win32::UI::Shell::SHCreateItemFromParsingName(PCWSTR(wide_child.as_ptr()), None) }.expect("child item");
        let other_item: IShellItem =
            unsafe { windows::Win32::UI::Shell::SHCreateItemFromParsingName(PCWSTR(wide_other.as_ptr()), None) }.expect("batch item");
        let mut targets = HashSet::new();
        targets.insert(item_parsing_name(&other_item).expect("parsing name of the batch item"));
        let seen = Arc::new(std::sync::Mutex::new(Vec::<(usize, usize)>::new()));
        let s = seen.clone();
        let live = Live::new(Arc::new(move |d, t| s.lock().unwrap().push((d, t))), Arc::new(AtomicBool::new(false)), 2);
        let sink: IFileOperationProgressSink =
            BinSink { call: live.batch(0, 2), done: AtomicUsize::new(0), targets: Arc::new(targets) }.into();
        unsafe {
            sink.PostDeleteItem(0, &child_item, S_OK, None::<&IShellItem>).expect("a child of a deleted folder is ignored");
            assert_eq!(*seen.lock().unwrap(), vec![(0, 2)], "the child did not move the count");
            sink.PostDeleteItem(0, &other_item, S_OK, None::<&IShellItem>).expect("a batch item is counted");
        }
        assert_eq!(*seen.lock().unwrap(), vec![(0, 2), (1, 2)]);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// SF-031-A.1: a batch the sink aborted is a cancel, not a failure: no error, no one-by-one retry, no later batches.
    #[test]
    fn an_aborted_batch_stops_without_error_or_single_retry() {
        let found: Vec<usize> = (0..600).collect();
        let seen = Arc::new(std::sync::Mutex::new(Vec::<(usize, usize)>::new()));
        let s = seen.clone();
        let live = Live::new(Arc::new(move |d, t| s.lock().unwrap().push((d, t))), Arc::new(AtomicBool::new(false)), 600);
        let calls = std::cell::Cell::new(0usize);
        let r = delete_in_batches(
            &found,
            &mut |_, _| panic!("with a live link every report must go through it"),
            &|| false,
            Some(&live),
            |b: &[usize]| (0..b.len()).collect(),
            |_b: &[usize], call: Option<&BatchCall>| {
                calls.set(calls.get() + 1);
                call.expect("the batch gets its live call").report(100);
                Err(anyhow::Error::new(BatchAborted))
            },
        );
        assert!(r.is_ok(), "a cancel is not an error: {r:?}");
        assert_eq!(calls.get(), 1, "no single-item retry and no further batch");
        assert_eq!(*seen.lock().unwrap(), vec![(0, 600), (100, 600)]);
    }

    /// SF-031-A.1: progress ticks from the shell engine (one large folder takes long without a finished item) keep the wait
    /// alive past its inactivity limit.
    #[test]
    fn a_live_tick_resets_the_inactivity_limit_while_no_item_finishes() {
        let (tx, rx) = std::sync::mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let job_stop = stop.clone();
        let producer = std::thread::spawn(move || {
            for _ in 0..20 {
                std::thread::sleep(Duration::from_millis(40));
                if job_stop.load(Ordering::Relaxed) || tx.send(DeleteMsg::Progress(0, 10)).is_err() {
                    return;
                }
            }
            let _ = tx.send(DeleteMsg::Done(Ok(())));
        });
        let mut seen = Vec::new();
        let start = Instant::now();
        let r = wait_for_delete(
            &rx,
            &stop,
            &mut |d, t| seen.push((d, t)),
            &|| false,
            Duration::from_millis(500),
            Duration::from_millis(50),
        );
        assert!(r.is_ok(), "ticks kept the job alive: {r:?}");
        assert!(start.elapsed() >= Duration::from_millis(700), "waited for the whole tick stream: {:?}", start.elapsed());
        assert_eq!(seen.len(), 20);
        producer.join().unwrap();
    }

    #[path = "../../sf031_probe.rs"]
    mod sf031_probe;
}
