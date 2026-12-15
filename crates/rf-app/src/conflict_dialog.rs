//! "These items already exist", asked when a copy or move meets names already at the
//! destination. Two steps, like Windows 11: first the big answers for everything (replace,
//! skip, keep both, keep the newer one, keep the older one), one click each; "Choose for each
//! file…" turns the dialog into a list with a choice per item and both versions' size and date.
//! The list is virtualized, so a clash of a hundred thousand names is as instant as one, and it
//! never silently falls back to a default the way a capped list would. Each row can compare the
//! two versions by content (SHA-256, off the UI thread) to tell "identical" from "different";
//! the comparison opens a panel (SF-016) with both versions' metadata and a bounded line diff.
//! The copy thread waits for exactly one answer.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::ops::Range;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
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

/// SF-016: how much of a pair is read for a line-by-line diff. Larger files are only compared
/// by SHA-256: a conflict panel must not read a video into memory.
const MAX_TEXT_BYTES: u64 = 1 << 20;
/// SF-016: a file with more lines than this gets no meaningful diff, and the diff would be slow.
const MAX_DIFF_INPUT_LINES: usize = 5000;
/// SF-016: the panel stops after this many lines and says the rest was cut.
const MAX_DIFF_LINES: usize = 300;
/// SF-016: unchanged lines kept around each change, so a change can be read in its context.
const DIFF_CONTEXT: usize = 2;
/// SF-016: how many pairs are hashed and diffed at the same time by "compare all". Each worker
/// reads and hashes a whole pair, so more than a few at once only competes for the disk.
const MAX_COMPARISONS: usize = 3;

/// SF-016: a pair's identity at one moment: size and modification time of each version. A
/// comparison is only valid for the pair it was made from; when either changes it is stale.
type Sig = (u64, Option<SystemTime>);

/// SF-016: the seven filters of the conflict list, with the counters the header shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Filter {
    All,
    Files,
    Folders,
    SrcNewer,
    DstNewer,
    SameSize,
    DiffSize,
}

const FILTERS: [Filter; 7] =
    [Filter::All, Filter::Files, Filter::Folders, Filter::SrcNewer, Filter::DstNewer, Filter::SameSize, Filter::DiffSize];

fn filter_label(f: Filter) -> &'static str {
    match f {
        Filter::All => t!("Tümü"),
        Filter::Files => t!("Dosyalar"),
        Filter::Folders => t!("Klasörler"),
        Filter::SrcNewer => t!("Gelen daha yeni"),
        Filter::DstNewer => t!("Hedefteki daha yeni"),
        Filter::SameSize => t!("Aynı boyut"),
        Filter::DiffSize => t!("Farklı boyut"),
    }
}

/// SF-016: whether one conflict passes a filter. The two size filters only look at files: a
/// folder has no meaningful byte size to compare.
fn matches_filter(c: &Conflict, f: Filter) -> bool {
    let dst_newer = matches!((c.src_time, c.dst_time), (Some(a), Some(b)) if b > a);
    match f {
        Filter::All => true,
        Filter::Files => !c.src_dir,
        Filter::Folders => c.src_dir,
        Filter::SrcNewer => c.src_is_newer(),
        Filter::DstNewer => dst_newer,
        Filter::SameSize => !c.src_dir && !c.dst_dir && c.src_size == c.dst_size,
        Filter::DiffSize => !c.src_dir && !c.dst_dir && c.src_size != c.dst_size,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum DiffKind {
    Same,
    Added,
    Removed,
    /// Unchanged lines that were left out between two shown regions.
    Gap,
}

#[derive(Clone, PartialEq, Eq, Debug)]
struct DiffLine {
    kind: DiffKind,
    src_no: Option<usize>,
    dst_no: Option<usize>,
    text: String,
}

#[derive(Clone, Default, PartialEq, Eq, Debug)]
struct DiffOut {
    lines: Vec<DiffLine>,
    /// One of the files has more lines than [`MAX_DIFF_INPUT_LINES`]; the rest was not compared.
    input_truncated: bool,
    /// The panel was cut at [`MAX_DIFF_LINES`].
    truncated: bool,
}

/// A consequence of how the two versions were compared, shown under the diff.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum DetailNote {
    Binary,
    TooLarge,
    /// The lines are the same but the bytes are not: line endings or an encoding difference.
    OnlyBytes,
    DiffCut,
    InputCut,
}

/// SF-016: the full comparison of one pair, computed off the UI thread.
struct Comparison {
    /// The pair as it was when the comparison started and when it ended; a later change makes
    /// the result stale and it is dropped.
    src_sig: Sig,
    dst_sig: Sig,
    src_created: Option<SystemTime>,
    dst_created: Option<SystemTime>,
    /// Only filled when the sizes are equal: hashing a pair that cannot match wastes a read.
    src_sha256: Option<String>,
    dst_sha256: Option<String>,
    identical: bool,
    diff: DiffOut,
    notes: Vec<DetailNote>,
}

/// SF-016: a file's current size and modification time, `None` when it is gone.
fn sig(path: &std::path::Path) -> Option<Sig> {
    let m = std::fs::metadata(path).ok()?;
    Some((m.len(), m.modified().ok()))
}

enum Detail {
    Running,
    Ready(Box<Comparison>),
    Failed(String),
}

/// SF-016: a positional line diff with one line of lookahead — enough to show the shape of a
/// conflict, without pulling in a general diff library. Unchanged runs are kept only near a
/// change; `Gap` lines stand for the runs that were left out.
fn line_diff(a: &str, b: &str) -> DiffOut {
    let a_all: Vec<&str> = a.lines().collect();
    let b_all: Vec<&str> = b.lines().collect();
    let input_truncated = a_all.len() > MAX_DIFF_INPUT_LINES || b_all.len() > MAX_DIFF_INPUT_LINES;
    let a = &a_all[..a_all.len().min(MAX_DIFF_INPUT_LINES)];
    let b = &b_all[..b_all.len().min(MAX_DIFF_INPUT_LINES)];
    let full = positional_diff(a, b);

    let mut keep = vec![false; full.len()];
    for (k, l) in full.iter().enumerate() {
        if l.kind == DiffKind::Same {
            continue;
        }
        let lo = k.saturating_sub(DIFF_CONTEXT);
        let hi = (k + DIFF_CONTEXT).min(full.len().saturating_sub(1));
        for slot in &mut keep[lo..=hi] {
            *slot = true;
        }
    }

    let mut lines = Vec::new();
    let mut skipping = false;
    for (k, l) in full.into_iter().enumerate() {
        if keep[k] {
            if skipping {
                lines.push(DiffLine { kind: DiffKind::Gap, src_no: None, dst_no: None, text: String::new() });
            }
            skipping = false;
            lines.push(l);
        } else {
            skipping = true;
        }
    }
    let truncated = lines.len() > MAX_DIFF_LINES;
    if truncated {
        lines.truncate(MAX_DIFF_LINES);
    }
    DiffOut { lines, input_truncated, truncated }
}

fn positional_diff(a: &[&str], b: &[&str]) -> Vec<DiffLine> {
    let (mut i, mut j) = (0usize, 0usize);
    let mut out = Vec::with_capacity(a.len() + b.len());
    let removed = |text: &str, k: usize| DiffLine { kind: DiffKind::Removed, src_no: Some(k + 1), dst_no: None, text: text.to_string() };
    let added = |text: &str, k: usize| DiffLine { kind: DiffKind::Added, src_no: None, dst_no: Some(k + 1), text: text.to_string() };
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && a[i] == b[j] {
            out.push(DiffLine { kind: DiffKind::Same, src_no: Some(i + 1), dst_no: Some(j + 1), text: a[i].to_string() });
            i += 1;
            j += 1;
        } else if i + 1 < a.len() && j < b.len() && a[i + 1] == b[j] {
            // the destination line appears one line further down: this one was removed
            out.push(removed(a[i], i));
            i += 1;
        } else if i < a.len() && j + 1 < b.len() && a[i] == b[j + 1] {
            // the incoming line appears one line further down: this one was added
            out.push(added(b[j], j));
            j += 1;
        } else if i < a.len() && j < b.len() {
            // neither matches: show the old line and the new one, so both are readable
            out.push(removed(a[i], i));
            out.push(added(b[j], j));
            i += 1;
            j += 1;
        } else if i < a.len() {
            out.push(removed(a[i], i));
            i += 1;
        } else {
            out.push(added(b[j], j));
            j += 1;
        }
    }
    out
}

/// Reads `path` as text. `Ok(None)` says it is not text (a NUL byte or invalid UTF-8), which the
/// panel reports instead of showing a diff full of replacement characters.
fn read_text(path: &std::path::Path) -> std::io::Result<Option<String>> {
    let bytes = std::fs::read(path)?;
    if bytes.contains(&0) {
        return Ok(None);
    }
    Ok(String::from_utf8(bytes).ok())
}

fn compute_comparison(c: &Conflict) -> anyhow::Result<Comparison> {
    let src_sig = sig(&c.src).ok_or_else(|| anyhow::anyhow!("the incoming file is gone (SF-016)"))?;
    let dst_sig = sig(&c.dst).ok_or_else(|| anyhow::anyhow!("the destination file is gone (SF-016)"))?;
    let created = |p: &std::path::Path| std::fs::metadata(p).and_then(|m| m.created()).ok();
    let (src_created, dst_created) = (created(&c.src), created(&c.dst));
    let (src_sha256, dst_sha256, identical) = if c.src_size == c.dst_size {
        let a = rf_win::hash::compute(&c.src, &mut |_, _| {}, &|| false)?;
        let b = rf_win::hash::compute(&c.dst, &mut |_, _| {}, &|| false)?;
        let same = a.sha256 == b.sha256;
        (Some(a.sha256), Some(b.sha256), same)
    } else {
        (None, None, false)
    };

    let mut notes = Vec::new();
    let mut diff = DiffOut::default();
    if !identical && c.src_size <= MAX_TEXT_BYTES && c.dst_size <= MAX_TEXT_BYTES {
        match (read_text(&c.src), read_text(&c.dst)) {
            (Ok(Some(a)), Ok(Some(b))) => {
                diff = line_diff(&a, &b);
                if diff.lines.is_empty() && !diff.input_truncated {
                    notes.push(DetailNote::OnlyBytes);
                }
                if diff.truncated {
                    notes.push(DetailNote::DiffCut);
                }
                if diff.input_truncated {
                    notes.push(DetailNote::InputCut);
                }
            }
            _ => notes.push(DetailNote::Binary),
        }
    } else if !identical {
        notes.push(DetailNote::TooLarge);
    }

    // the pair may have changed while it was being read (another program, the user): a result
    // about the old bytes must never lead to a destructive answer
    if sig(&c.src) != Some(src_sig) || sig(&c.dst) != Some(dst_sig) {
        anyhow::bail!("the files changed while they were compared (SF-016)");
    }

    Ok(Comparison { src_sig, dst_sig, src_created, dst_created, src_sha256, dst_sha256, identical, diff, notes })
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
    /// SF-016: comparisons by item index, kept after the panel closes so reopening is free.
    details: HashMap<usize, Detail>,
    /// SF-016: the item whose comparison panel is open.
    detail: Option<usize>,
    /// SF-016: the list filter and the independent per-row checkboxes ("apply to the checked").
    filter: Filter,
    checked: Vec<bool>,
    /// SF-016: a change on disk since the dialog was built, shown after a destructive answer was
    /// re-checked; the second click proceeds with the fresh state.
    warning: Option<SharedString>,
    /// SF-016: the running "compare all" batch: pending jobs, progress, and the cancel flag.
    queue: Arc<Mutex<VecDeque<usize>>>,
    total: usize,
    done: usize,
    running: bool,
    cancel: Arc<AtomicBool>,
    generation: u64,
}struct Host(Option<(AnyWindowHandle, Entity<ConflictView>, Option<FocusHandle>)>);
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
            details: HashMap::new(),
            detail: None,
            filter: Filter::All,
            checked: vec![true; n],
            warning: None,
            queue: Arc::new(Mutex::new(VecDeque::new())),
            total: 0,
            done: 0,
            running: false,
            cancel: Arc::new(AtomicBool::new(false)),
            generation: 0,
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

pub(crate) fn window_closed(id: WindowId, cx: &mut App) {
    // Host keeps the view alive independently of its window, even with other workspaces open.
    let Some(Some((handle, view, _))) = cx.try_global::<Host>().map(|h| h.0.clone()) else { return };
    if handle.window_id() == id {
        view.update(cx, |v, _| v.send(None));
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
        // SF-016: a destructive answer is re-checked against the disk first. If either version
        // changed since the dialog was built (or the comparison was made), nothing is overwritten:
        // the stale comparisons are dropped, the list is refreshed, and the user confirms again.
        if let Some(v) = &answer {
            if self.recheck_before(v) {
                cx.notify();
                return;
            }
        }
        self.send(answer);
        close(window, cx);
    }

    fn all(&mut self, r: Resolve, window: &mut Window, cx: &mut Context<Self>) {
        let v = vec![r; self.list.len()];
        self.answer(Some(v), window, cx);
    }

    /// SF-016: the final answer per item: an unchecked row is skipped. Independent checkboxes
    /// mean the user can leave a row out of a bulk answer without changing its choice.
    fn answers(&self) -> Vec<Resolve> {
        answers_from(&self.choice, &self.checked)
    }

    /// Sets the answer of every checked item at once (the "apply to all" control of the list).
    fn apply_all(&mut self, r: Resolve, cx: &mut Context<Self>) {
        let mut any = false;
        for (i, x) in self.choice.iter_mut().enumerate() {
            if self.checked.get(i).copied().unwrap_or(true) {
                *x = r;
                any = true;
            }
        }
        if !any {
            for x in &mut self.choice {
                *x = r;
            }
        }
        cx.notify();
    }

    /// The indices the current filter shows, in list order.
    fn visible(&self) -> Vec<usize> {
        (0..self.list.len()).filter(|&i| self.matches(i, self.filter)).collect()
    }

    fn matches(&self, i: usize, f: Filter) -> bool {
        self.list.get(i).is_some_and(|c| matches_filter(c, f))
    }

    /// SF-016: the counter beside each filter chip.
    fn count(&self, f: Filter) -> usize {
        (0..self.list.len()).filter(|&i| self.matches(i, f)).count()
    }

    fn checked_count(&self) -> usize {
        self.checked.iter().filter(|c| **c).count()
    }

    /// Checks or unchecks every row the current filter shows; filters never change a choice.
    fn set_visible_checked(&mut self, on: bool, cx: &mut Context<Self>) {
        for i in self.visible() {
            if let Some(c) = self.checked.get_mut(i) {
                *c = on;
            }
        }
        cx.notify();
    }

    /// Whether an answer would overwrite the destination.
    fn destructive(&self, i: usize, r: Resolve) -> bool {
        self.list.get(i).is_some_and(|c| c.effective(r) == Resolve::Replace)
    }

    /// SF-016: compares each destructive answer with the pair on disk. On a change it refreshes
    /// the metadata shown, forgets every comparison, sets the warning and returns `true` (the
    /// answer is not sent). The next click compares against the fresh state and may proceed.
    fn recheck_before(&mut self, answers: &[Resolve]) -> bool {
        let mut changed = false;
        for (i, &r) in answers.iter().enumerate() {
            if !self.destructive(i, r) {
                continue;
            }
            let Some(c) = self.list.get(i) else { continue };
            if sig(&c.src) != Some((c.src_size, c.src_time)) || sig(&c.dst) != Some((c.dst_size, c.dst_time)) {
                changed = true;
                break;
            }
        }
        if !changed {
            return false;
        }
        for i in 0..self.list.len() {
            let c = &mut self.list[i];
            if let Some((size, time)) = sig(&c.src) {
                c.src_size = size;
                c.src_time = time;
            }
            if let Some((size, time)) = sig(&c.dst) {
                c.dst_size = size;
                c.dst_time = time;
            }
        }
        self.details.clear();
        self.warning = Some(t!("Dosyalar bu pencereden sonra değişti; karşılaştırmalar yenilendi. Devam ederse güncel dosyalar kullanılır.").into());
        true
    }

    /// SF-016: drops a cached comparison whose pair no longer has the size and time it was made
    /// from, so a row can never say "Aynı" about bytes that are gone.
    fn invalidate(&mut self, i: usize) {
        let Some(c) = self.list.get(i) else { return };
        let stale = match self.details.get(&i) {
            Some(Detail::Ready(cmp)) => sig(&c.src) != Some(cmp.src_sig) || sig(&c.dst) != Some(cmp.dst_sig),
            _ => false,
        };
        if stale {
            self.details.remove(&i);
        }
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
        // SF-016: the comparison panel is a step of its own; escape goes back to the answers
        // rather than cancelling the copy.
        if self.detail.is_some() {
            if ev.keystroke.key.as_str() == "escape" {
                self.detail = None;
                cx.notify();
                cx.stop_propagation();
            }
            return;
        }
        match ev.keystroke.key.as_str() {
            "escape" if self.each => {
                self.each = false;
                cx.notify();
            }
            "escape" => self.answer(None, window, cx),
            "enter" if self.each => {
                let c = self.answers();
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

    /// SF-016: opens the full comparison of item `i`: metadata, both SHA-256 digests and, for
    /// text of a sane size, a line diff. The row's inline "Aynı/Farklı" label is filled from the
    /// same batch, so opening the panel never costs a second read. A cached result is reused only
    /// while the pair still has the size and time it was made from.
    fn open_detail(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(c) = self.list.get(i) else { return };
        if c.src_dir || c.dst_dir {
            return;
        }
        self.detail = Some(i);
        self.invalidate(i);
        // a finished or running comparison is reused; only a missing or stale one is redone
        if matches!(self.details.get(&i), Some(Detail::Running) | Some(Detail::Ready(_))) {
            cx.notify();
            return;
        }
        self.start_batch(vec![i], cx);
    }

    /// SF-016: compares every file the current filter shows, a few at a time, with progress and
    /// a cancel control. Directories are not hashed.
    fn compare_all(&mut self, cx: &mut Context<Self>) {
        let idxs: Vec<usize> =
            self.visible().into_iter().filter(|&i| self.list.get(i).is_some_and(|c| !c.src_dir && !c.dst_dir)).collect();
        for &i in &idxs {
            self.invalidate(i);
        }
        self.start_batch(idxs, cx);
    }

    /// SF-016: starts one comparison batch with at most [`MAX_COMPARISONS`] workers. Each worker
    /// takes the next index from the shared queue; the results come back on one channel and the
    /// progress counters move with them. A batch can be cancelled: pending indexes are dropped
    /// and the running ones' results are ignored.
    fn start_batch(&mut self, idxs: Vec<usize>, cx: &mut Context<Self>) {
        if idxs.is_empty() {
            return;
        }
        self.generation += 1;
        let generation = self.generation;
        self.cancel = Arc::new(AtomicBool::new(false));
        self.queue = Arc::new(Mutex::new(VecDeque::from(idxs)));
        self.total = self.queue.lock().map(|q| q.len()).unwrap_or(0);
        self.done = 0;
        self.running = true;
        self.warning = None;
        for i in self.queue.lock().map(|q| q.iter().copied().collect::<Vec<_>>()).unwrap_or_default() {
            self.details.insert(i, Detail::Running);
        }
        cx.notify();

        let list = self.list.clone();
        let queue = self.queue.clone();
        let cancel = self.cancel.clone();
        let (tx, mut rx) = mpsc::unbounded::<(usize, anyhow::Result<Comparison>)>();
        for n in 0..MAX_COMPARISONS.min(self.total) {
            let queue = queue.clone();
            let cancel = cancel.clone();
            let list = list.clone();
            let tx = tx.clone();
            std::thread::Builder::new()
                .name(format!("rf-conflict-cmp-{n}"))
                .spawn(move || loop {
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    let next = queue.lock().ok().and_then(|mut q| q.pop_front());
                    let Some(i) = next else { break };
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    let r = compute_comparison(&list[i]);
                    if tx.unbounded_send((i, r)).is_err() {
                        break;
                    }
                })
                .ok();
        }
        drop(tx);

        cx.spawn(async move |this, cx| {
            while let Some((i, r)) = rx.next().await {
                let _ = this.update(cx, |v, cx| {
                    if v.generation != generation {
                        return;
                    }
                    v.done += 1;
                    if !v.cancel.load(Ordering::Relaxed) {
                        let state = match r {
                            Ok(cmp) => Detail::Ready(Box::new(cmp)),
                            Err(e) => Detail::Failed(e.to_string()),
                        };
                        v.details.insert(i, state);
                    }
                    cx.notify();
                });
            }
            let _ = this.update(cx, |v, cx| {
                if v.generation == generation {
                    v.running = false;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// SF-016: stops the running batch. Pending rows go back to "Karşılaştır"; a worker inside a
    /// large file finishes that read and its result is ignored, so nothing is left half-shown.
    fn cancel_comparisons(&mut self, cx: &mut Context<Self>) {
        self.cancel.store(true, Ordering::Relaxed);
        self.generation += 1;
        if let Ok(mut q) = self.queue.lock() {
            q.clear();
        }
        self.details.retain(|_, d| !matches!(d, Detail::Running));
        self.total = 0;
        self.done = 0;
        self.running = false;
        cx.notify();
    }
}

impl Drop for ConflictView {
    /// Closed any other way (the window went away): the copy must not wait forever.
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.send(None);
    }
}

/// SF-016: the free function behind [`ConflictView::answers`], so the checkbox rule is testable
/// without a window: unchecked rows are skipped, checked rows keep their choice.
fn answers_from(choice: &[Resolve], checked: &[bool]) -> Vec<Resolve> {
    choice
        .iter()
        .enumerate()
        .map(|(i, &r)| if checked.get(i).copied().unwrap_or(true) { r } else { Resolve::Skip })
        .collect()
}

fn label(r: Resolve) -> &'static str {    match r {
        Resolve::KeepBoth => t!("İkisini de tut"),
        Resolve::Replace => t!("Değiştir"),
        Resolve::Skip => t!("Atla"),
        Resolve::KeepNewer => t!("Yeni olanı tut"),
        Resolve::KeepOlder => t!("Eski olanı tut"),
    }
}

/// "23 bayt · 08.11.2026 05:57" (or "Klasör · …").

/// SF-016: the size and date a row must emphasise because they differ between the two versions.
fn emphasis(c: &Conflict) -> (bool, bool) {
    let size = !c.src_dir && !c.dst_dir && c.src_size != c.dst_size;
    let time = ms(c.src_time) != ms(c.dst_time);
    (size, time)
}

fn side(
    p: &Palette,
    title: &str,
    size: u64,
    is_dir: bool,
    time: Option<SystemTime>,
    newer: bool,
    size_diff: bool,
    time_diff: bool,
) -> Div {
    let size_text = if is_dir { t!("Klasör").to_string() } else { rf_core::format::size(size) };
    let bold = |on: bool, d: Div| if on { d.font_weight(FontWeight::SEMIBOLD) } else { d };
    h_flex()
        .gap_1()
        .text_xs()
        .text_color(p.text_secondary)
        .child(div().w(px(56.)).flex_shrink_0().child(title.to_string()))
        .child(
            h_flex()
                .gap_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .child(bold(size_diff, div().whitespace_nowrap().child(size_text)))
                .when_some(ms(time), |d, t| {
                    d.child(div().child("·")).child(bold(time_diff, div().whitespace_nowrap().child(rf_core::format::datetime_full(t))))
                }),
        )
        .when(newer, |d| d.child(div().flex_shrink_0().px_1().rounded(px(3.)).bg(p.hover).text_color(p.accent).child(t!("daha yeni"))))
}

fn newer_flags(c: &Conflict) -> (bool, bool) {
    match (c.src_time, c.dst_time) {
        (Some(a), Some(b)) => (a > b, b > a),
        _ => (false, false),
    }
}

/// The green the rest of the window uses for "this is fine" (a check mark, a successful hash).
fn good() -> Hsla {
    gpui_kit::rgb(0x2EA043).into()
}

fn date_or_dash(t: Option<SystemTime>) -> String {
    ms(t).map(rf_core::format::datetime_full).unwrap_or_else(|| "—".into())
}

/// SF-016: one version's card: type, size, both dates and its SHA-256.
fn detail_card(
    p: &Palette,
    title: &str,
    size: u64,
    is_dir: bool,
    modified: Option<SystemTime>,
    created: Option<SystemTime>,
    sha: Option<&str>,
    newer: bool,
    size_diff: bool,
    time_diff: bool,
) -> Div {
    let row = |label: &str, value: String, bold: bool| {
        h_flex()
            .gap_2()
            .text_xs()
            .child(div().w(px(78.)).flex_shrink_0().text_color(p.text_secondary).child(label.to_string()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .when(bold, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .child(value),
            )
    };
    v_flex()
        .flex_1()
        .min_w_0()
        .gap_1()
        .p_3()
        .rounded(theme::RADIUS_SM)
        .bg(p.content_bg)
        .border_1()
        .border_color(p.border)
        .child(
            h_flex()
                .gap_2()
                .items_center()
                .child(div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(p.text_secondary).child(title.to_string()))
                .when(newer, |d| {
                    d.child(div().px_1().rounded(px(3.)).bg(p.hover).text_color(p.accent).text_xs().child(t!("daha yeni")))
                }),
        )
        .child(row(t!("Tür"), if is_dir { t!("Klasör").to_string() } else { t!("Dosya").to_string() }, false))
        .child(row(t!("Boyut"), rf_core::format::size(size), size_diff))
        .child(row(t!("Değiştirilme"), date_or_dash(modified), time_diff))
        .child(row(t!("Oluşturulma"), date_or_dash(created), false))
        .child(row("SHA-256", sha.map(str::to_string).unwrap_or_else(|| "—".into()), false))
}

/// SF-016: "identical" or "different", with the one icon that says it at a glance.
fn content_box(p: &Palette, cmp: &Comparison) -> Div {
    let (icon, col, text) = if cmp.identical {
        (L::CircleCheck, good(), t!("Aynı içerik"))
    } else {
        (L::CircleAlert, p.danger, t!("Farklı içerik"))
    };
    h_flex()
        .gap_2()
        .items_center()
        .p_3()
        .rounded(theme::RADIUS_SM)
        .bg(p.content_bg)
        .border_1()
        .border_color(p.border)
        .child(Icon::new(icon).size(px(18.)).text_color(col))
        .child(div().text_sm().font_weight(FontWeight::MEDIUM).text_color(col).child(text))
        .when(cmp.identical, |d| d.child(div().text_xs().text_color(p.text_secondary).child(t!("Fark yok"))))
}

/// SF-016: the line diff, with the source and destination line numbers and a mark per kind.
fn diff_box(p: &Palette, cmp: &Comparison) -> Div {
    let mut col = v_flex()
        .gap(px(1.))
        .p_2()
        .rounded(theme::RADIUS_SM)
        .bg(p.content_bg)
        .border_1()
        .border_color(p.border)
        .child(div().px_1().pb_1().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(p.text_secondary).child(t!("Farklar")));
    for l in &cmp.diff.lines {
        if l.kind == DiffKind::Gap {
            col = col.child(div().px_1().text_xs().font_family("Cascadia Mono").text_color(p.text_tertiary).child("…"));
            continue;
        }
        let (tint, mark) = match l.kind {
            DiffKind::Added => (good(), "+"),
            DiffKind::Removed => (p.danger, "-"),
            DiffKind::Same | DiffKind::Gap => (p.text_secondary, " "),
        };
        col = col.child(
            h_flex()
                .gap_1()
                .text_xs()
                .font_family("Cascadia Mono")
                .text_color(if l.kind == DiffKind::Same { p.text_secondary } else { tint })
                .child(div().w(px(30.)).flex_shrink_0().text_color(p.text_tertiary).child(l.src_no.map(|n| n.to_string()).unwrap_or_default()))
                .child(div().w(px(30.)).flex_shrink_0().text_color(p.text_tertiary).child(l.dst_no.map(|n| n.to_string()).unwrap_or_default()))
                .child(div().w(px(12.)).flex_shrink_0().child(mark))
                .child(div().flex_1().min_w_0().child(l.text.clone())),
        );
    }
    col
}

/// SF-016: why the diff is not the whole story (a binary file, a huge one, the cap).
fn notes_box(p: &Palette, cmp: &Comparison) -> Option<Div> {
    if cmp.notes.is_empty() {
        return None;
    }
    let mut col = v_flex().gap_1();
    for n in &cmp.notes {
        let text = match n {
            DetailNote::Binary => t!("Metin değil: içerik satır satır karşılaştırılmadı"),
            DetailNote::TooLarge => t!("Dosya çok büyük: içerik satır satır karşılaştırılmadı"),
            DetailNote::OnlyBytes => t!("Satırlar aynı; fark yalnızca satır sonlarında ya da kodlamada"),
            DetailNote::DiffCut => t!("İlk 300 fark gösteriliyor"),
            DetailNote::InputCut => t!("Yalnızca ilk 5000 satır karşılaştırıldı"),
        };
        col = col.child(div().text_xs().text_color(p.text_secondary).child(text));
    }
    Some(col)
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

    /// SF-016: the filter chips with their counters.
    fn filter_bar(&self, p: &Palette, me: &Entity<Self>) -> Div {
        let chip = |f: Filter| {
            let on = self.filter == f;
            let me = me.clone();
            div()
                .id(("conflict-filter", f as usize))
                .px_2()
                .py_1()
                .rounded(theme::RADIUS_SM)
                .text_xs()
                .cursor_pointer()
                .when(on, |d| d.bg(p.accent).text_color(p.accent_text))
                .when(!on, |d| d.text_color(p.text_secondary).hover(|s| s.bg(p.hover)))
                .on_click(move |_, _, cx| {
                    me.update(cx, |v, cx| {
                        v.filter = f;
                        v.warning = None;
                        cx.notify();
                    });
                })
                .child(format!("{} {}", filter_label(f), self.count(f)))
        };
        let first: Vec<Filter> = FILTERS[..4].to_vec();
        let second: Vec<Filter> = FILTERS[4..].to_vec();
        let row = |fs: Vec<Filter>| {
            let mut r = h_flex().gap_1().items_center();
            for f in fs {
                r = r.child(chip(f));
            }
            r
        };
        v_flex().gap_1().child(row(first)).child(row(second))
    }

    /// The "apply to all" field, the select-all checkbox, the selection counter and the
    /// comparison progress with its "compare all"/"cancel" control.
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

        let visible = self.visible();
        let shown_checked = visible.iter().filter(|&&i| self.checked.get(i).copied().unwrap_or(true)).count();
        let all_checked = !visible.is_empty() && shown_checked == visible.len();
        let me_check = me.clone();
        let check = check_box(p, ("conflict-check-all", 0), all_checked).on_click(move |_, _, cx| {
            me_check.update(cx, |v, cx| {
                let on = {
                    let visible = v.visible();
                    let checked = visible.iter().filter(|&&i| v.checked.get(i).copied().unwrap_or(true)).count();
                    !(!visible.is_empty() && checked == visible.len())
                };
                v.set_visible_checked(on, cx);
            });
        });

        let progress = if self.total > 0 {
            let pct = self.done as f32 / self.total as f32;
            let me_cancel = me.clone();
            Some(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(div().w(px(90.)).text_xs().text_color(p.text_secondary).child(format!("{} {}/{}", t!("Karşılaştırılıyor:"), self.done, self.total)))
                    .child(
                        div()
                            .w(px(80.))
                            .h(px(4.))
                            .rounded_full()
                            .bg(p.hover)
                            .child(div().h(px(4.)).rounded_full().bg(p.accent).w(relative(pct.clamp(0., 1.)))),
                    )
                    .child(button(p, "cf-cmp-cancel", t!("İptal"), false).on_click(move |_, _, cx| {
                        me_cancel.update(cx, |v, cx| v.cancel_comparisons(cx));
                    })),
            )
        } else {
            let me_cmp = me.clone();
            Some(h_flex().child(button(p, "cf-cmp-all", t!("Tümünü karşılaştır"), false).on_click(move |_, _, cx| {
                me_cmp.update(cx, |v, cx| v.compare_all(cx));
            })))
        };

        let mut row = h_flex()
            .px_4()
            .pb_2()
            .gap_3()
            .items_center()
            .child(check)
            .child(div().text_xs().text_color(p.text_secondary).child(format!("{} {}/{}", t!("Seçilen:"), self.checked_count(), self.list.len())))
            .child(div().text_xs().text_color(p.text_secondary).child(apply))
            .child(div().flex_1());
        if let Some(progress) = progress {
            row = row.child(progress);
        }
        v_flex().gap_1().child(self.filter_bar(p, me)).child(row)
    }

    /// One row of the per-item list.
    fn each_row(&mut self, i: usize, p: &Palette, me: &Entity<Self>) -> AnyElement {
        // SF-016: a comparison of a pair that changed since is dropped before the row is drawn.
        self.invalidate(i);
        let c = &self.list[i];
        let name = c.src.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let (src_newer, dst_newer) = newer_flags(c);
        let (size_diff, time_diff) = emphasis(c);
        let current = self.choice[i];
        let checked = self.checked.get(i).copied().unwrap_or(true);
        let options = options_for(c);
        let me2 = me.clone();
        let me_check = me.clone();
        h_flex()
            .id(("conflict-row", i))
            .px_3()
            .py_1()
            .h(px(64.))
            .gap_3()
            .items_center()
            .rounded(theme::RADIUS_SM)
            .bg(p.content_bg)
            .child(check_box(p, ("conflict-check", i), checked).on_click(move |_, _, cx| {
                me_check.update(cx, |v, cx| {
                    if let Some(c) = v.checked.get_mut(i) {
                        *c = !*c;
                    }
                    cx.notify();
                });
            }))
            .child(Icon::new(if c.src_dir { L::Folder } else { L::File }).size(px(18.)).text_color(p.text_secondary))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(div().text_sm().overflow_hidden().text_ellipsis().whitespace_nowrap().child(name))
                    .child(side(p, t!("Gelen"), c.src_size, c.src_dir, c.src_time, src_newer, size_diff, time_diff))
                    .child(side(p, t!("Hedefte"), c.dst_size, c.dst_dir, c.dst_time, dst_newer, size_diff, time_diff)),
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
        let (txt, col): (SharedString, Hsla) = match self.details.get(&i) {
            Some(Detail::Ready(cmp)) if cmp.identical => (t!("Aynı").into(), p.accent),
            Some(Detail::Ready(_)) => (t!("Farklı").into(), p.danger),
            Some(Detail::Running) => ("…".into(), p.text_secondary),
            Some(Detail::Failed(_)) => ("?".into(), p.danger),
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
                me2.update(cx, |v, cx| v.open_detail(i, cx));
            })
            .child(txt)
            .into_any_element()
    }

    /// The virtualized per-item list with its filter chips and "apply to all" header.
    fn render_each(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = Palette::for_window(window);
        let me = cx.entity();
        let visible = self.visible();
        let n = visible.len();
        let handle = self.scroll.clone();
        let header = self.each_header(&p, &me);

        let list = uniform_list("conflict-list", n, cx.processor(move |v: &mut Self, range: Range<usize>, window: &mut Window, _cx: &mut Context<Self>| {
            let p = Palette::for_window(window);
            range.map(|pos| v.each_row(visible[pos], &p, &me)).collect::<Vec<_>>()
        }))
        .track_scroll(&handle)
        .flex_1()
        .min_h_0();

        v_flex().flex_1().min_h_0().child(header).child(list).into_any_element()
    }

    /// SF-016: the comparison panel of the open item: both versions' cards, the content result,
    /// the diff and its notes. A pair that changed since the comparison drops it and shows the
    /// panel's "compare" state again.
    fn render_detail(&mut self, window: &mut Window) -> AnyElement {
        let p = Palette::for_window(window);
        let Some(i) = self.detail else {
            return div().into_any_element();
        };
        self.invalidate(i);
        let Some(c) = self.list.get(i) else {
            return div().into_any_element();
        };
        let name = c.src.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let (size_diff, time_diff) = emphasis(c);
        let mut col = v_flex()
            .px_4()
            .pb_4()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(Icon::new(if c.src_dir { L::Folder } else { L::File }).size(px(18.)).text_color(p.text_secondary))
                    .child(div().text_sm().font_weight(FontWeight::MEDIUM).overflow_hidden().text_ellipsis().whitespace_nowrap().child(name))
                    .child(div().flex_1())
                    .child(div().text_xs().text_color(p.text_secondary).child(t!("Karşılaştırma"))),
            );
        match self.details.get(&i) {
            Some(Detail::Running) => {
                col = col.child(div().py_8().text_sm().text_color(p.text_secondary).child(t!("Karşılaştırılıyor…")));
            }
            Some(Detail::Failed(e)) => {
                col = col.child(
                    h_flex()
                        .gap_2()
                        .p_3()
                        .rounded(theme::RADIUS_SM)
                        .bg(p.content_bg)
                        .border_1()
                        .border_color(p.border)
                        .child(Icon::new(L::CircleAlert).size(px(18.)).text_color(p.danger))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(div().text_sm().text_color(p.danger).child(t!("Karşılaştırma okunamadı")))
                                .child(div().text_xs().text_color(p.text_secondary).child(e.clone())),
                        ),
                );
            }
            Some(Detail::Ready(cmp)) => {
                let (src_newer, dst_newer) = newer_flags(c);
                col = col
                    .child(
                        h_flex()
                            .gap_2()
                            .items_start()
                            .child(detail_card(&p, t!("Gelen"), c.src_size, c.src_dir, c.src_time, cmp.src_created, cmp.src_sha256.as_deref(), src_newer, size_diff, time_diff))
                            .child(detail_card(&p, t!("Hedefte"), c.dst_size, c.dst_dir, c.dst_time, cmp.dst_created, cmp.dst_sha256.as_deref(), dst_newer, size_diff, time_diff)),
                    )
                    .child(content_box(&p, cmp));
                if !cmp.diff.lines.is_empty() {
                    col = col.child(diff_box(&p, cmp));
                }
                if let Some(notes) = notes_box(&p, cmp) {
                    col = col.child(notes);
                }
            }
            None => {}
        }
        div().id("conflict-detail").flex_1().min_h_0().overflow_y_scroll().child(col).into_any_element()
    }
}

/// SF-016: an independent checkbox (its own element id), used per row and for "select all".
fn check_box(p: &Palette, id: (&'static str, usize), on: bool) -> Stateful<Div> {
    div()
        .id(id)
        .size(px(18.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(3.))
        .border_1()
        .border_color(if on { p.accent } else { p.border })
        .when(on, |d| d.bg(p.accent).child(Icon::new(L::Check).size(px(12.)).text_color(p.accent_text)))
        .cursor_pointer()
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
            let (size_diff, time_diff) = emphasis(c);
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
                        .child(side(&p, t!("Gelen"), c.src_size, c.src_dir, c.src_time, src_newer, size_diff, time_diff))
                        .child(side(&p, t!("Hedefte"), c.dst_size, c.dst_dir, c.dst_time, dst_newer, size_diff, time_diff)),
                )
                .when(!c.src_dir && !c.dst_dir, |d| {
                    d.child(button(&p, "cf-detail", t!("Ayrıntılı karşılaştır"), false).on_click(cx.listener(|v, _, _, cx| v.open_detail(0, cx))))
                })
        });

        let detail_open = self.detail.is_some();
        let body: AnyElement = if detail_open {
            self.render_detail(window)
        } else if self.each {
            self.render_each(window, cx)
        } else {
            div().id("conflict-big").flex_1().min_h_0().overflow_y_scroll().child(self.render_big(&p, cx)).into_any_element()
        };

        let footer = if detail_open {
            let mut row = h_flex()
                .gap_2()
                .child(button(&p, "cf-back", t!("Geri"), false).on_click(cx.listener(|v, _, _, cx| {
                    v.detail = None;
                    cx.notify();
                })))
                .child(div().flex_1());
            if self.each {
                row = row
                    .child(button(&p, "cf-cancel", t!("İptal"), false).on_click(cx.listener(|v, _, window, cx| v.answer(None, window, cx))))
                    .child(button(&p, "cf-go", t!("Devam"), true).on_click(cx.listener(|v, _, window, cx| {
                        let c = v.answers();
                        v.answer(Some(c), window, cx);
                    })));
            } else {
                row = row.child(button(&p, "cf-cancel", t!("İptal"), false).on_click(cx.listener(|v, _, window, cx| v.answer(None, window, cx))));
            }
            row
        } else if self.each {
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
                    let c = v.answers();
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
                    .w(px(if self.each || detail_open { 760. } else { 480. }))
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
                            .child(div().text_sm().text_color(p.text_secondary).overflow_hidden().text_ellipsis().whitespace_nowrap().child(route))
                            .children(self.warning.clone().map(|w| {
                                h_flex()
                                    .mt_1()
                                    .gap_2()
                                    .items_center()
                                    .child(Icon::new(L::CircleAlert).size(px(16.)).text_color(p.danger))
                                    .child(div().text_xs().text_color(p.danger).child(w))
                            })),
                    )
                    .children(if detail_open { None } else { single })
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
    use super::{
        BIG, Conflict, DiffKind, Filter, MAX_COMPARISONS, MAX_DIFF_INPUT_LINES, MAX_DIFF_LINES, Resolve, answers_from, big_shown_for,
        compute_comparison, emphasis, line_diff, options_for, sig,
    };
    use std::path::PathBuf;
    use std::time::{Duration, SystemTime};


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

    #[test]
    fn identical_text_has_no_diff() {
        let d = line_diff("a\nb\nc\n", "a\nb\nc\n");
        assert!(d.lines.is_empty());
        assert!(!d.truncated && !d.input_truncated);
    }

    #[test]
    fn a_removed_line_is_told_from_an_added_one() {
        let d = line_diff("a\nb\nc", "a\nc");
        assert_eq!(d.lines.iter().map(|l| l.kind).collect::<Vec<_>>(), [DiffKind::Same, DiffKind::Removed, DiffKind::Same]);
        assert_eq!(d.lines[1].src_no, Some(2));
        assert_eq!(d.lines[1].dst_no, None);

        // one line of lookahead: "b" was inserted, not "c" rewritten
        let d = line_diff("a\nc", "a\nb\nc");
        assert_eq!(d.lines.iter().map(|l| l.kind).collect::<Vec<_>>(), [DiffKind::Same, DiffKind::Added, DiffKind::Same]);
        assert_eq!(d.lines[1].dst_no, Some(2));
    }

    #[test]
    fn a_rewritten_line_shows_both_versions() {
        let d = line_diff("a\nold\nc", "a\nnew\nc");
        assert_eq!(d.lines.iter().map(|l| l.kind).collect::<Vec<_>>(), [DiffKind::Same, DiffKind::Removed, DiffKind::Added, DiffKind::Same]);
        assert_eq!(d.lines[1].text, "old");
        assert_eq!(d.lines[2].text, "new");
    }

    #[test]
    fn unchanged_runs_far_from_a_change_are_left_out_behind_a_gap() {
        let a: Vec<String> = (0..20).map(|i| format!("line {i}")).collect();
        let mut b = a.clone();
        b[10] = "changed".into();
        let (a, b) = (a.join("\n"), b.join("\n"));
        let d = line_diff(&a, &b);
        assert_eq!(d.lines.first().map(|l| l.kind), Some(DiffKind::Gap), "the head of the file is summarized");
        assert!(d.lines.iter().any(|l| l.kind == DiffKind::Removed && l.text == "line 10"));
        assert!(d.lines.iter().any(|l| l.kind == DiffKind::Added && l.text == "changed"));
        // two unchanged lines either side of the change are kept for context
        assert!(d.lines.iter().any(|l| l.kind == DiffKind::Same && l.text == "line 8"));
        assert!(d.lines.iter().any(|l| l.kind == DiffKind::Same && l.text == "line 12"));
        assert!(!d.lines.iter().any(|l| l.kind == DiffKind::Same && l.text == "line 7"));
    }

    #[test]
    fn the_diff_stops_at_the_line_cap() {
        let a: Vec<String> = (0..400).map(|i| format!("old {i}")).collect();
        let b: Vec<String> = (0..400).map(|i| format!("new {i}")).collect();
        let d = line_diff(&a.join("\n"), &b.join("\n"));
        assert_eq!(d.lines.len(), MAX_DIFF_LINES);
        assert!(d.truncated);
    }

    #[test]
    fn a_very_long_file_says_it_was_cut() {
        let text = (0..MAX_DIFF_INPUT_LINES + 10).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n");
        let d = line_diff(&text, &text);
        assert!(d.input_truncated);
        assert!(d.lines.is_empty(), "the same lines still compare equal");
    }

    fn with_times(size: u64, dst_size: u64, src_secs: u64, dst_secs: u64, src_dir: bool) -> Conflict {
        let t = |s| Some(SystemTime::UNIX_EPOCH + Duration::from_secs(s));
        Conflict {
            src: PathBuf::from(r"C:\a\f"),
            dst: PathBuf::from(r"C:\b\f"),
            src_dir,
            dst_dir: false,
            src_size: size,
            dst_size,
            src_time: t(src_secs),
            dst_time: t(dst_secs),
        }
    }

    /// SF-016: the seven filters and their counters.
    #[test]
    fn the_seven_filters_select_what_their_counters_promise() {
        use super::matches_filter;
        let rows = vec![
            with_times(10, 20, 200, 100, false), // newer incoming, different size
            with_times(10, 10, 100, 200, false), // newer destination, same size
            with_times(10, 10, 100, 100, false), // equal times and size
            with_times(0, 0, 100, 100, true),    // a folder
        ];
        let count = |f: Filter| rows.iter().filter(|c| matches_filter(c, f)).count();
        assert_eq!(count(Filter::All), 4);
        assert_eq!(count(Filter::Files), 3);
        assert_eq!(count(Filter::Folders), 1);
        assert_eq!(count(Filter::SrcNewer), 1);
        assert_eq!(count(Filter::DstNewer), 1);
        assert_eq!(count(Filter::SameSize), 2, "two files have equal sizes; the folder is left out");
        assert_eq!(count(Filter::DiffSize), 1);
        let covered: usize = [Filter::Files, Filter::Folders].iter().map(|&f| count(f)).sum();
        assert_eq!(covered, count(Filter::All), "files + folders cover everything");
    }

    /// SF-016: independent checkboxes: an unchecked row is skipped, a checked one keeps its answer.
    #[test]
    fn an_unchecked_row_is_skipped_in_the_final_answer() {
        let choice = vec![Resolve::Replace, Resolve::KeepBoth, Resolve::KeepNewer];
        assert_eq!(answers_from(&choice, &[true, false, true]), vec![Resolve::Replace, Resolve::Skip, Resolve::KeepNewer]);
        assert_eq!(answers_from(&choice, &[]), choice, "a missing checkbox means checked");
    }

    /// SF-016: only the size and date that actually differ are emphasised.
    #[test]
    fn emphasis_marks_the_size_and_date_that_differ() {
        assert_eq!(emphasis(&with_times(10, 20, 100, 100, false)), (true, false));
        assert_eq!(emphasis(&with_times(10, 10, 100, 200, false)), (false, true));
        assert_eq!(emphasis(&with_times(10, 10, 100, 100, false)), (false, false));
    }

    /// SF-016: a comparison belongs to the size and time it was made from; changing either file
    /// makes it stale, so the panel can never call changed bytes "identical".
    #[test]
    fn a_comparison_is_stale_after_the_pair_changes() {
        let dir = std::env::temp_dir().join(format!("rf-sf016-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a scratch folder");
        let src = dir.join("in.txt");
        let dst = dir.join("out.txt");
        std::fs::write(&src, "same\n").unwrap();
        std::fs::write(&dst, "same\n").unwrap();
        let meta = |p: &std::path::Path| std::fs::metadata(p).unwrap();
        let c = Conflict {
            src: src.clone(),
            dst: dst.clone(),
            src_dir: false,
            dst_dir: false,
            src_size: meta(&src).len(),
            dst_size: meta(&dst).len(),
            src_time: meta(&src).modified().ok(),
            dst_time: meta(&dst).modified().ok(),
        };
        let cmp = compute_comparison(&c).expect("the first comparison");
        assert!(cmp.identical);
        assert_eq!(sig(&src), Some(cmp.src_sig));
        assert_eq!(sig(&dst), Some(cmp.dst_sig));

        std::fs::write(&dst, "different, and longer\n").unwrap();
        assert_ne!(sig(&dst), Some(cmp.dst_sig), "the destination no longer matches the comparison");
        assert_eq!(sig(&src), Some(cmp.src_sig), "the untouched side still matches");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// SF-016: comparison parallelism is bounded, so "compare all" cannot saturate the disk.
    #[test]
    fn comparisons_run_a_few_at_a_time() {
        assert_eq!(MAX_COMPARISONS, 3);
        assert!(MAX_COMPARISONS >= 1);
    }
}
