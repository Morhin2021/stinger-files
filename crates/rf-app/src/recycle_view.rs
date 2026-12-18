//! Recycle Bin page: list deleted items, restore, empty. All shell work off the UI thread.
//! The list sorts by any column (a click on its header; again for the other direction) and
//! filters by a text typed in the search box (name or original location).
//! "Kalıcı olarak sil" removes the selected items from the bin for good (Delete or Shift+Delete, the
//! menu, the button) after a confirmation of ours; the bin's own settings open as a small dialog
//! (`recycle_settings_view`). Right click opens our menu.

use crate::t;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::assets::IconName as L;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::{Icon, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rf_core::format;
use rf_win::recycle::RecycleItem;

use crate::actions::{CutItems, DeleteItems, DeletePermanently, InvertSelection, SelectAll};
use crate::fluent_menu::{self, Item, Menu, MenuIcon};
use crate::image_cache::ImageCache;
use crate::recycle_settings_view::{BinDialogEvent, BinSettingsDialog, Store};
use crate::recycle_text;
use crate::theme::{self, Palette};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Col {
    Name,
    Location,
    Deleted,
    Size,
}

/// A selection box: where the press was and where the pointer is, in the list's content coordinates (scrolled with the rows), and the
/// selection it adds to.
struct Band {
    start: Point<Pixels>,
    cur: Point<Pixels>,
    base: HashSet<usize>,
}

pub struct RecycleView {
    items: Vec<RecycleItem>,
    /// Sum of the items' sizes (kept when the list is read, not added up on every draw — SF-031-A).
    total: u64,
    /// The rows shown: indices into `items`, filtered and in sort order.
    order: Vec<usize>,
    /// Indices into `items`.
    selected: HashSet<usize>,
    /// The row a Shift+click counts from (the last row clicked plainly or with Ctrl).
    anchor: Option<usize>,
    /// A plain press on a row, while the button is held: the place in `order` it was on. Moving over other rows selects the run
    /// between (`rf_core::recycle_bin::sweep_selection`).
    sweep: Option<usize>,
    /// A selection box drawn from the list's empty space (issue 200), while the button is held.
    band: Option<Band>,
    /// A row took the press now being handled (the list under it does not start a box then).
    row_hit: bool,
    scroll: UniformListScrollHandle,
    sort: (Col, bool),
    /// The search box (made at the first draw: it needs the window).
    search: Option<Entity<InputState>>,
    _search_sub: Option<Subscription>,
    loading: bool,
    busy: bool,
    /// Restores, deletions and emptyings still running (a count, not a flag: a list read or an operation that finishes meanwhile
    /// must not re-enable the page or drop another operation's progress and cancel handle — SF-031-A).
    work_running: usize,
    /// `(done, total)` items of the deletion running now (SF-031-A), moved per item by the shell engine's sink (SF-031-A.1).
    progress: Option<(usize, usize)>,
    /// Raised by the Cancel button; the deletion stops between batches and aborts the running batch (SF-031-A.1).
    cancel: Option<Arc<AtomicBool>>,
    /// The last list could not be read: the page must not say the bin is empty then.
    load_failed: bool,
    _task: Option<Task<()>>,
    /// The view takes the keyboard once, so Delete and Shift+Delete reach it (and not the folder list behind it).
    focus: FocusHandle,
    took_focus: bool,
    /// What the last command did, under the title; `true` = it is a problem.
    status: Option<(String, bool)>,
    /// The bin's settings dialog, while it is open.
    settings: Option<Entity<BinSettingsDialog>>,
    _settings_sub: Option<Subscription>,
    /// The shared cache of the shell's own icons: a row asks it for the picture of the item's stored copy.
    images: Entity<ImageCache>,
    _images_sub: Subscription,
}

/// The rows to show: those matching `query` (name or original location, case-insensitive), by
/// `col` (`desc` = the other way round; names break ties).
fn arrange(items: &[RecycleItem], query: &str, col: Col, desc: bool) -> Vec<usize> {
    let q = rf_core::entry::fold_case(query.trim());
    let mut v: Vec<usize> = (0..items.len())
        .filter(|&i| q.is_empty() || rf_core::entry::fold_case(&items[i].name).contains(&q) || rf_core::entry::fold_case(&items[i].original_location).contains(&q))
        .collect();
    v.sort_by(|&a, &b| {
        let (x, y) = (&items[a], &items[b]);
        let o = match col {
            Col::Name => std::cmp::Ordering::Equal,
            Col::Location => rf_core::sort::natural_cmp(&x.original_location, &y.original_location),
            Col::Deleted => x.deleted_ms.cmp(&y.deleted_ms),
            Col::Size => x.size.cmp(&y.size),
        }
        .then_with(|| rf_core::sort::natural_cmp(&x.name, &y.name));
        if desc { o.reverse() } else { o }
    });
    v
}

impl RecycleView {
    pub fn new(images: Entity<ImageCache>, cx: &mut Context<Self>) -> Self {
        // (an icon arrives later than the row: the page draws again when the cache has news)
        let _images_sub = cx.observe(&images, |_, _, cx| cx.notify());
        let mut this = Self {
            items: Vec::new(),
            total: 0,
            order: Vec::new(),
            selected: HashSet::new(),
            anchor: None,
            sweep: None,
            band: None,
            row_hit: false,
            scroll: UniformListScrollHandle::new(),
            // newest deleted first, as before
            sort: (Col::Deleted, true),
            search: None,
            _search_sub: None,
            loading: true,
            busy: false,
            work_running: 0,
            progress: None,
            cancel: None,
            load_failed: false,
            _task: None,
            focus: cx.focus_handle(),
            took_focus: false,
            status: None,
            settings: None,
            _settings_sub: None,
            images,
            _images_sub,
        };
        this.reload(cx);
        this
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.loading = true;
        let work = cx.background_spawn(async move { rf_win::recycle::list() });
        self._task = Some(cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |v, cx| {
                match result {
                    Ok(items) => {
                        v.items = items;
                        v.total = v.items.iter().fold(0u64, |acc, i| acc.saturating_add(i.size));
                        // (a successful read after a failed one clears the old error from the status line)
                        if v.load_failed {
                            v.status = None;
                        }
                        v.load_failed = false;
                        v.rearrange(cx);
                        v.selected.clear();
                    }
                    // (SF-031-A: a failed listing used to become an empty list, so a bin that could not be read looked empty)
                    Err(e) => {
                        let msg = format!("{e:#}");
                        log::warn!("recycle: {msg}");
                        // (rows from before a failed reload would claim to be what the bin holds now)
                        v.items.clear();
                        v.total = 0;
                        v.order.clear();
                        v.selected.clear();
                        v.anchor = None;
                        v.sweep = None;
                        v.load_failed = true;
                        v.status = Some((recycle_text::load_failed(&msg), true));
                    }
                }
                v.loading = false;
                // (a read that finishes while a restore or deletion is still running must not re-enable the buttons or drop the
                // deletion's progress and cancel handle: the operation's own completion reads the list again and clears them —
                // SF-031-A)
                if v.work_running == 0 {
                    v.busy = false;
                    v.progress = None;
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn rearrange(&mut self, cx: &App) {
        let query = self.search.as_ref().map(|s| s.read(cx).value().to_string()).unwrap_or_default();
        self.order = arrange(&self.items, &query, self.sort.0, self.sort.1);
        // an item filtered away is not acted on
        let shown: HashSet<usize> = self.order.iter().copied().collect();
        self.selected.retain(|i| shown.contains(i));
    }

    /// A click on a column's header: sorts by it; again for the other direction (dates and
    /// sizes start with the newest / biggest).
    fn sort_by(&mut self, col: Col, cx: &mut Context<Self>) {
        self.sort = if self.sort.0 == col { (col, !self.sort.1) } else { (col, matches!(col, Col::Deleted | Col::Size)) };
        self.rearrange(cx);
        cx.notify();
    }

    fn run(&mut self, cx: &mut Context<Self>, f: impl FnOnce() -> anyhow::Result<()> + Send + 'static) {
        // (one operation at a time: a second click before the next frame must not start a second restore — SF-031-A review)
        if self.busy {
            return;
        }
        self.busy = true;
        self.work_running += 1;
        let work = cx.background_spawn(async move {
            if let Err(e) = f() {
                log::warn!("recycle: {e:#}");
            }
        });
        cx.spawn(async move |this, cx| {
            work.await;
            let _ = this.update(cx, |v, cx| {
                v.work_running = v.work_running.saturating_sub(1);
                v.reload(cx);
            });
        })
        .detach();
        cx.notify();
    }

    fn restore_selected(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        // (only rows that are shown: the same rule as the deletion's)
        let items: Vec<RecycleItem> = rf_core::recycle_bin::command_targets(&self.order, &self.selected).into_iter().filter_map(|i| self.items.get(i).cloned()).collect();
        if !items.is_empty() {
            self.status = None;
            self.run(cx, move || rf_win::recycle::restore(&items));
        }
    }

    /// Ctrl+X: the selected items go to the clipboard to be pasted into another folder (`rf_win::recycle::cut`).
    fn cut_selected(&mut self, cx: &mut Context<Self>) {
        let items: Vec<RecycleItem> = rf_core::recycle_bin::command_targets(&self.order, &self.selected).into_iter().filter_map(|i| self.items.get(i).cloned()).collect();
        if items.is_empty() {
            return;
        }
        self.status = None;
        // (on the bin's own STA thread, where the bin's verbs run)
        rf_win::sta::run_recycle(move |_| {
            if let Err(e) = rf_win::recycle::cut(&items) {
                log::warn!("recycle bin: cut: {e:#}");
            }
        });
        cx.notify();
    }

    /// Empties the whole bin: our own confirmation, then the same batched, tracked, cancellable deletion as "delete permanently"
    /// (SF-031-A: Windows' `SHEmptyRecycleBin` failed on a huge bin and offered no progress or cancel here).
    fn empty_bin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.items.is_empty() || self.busy || self.settings.is_some() {
            return;
        }
        let facts = rf_core::recycle_bin::delete_facts(self.items.iter().map(|i| (i.is_dir, i.size)));
        let me = cx.entity().downgrade();
        crate::prompt::show(
            recycle_text::empty_title(),
            Some(recycle_text::delete_message(facts, None)),
            None,
            vec![
                crate::prompt::Button::new(t!("Kutuyu boşalt"), crate::prompt::Kind::Danger, move |_, _, cx| {
                    let _ = me.update(cx, |v, cx| v.empty_now(cx));
                    Ok(())
                }),
                crate::prompt::Button::cancel(),
            ],
            window,
            cx,
        );
    }

    /// Delete, Shift+Delete and Ctrl+D reach the page also while the search box has the keyboard (the box does not take the
    /// two last ones); typing there is not a command on the rows, so it is ignored then.
    fn delete_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // (the action is handled here either way, so that it does not travel on to the folder list behind the page)
        cx.stop_propagation();
        if self.search.as_ref().is_some_and(|s| s.read(cx).focus_handle(cx).is_focused(window)) {
            return;
        }
        self.delete_selected(window, cx);
    }

    /// "Kalıcı olarak sil": asks (our dialog: how many items, that it cannot be undone), then deletes exactly the selected, shown items.
    pub fn delete_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.settings.is_some() {
            return;
        }
        let rows = rf_core::recycle_bin::command_targets(&self.order, &self.selected);
        if rows.is_empty() {
            return;
        }
        let facts = rf_core::recycle_bin::delete_facts(rows.iter().map(|&i| (self.items[i].is_dir, self.items[i].size)));
        let name = (rows.len() == 1).then(|| self.items[rows[0]].name.clone());
        let keys: Vec<String> = rows.iter().map(|&i| rf_core::recycle_bin::key_of(&self.items[i].parsing_path)).collect();
        let me = cx.entity().downgrade();
        crate::prompt::show(
            recycle_text::delete_title(),
            Some(recycle_text::delete_message(facts, name.as_deref())),
            None,
            vec![
                crate::prompt::Button::new(t!("Kalıcı olarak sil"), crate::prompt::Kind::Danger, move |_, _, cx| {
                    let _ = me.update(cx, |v, cx| v.delete_now(keys.clone(), cx));
                    Ok(())
                }),
                crate::prompt::Button::cancel(),
            ],
            window,
            cx,
        );
    }

    /// The deletion itself, off the UI thread; the list is read again and the status line says what happened (counted from the
    /// bin's listing before and after, not from the shell's answer alone). Runs in batches with progress and a cancel flag
    /// (SF-031-A).
    fn delete_now(&mut self, keys: Vec<String>, cx: &mut Context<Self>) {
        let total = keys.len();
        self.run_deletion(total, cx, move |progress, cancel| {
            rf_core::recycle_bin::delete_through_with(&rf_win::recycle::ShellBin, &keys, progress, cancel)
        }, recycle_text::delete_status);
    }

    /// Empties the bin. The keys are listed when the deletion starts, not taken from the page's last read, so items put into the
    /// bin since then go too (SF-031-A review finding: "Empty Recycle Bin" must empty the bin, not only the rows the page showed).
    fn empty_now(&mut self, cx: &mut Context<Self>) {
        let total = self.items.len();
        self.run_deletion(total, cx, |progress, cancel| {
            rf_core::recycle_bin::empty_through_with(&rf_win::recycle::ShellBin, progress, cancel)
        }, recycle_text::empty_status);
    }

    /// Runs a deletion of `total` items off the UI thread: the header shows the progress read here, the Cancel button raises the
    /// flag, and when the report is in the page says what happened (`status_of`), reads the list again and tells other windows'
    /// bin pages to read it too (SF-031-A).
    fn run_deletion<F>(&mut self, total: usize, cx: &mut Context<Self>, run: F, status_of: fn(&rf_core::recycle_bin::DeleteReport) -> (String, bool))
    where
        F: FnOnce(&mut dyn FnMut(usize, usize), &dyn Fn() -> bool) -> rf_core::recycle_bin::DeleteReport + Send + 'static,
    {
        if self.busy {
            return;
        }
        self.busy = true;
        self.work_running += 1;
        self.status = None;
        self.progress = Some((0, total));
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = Some(cancel.clone());
        let prog = Arc::new(std::sync::Mutex::new((0usize, total)));
        let prog_bg = prog.clone();
        let done = Arc::new(AtomicBool::new(false));
        let work = cx.background_spawn(async move {
            let mut progress = |d: usize, t: usize| {
                if let Ok(mut p) = prog_bg.lock() {
                    *p = (d, t);
                }
            };
            let stopped = || cancel.load(Ordering::Relaxed);
            run(&mut progress, &stopped)
        });
        // (the worker thread cannot touch the UI: its progress is read here while it runs)
        let prog_ui = prog.clone();
        let done_ui = done.clone();
        cx.spawn(async move |this, cx| {
            loop {
                if done_ui.load(Ordering::Relaxed) {
                    break;
                }
                cx.background_executor().timer(std::time::Duration::from_millis(120)).await;
                // (checked again: the deletion may have ended during the wait, and a late update would bring the line back)
                if done_ui.load(Ordering::Relaxed) {
                    break;
                }
                let p = prog_ui.lock().map(|p| *p).unwrap_or((0, 0));
                let _ = this.update(cx, |v, cx| {
                    if v.progress != Some(p) {
                        v.progress = Some(p);
                        cx.notify();
                    }
                });
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            let report = work.await;
            done.store(true, Ordering::Relaxed);
            if report.error.is_some() || report.collateral > 0 || report.cancelled {
                log::warn!(
                    "recycle delete: requested {}, deleted {}, left {}, collateral {}, cancelled {}, error {:?}",
                    report.requested,
                    report.deleted,
                    report.left,
                    report.collateral,
                    report.cancelled,
                    report.error
                );
            }
            let _ = this.update(cx, |v, cx| {
                v.work_running = v.work_running.saturating_sub(1);
                if v.work_running == 0 {
                    v.progress = None;
                    v.cancel = None;
                }
                // (the deletion's own status must survive the reload that follows, even after a failed read in between)
                v.load_failed = false;
                v.status = Some(status_of(&report));
                v.reload(cx);
                // (other windows' bin pages read the bin again; this page already does)
                crate::workspace::reload_bins_except(Some(cx.entity_id()), cx);
            });
        })
        .detach();
        cx.notify();
    }

    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.is_some() {
            return;
        }
        let store: Store = std::sync::Arc::new(rf_win::recycle_settings::SystemBinSettings);
        let dlg = cx.new(|cx| BinSettingsDialog::new(store, window, cx));
        self._settings_sub = Some(cx.subscribe_in(&dlg, window, |this, _, ev: &BinDialogEvent, window, cx| {
            let BinDialogEvent::Closed(saved) = ev;
            this.settings = None;
            this.status = match saved {
                Some(rf_core::recycle_bin::SaveOutcome::Saved { .. }) => Some((t!("Geri Dönüşüm Kutusu ayarları kaydedildi").to_string(), false)),
                Some(rf_core::recycle_bin::SaveOutcome::Unchanged) => Some((t!("Ayarlarda değişiklik yok").to_string(), false)),
                None => this.status.take(),
            };
            window.focus(&this.focus, cx);
            cx.notify();
        }));
        self.settings = Some(dlg);
        cx.notify();
    }

    /// Our menu: on a row, for the rows selected; on the background, the bin's own commands.
    fn context_menu(&mut self, row: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.is_some() {
            return;
        }
        if let Some(i) = row {
            if !self.selected.contains(&i) {
                self.selected.clear();
                self.selected.insert(i);
            }
            cx.notify();
        }
        let has_sel = !rf_core::recycle_bin::command_targets(&self.order, &self.selected).is_empty() && !self.busy;
        let me = cx.entity().downgrade();
        let mut items = Vec::new();
        {
            let me = me.clone();
            items.push(
                Item::action(t!("Geri yükle"), MenuIcon::Lucide(L::Undo2), move |_, cx| {
                    let _ = me.update(cx, |v, cx| v.restore_selected(cx));
                })
                .enabled(has_sel),
            );
        }
        {
            let me = me.clone();
            items.push(
                Item::action(t!("Kes"), MenuIcon::Lucide(L::Scissors), move |_, cx| {
                    let _ = me.update(cx, |v, cx| v.cut_selected(cx));
                })
                .hint("Ctrl+X")
                .enabled(has_sel),
            );
        }
        {
            let me = me.clone();
            items.push(
                Item::action(t!("Kalıcı olarak sil"), MenuIcon::Lucide(L::TrashOff), move |window, cx| {
                    let _ = me.update(cx, |v, cx| v.delete_selected(window, cx));
                })
                .hint("Shift+Del")
                .enabled(has_sel),
            );
        }
        items.push(Item::Separator);
        items.push(Item::action(t!("Geri Dönüşüm Kutusu ayarları…"), MenuIcon::Lucide(L::Settings), move |window, cx| {
            let _ = me.update(cx, |v, cx| v.open_settings(window, cx));
        }));
        fluent_menu::show(Menu { quick: Vec::new(), items }, window.mouse_position(), window, cx);
    }
}

fn button(id: &'static str, icon: L, label: &'static str, enabled: bool, p: &Palette) -> Stateful<Div> {
    h_flex()
        .id(id)
        .h(px(30.))
        .px_3()
        .gap_2()
        .items_center()
        .rounded(theme::RADIUS_SM)
        .text_sm()
        .bg(p.hover)
        .when(enabled, |d| d.hover(|s| s.bg(p.pressed)).cursor_pointer())
        .when(!enabled, |d| d.opacity(0.5))
        .child(Icon::new(icon).size(px(14.)))
        .child(label)
}

/// The kind of a row by its name, for the glyph drawn until the shell's own icon has arrived (or when it cannot be had): a folder only
/// for a real folder, otherwise the file's own kind (a zip is an archive, not a folder).
fn row_category(it: &RecycleItem) -> crate::icons::Category {
    if it.is_dir {
        return crate::icons::Category::Folder;
    }
    let ext = it.name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    crate::icons::category_for_ext(&ext)
}

fn row_icon(it: &RecycleItem) -> L {
    crate::icons::icon_for(row_category(it))
}

/// The shell's own icon for an item, asked of the shared cache for the item's stored copy in the bin (`$R...`, which keeps the
/// extension, so a zip gets the zip icon). `None` while it is being made, or when the item has no stored path.
fn bin_icon(images: &Entity<ImageCache>, it: &RecycleItem, cx: &mut Context<RecycleView>) -> Option<std::sync::Arc<RenderImage>> {
    let path = std::path::Path::new(&it.parsing_path);
    let (dir, name) = (path.parent()?, path.file_name()?.to_str()?);
    let kind = if it.is_dir { rf_core::EntryKind::Dir } else { rf_core::EntryKind::File };
    let entry = rf_core::Entry::new(name, kind, 0, 0, 0, 0);
    images.update(cx, |c, cx| c.icon(dir, &entry, cx))
}

impl RecycleView {
    /// Window position -> the list's content coordinates (the rows scroll under it).
    fn content_point(&self, pos: Point<Pixels>) -> Point<Pixels> {
        let st = self.scroll.0.borrow();
        let b = st.base_handle.bounds();
        let off = st.base_handle.offset();
        point(pos.x - b.origin.x - off.x, pos.y - b.origin.y - off.y)
    }

    fn band_moved(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        if self.band.is_none() {
            return;
        }
        if ev.pressed_button != Some(MouseButton::Left) {
            // the button came up where this view did not hear it
            self.band = None;
            cx.notify();
            return;
        }
        let cur = self.content_point(ev.position);
        let Some(b) = self.band.as_mut() else { return };
        b.cur = cur;
        // (the rows start under the list's padding)
        let pad = f32::from(LIST_PAD);
        let now = rf_core::recycle_bin::band_selection(&self.order, &b.base, f32::from(b.start.y) - pad, f32::from(cur.y) - pad, f32::from(theme::ROW_H));
        self.selected = now;
        cx.notify();
    }

    fn end_press(&mut self, cx: &mut Context<Self>) {
        self.sweep = None;
        if self.band.take().is_some() {
            cx.notify();
        }
    }

    fn render_band(&self, p: &Palette) -> Option<AnyElement> {
        let b = self.band.as_ref()?;
        let off = self.scroll.0.borrow().base_handle.offset();
        let (w, h) = ((b.start.x - b.cur.x).abs(), (b.start.y - b.cur.y).abs());
        if w < px(3.) && h < px(3.) {
            return None;
        }
        Some(
            div()
                .absolute()
                .left(b.start.x.min(b.cur.x) + off.x)
                .top(b.start.y.min(b.cur.y) + off.y)
                .w(w)
                .h(h)
                .bg(p.selection)
                .border_1()
                .border_color(p.selection_border)
                .into_any_element(),
        )
    }
}

/// The list's padding (`p_1p5`): the first row's top edge is this far under the list's.
const LIST_PAD: Pixels = px(6.);

impl Render for RecycleView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.row_hit = false;
        let p = Palette::for_window(window);
        let total = self.total;
        let has_sel = !self.selected.is_empty();
        let search = match &self.search {
            Some(s) => s.clone(),
            None => {
                let s = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Kutuda ara")));
                self._search_sub = Some(cx.subscribe(&s, |this, _, ev: &InputEvent, cx| {
                    if let InputEvent::Change = ev {
                        this.rearrange(cx);
                        cx.notify();
                    }
                }));
                self.search = Some(s.clone());
                s
            }
        };
        let filtered = self.order.len() != self.items.len();
        let (sort_col, sort_desc) = self.sort;
        let col_head = |id: &'static str, label: &'static str, col: Col| {
            h_flex()
                .id(id)
                .h_full()
                .gap_1()
                .items_center()
                .cursor_pointer()
                .hover(|s| s.text_color(p.text))
                .child(label)
                .when(sort_col == col, |d| d.child(Icon::new(if sort_desc { L::ChevronDown } else { L::ChevronUp }).size(px(12.))))
                .on_click(cx.listener(move |this, _, _, cx| this.sort_by(col, cx)))
        };
        let columns = h_flex()
            .h(px(30.))
            .mx_1p5()
            .px_3()
            .gap_2()
            .items_center()
            .text_xs()
            .text_color(p.text_secondary)
            .border_b_1()
            .border_color(p.divider)
            // (the width of a row's icon)
            .child(div().w(px(16.)).flex_shrink_0())
            .child(col_head("rb-h-name", t!("Ad"), Col::Name).flex_1().min_w_0())
            .child(col_head("rb-h-loc", t!("Özgün konum"), Col::Location).w(px(260.)).flex_shrink_0())
            .child(col_head("rb-h-del", t!("Silinme tarihi"), Col::Deleted).w(px(130.)).flex_shrink_0())
            .child(col_head("rb-h-size", t!("Boyut"), Col::Size).w(px(90.)).flex_shrink_0().justify_end());
        let header = h_flex()
            .px_4()
            .py_3()
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(p.divider)
            .child(Icon::new(L::Trash).size(px(18.)).text_color(p.text_secondary))
            .child(
                v_flex()
                    .flex_1()
                    .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(t!("Geri Dönüşüm Kutusu")))
                    .child(div().text_xs().text_color(p.text_secondary).child(if filtered {
                        format!("{} / {} · {}", self.order.len(), crate::i18n::items(self.items.len()), format::size(total))
                    } else {
                        format!("{} · {}", crate::i18n::items(self.items.len()), format::size(total))
                    }))
                    .children(self.status.as_ref().map(|(s, problem)| {
                        div().text_xs().text_color(if *problem { p.danger } else { p.text_secondary }).child(s.clone())
                    }))
                    // (SF-031-A: a deletion running in batches says how far it is and can be stopped; SF-031-A.1: the count
                    // moves per item inside a batch, the icon keeps breathing while the shell engine works)
                    .children(self.progress.map(|(done, n)| {
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                Icon::new(L::LoaderCircle)
                                    .size(px(12.))
                                    .text_color(p.text_secondary)
                                    .with_animation("rb-wait", Animation::new(std::time::Duration::from_millis(1200)).repeat(), |icon, t| {
                                        icon.opacity(0.35 + 0.65 * (1. - (2. * t - 1.).abs()))
                                    }),
                            )
                            .child(div().text_xs().text_color(p.text_secondary).child(recycle_text::delete_progress(done, n)))
                            .child(
                                div()
                                    .id("rb-cancel")
                                    .cursor_pointer()
                                    .rounded(theme::RADIUS_SM)
                                    .p(px(2.))
                                    .hover(|s| s.bg(p.hover))
                                    .child(Icon::new(L::X).size(px(12.)).text_color(p.text_secondary))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(c) = &this.cancel {
                                            c.store(true, Ordering::Relaxed);
                                            cx.notify();
                                        }
                                    })),
                            )
                    })),
            )
            .child(
                h_flex()
                    .w(px(220.))
                    .h(px(30.))
                    .px_2()
                    .gap_1()
                    .items_center()
                    .rounded(theme::RADIUS_SM)
                    .bg(p.hover)
                    .child(Icon::new(L::Search).size(px(14.)).text_color(p.text_secondary))
                    .child(crate::text_menu::input(&search).appearance(false).cleanable(true)),
            )
            .child(
                button("rb-restore", L::Undo2, t!("Geri yükle"), has_sel && !self.busy, &p)
                    .when(has_sel && !self.busy, |b| b.on_click(cx.listener(|this, _, _, cx| this.restore_selected(cx)))),
            )
            .child(
                button("rb-delete", L::TrashOff, t!("Kalıcı olarak sil"), has_sel && !self.busy, &p)
                    .when(has_sel && !self.busy, |b| b.on_click(cx.listener(|this, _, window, cx| this.delete_selected(window, cx)))),
            )
            .child(
                // (a greyed button takes no click: an empty bin asked whether to empty it, issue 409)
                button("rb-empty", L::Trash, t!("Kutuyu boşalt"), !self.items.is_empty() && !self.busy, &p)
                    .when(!self.items.is_empty() && !self.busy, |b| b.on_click(cx.listener(|this, _, window, cx| this.empty_bin(window, cx)))),
            )
            .child(
                button("rb-settings", L::Settings, t!("Ayarlar"), true, &p).on_click(cx.listener(|this, _, window, cx| this.open_settings(window, cx))),
            );

        let body: AnyElement = if self.loading && self.items.is_empty() {
            div().p_6().text_sm().text_color(p.text_secondary).child(t!("Yükleniyor…")).into_any_element()
        } else if self.items.is_empty() {
            // (SF-031-A: a bin whose list could not be read must not be drawn as an empty bin)
            v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .gap_2()
                .child(Icon::new(L::Trash).size(px(40.)).text_color(p.text_tertiary))
                .child(
                    div()
                        .text_color(if self.load_failed { p.danger } else { p.text_secondary })
                        .child(if self.load_failed { t!("Geri Dönüşüm Kutusu okunamadı") } else { t!("Geri dönüşüm kutusu boş") }),
                )
                .into_any_element()
        } else if self.order.is_empty() {
            div().p_6().text_sm().text_color(p.text_secondary).child(t!("Eşleşen öğe yok")).into_any_element()
        } else {
            let n = self.order.len();
            let images = self.images.clone();
            let list = uniform_list(
                "recycle-rows",
                n,
                cx.processor(move |this, range: std::ops::Range<usize>, window, cx| {
                    let p = Palette::for_window(window);
                    range
                        .filter_map(|row| this.order.get(row).copied().map(|i| (row, i)))
                        .map(|(row, i)| {
                            let it = &this.items[i];
                            let sel = this.selected.contains(&i);
                            let shell_icon = bin_icon(&images, it, cx);
                            h_flex()
                                .id(("rb", i))
                                .w_full()
                                .h(theme::ROW_H)
                                .px_3()
                                .gap_2()
                                .items_center()
                                .rounded(theme::RADIUS_SM)
                                .text_sm()
                                .when(sel, |d| d.bg(p.selection))
                                .when(!sel, |d| d.hover(|s| s.bg(p.hover)))
                                .child(match shell_icon {
                                    Some(im) => img(im).size(px(16.)).flex_shrink_0().into_any_element(),
                                    None => Icon::new(row_icon(it)).size(px(16.)).text_color(theme::kind_color(row_category(it), p.dark)).into_any_element(),
                                })
                                .child(div().flex_1().min_w_0().overflow_hidden().text_ellipsis().whitespace_nowrap().child(it.name.clone()))
                                .child(
                                    div()
                                        .w(px(260.))
                                        .flex_shrink_0()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .whitespace_nowrap()
                                        .text_color(p.text_secondary)
                                        .child(it.original_location.clone()),
                                )
                                .child(div().w(px(130.)).flex_shrink_0().text_color(p.text_secondary).child(format::datetime(it.deleted_ms)))
                                .child(
                                    div()
                                        .w(px(90.))
                                        .flex_shrink_0()
                                        .flex()
                                        .justify_end()
                                        .text_color(p.text_secondary)
                                        .child(format::size(it.size)),
                                )
                                .on_mouse_down(
                                    MouseButton::Right,
                                    cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                                        // the page's own right click (the background menu) must not open a second menu over this one
                                        cx.stop_propagation();
                                        window.focus(&this.focus, cx);
                                        this.context_menu(Some(i), window, cx);
                                    }),
                                )
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                                        this.row_hit = true;
                                        window.focus(&this.focus, cx);
                                        // plain, Ctrl (one more or one less) and Shift (the run from the last clicked row), as in the folder list
                                        let (selected, anchor) = rf_core::recycle_bin::click_selection(&this.order, &this.selected, this.anchor, i, ev.modifiers.control, ev.modifiers.shift);
                                        (this.selected, this.anchor) = (selected, anchor);
                                        this.sweep = (!ev.modifiers.control && !ev.modifiers.shift).then_some(row);
                                        cx.notify();
                                    }),
                                )
                                .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _, cx| {
                                    let Some(from) = this.sweep else { return };
                                    if ev.pressed_button != Some(MouseButton::Left) {
                                        this.sweep = None;
                                        return;
                                    }
                                    let now = rf_core::recycle_bin::sweep_selection(&this.order, from, row);
                                    if now != this.selected {
                                        this.selected = now;
                                        cx.notify();
                                    }
                                }))
                                .into_any_element()
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.scroll)
            .size_full()
            .p_1p5();
            div()
                .id("recycle-list")
                .relative()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                // a press on the empty space under the rows starts a selection box (a press on a row is the row's: `row_hit`)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                        if std::mem::take(&mut this.row_hit) {
                            return;
                        }
                        window.focus(&this.focus, cx);
                        let at = this.content_point(ev.position);
                        let base = if ev.modifiers.control || ev.modifiers.shift { this.selected.clone() } else { HashSet::new() };
                        this.selected = base.clone();
                        this.band = Some(Band { start: at, cur: at, base });
                        cx.notify();
                    }),
                )
                .child(list)
                .children(self.render_band(&p))
                .into_any_element()
        };
        if !self.took_focus {
            // once, when the view first shows: the keys of this page are its own
            self.took_focus = true;
            window.focus(&self.focus, cx);
        }
        v_flex()
            .id("recycle-view")
            .relative()
            .size_full()
            .track_focus(&self.focus)
            // the folder list's own Delete / Shift+Delete bindings reach here first, because the view has the focus
            .on_action(cx.listener(|this, _: &DeleteItems, window, cx| this.delete_key(window, cx)))
            .on_action(cx.listener(|this, _: &CutItems, _, cx| this.cut_selected(cx)))
            .on_action(cx.listener(|this, _: &DeletePermanently, window, cx| this.delete_key(window, cx)))
            // Ctrl+A and "invert selection": every row that is shown (what the search box hides is left alone)
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| {
                this.selected = this.order.iter().copied().collect();
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &InvertSelection, _, cx| {
                this.selected = rf_core::recycle_bin::inverted(&this.order, &this.selected);
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    this.context_menu(None, window, cx);
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| this.band_moved(ev, cx)))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _: &MouseUpEvent, _, cx| this.end_press(cx)))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _: &MouseUpEvent, _, cx| this.end_press(cx)))
            .child(header)
            .when(!self.items.is_empty(), |d| d.child(columns))
            .child(body)
            .children(self.settings.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::{Col, arrange};
    use rf_win::recycle::RecycleItem;

    fn item(name: &str, from: &str, deleted_ms: i64, size: u64) -> RecycleItem {
        RecycleItem { name: name.into(), original_location: from.into(), deleted_ms, size, parsing_path: String::new(), is_dir: false }
    }

    #[test]
    fn a_zip_in_the_bin_is_drawn_as_an_archive_and_a_folder_as_a_folder() {
        use super::row_icon;
        use gpui_kit::assets::IconName as L;
        let mut z = item("belgeler.zip", r"C:\x", 1, 1);
        assert!(matches!(row_icon(&z), L::FileArchive));
        z.name = "foto.JPG".into();
        assert!(matches!(row_icon(&z), L::FileImage));
        z.name = "README".into();
        assert!(matches!(row_icon(&z), L::File));
        z.name = "klasör".into();
        z.is_dir = true;
        assert!(matches!(row_icon(&z), L::Folder));
    }

    #[test]
    fn the_list_sorts_by_a_column_and_filters_by_name_or_location() {
        let items = [item("rapor 10.pdf", r"C:\Belgeler", 300, 5), item("Rapor 2.pdf", r"D:\İş", 100, 50), item("foto.jpg", r"C:\Resimler", 200, 500)];
        assert_eq!(arrange(&items, "", Col::Deleted, true), vec![0, 2, 1]);
        assert_eq!(arrange(&items, "", Col::Size, false), vec![0, 1, 2]);
        // names the natural way: 2 before 10, whatever the case
        assert_eq!(arrange(&items, "", Col::Name, false), vec![2, 1, 0]);
        assert_eq!(arrange(&items, "", Col::Location, false), vec![0, 2, 1]);
        assert_eq!(arrange(&items, "RAPOR", Col::Name, false), vec![1, 0]);
        // (the Turkish dotted İ of the location)
        assert_eq!(arrange(&items, "iş", Col::Name, false), vec![1]);
        assert!(arrange(&items, "yok", Col::Name, false).is_empty());
    }
}
