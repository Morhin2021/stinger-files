//! Drag files out of rustyfiles (to Explorer, the desktop, other apps — or back into
//! rustyfiles itself) with the standard shell data object and drag image.

use std::path::{Path, PathBuf};

use std::sync::atomic::{AtomicU32, Ordering};

use windows::Win32::Foundation::{COLORREF, DATA_S_SAMEFORMATETC, DV_E_FORMATETC, E_NOTIMPL, E_OUTOFMEMORY, HANDLE, HGLOBAL, HWND, LPARAM, LRESULT, OLE_E_ADVISENOTSUPPORTED, OLE_E_NOCONNECTION, POINT, S_OK, TRUE, WPARAM};
use windows::core::{w, BOOL, PCWSTR};
use windows::Win32::System::Com::{
    CoTaskMemFree, DATADIR_GET, DVASPECT_CONTENT, FORMATETC, IAdviseSink, IDataObject, IEnumFORMATETC, IEnumSTATDATA, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GLOBAL_ALLOC_FLAGS, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::System::Ole::{CLIPBOARD_FORMAT, CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE, OleDuplicateData};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentProcessId, GetCurrentThreadId};
use windows::Win32::UI::WindowsAndMessaging::{DefWindowProcW, DestroyWindow, EnumWindows, GWLP_USERDATA, GetClassNameW, GetWindowThreadProcessId, IsWindowVisible, SW_HIDE, ShowWindow, WM_PAINT, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{DROPFILES, IDragSourceHelper, ILFindLastID, SHCreateDataObject, SHCreateStdEnumFmtEtc, SHDoDragDrop, SHParseDisplayName};
use windows::Win32::Graphics::Gdi::{CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, ReleaseDC, SelectObject};
use windows::Win32::UI::Shell::{CLSID_DragDropHelper, SHDRAGIMAGE};

use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::fileops::Transfer;

pub(crate) struct Pidl(pub(crate) *mut ITEMIDLIST);
impl Drop for Pidl {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CoTaskMemFree(Some(self.0 as *const _)) }
        }
    }
}

pub(crate) fn parse(path: &Path) -> anyhow::Result<Pidl> {
    let w = crate::wide::shell_name(path);
    let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
    unsafe { SHParseDisplayName(PCWSTR(w.as_ptr()), None, &mut pidl, 0, None)? };
    Ok(Pidl(pidl))
}

/// Shell data object for items that share one parent folder.
///
/// The folder is bound once and each item is parsed by its name inside it. Parsing each full path from the desktop down
/// (`SHParseDisplayName`) took 1.5 ms an item: 30 s for 20,000 files (issue 674: 38,000 pictures froze the window for seconds and
/// the drag never began, the button was let go before it was ready). Where an item can't be parsed by its name (a shell namespace
/// that only knows full paths), its full path is parsed as before.
pub fn data_object(items: &[PathBuf]) -> anyhow::Result<IDataObject> {
    use windows::Win32::UI::Shell::{IShellFolder, SHGetDesktopFolder};
    anyhow::ensure!(!items.is_empty(), "no items");
    // A huge selection is served as a plain file list: the shell item list's per-item parse is what delayed the
    // drag (see `HDROP_PAST`).
    if items.len() > HDROP_PAST {
        return hdrop_object(items);
    }
    let parent = items[0].parent().ok_or_else(|| anyhow::anyhow!("no parent"))?;
    let folder = parse(parent)?;
    // Same-folder items only (child pidls are relative to `folder`).
    let items: Vec<&PathBuf> = items.iter().filter(|p| p.parent() == Some(parent)).collect();
    let shell_folder: Option<IShellFolder> = unsafe { SHGetDesktopFolder().and_then(|d| d.BindToObject(folder.0, None)).ok() };
    // (each kept whole: relative ones are the child itself, full ones give their last part)
    let mut kept: Vec<(Pidl, bool)> = Vec::with_capacity(items.len());
    for p in &items {
        let by_name = shell_folder.as_ref().zip(p.file_name()).and_then(|(sf, name)| {
            let w: Vec<u16> = name.to_string_lossy().encode_utf16().chain(Some(0)).collect();
            let mut child: *mut ITEMIDLIST = std::ptr::null_mut();
            unsafe { sf.ParseDisplayName(HWND::default(), None, PCWSTR(w.as_ptr()), None, &mut child, std::ptr::null_mut()) }.ok()?;
            (!child.is_null()).then_some(Pidl(child))
        });
        kept.push(match by_name {
            Some(c) => (c, true),
            None => (parse(p)?, false),
        });
    }
    let children: Vec<*const ITEMIDLIST> = kept.iter().map(|(p, relative)| if *relative { p.0 as *const _ } else { unsafe { ILFindLastID(p.0) as *const _ } }).collect();
    Ok(unsafe { SHCreateDataObject(Some(folder.0), Some(&children), None)? })
}

/// Above this many items the drag's data object is served as a plain file list (`CF_HDROP`) instead of a shell item
/// list (see [`data_object`]).
///
/// WHY (SF-007). The shell item list costs one `ParseDisplayName` per item: measured at about 25 µs, 50,000 items
/// took 1.27 s to parse (and would be ~11 s for 256,000), while building a file list is one block of memory. The
/// shell item list gives the shell's own drag picture and a few extra formats, which ordinary drags keep; a huge
/// drag trades those for beginning at once. The two remaining costs (this list is off the UI thread) and the
/// drop target's own read of it are written down in CUSTOMIZATIONS.md SF-007.
pub const HDROP_PAST: usize = 4096;

/// The drag data object that offers the selection as a plain `CF_HDROP` file list: no per-item shell parse, no
/// shell item list, no extra formats — but it begins as soon as the block is written.
///
/// A lightweight drag image ("DragImageBits") can be set on it through `IDragSourceHelper`
/// (see [`set_drag_image`]): a small bitmap naming the item count, built once, not per item.
#[windows::core::implement(IDataObject)]
struct HdropObject {
    hdrop: HGLOBAL,
    /// The "DragImageBits" block, as a raw `HGLOBAL` in a `usize` (kept `Send` for the COM object).
    drag_image: Mutex<Option<usize>>,
}

impl Drop for HdropObject {
    fn drop(&mut self) {
        if !self.hdrop.is_invalid() {
            let _ = unsafe { windows::Win32::Foundation::GlobalFree(Some(self.hdrop)) };
        }
        if let Some(h) = self.drag_image.lock().unwrap_or_else(|p| p.into_inner()).take() {
            let _ = unsafe { windows::Win32::Foundation::GlobalFree(Some(HGLOBAL(h as *mut _))) };
        }
    }
}

/// The file-list format [`HdropObject`] serves: a movable global block.
pub fn hdrop_format() -> FORMATETC {
    FORMATETC { cfFormat: CF_HDROP.0, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex: -1, tymed: TYMED_HGLOBAL.0 as u32 }
}

/// The "DragImageBits" format (what `IDragSourceHelper` writes the drag picture into).
fn drag_image_format() -> FORMATETC {
    let cf = unsafe { windows::Win32::System::DataExchange::RegisterClipboardFormatW(w!("DragImageBits")) };
    FORMATETC { cfFormat: cf as u16, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex: -1, tymed: TYMED_HGLOBAL.0 as u32 }
}

#[allow(non_snake_case)]
impl windows::Win32::System::Com::IDataObject_Impl for HdropObject_Impl {
    fn GetData(&self, pformatetcin: *const FORMATETC) -> windows_core::Result<STGMEDIUM> {
        let f = unsafe { *pformatetcin };
        let began = std::time::Instant::now();
        if std::env::var_os("RF_DND_DEBUG").is_some() {
            log::warn!("HdropObject GetData: cf={} aspect={} lindex={} tymed={:#x} image={}", f.cfFormat, f.dwAspect, f.lindex, f.tymed, self.drag_image.lock().unwrap_or_else(|p| p.into_inner()).is_some());
        }
        if f.cfFormat == CF_HDROP.0 && (f.tymed & TYMED_HGLOBAL.0 as u32) != 0 {
            // (a copy: the caller owns what it gets and frees it through ReleaseStgMedium; our block stays ours)
            let dup = unsafe { OleDuplicateData(HANDLE(self.hdrop.0), CF_HDROP, GLOBAL_ALLOC_FLAGS(0)) };
            if dup.is_invalid() {
                log::warn!("SF007 GetData CF_HDROP: OleDuplicateData failed");
                return Err(E_OUTOFMEMORY.into());
            }
            log::info!("SF007 GetData CF_HDROP: a copy in {:?}", began.elapsed());
            return Ok(STGMEDIUM { tymed: TYMED_HGLOBAL.0 as u32, u: STGMEDIUM_0 { hGlobal: HGLOBAL(dup.0) }, pUnkForRelease: core::mem::ManuallyDrop::new(None) });
        }
        // the drag picture, when one was set
        let want_image = drag_image_format().cfFormat;
        if f.cfFormat == want_image && (f.tymed & TYMED_HGLOBAL.0 as u32) != 0 {
            let held = self.drag_image.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(h) = *held {
                let dup = unsafe { OleDuplicateData(HANDLE(h as *mut _), CLIPBOARD_FORMAT(want_image), GLOBAL_ALLOC_FLAGS(0)) };
                if dup.is_invalid() {
                    return Err(E_OUTOFMEMORY.into());
                }
                return Ok(STGMEDIUM { tymed: TYMED_HGLOBAL.0 as u32, u: STGMEDIUM_0 { hGlobal: HGLOBAL(dup.0) }, pUnkForRelease: core::mem::ManuallyDrop::new(None) });
            }
        }
        if began.elapsed().as_millis() > 20 {
            log::warn!("SF007 GetData cf={} refused after {:?}", f.cfFormat, began.elapsed());
        }
        Err(DV_E_FORMATETC.into())
    }

    fn GetDataHere(&self, _pformatetc: *const FORMATETC, _pmedium: *mut STGMEDIUM) -> windows_core::Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn QueryGetData(&self, pformatetc: *const FORMATETC) -> windows_core::HRESULT {
        let f = unsafe { *pformatetc };
        let is_hdrop = f.cfFormat == CF_HDROP.0 && (f.tymed & TYMED_HGLOBAL.0 as u32) != 0;
        let is_image = f.cfFormat == drag_image_format().cfFormat
            && (f.tymed & TYMED_HGLOBAL.0 as u32) != 0
            && self.drag_image.lock().unwrap_or_else(|p| p.into_inner()).is_some();
        if is_hdrop || is_image { S_OK } else { DV_E_FORMATETC }
    }

    fn GetCanonicalFormatEtc(&self, _pformatectin: *const FORMATETC, pformatetcout: *mut FORMATETC) -> windows_core::HRESULT {
        unsafe { (*pformatetcout).ptd = std::ptr::null_mut() };
        DATA_S_SAMEFORMATETC
    }

    fn SetData(&self, pformatetc: *const FORMATETC, pmedium: *const STGMEDIUM, _frelease: BOOL) -> windows_core::Result<()> {
        let f = unsafe { *pformatetc };
        if f.cfFormat != drag_image_format().cfFormat {
            return Err(E_NOTIMPL.into());
        }
        let m = unsafe { &*pmedium };
        if (m.tymed & TYMED_HGLOBAL.0 as u32) == 0 {
            return Err(DV_E_FORMATETC.into());
        }
        // keep our own copy of the block the helper built
        let dup = unsafe { OleDuplicateData(HANDLE(m.u.hGlobal.0), CLIPBOARD_FORMAT(f.cfFormat), GLOBAL_ALLOC_FLAGS(0)) };
        if dup.is_invalid() {
            return Err(E_OUTOFMEMORY.into());
        }
        let mut held = self.drag_image.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(old) = held.replace(dup.0 as usize) {
            let _ = unsafe { windows::Win32::Foundation::GlobalFree(Some(HGLOBAL(old as *mut _))) };
        }
        Ok(())
    }

    fn EnumFormatEtc(&self, dwdirection: u32) -> windows_core::Result<IEnumFORMATETC> {
        if dwdirection != DATADIR_GET.0 as u32 {
            return Err(E_NOTIMPL.into());
        }
        let mut formats = vec![hdrop_format()];
        if self.drag_image.lock().unwrap_or_else(|p| p.into_inner()).is_some() {
            formats.push(drag_image_format());
        }
        unsafe { SHCreateStdEnumFmtEtc(&formats) }
    }

    fn DAdvise(&self, _pformatetc: *const FORMATETC, _advf: u32, _padvsink: windows_core::Ref<IAdviseSink>) -> windows_core::Result<u32> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn DUnadvise(&self, _dwconnection: u32) -> windows_core::Result<()> {
        Err(OLE_E_NOCONNECTION.into())
    }

    fn EnumDAdvise(&self) -> windows_core::Result<IEnumSTATDATA> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }
}

/// Gives a large-selection [`HdropObject`] a lightweight drag picture: a small bitmap that names the item
/// count, built once (not one image per item). Uses the shell's own `IDragSourceHelper`, which converts the
/// bitmap into the "DragImageBits" block and hands it to the data object through `SetData`.
///
/// WHY (SF-007/SF-008). A plain `CF_HDROP` drag (the fast path for huge selections) has no shell item list, so
/// the shell shows no drag picture at all: a 256,000-item drag looked like nothing was happening. The helper
/// gives it the pointer picture back without the per-item cost the shell item list would.
pub fn set_drag_image(data: &IDataObject, item_count: usize) {
    unsafe {
        let helper: windows_core::Result<IDragSourceHelper> = windows::Win32::System::Com::CoCreateInstance(&CLSID_DragDropHelper, None, windows::Win32::System::Com::CLSCTX_ALL);
        let Ok(helper) = helper else {
            log::warn!("drag: no drag picture helper");
            return;
        };
        // the bitmap: 140x44, the count in the middle
        let (width, height) = (140i32, 44i32);
        let hdc_screen = windows::Win32::Graphics::Gdi::GetDC(None);
        let hdc_mem = CreateCompatibleDC(Some(hdc_screen));
        let hbmp = CreateCompatibleBitmap(hdc_screen, width, height);
        let old = SelectObject(hdc_mem, hbmp.into());
        let brush = windows::Win32::Graphics::Gdi::CreateSolidBrush(windows::Win32::Foundation::COLORREF(0xFFFFFF));
        let rect = windows::Win32::Foundation::RECT { left: 0, top: 0, right: width, bottom: height };
        windows::Win32::Graphics::Gdi::FillRect(hdc_mem, &rect, brush);
        let _ = DeleteObject(brush.into());
        let text: Vec<u16> = format!("{item_count} items").encode_utf16().chain(Some(0)).collect();
        windows::Win32::Graphics::Gdi::SetBkMode(hdc_mem, windows::Win32::Graphics::Gdi::TRANSPARENT);
        windows::Win32::Graphics::Gdi::SetTextColor(hdc_mem, windows::Win32::Foundation::COLORREF(0x000000));
        let _ = windows::Win32::Graphics::Gdi::TextOutW(hdc_mem, 12, 12, &text);
        SelectObject(hdc_mem, old);
        let _ = DeleteDC(hdc_mem);
        let _ = ReleaseDC(None, hdc_screen);

        let shdi = SHDRAGIMAGE {
            sizeDragImage: windows::Win32::Foundation::SIZE { cx: width, cy: height },
            ptOffset: windows::Win32::Foundation::POINT { x: width / 2, y: height / 2 },
            hbmpDragImage: hbmp,
            crColorKey: windows::Win32::Foundation::COLORREF(0xFFFFFF),
        };
        // (the helper copies the bitmap into the "DragImageBits" block and calls our `SetData`)
        if let Err(e) = helper.InitializeFromBitmap(&shdi, data) {
            log::warn!("drag: the drag picture could not be set: {e}");
        }
        let _ = DeleteObject(hbmp.into());
    }
}

/// [`data_object`] for a large selection: a movable `CF_HDROP` block (`DROPFILES` header, the paths wide and
/// double-NUL-terminated) served by [`HdropObject`].
fn hdrop_object(items: &[PathBuf]) -> anyhow::Result<IDataObject> {
    let header = DROPFILES { pFiles: std::mem::size_of::<DROPFILES>() as u32, pt: POINT::default(), fNC: false.into(), fWide: true.into() };
    let mut bytes = Vec::with_capacity(std::mem::size_of::<DROPFILES>() + items.iter().map(|p| (p.as_os_str().len() + 1) * 2).sum::<usize>() + 2);
    bytes.extend_from_slice(unsafe { std::slice::from_raw_parts(&header as *const _ as *const u8, std::mem::size_of::<DROPFILES>()) });
    for p in items {
        for c in crate::wide::wide(p) {
            bytes.extend_from_slice(&c.to_le_bytes());
        }
    }
    bytes.extend_from_slice(&[0, 0]);
    let hdrop = unsafe {
        let h = GlobalAlloc(GMEM_MOVEABLE, bytes.len())?;
        let dst = GlobalLock(h) as *mut u8;
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len());
        let _ = GlobalUnlock(h);
        h
    };
    Ok(HdropObject { hdrop, drag_image: Mutex::new(None) }.into())
}

/// Every path of a `CF_HDROP` list, in one pass over its `DROPFILES` block.
///
/// `DragQueryFileW` walks the list from the beginning for every index, so reading N items costs
/// O(N²) inside Windows: a drag of 256,000 folders took 17 minutes that way, while one pass takes
/// milliseconds. This is the reader for our own drops and for the clipboard. `None` means the block
/// is not one we can read here (an ANSI list, a medium that does not lock): callers then fall back
/// to [`DragQueryFileW`](windows::Win32::UI::Shell::DragQueryFileW), which converts as Windows does.
///
/// # Safety
/// `hdrop` must come from a `CF_HDROP` medium (or a clipboard handle of that format) that is still alive.
pub unsafe fn hdrop_paths(hdrop: windows::Win32::UI::Shell::HDROP) -> Option<Vec<PathBuf>> {
    let h = HGLOBAL(hdrop.0);
    let size = GlobalSize(h);
    let header_len = std::mem::size_of::<DROPFILES>();
    if size < header_len as usize {
        return None;
    }
    let base = GlobalLock(h) as *const u8;
    if base.is_null() {
        return None;
    }
    let out = (|| {
        let header = std::ptr::read_unaligned(base as *const DROPFILES);
        if !header.fWide.as_bool() {
            return None;
        }
        let start = header.pFiles as usize;
        if start >= size as usize {
            return None;
        }
        let body = base.add(start);
        let units = (size as usize - start) / 2;
        if (body as usize) % std::mem::align_of::<u16>() != 0 {
            return None;
        }
        // the block is NUL-separated, double-NUL-terminated
        let units = std::slice::from_raw_parts(body as *const u16, units);
        let mut out = Vec::new();
        let mut at = 0;
        while at < units.len() {
            let len = units[at..].iter().position(|&c| c == 0)?;
            if len == 0 {
                return Some(out);
            }
            out.push(PathBuf::from(String::from_utf16_lossy(&units[at..at + len])));
            at += len + 1;
        }
        // no double NUL: the block is truncated, let Windows have its say
        None
    })();
    let _ = GlobalUnlock(h);
    out
}

/// Runs a modal OLE drag on the calling thread (must be the drag thread, see `sta::run_drag`).
/// `ui_thread` is the id of the thread that owns the window where the drag started; its input
/// state is attached so this thread can take mouse capture while the button is still down.
pub fn drag_out(owner: HWND, ui_thread: u32, items: &[PathBuf]) -> anyhow::Result<DROPEFFECT> {
    drag_out_allowing(owner, ui_thread, items, DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK)
}

/// [`drag_out`] for files that must not be MOVED by the target: a copy or a link only (the Start panel's recommended files and the
/// copies of its apps' shortcuts). The target still decides between the two by its own rules.
pub fn drag_out_copy_only(owner: HWND, ui_thread: u32, items: &[PathBuf]) -> anyhow::Result<DROPEFFECT> {
    // The allowed-effects mask binds the OLE targets of other programs, but our own windows take a drop as a plain list of paths and ask
    // `default_transfer`, which moves on the same drive. So the paths are also remembered here, and `default_transfer` copies them.
    mark_copy_only(items, DRAG_LIMIT);
    let r = drag_out_allowing(owner, ui_thread, items, DROPEFFECT_COPY | DROPEFFECT_LINK);
    // (the drop is handled a moment after the loop ends: the paths stay marked for that, then they are let go)
    mark_copy_only(items, AFTER_DRAG);
    r
}

/// How long a copy-only drag may last before its paths stop being marked (a drag that never returns must not mark them for good).
const DRAG_LIMIT: Duration = Duration::from_secs(600);
/// How long the paths stay marked after the drag's loop has ended.
const AFTER_DRAG: Duration = Duration::from_secs(5);

/// Paths of drags that must never be moved, each with the time its mark ends.
static COPY_ONLY: Mutex<Vec<(String, Instant)>> = Mutex::new(Vec::new());

fn key(p: &Path) -> String {
    p.to_string_lossy().to_lowercase()
}

/// Marks `items` as the subject of a copy-only drag for `for_how_long` (replacing an earlier mark of the same path).
pub fn mark_copy_only(items: &[PathBuf], for_how_long: Duration) {
    let now = Instant::now();
    let Ok(mut marks) = COPY_ONLY.lock() else { return };
    marks.retain(|(_, until)| *until > now);
    for p in items {
        let k = key(p);
        marks.retain(|(m, _)| *m != k);
        marks.push((k, now + for_how_long));
    }
}

/// Whether every one of `sources` belongs to a copy-only drag that is going on or has just ended at `now`.
fn copy_only_at(sources: &[PathBuf], now: Instant) -> bool {
    let Ok(marks) = COPY_ONLY.lock() else { return false };
    !sources.is_empty() && sources.iter().all(|s| marks.iter().any(|(m, until)| *until > now && *m == key(s)))
}

fn drag_out_allowing(owner: HWND, ui_thread: u32, items: &[PathBuf], allowed: DROPEFFECT) -> anyhow::Result<DROPEFFECT> {
    let data = data_object(items)?;
    // A shell item list brings its own drag picture; the plain file list (a huge selection) does not, so it is
    // given a small one that names the count (SF-007/SF-008). Built once, whatever the item count.
    // (RF_DND_NO_IMAGE / RF_DND_NO_PICTURE switch each off: a diagnosis switch for a drag that never reached the target)
    if items.len() > HDROP_PAST && std::env::var_os("RF_DND_NO_IMAGE").is_none() {
        set_drag_image(&data, items.len());
    }
    // The shell's drop-target helper cannot show a picture for a bare CF_HDROP object (it gives DragEnter
    // DV_E_FORMATETC, measured with `dragimage_probe --huge`), so a large drag carries its own small topmost
    // window that follows the pointer: the indicator the user asked for, over our windows and any other (SF-007).
    let mut picture = if items.len() > HDROP_PAST && std::env::var_os("RF_DND_NO_PICTURE").is_none() {
        DragPicture::show(items.len())
    } else {
        None
    };
    let has_picture = picture.is_some();
    let waiter = picture.as_mut().map(DragPicture::follow_pointer);
    let waited = asked_ms_ago();
    unsafe {
        // The button may already be up (very short drags) — don't start a drag then.
        let down = |vk: i32| (GetAsyncKeyState(vk) as u16 & 0x8000) != 0;
        if !down(VK_LBUTTON.0 as i32) && !down(VK_RBUTTON.0 as i32) {
            log::warn!("drag: not begun, the button was up again {} after the drag was asked for", ms(waited));
            return Ok(DROPEFFECT(0));
        }
        if waited.is_some_and(|w| w >= 200) {
            log::warn!("drag: begins {} after it was asked for", ms(waited));
        }
        let me = GetCurrentThreadId();
        let attached = ui_thread != 0 && AttachThreadInput(me, ui_thread, true).as_bool();
        buttons_into_key_state();
        let serial = DRAGS.fetch_add(1, Ordering::SeqCst) + 1;
        DRAGGING.store(true, Ordering::SeqCst);
        let began = Instant::now();
        log::info!("SF007 drag: SHDoDragDrop with {} items, picture {}", items.len(), has_picture);
        let r = SHDoDragDrop(Some(owner), &data, None, allowed);
        DRAGGING.store(false, Ordering::SeqCst);
        drop(waiter);
        picture = None;
        // (a drag that Windows ends at once never showed: it took the button for up, or could not take the mouse)
        let took = began.elapsed().as_millis();
        if took < 60 {
            log::warn!("drag: Windows ended it after {took} ms ({r:?}); the thread's input was {}", if attached { "joined to the window's" } else { "NOT joined to the window's" });
        } else {
            log::info!("SF007 drag: the OLE loop ran {took} ms, result {r:?}");
        }
        if attached {
            let _ = AttachThreadInput(me, ui_thread, false);
        }
        put_away_drag_images(serial);
        Ok(r?)
    }
}

/// A small topmost window that names how many items a large drag carries and follows the pointer. The shell's
/// own drag picture needs a shell item list (a bare `CF_HDROP` object is refused by its drop-target helper), and
/// building one for 256,000 items is what made the drag cost gigabytes (SF-008). This is one window, one bitmap of
/// text: it costs the same at 10 items as at 256,000.
struct DragPicture {
    hwnd: HWND,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    mover: Option<std::thread::JoinHandle<()>>,
}

impl DragPicture {
    const W: i32 = 140;
    const H: i32 = 44;

    fn show(count: usize) -> Option<Self> {
        unsafe extern "system" fn paint(hwnd: HWND, msg: u32, wp: windows::Win32::Foundation::WPARAM, lp: LPARAM) -> windows::Win32::Foundation::LRESULT {
            use windows::Win32::Graphics::Gdi::{BeginPaint, CreateSolidBrush, EndPaint, FillRect, SetBkMode, SetTextColor, TextOutW, TRANSPARENT};
            unsafe {
                if msg == WM_PAINT {
                    let mut ps = std::mem::zeroed();
                    let hdc = BeginPaint(hwnd, &mut ps);
                    let brush = CreateSolidBrush(COLORREF(0x00202020));
                    let mut r = windows::Win32::Foundation::RECT { left: 0, top: 0, right: DragPicture::W, bottom: DragPicture::H };
                    FillRect(hdc, &r, brush);
                    let _ = DeleteObject(brush.into());
                    let _ = SetBkMode(hdc, TRANSPARENT);
                    let _ = SetTextColor(hdc, COLORREF(0x00FFFFFF));
                    let n = windows::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(hwnd, GWLP_USERDATA) as usize;
                    let text: Vec<u16> = format!("{n}").encode_utf16().collect();
                    let _ = TextOutW(hdc, 14, 13, &text);
                    let _ = EndPaint(hwnd, &ps);
                    let _ = r;
                    return windows::Win32::Foundation::LRESULT(0);
                }
            }
            unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
        }
        unsafe {
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| {
                let hinst = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).unwrap_or_default();
                let wc = windows::Win32::UI::WindowsAndMessaging::WNDCLASSW {
                    lpfnWndProc: Some(paint),
                    hInstance: hinst.into(),
                    lpszClassName: w!("rustyfiles.DragPicture"),
                    ..Default::default()
                };
                windows::Win32::UI::WindowsAndMessaging::RegisterClassW(&wc);
            });
            let hinst = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).ok()?;
            let hwnd = windows::Win32::UI::WindowsAndMessaging::CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_TOPMOST,
                w!("rustyfiles.DragPicture"),
                w!(""),
                WS_POPUP,
                0,
                0,
                Self::W,
                Self::H,
                None,
                None,
                Some(hinst.into()),
                None,
            )
            .ok()?;
            windows::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(hwnd, GWLP_USERDATA, count as isize);
            Some(Self { hwnd, stop: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)), mover: None })
        }
    }

    fn follow_pointer(&mut self) -> DragPictureWaiter {
        let stop = self.stop.clone();
        let hwnd = self.hwnd.0 as isize;
        let (w, h) = (Self::W, Self::H);
        self.mover = Some(std::thread::spawn(move || {
            use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, SetWindowPos, HWND_TOPMOST, SWP_NOACTIVATE, SWP_SHOWWINDOW};
            let mut shown = false;
            while !stop.load(Ordering::Relaxed) {
                let mut p = POINT::default();
                if unsafe { GetCursorPos(&mut p) }.is_ok() {
                    let flags = if shown { SWP_NOACTIVATE } else { SWP_NOACTIVATE | SWP_SHOWWINDOW };
                    let _ = unsafe { SetWindowPos(HWND(hwnd as *mut _), Some(HWND_TOPMOST), p.x + 16, p.y + 16, w, h, flags) };
                    shown = true;
                }
                std::thread::sleep(Duration::from_millis(16));
            }
        }));
        DragPictureWaiter(self)
    }
}

struct DragPictureWaiter<'a>(&'a mut DragPicture);

impl Drop for DragPictureWaiter<'_> {
    fn drop(&mut self) {
        self.0.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.0.mover.take() {
            let _ = t.join();
        }
    }
}

impl Drop for DragPicture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.mover.take() {
            let _ = t.join();
        }
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(self.hwnd);
        }
    }
}

/// Writes the mouse buttons and Ctrl, Shift and Alt, as they are held right now, into this thread's key state.
///
/// WHY. Windows' drag loop, and the shell's drag source that tells it when to drop, read the buttons from the key state of the
/// calling thread's input queue (`GetKeyState`), not from the buttons themselves. Our drags run on a thread of their own, joined to
/// the window's input just before (`AttachThreadInput`), and Windows' documentation says of that call: "key state, which can be
/// ascertained by calls to the GetKeyState or GetKeyboardState function, is reset after a call to AttachThreadInput". A loop that
/// finds no button down drops at once, where the drag began, which looks like a drag that never started (issue 1067: "roughly 1
/// out of every 5 attempts"). So what is really held is written back after the join. Tried with a real mouse on 2026-12-04: the
/// log line below came at the start of each of 26 drags (the left button read "up" while it was held), and none of those drags
/// was lost or ended at once.
/// Whether the line about a wrong key state was written in this run already.
static SAID_KEY_STATE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn buttons_into_key_state() {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyboardState, SetKeyboardState, VK_CONTROL, VK_MENU, VK_SHIFT};
    let mut state = [0u8; 256];
    unsafe {
        if GetKeyboardState(&mut state).is_err() {
            return;
        }
        for vk in [VK_LBUTTON.0, VK_RBUTTON.0, VK_CONTROL.0, VK_SHIFT.0, VK_MENU.0] {
            let held = (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0;
            let was = state[vk as usize] & 0x80 != 0;
            // (said once a run: on the first PC it was tried on with a real mouse, 2026-12-04, the left button read "up" at the
            // start of every one of 26 drags, so this is the rule after the join, not an accident worth a line each time)
            if held != was && !SAID_KEY_STATE.swap(true, Ordering::Relaxed) {
                log::warn!("drag: the key state of the drag's thread had key {vk:#04x} {} while it is {} (written back; said once a run)", if was { "down" } else { "up" }, if held { "down" } else { "up" });
            }
            state[vk as usize] = (state[vk as usize] & !0x80) | if held { 0x80 } else { 0 };
        }
        let _ = SetKeyboardState(&state);
    }
}

/// When the window last asked for a drag (`drag_asked`), for the log of a drag that did not begin.
static ASKED: Mutex<Option<Instant>> = Mutex::new(None);

/// Called on the window's thread at the moment a press has become a drag, before the drag is handed to the drag thread.
///
/// WHY (issue 1067: "starting a drag intermittently fails, roughly 1 out of every 5 attempts", still there after three changes that
/// were each made by reasoning: a thread of its own for drags, pointer messages kept while a task runs, the first move followed
/// outside the list). Nothing said where a drag was lost. Now each way it can be lost between here and Windows' own drag loop
/// writes one line to the log: the drag thread still busy with the drag before, the button up again when its turn came, a late
/// start, a drag Windows ended at once.
pub fn drag_asked() {
    if DRAGGING.load(Ordering::SeqCst) {
        log::warn!("drag: asked for while the drag before it has not ended: it waits for that one");
    }
    *ASKED.lock().unwrap_or_else(|p| p.into_inner()) = Some(Instant::now());
}

fn asked_ms_ago() -> Option<u128> {
    ASKED.lock().unwrap_or_else(|p| p.into_inner()).take().map(|t| t.elapsed().as_millis())
}

fn ms(waited: Option<u128>) -> String {
    waited.map_or_else(|| "an unknown time".to_string(), |w| format!("{w} ms"))
}

/// The drags started so far (each one's number lets a late clean-up see that a newer drag has begun meanwhile).
static DRAGS: AtomicU32 = AtomicU32::new(0);
/// A drag of ours is running now (its picture belongs on the screen).
static DRAGGING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether a drag of ours is running now (a drop on our own window then comes from us).
pub fn our_drag_running() -> bool {
    DRAGGING.load(Ordering::SeqCst)
}

/// Hides a drag picture left on the screen when no drag of ours runs: the app calls it on a click in its windows and when one comes to
/// the front. Issue 80: switching windows with Alt+Tab in the middle of a drag (into a browser) could leave the picture after every
/// clean-up at the drag's end, until rustyfiles was restarted; now the next click or the next time rustyfiles is in front puts it away.
pub fn sweep_drag_images() {
    if !DRAGGING.load(Ordering::SeqCst) {
        let n = hide_drag_images();
        if n > 0 {
            log::info!("dnd: hid {n} drag picture(s) left on the screen after a drag");
        }
    }
}

/// The picture that follows the pointer in a drag is a window of the shell's (class `SysDragImage`), made in the process that started
/// the drag; the drop target under the pointer is the one that hides it when the drag leaves it or ends. When a target never does
/// (a drag cancelled with Esc over some programs), the picture stays on the screen: here it stayed until rustyfiles was closed, since the
/// thread that owns it lives as long as the program (a Discord report, 2026-11-22: a folder's picture "floats in and is irremovable").
/// So once our drag has ended, any such window of this process still on the screen is hidden: now, and again a moment later (the shell
/// may still be finishing its own animation), unless another drag has begun by then.
fn put_away_drag_images(serial: u32) {
    hide_drag_images();
    // (again a moment later, and later still: after a switch of windows mid-drag the shell may show the picture again once the drop
    // has been handled, issue 80)
    std::thread::spawn(move || {
        for wait in [600u64, 1400, 3000] {
            std::thread::sleep(Duration::from_millis(wait));
            if DRAGS.load(Ordering::SeqCst) != serial || DRAGGING.load(Ordering::SeqCst) {
                return;
            }
            let n = hide_drag_images();
            if n > 0 {
                log::info!("dnd: hid {n} drag picture(s) still on the screen {wait} ms into the clean-up");
            }
        }
    });
}

/// Hides the visible drag pictures (`SysDragImage` windows) of this process; returns how many it hid.
pub fn hide_drag_images() -> usize {
    unsafe extern "system" fn each(hwnd: HWND, lp: LPARAM) -> BOOL {
        unsafe {
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid == GetCurrentProcessId() && IsWindowVisible(hwnd).as_bool() {
                let mut buf = [0u16; 32];
                let n = GetClassNameW(hwnd, &mut buf) as usize;
                if String::from_utf16_lossy(&buf[..n]) == "SysDragImage" {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                    *(lp.0 as *mut usize) += 1;
                }
            }
        }
        TRUE
    }
    let mut hidden = 0usize;
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut hidden as *mut usize as isize));
    }
    hidden
}

/// Explorer's default for a plain drag: same volume → move, otherwise copy.
/// Ctrl forces copy, Shift forces move.
/// What a drag without Ctrl or Shift does (Settings › Files and folders; issue 466: "Choose if a mouse file drag does a move or a copy").
/// 0: as Windows does (a move on the same drive, else a copy), 1: always a move, 2: always a copy. Ctrl and Shift still decide.
static PLAIN_DRAG: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Sets [`PLAIN_DRAG`] (from the settings).
pub fn set_plain_drag(kind: u8) {
    PLAIN_DRAG.store(kind.min(2), std::sync::atomic::Ordering::Relaxed);
}

pub fn default_transfer(sources: &[PathBuf], dest_dir: &Path, ctrl: bool, shift: bool) -> Transfer {
    transfer_with(sources, dest_dir, ctrl, shift, PLAIN_DRAG.load(std::sync::atomic::Ordering::Relaxed))
}

/// [`default_transfer`] with the plain-drag setting given (`plain`, see [`PLAIN_DRAG`]).
fn transfer_with(sources: &[PathBuf], dest_dir: &Path, ctrl: bool, shift: bool, plain: u8) -> Transfer {
    // (a drag that was started copy-only, the Start panel's recommended files, is copied by our own windows as well: not even Shift moves it)
    if copy_only_at(sources, Instant::now()) {
        return Transfer::Copy;
    }
    if ctrl {
        return Transfer::Copy;
    }
    if shift {
        return Transfer::Move;
    }
    match plain {
        1 => return Transfer::Move,
        2 => return Transfer::Copy,
        _ => {}
    }
    let vol = |p: &Path| p.components().next().map(|c| c.as_os_str().to_string_lossy().to_lowercase());
    match sources.first() {
        Some(s) if vol(s) == vol(dest_dir) => Transfer::Move,
        _ => Transfer::Copy,
    }
}

/// True when dropping `sources` into `dest_dir` makes no sense (onto itself or its own child, or a move into the folder they are in).
pub fn is_invalid_drop(sources: &[PathBuf], dest_dir: &Path) -> bool {
    is_invalid_drop_as(sources, dest_dir, Transfer::Move)
}

/// [`is_invalid_drop`] for a drop that is known to be a `kind`: a COPY into the folder the items are in makes "x - Copy" beside them,
/// as in Explorer (issue 219: Ctrl and a drop in the same folder did nothing).
///
/// WHY the answer is remembered. A drop target asks this on every frame the pointer is over it, and the answer can only change when the
/// pointer moves to another target; walking the whole selection each time is what made hovering with a huge selection freeze the window
/// (SF-007: 256,000 sources, ~768,000 objects). So the last answer of the drag that is running is kept (keyed by the drag's number, the
/// selection's size, the target and the kind) and reused while the pointer stays on one target. Only our own drags are cached: a drag
/// from another program may hand a different list under the same pointer without our knowing it began.
struct DropVerdict {
    drag: u32,
    len: usize,
    dest: PathBuf,
    kind: Transfer,
    invalid: bool,
}
static DROP_VERDICT: Mutex<Option<DropVerdict>> = Mutex::new(None);

pub fn is_invalid_drop_as(sources: &[PathBuf], dest_dir: &Path, kind: Transfer) -> bool {
    let cacheable = DRAGGING.load(Ordering::SeqCst);
    let drag = DRAGS.load(Ordering::SeqCst);
    if cacheable {
        if let Ok(v) = DROP_VERDICT.lock() {
            if let Some(v) = v.as_ref() {
                if v.drag == drag && v.len == sources.len() && v.kind == kind && v.dest.as_path() == dest_dir {
                    return v.invalid;
                }
            }
        }
    }
    let invalid = sources.iter().any(|s| dest_dir == s || dest_dir.starts_with(s))
        || (kind == Transfer::Move && sources.iter().all(|s| s.parent() == Some(dest_dir)));
    if cacheable {
        if let Ok(mut v) = DROP_VERDICT.lock() {
            *v = Some(DropVerdict { drag, len: sources.len(), dest: dest_dir.to_path_buf(), kind, invalid });
        }
    }
    invalid
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The verdict cache and `DRAGGING`/`DRAGS` are process-wide; the tests that touch them take
    /// this lock so they do not run over each other.
    static SERIAL: Mutex<()> = Mutex::new(());

    #[test]
    fn transfer_rules() {
        let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let src = vec![PathBuf::from(r"C:\a\x.txt")];
        assert_eq!(default_transfer(&src, Path::new(r"C:\b"), false, false), Transfer::Move);
        assert_eq!(default_transfer(&src, Path::new(r"D:\b"), false, false), Transfer::Copy);
        assert_eq!(default_transfer(&src, Path::new(r"D:\b"), false, true), Transfer::Move);
        assert_eq!(default_transfer(&src, Path::new(r"C:\b"), true, false), Transfer::Copy);
        // the setting for a plain drag (issue 466); Ctrl and Shift still win
        assert_eq!(transfer_with(&src, Path::new(r"C:"), false, false, 2), Transfer::Copy);
        assert_eq!(transfer_with(&src, Path::new(r"C:"), false, true, 2), Transfer::Move);
        assert_eq!(transfer_with(&src, Path::new(r"D:"), false, false, 1), Transfer::Move);
        assert_eq!(transfer_with(&src, Path::new(r"D:"), true, false, 1), Transfer::Copy);
        assert_eq!(transfer_with(&src, Path::new(r"D:"), false, false, 0), Transfer::Copy);
        assert!(is_invalid_drop(&src, Path::new(r"C:\a")));
        assert!(is_invalid_drop(&[PathBuf::from(r"C:\a")], Path::new(r"C:\a\sub")));
        assert!(!is_invalid_drop(&src, Path::new(r"C:\b")));
        // a copy into the items' own folder is a duplicate; a folder still cannot go into itself or its own child
        assert!(!is_invalid_drop_as(&src, Path::new(r"C:\a"), Transfer::Copy));
        assert!(is_invalid_drop_as(&[PathBuf::from(r"C:\a")], Path::new(r"C:\a"), Transfer::Copy));
        assert!(is_invalid_drop_as(&[PathBuf::from(r"C:\a")], Path::new(r"C:\a\sub"), Transfer::Copy));
    }

    #[test]
    fn a_verdict_is_reused_while_our_own_drag_stays_on_one_target() {
        let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        // (the answer is only remembered while a drag of ours runs; the same target and size give the first answer back)
        DRAGGING.store(true, Ordering::SeqCst);
        let a = vec![PathBuf::from(r"C:\a\x.txt"), PathBuf::from(r"C:\a\sub")];
        let b = vec![PathBuf::from(r"C:\a\y.txt"), PathBuf::from(r"C:\a\sub")];
        assert!(!is_invalid_drop(&a, Path::new(r"C:\b")));
        assert!(!is_invalid_drop(&b, Path::new(r"C:\b")));
        assert!(is_invalid_drop(&a, Path::new(r"C:\a")));
        assert!(is_invalid_drop(&a, Path::new(r"C:\a\sub")));
        DRAGGING.store(false, Ordering::SeqCst);
    }

    #[test]
    fn the_verdict_cache_is_keyed_to_the_drag_number() {
        // SF-007: the remembered answer belongs to one drag. The next drag gets a new number, so a
        // verdict left from the last one is never handed back (a drag from another program, or a new
        // selection, must be judged afresh).
        let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        DRAGGING.store(true, Ordering::SeqCst);
        let a = vec![PathBuf::from(r"C:\a\x.txt")];
        assert!(is_invalid_drop_as(&a, Path::new(r"C:\a"), Transfer::Move), "a drop onto the item's own folder is invalid");
        let drag = DRAGS.load(Ordering::SeqCst);
        // the next drag:
        DRAGS.store(drag + 1, Ordering::SeqCst);
        // poison the cache with a wrong answer for the *previous* drag number
        *DROP_VERDICT.lock().unwrap() = Some(DropVerdict { drag, len: 1, dest: PathBuf::from(r"C:\a"), kind: Transfer::Move, invalid: false });
        assert!(is_invalid_drop_as(&a, Path::new(r"C:\a"), Transfer::Move), "the new drag computes afresh, not from the old number");
        DRAGGING.store(false, Ordering::SeqCst);
        *DROP_VERDICT.lock().unwrap() = None;
    }

    #[test]
    fn a_large_selection_is_dragged_as_a_file_list_with_every_path() {
        // (the fast path itself: a CF_HDROP block that names every item, read back as a drop target reads it)
        use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};
        crate::shell::ensure_com();
        let dir = std::env::temp_dir();
        let items: Vec<PathBuf> = (0..8).map(|i| dir.join(format!("stinger-drag-test-{i}.txt"))).collect();
        let obj = hdrop_object(&items).expect("a file list can be made");
        let m = unsafe { obj.GetData(&hdrop_format()) }.expect("it serves CF_HDROP");
        unsafe {
            let h = HDROP(m.u.hGlobal.0);
            assert_eq!(DragQueryFileW(h, u32::MAX, None) as usize, items.len());
            let mut buf = [0u16; 260];
            for (i, p) in items.iter().enumerate() {
                let len = DragQueryFileW(h, i as u32, Some(&mut buf)) as usize;
                assert_eq!(Path::new(&String::from_utf16_lossy(&buf[..len])), p.as_path());
            }
            assert_eq!(super::hdrop_paths(h).as_deref(), Some(items.as_slice()), "one pass over the block reads the same list");
        }
        drop(m);
    }

    #[test]
    fn the_one_pass_reader_handles_unicode_empty_and_broken_lists() {
        use windows::Win32::UI::Shell::HDROP;
        crate::shell::ensure_com();
        let dir = std::env::temp_dir();
        let items = vec![dir.join("Şişli-東京.txt"), dir.join("a b c.txt"), dir.join("plain.txt")];
        let m = unsafe { hdrop_object(&items).unwrap().GetData(&hdrop_format()) }.unwrap();
        unsafe {
            assert_eq!(super::hdrop_paths(HDROP(m.u.hGlobal.0)).as_deref(), Some(items.as_slice()));
        }
        drop(m);

        // an empty selection is an empty list, not a failure
        let m = unsafe { hdrop_object(&[]).unwrap().GetData(&hdrop_format()) }.unwrap();
        unsafe {
            assert_eq!(super::hdrop_paths(HDROP(m.u.hGlobal.0)).as_deref(), Some(&[][..]));
        }
        drop(m);

        // a block that is not a wide file list is refused, so the caller falls back to Windows instead of guessing
        let header = DROPFILES { pFiles: 9999, pt: POINT::default(), fNC: false.into(), fWide: true.into() };
        let block = unsafe { std::slice::from_raw_parts(&header as *const _ as *const u8, std::mem::size_of::<DROPFILES>()) };
        let h = unsafe {
            let h = GlobalAlloc(GMEM_MOVEABLE, block.len()).unwrap();
            let dst = GlobalLock(h) as *mut u8;
            std::ptr::copy_nonoverlapping(block.as_ptr(), dst, block.len());
            let _ = GlobalUnlock(h);
            h
        };
        unsafe {
            assert_eq!(super::hdrop_paths(HDROP(h.0)), None);
            let _ = windows::Win32::Foundation::GlobalFree(Some(h));
        }
    }


    #[test]
    fn a_file_dragged_copy_only_is_copied_by_our_own_windows_even_on_the_same_drive() {
        let mine = PathBuf::from("C:/rf-copy-only-test/mine.txt");
        let other = PathBuf::from("C:/rf-copy-only-test/other.txt");
        let one = |p: &PathBuf, shift: bool| default_transfer(std::slice::from_ref(p), Path::new("C:/rf-copy-only-dest"), false, shift);
        // (before the fix a same-volume drop was a Move whatever the drag allowed)
        assert_eq!(one(&mine, false), Transfer::Move);
        mark_copy_only(std::slice::from_ref(&mine), Duration::from_secs(60));
        assert_eq!(one(&mine, false), Transfer::Copy);
        assert_eq!(one(&mine, true), Transfer::Copy, "Shift does not move it");
        assert_eq!(default_transfer(&[PathBuf::from("c:/RF-COPY-ONLY-TEST/MINE.TXT")], Path::new("C:/rf-copy-only-dest"), false, false), Transfer::Copy, "case does not matter");
        // another file, or a list that is not all marked, keeps the ordinary rule
        assert_eq!(one(&other, false), Transfer::Move);
        assert_eq!(default_transfer(&[mine.clone(), other], Path::new("C:/rf-copy-only-dest"), false, false), Transfer::Move);
        // the mark ends
        assert!(copy_only_at(std::slice::from_ref(&mine), Instant::now()));
        assert!(!copy_only_at(std::slice::from_ref(&mine), Instant::now() + Duration::from_secs(61)));
        mark_copy_only(std::slice::from_ref(&mine), Duration::ZERO);
        assert_eq!(one(&mine, false), Transfer::Move);
    }

    #[test]
    fn a_drag_picture_left_on_the_screen_is_hidden_and_other_windows_are_not() {
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows::Win32::UI::WindowsAndMessaging::*;
        use windows::core::{PCWSTR, w};
        unsafe extern "system" fn proc_(h: HWND, m: u32, wp: windows::Win32::Foundation::WPARAM, lp: LPARAM) -> windows::Win32::Foundation::LRESULT {
            unsafe { DefWindowProcW(h, m, wp, lp) }
        }
        unsafe {
            let hinst = GetModuleHandleW(None).unwrap();
            let make = |class: PCWSTR| {
                let wc = WNDCLASSW { lpfnWndProc: Some(proc_), hInstance: hinst.into(), lpszClassName: class, ..Default::default() };
                RegisterClassW(&wc);
                // (1 px, far off every screen, never activated)
                let h = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, class, w!(""), WS_POPUP, -32000, -32000, 1, 1, None, None, Some(hinst.into()), None).unwrap();
                let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
                h
            };
            let picture = make(w!("SysDragImage"));
            let other = make(w!("rustyfiles.NotADragImage"));
            assert!(IsWindowVisible(picture).as_bool());
            assert!(hide_drag_images() >= 1);
            assert!(!IsWindowVisible(picture).as_bool(), "the drag picture is hidden");
            assert!(IsWindowVisible(other).as_bool(), "another window is left alone");
            assert_eq!(hide_drag_images(), 0, "nothing more to hide");
            let _ = DestroyWindow(picture);
            let _ = DestroyWindow(other);
        }
    }

    #[test]
    fn builds_data_object() {
        let d = std::env::temp_dir().join(format!("rf-dnd-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("a.txt"), b"x").unwrap();
        crate::shell::ensure_com();
        assert!(data_object(&[d.join("a.txt")]).is_ok());
        std::fs::remove_dir_all(&d).unwrap();
    }
}
