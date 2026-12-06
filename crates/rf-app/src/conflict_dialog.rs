//! "These items already exist", asked when a copy or move meets names already at the
//! destination. Two steps, like Windows 11: first the big answers for everything (replace,
//! skip, keep both, keep the newer one, keep the older one), one click each; "Choose for each
//! file…" turns the dialog into a list with a choice per item and both versions' size and date.
//! The list is virtualized, so a clash of a hundred thousand names is as instant as one, and it
//! never silently falls back to a default the way a capped list would. Each row can compare the
//! two versions by content (SHA-256, off the UI thread) to tell "identical" from "different".
//! The copy thread waits for exactly one answer.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::mpsc::Sender;
use std::time::SystemTime;

use futures::StreamExt;
use futures::channel::mpsc;
use gpui_kit::assets::IconName as L;
use gpui_kit::component::{Icon, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rf_win::fastcopy::{Conflict, Resolve};

use crate::select_box::{Choice, select_box};
use crate::t;
use crate::theme::{self, Palette};

pub type Reply = Sender<Option<Vec<Resolve>>>;

/// The content comparison of one clashing pair, computed on demand.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Cmp {
    Running,
    Same,
    Diff,
    Failed,
}

pub struct ConflictView {
    list: Vec<Conflict>,
    choice: Vec<Resolve>,
    /// The per-item list instead of the big answers.
    each: bool,
    /// Keyboard highlight among the shown big answers (an index into [`ConflictView::big_shown`]).
    hl: usize,
    /// Taken by the first answer (the copy thread waits for exactly one).
    reply: Rc<RefCell<Option<Reply>>>,
    focus: FocusHandle,
    /// The per-item list's scroll position (kept across renders).
    scroll: UniformListScrollHandle,
    /// On-demand content comparisons, by item index.
    cmp: HashMap<usize, Cmp>,
}

struct Host(Option<(AnyWindowHandle, Entity<ConflictView>, Option<FocusHandle>)>);
impl Global for Host {}

/// Shows the dialog in `window` (or the active window, or any). No window: both are kept. The
/// reply can be answered by something else too (the strip or card of the Status Center):
/// whoever takes it first answers, and the other finds it gone.
pub fn show_shared(list: Vec<Conflict>, reply: Rc<RefCell<Option<Reply>>>, window: Option<AnyWindowHandle>, cx: &mut App) {
    let target = window.or_else(|| cx.active_window()).or_else(|| cx.windows().first().copied());
    let Some(target) = target else {
        if let Some(r) = reply.borrow_mut().take() {
            let _ = r.send(Some(vec![Resolve::KeepBoth; list.len()]));
        }
        return;
    };
    let r2 = reply.clone();
    let shown = target.update(cx, move |_, window, cx| {
        // one at a time: an older question still open is answered "cancel"
        if let Some(Some((_, old, _))) = cx.try_global::<Host>().map(|h| h.0.clone()) {
            old.update(cx, |v, _| v.send(None));
        }
        let restore = window.focused(cx);
        let n = list.len();
        let view = cx.new(|cx| ConflictView {
            list,
            choice: vec![Resolve::KeepBoth; n],
            each: false,
            hl: 0,
            reply: r2,
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            cmp: HashMap::new(),
        });
        window.focus(&view.read(cx).focus.clone(), cx);
        window.activate_window();
        cx.set_global(Host(Some((window.window_handle(), view, restore))));
        window.refresh();
    });
    // the window is gone: the copy takes "no reply" as "cancel"
    if shown.is_err() {
        drop(reply.borrow_mut().take());
    }
}

/// Takes the dialog away without answering, when it is the one showing `reply`'s question
/// (somebody else answered from the strip or a card). A dialog showing another operation's
/// question stays: closing it would answer that one "cancel".
pub fn dismiss_if(reply: &Rc<RefCell<Option<Reply>>>, cx: &mut App) {
    let Some(Some((handle, view, _))) = cx.try_global::<Host>().map(|h| h.0.clone()) else { return };
    if !Rc::ptr_eq(&view.read(cx).reply, reply) {
        return;
    }
    if handle.update(cx, |_, window, cx| close(window, cx)).is_err() {
        cx.set_global(Host(None));
    }
}

pub fn current(window: &Window, cx: &App) -> Option<Entity<ConflictView>> {
    let (handle, view, _) = cx.try_global::<Host>()?.0.as_ref()?;
    (*handle == window.window_handle()).then(|| view.clone())
}

fn close(window: &mut Window, cx: &mut App) {
    let Some(Some((_, _, restore))) = cx.try_global::<Host>().map(|h| h.0.clone()) else { return };
    cx.set_global(Host(None));
    if let Some(f) = restore {
        window.focus(&f, cx);
    }
    window.refresh();
}

fn ms(t: Option<SystemTime>) -> Option<i64> {
    t.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as i64)
}

/// The big answers, in order: (answer, icon). `None` = "choose for each".
const BIG: [(Option<Resolve>, L); 6] = [
    (Some(Resolve::Replace), L::Replace),
    (Some(Resolve::Skip), L::SkipForward),
    (Some(Resolve::KeepBoth), L::CopyPlus),
    (Some(Resolve::KeepNewer), L::ArrowUp),
    (Some(Resolve::KeepOlder), L::ArrowDown),
    (None, L::ListChecks),
];

/// The answers a single item may take. A file against a folder can only skip or keep both
/// (replacing one with the other would lose data), so the replacing choices are left out.
fn options_for(c: &Conflict) -> Vec<Resolve> {
    if c.mismatched() {
        vec![Resolve::KeepBoth, Resolve::Skip]
    } else {
        vec![Resolve::KeepBoth, Resolve::Replace, Resolve::Skip, Resolve::KeepNewer, Resolve::KeepOlder]
    }
}

/// The indices of [`BIG`] shown for a clash: "choose for each" only when there is more than one item.
fn big_shown_for(one: bool) -> Vec<usize> {
    (0..BIG.len()).filter(|&i| !(BIG[i].0.is_none() && one)).collect()
}

impl ConflictView {
    fn send(&mut self, answer: Option<Vec<Resolve>>) {
        if let Some(r) = self.reply.borrow_mut().take() {
            let _ = r.send(answer);
        }
    }

    fn answer(&mut self, answer: Option<Vec<Resolve>>, window: &mut Window, cx: &mut Context<Self>) {
        self.send(answer);
        close(window, cx);
    }

    fn all(&mut self, r: Resolve, window: &mut Window, cx: &mut Context<Self>) {
        let v = vec![r; self.list.len()];
        self.answer(Some(v), window, cx);
    }

    /// Sets every per-item answer at once (the "apply to all" control of the list).
    fn apply_all(&mut self, r: Resolve, cx: &mut Context<Self>) {
        for x in &mut self.choice {
            *x = r;
        }
        cx.notify();
    }

    /// The big answers actually shown: "choose for each" needs more than one item.
    fn big_shown(&self) -> Vec<usize> {
        big_shown_for(self.list.len() == 1)
    }

    fn pick_big(&mut self, bi: usize, window: &mut Window, cx: &mut Context<Self>) {
        match BIG[bi].0 {
            Some(r) => self.all(r, window, cx),
            None => {
                self.each = true;
                self.hl = 0;
                cx.notify();
            }
        }
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match ev.keystroke.key.as_str() {
            "escape" if self.each => {
                self.each = false;
                cx.notify();
            }
            "escape" => self.answer(None, window, cx),
            "enter" if self.each => {
                let c = self.choice.clone();
                self.answer(Some(c), window, cx);
            }
            "enter" => {
                let shown = self.big_shown();
                let bi = shown[self.hl.min(shown.len().saturating_sub(1))];
                self.pick_big(bi, window, cx);
            }
            "down" if !self.each => {
                self.hl = (self.hl + 1) % self.big_shown().len();
                cx.notify();
            }
            "up" if !self.each => {
                let n = self.big_shown().len();
                self.hl = (self.hl + n - 1) % n;
                cx.notify();
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    /// Compares the two versions of item `i` by content, off the UI thread. Sizes that already
    /// differ answer at once (identical content must have equal size).
    fn compare(&mut self, i: usize, cx: &mut Context<Self>) {
        if matches!(self.cmp.get(&i), Some(Cmp::Running)) {
            return;
        }
        let Some(c) = self.list.get(i).cloned() else { return };
        if c.src_dir || c.dst_dir {
            return;
        }
        if c.src_size != c.dst_size {
            self.cmp.insert(i, Cmp::Diff);
            cx.notify();
            return;
        }
        self.cmp.insert(i, Cmp::Running);
        cx.notify();

        let (tx, mut rx) = mpsc::unbounded::<Option<bool>>();
        let (src, dst) = (c.src.clone(), c.dst.clone());
        std::thread::Builder::new()
            .name("rf-conflict-cmp".into())
            .spawn(move || {
                let same = (|| -> anyhow::Result<bool> {
                    let a = rf_win::hash::compute(&src, &mut |_, _| {}, &|| false)?;
                    let b = rf_win::hash::compute(&dst, &mut |_, _| {}, &|| false)?;
                    Ok(a.sha256 == b.sha256)
                })();
                let _ = tx.unbounded_send(same.ok());
            })
            .ok();

        cx.spawn(async move |this, cx| {
            if let Some(same) = rx.next().await {
                let _ = this.update(cx, |v, cx| {
                    let state = match same {
                        Some(true) => Cmp::Same,
                        Some(false) => Cmp::Diff,
                        None => Cmp::Failed,
                    };
                    v.cmp.insert(i, state);
                    cx.notify();
                });
            }
        })
        .detach();
    }
}

impl Drop for ConflictView {
    /// Closed any other way (the window went away): the copy must not wait forever.
    fn drop(&mut self) {
        self.send(None);
    }
}

fn label(r: Resolve) -> &'static str {
    match r {
        Resolve::KeepBoth => t!("İkisini de tut"),
        Resolve::Replace => t!("Değiştir"),
        Resolve::Skip => t!("Atla"),
        Resolve::KeepNewer => t!("Yeni olanı tut"),
        Resolve::KeepOlder => t!("Eski olanı tut"),
    }
}

/// "23 bayt · 08.11.2026 05:57" (or "Klasör · …").
fn facts(size: u64, is_dir: bool, time: Option<SystemTime>) -> String {
    let mut parts = vec![if is_dir { t!("Klasör").to_string() } else { rf_core::format::size(size) }];
    if let Some(ms) = ms(time) {
        parts.push(rf_core::format::datetime_full(ms));
    }
    parts.join(" · ")
}

fn side(p: &Palette, title: &str, size: u64, is_dir: bool, time: Option<SystemTime>, newer: bool) -> Div {
    h_flex()
        .gap_1()
        .text_xs()
        .text_color(p.text_secondary)
        .child(div().w(px(56.)).flex_shrink_0().child(title.to_string()))
        .child(div().min_w_0().overflow_hidden().text_ellipsis().whitespace_nowrap().child(facts(size, is_dir, time)))
        .when(newer, |d| d.child(div().flex_shrink_0().px_1().rounded(px(3.)).bg(p.hover).text_color(p.accent).child(t!("daha yeni"))))
}

fn newer_flags(c: &Conflict) -> (bool, bool) {
    match (c.src_time, c.dst_time) {
        (Some(a), Some(b)) => (a > b, b > a),
        _ => (false, false),
    }
}

impl ConflictView {
    /// The big answers and "choose for each".
    fn render_big(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let one = self.list.len() == 1;
        let text = |r: Option<Resolve>| -> (&'static str, &'static str) {
            match (r, one) {
                (Some(Resolve::Replace), true) => (t!("Dosyayı değiştir"), t!("Gelen dosya, hedeftekinin yerine geçer")),
                (Some(Resolve::Replace), false) => (t!("Dosyaları değiştir"), t!("Gelenler, hedeftekilerin yerine geçer")),
                (Some(Resolve::Skip), true) => (t!("Bu dosyayı atla"), t!("Hedefteki olduğu gibi kalır")),
                (Some(Resolve::Skip), false) => (t!("Bu dosyaları atla"), t!("Hedeftekiler olduğu gibi kalır")),
                (Some(Resolve::KeepBoth), true) => (t!("İkisini de tut"), t!("Gelen dosya \"(2)\" gibi yeni bir adla eklenir")),
                (Some(Resolve::KeepBoth), false) => (t!("İkisini de tut"), t!("Gelenler \"(2)\" gibi yeni adlarla eklenir")),
                (Some(Resolve::KeepNewer), true) => (t!("Yeni olanı tut"), t!("Gelen daha yeniyse onunla değiştirilir, değilse hedef kalır")),
                (Some(Resolve::KeepNewer), false) => (t!("Yalnızca daha yenileri değiştir"), t!("Gelen daha yeni olanlar değiştirilir, diğerleri atlanır")),
                (Some(Resolve::KeepOlder), true) => (t!("Eski olanı tut"), t!("Hedef daha yeniyse o kalır, değilse gelen ile değiştirilir")),
                (Some(Resolve::KeepOlder), false) => (t!("Yalnızca daha eskileri al"), t!("Hedefteki daha yeni olanlar kalır, diğerleri değiştirilir")),
                (None, _) => (t!("Her dosya için seç…"), t!("Boyutları ve tarihleri karşılaştırarak")),
            }
        };
        // `hl` is a position among the shown answers; render them in that same order.
        let shown = self.big_shown();
        let mut col = v_flex().px_4().gap_1();
        for (pos, &bi) in shown.iter().enumerate() {
            let (r, icon) = BIG[bi];
            let (title, desc) = text(r);
            let on = pos == self.hl;
            col = col.child(
                h_flex()
                    .id(("big", bi))
                    .px_3()
                    .py_2p5()
                    .gap_3()
                    .items_center()
                    .rounded(theme::RADIUS_SM)
                    .border_1()
                    .border_color(if on { p.border } else { gpui_kit::transparent_black() })
                    .when(on, |d| d.bg(p.hover))
                    .hover(|s| s.bg(p.hover))
                    .active(|s| s.bg(p.pressed))
                    .cursor_pointer()
                    .child(div().w(px(3.)).h(px(28.)).rounded_full().when(on, |d| d.bg(p.accent)))
                    .child(Icon::new(icon).size(px(20.)).text_color(if on { p.accent } else { p.text_secondary }))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(title))
                            .child(div().text_xs().text_color(p.text_secondary).child(desc)),
                    )
                    .when(r.is_none(), |d| d.child(Icon::new(L::ChevronRight).size(px(14.)).text_color(p.text_secondary)))
                    .on_hover(cx.listener(move |v, on: &bool, _, cx| {
                        if *on && v.hl != pos {
                            v.hl = pos;
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |v, _, window, cx| v.pick_big(bi, window, cx))),
            );
        }
        col
    }

    /// The "apply to all" field, plus the count of items.
    fn each_header(&self, p: &Palette, me: &Entity<Self>) -> Div {
        let common = self.choice.first().copied().filter(|r| self.choice.iter().all(|x| x == r));
        let all = me.clone();
        let label_all: SharedString = common.map(|r| label(r).into()).unwrap_or_else(|| t!("Tümüne uygula…").into());
        let apply = select_box(SharedString::from("conflict-apply"), p, label_all, move |_| {
            [Resolve::Replace, Resolve::Skip, Resolve::KeepBoth, Resolve::KeepNewer, Resolve::KeepOlder]
                .into_iter()
                .map(|r| {
                    let me3 = all.clone();
                    Choice::new(label(r), common == Some(r), move |_, cx| {
                        me3.update(cx, |v, cx| v.apply_all(r, cx));
                    })
                })
                .collect()
        });
        h_flex()
            .px_4()
            .pb_2()
            .gap_3()
            .items_center()
            .child(div().text_xs().text_color(p.text_secondary).child(apply))
            .child(div().flex_1())
            .child(div().text_xs().text_color(p.text_secondary).child(format!("{}", self.list.len())))
    }

    /// One row of the per-item list.
    fn each_row(&self, i: usize, p: &Palette, me: &Entity<Self>) -> AnyElement {
        let c = &self.list[i];
        let name = c.src.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let (src_newer, dst_newer) = newer_flags(c);
        let current = self.choice[i];
        let options = options_for(c);
        let me2 = me.clone();
        h_flex()
            .id(("conflict-row", i))
            .px_3()
            .py_1()
            .h(px(64.))
            .gap_3()
            .items_center()
            .rounded(theme::RADIUS_SM)
            .bg(p.content_bg)
            .child(Icon::new(if c.src_dir { L::Folder } else { L::File }).size(px(18.)).text_color(p.text_secondary))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(div().text_sm().overflow_hidden().text_ellipsis().whitespace_nowrap().child(name))
                    .child(side(p, t!("Gelen"), c.src_size, c.src_dir, c.src_time, src_newer))
                    .child(side(p, t!("Hedefte"), c.dst_size, c.dst_dir, c.dst_time, dst_newer)),
            )
            .child(self.cmp_control(i, c, p, me))
            .child(div().w(px(160.)).flex_shrink_0().child(select_box(SharedString::from(format!("conflict-{i}")), p, label(current), move |_| {
                options
                    .iter()
                    .map(|&r| {
                        let me3 = me2.clone();
                        Choice::new(label(r), r == current, move |_, cx| {
                            me3.update(cx, |v, cx| {
                                v.choice[i] = r;
                                cx.notify();
                            })
                        })
                    })
                    .collect()
            })))
            .into_any_element()
    }

    /// The compare control of a row (a folder never compares).
    fn cmp_control(&self, i: usize, c: &Conflict, p: &Palette, me: &Entity<Self>) -> AnyElement {
        if c.src_dir || c.dst_dir {
            return div().w(px(84.)).flex_shrink_0().into_any_element();
        }
        let (txt, col): (SharedString, Hsla) = match self.cmp.get(&i) {
            Some(Cmp::Same) => (t!("Aynı").into(), p.accent),
            Some(Cmp::Diff) => (t!("Farklı").into(), p.danger),
            Some(Cmp::Running) => ("…".into(), p.text_secondary),
            Some(Cmp::Failed) => ("?".into(), p.danger),
            None => (t!("Karşılaştır").into(), p.text_secondary),
        };
        let me2 = me.clone();
        div()
            .id(("conflict-cmp", i))
            .w(px(84.))
            .flex_shrink_0()
            .text_xs()
            .text_color(col)
            .cursor_pointer()
            .hover(|s| s.underline())
            .on_click(move |_, _, cx| {
                me2.update(cx, |v, cx| v.compare(i, cx));
            })
            .child(txt)
            .into_any_element()
    }

    /// The virtualized per-item list with its "apply to all" header.
    fn render_each(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = Palette::for_window(window);
        let me = cx.entity();
        let n = self.list.len();
        let handle = self.scroll.clone();
        let header = self.each_header(&p, &me);

        let list = uniform_list("conflict-list", n, cx.processor(move |v: &mut Self, range: Range<usize>, window: &mut Window, _cx: &mut Context<Self>| {
            let p = Palette::for_window(window);
            range.map(|i| v.each_row(i, &p, &me)).collect::<Vec<_>>()
        }))
        .track_scroll(&handle)
        .flex_1()
        .min_h_0();

        v_flex().flex_1().min_h_0().child(header).child(list).into_any_element()
    }
}

fn button(p: &Palette, id: &'static str, text: &'static str, primary: bool) -> Stateful<Div> {
    div()
        .id(id)
        .min_w(px(96.))
        .h(px(32.))
        .px_4()
        .flex()
        .items_center()
        .justify_center()
        .rounded(theme::RADIUS_SM)
        .text_sm()
        .cursor_pointer()
        .bg(if primary { p.accent } else { p.hover })
        .text_color(if primary { p.accent_text } else { p.text })
        .when(!primary, |d| d.border_1().border_color(p.border))
        .hover(|s| s.opacity(0.9))
        .child(text)
}

impl Render for ConflictView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::for_window(window);
        let n = self.list.len();
        let place = |c: Option<&Conflict>, dst: bool| {
            c.and_then(|c| if dst { c.dst.parent() } else { c.src.parent() }).map(rf_core::history::display_name).unwrap_or_default()
        };
        let route = format!("{} → {}", place(self.list.first(), false), place(self.list.first(), true));
        let title = if n == 1 { t!("Bu ad hedefte zaten var").to_string() } else { format!("{} {}", n, t!("öğe hedefte zaten var")) };

        // a single clash: both versions side by side under the title
        let single = (n == 1).then(|| {
            let c = &self.list[0];
            let (src_newer, dst_newer) = newer_flags(c);
            let name = c.src.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            h_flex()
                .mx_6()
                .mb_3()
                .px_3()
                .py_2()
                .gap_3()
                .items_center()
                .rounded(theme::RADIUS_SM)
                .bg(p.content_bg)
                .child(Icon::new(if c.src_dir { L::Folder } else { L::File }).size(px(22.)).text_color(p.text_secondary))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(div().text_sm().overflow_hidden().text_ellipsis().whitespace_nowrap().child(name))
                        .child(side(&p, t!("Gelen"), c.src_size, c.src_dir, c.src_time, src_newer))
                        .child(side(&p, t!("Hedefte"), c.dst_size, c.dst_dir, c.dst_time, dst_newer)),
                )
        });

        let body: AnyElement = if self.each {
            self.render_each(window, cx)
        } else {
            div().id("conflict-big").flex_1().min_h_0().overflow_y_scroll().child(self.render_big(&p, cx)).into_any_element()
        };

        let footer = if self.each {
            h_flex()
                .gap_2()
                .child(
                    button(&p, "cf-back", t!("Geri"), false).on_click(cx.listener(|v, _, _, cx| {
                        v.each = false;
                        cx.notify();
                    })),
                )
                .child(div().flex_1())
                .child(button(&p, "cf-cancel", t!("İptal"), false).on_click(cx.listener(|v, _, window, cx| v.answer(None, window, cx))))
                .child(button(&p, "cf-go", t!("Devam"), true).on_click(cx.listener(|v, _, window, cx| {
                    let c = v.choice.clone();
                    v.answer(Some(c), window, cx);
                })))
        } else {
            h_flex()
                .gap_2()
                .items_center()
                .child(div().flex_1())
                .child(button(&p, "cf-cancel", t!("İptal"), false).on_click(cx.listener(|v, _, window, cx| v.answer(None, window, cx))))
        };

        div()
            .id("conflict-layer")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(hsla(0., 0., 0., 0.35))
            .track_focus(&self.focus)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_key_down(cx.listener(|v, ev: &KeyDownEvent, window, cx| v.on_key(ev, window, cx)))
            .child(
                v_flex()
                    .w(px(if self.each { 760. } else { 480. }))
                    .max_h(relative(0.85))
                    .rounded(theme::RADIUS)
                    .bg(p.card_bg)
                    .border_1()
                    .border_color(p.border)
                    .shadow_lg()
                    .overflow_hidden()
                    .text_color(p.text)
                    .child(
                        v_flex()
                            .px_6()
                            .pt_6()
                            .pb_4()
                            .gap_1()
                            .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(title))
                            .child(div().text_sm().text_color(p.text_secondary).overflow_hidden().text_ellipsis().whitespace_nowrap().child(route)),
                    )
                    .children(single)
                    .child(v_flex().min_h_0().flex_1().child(body))
                    .child(div().px_6().py_4().mt_3().bg(p.hover).border_t_1().border_color(p.divider).child(footer))
                    .with_animation("conflict-in", Animation::new(std::time::Duration::from_millis(160)).with_easing(ease_out_quint()), |el, t| {
                        el.opacity(t).mt(px(10. * (1. - t)))
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{BIG, Conflict, Resolve, big_shown_for, options_for};
    use std::path::PathBuf;

    fn conf(src_dir: bool, dst_dir: bool) -> Conflict {
        Conflict {
            src: PathBuf::from(r"C:\a\f"),
            dst: PathBuf::from(r"C:\b\f"),
            src_dir,
            dst_dir,
            src_size: 1,
            dst_size: 1,
            src_time: None,
            dst_time: None,
        }
    }

    #[test]
    fn a_file_against_a_folder_offers_only_skip_and_keep_both() {
        assert_eq!(options_for(&conf(true, false)), vec![Resolve::KeepBoth, Resolve::Skip]);
        assert_eq!(options_for(&conf(false, true)), vec![Resolve::KeepBoth, Resolve::Skip]);
    }

    #[test]
    fn two_files_offer_every_answer_including_the_times() {
        let o = options_for(&conf(false, false));
        assert!(o.contains(&Resolve::Replace));
        assert!(o.contains(&Resolve::KeepNewer));
        assert!(o.contains(&Resolve::KeepOlder));
    }

    #[test]
    fn choose_for_each_is_the_only_answer_hidden_from_a_single_item() {
        let shown = big_shown_for(true);
        assert_eq!(shown.len(), BIG.len() - 1, "the single item hides only 'choose for each'");
        assert!(!shown.iter().any(|&i| BIG[i].0.is_none()));
        assert_eq!(big_shown_for(false).len(), BIG.len(), "several items show every answer");
    }
}
