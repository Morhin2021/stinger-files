//! Undo (Ctrl+Z) and redo (Ctrl+Y) for operations done in rustyfiles. The shell's own undo
//! stack is not scriptable, so we record what each operation did and run the inverse.

use crate::t;
use std::path::PathBuf;
use std::sync::{Arc, Weak};

use gpui_kit::*;
use parking_lot::Mutex;
use rf_win::fileops::{Transfer, UndoExclusion, UndoItem, UndoReport};

#[derive(Debug, Clone)]
pub enum UndoOp {
    Renamed { from: PathBuf, to: PathBuf },
    Created { path: PathBuf },
    /// Several items made by one command (the shortcuts of "Paste shortcut" or "Create shortcut"): one Ctrl+Z takes them all away.
    CreatedAll { paths: Vec<PathBuf> },
    /// Objects made by a copy or move, with the identity needed for a safe Undo (SF-027-C.1).
    Transferred { kind: Transfer, items: Vec<UndoItem> },
    /// (original path, path inside the Recycle Bin)
    Recycled { pairs: Vec<(PathBuf, PathBuf)> },
    /// "Flatten folder" on `dir`.
    Flattened { dir: PathBuf, rec: crate::ops::Flattened },
    /// One run of the folder organizer (all its moves, renames and recycled files).
    Organized { rec: crate::organizer::Record },
}

struct History {
    undo: Vec<UndoOp>,
    redo: Vec<UndoOp>,
    // The worker holds the sole strong reference. A failed spawn or panic
    // must not leave the history permanently locked.
    replay: Weak<()>,
}

static HISTORY: Mutex<History> = Mutex::new(History::new());
const MAX: usize = 50;

// Until the worker actually starts, dropping its closure must put the command
// back. Once mutations begin, only confirmed results are safe to record.
pub(crate) struct PendingReplay<'a> {
    history: &'a Mutex<History>,
    ticket: Arc<()>,
    pairs: Option<Vec<(PathBuf, PathBuf)>>,
    redo: bool,
}

impl PendingReplay<'_> {
    pub(crate) fn begin(&mut self) -> Vec<(PathBuf, PathBuf)> {
        self.pairs.take().expect("replay starts once")
    }

    pub(crate) fn recycled(self, op: UndoOp) {
        self.history.lock().record(op);
    }
}

impl Drop for PendingReplay<'_> {
    fn drop(&mut self) {
        let Some(pairs) = self.pairs.take() else { return };
        let mut history = self.history.lock();
        if history.replay.ptr_eq(&Arc::downgrade(&self.ticket)) {
            let op = UndoOp::Recycled { pairs };
            if self.redo {
                history.redo.push(op);
            } else {
                history.record(op);
            }
        }
    }
}

impl History {
    const fn new() -> Self {
        Self { undo: Vec::new(), redo: Vec::new(), replay: Weak::new() }
    }

    fn record(&mut self, op: UndoOp) {
        self.undo.push(op);
        if self.undo.len() > MAX {
            self.undo.remove(0);
        }
    }

    fn push(&mut self, op: UndoOp) {
        self.redo.clear();
        self.replay = Weak::new();
        self.record(op);
    }

    fn take(&mut self, redo: bool) -> Option<(UndoOp, Arc<()>)> {
        if self.replay.strong_count() != 0 {
            return None;
        }
        let op = if redo { self.redo.pop()? } else { self.undo.pop()? };
        let ticket = Arc::new(());
        if matches!(op, UndoOp::Recycled { .. }) {
            self.replay = Arc::downgrade(&ticket);
        } else if redo {
            // A redone transfer is a fresh copy or move with new objects: the old identities
            // cannot be undone again, so it does not go back on the undo stack (SF-027-C.1).
            if !matches!(op, UndoOp::Transferred { .. }) {
                self.record(op.clone());
            }
        } else if !matches!(op, UndoOp::Created { .. } | UndoOp::CreatedAll { .. }) {
            self.redo.push(op.clone());
        }
        Some((op, ticket))
    }

    fn restored(&mut self, ticket: &Arc<()>, mut pairs: Vec<(PathBuf, PathBuf)>, result: &rf_win::recycle::Restored) {
        if !self.replay.ptr_eq(&Arc::downgrade(ticket)) {
            return;
        }
        let processed = result.done + result.gone + result.taken.len();
        if processed < pairs.len() {
            // Cancellation leaves the untouched suffix available for another Ctrl+Z.
            pairs.drain(..processed);
            self.record(UndoOp::Recycled { pairs });
        } else if result.done == pairs.len() && !pairs.is_empty() {
            // A shell conflict may have restored elsewhere or not at all. Never
            // offer to delete the occupant of an unconfirmed original path.
            self.redo.push(UndoOp::Recycled { pairs });
        }
    }
}

/// Records a new user operation (a new operation drops whatever could be redone).
pub fn push(op: UndoOp) {
    HISTORY.lock().push(op);
}

/// A short name for what an operation did, for a menu entry that says what it would undo ("Geri al: Silme").
fn label(op: &UndoOp) -> &'static str {
    match op {
        UndoOp::Renamed { .. } => t!("Yeniden adlandırma"),
        UndoOp::Created { .. } | UndoOp::CreatedAll { .. } => t!("Oluşturma"),
        UndoOp::Transferred { kind: Transfer::Copy, .. } => t!("Kopyalama"),
        UndoOp::Transferred { kind: Transfer::Move, .. } => t!("Taşıma"),
        UndoOp::Recycled { .. } => t!("Silme"),
        UndoOp::Flattened { .. } => t!("Klasörü düzleştirme"),
        UndoOp::Organized { .. } => t!("Düzenleme"),
    }
}

/// What Ctrl+Z would undo now and what Ctrl+Y would redo (`None`: nothing).
pub fn next_labels() -> (Option<&'static str>, Option<&'static str>) {
    let history = HISTORY.lock();
    if history.replay.strong_count() != 0 {
        return (None, None);
    }
    (history.undo.last().map(label), history.redo.last().map(label))
}

/// Reverses the most recent operation (in the background, through the Status Center).
pub fn undo(cx: &mut App) {
    let Some((op, ticket)) = HISTORY.lock().take(false) else { return };
    undo_op(op, ticket, cx);
}

/// Whether the most recent operation is a copy, move or recycle that made `path` (a copy or
/// move's new item, or the item's place in the Recycle Bin). The cards that offer "Geri al" ask
/// this: the button undoes the top of the stack, so it must be their own operation's record.
pub fn last_made(path: &std::path::Path) -> bool {
    let history = HISTORY.lock();
    history.replay.strong_count() == 0 && top_made(&history.undo, path)
}

fn top_made(stack: &[UndoOp], path: &std::path::Path) -> bool {
    match stack.last() {
        Some(UndoOp::Transferred { items, .. }) => items.iter().any(|it| it.dst == path),
        Some(UndoOp::Recycled { pairs }) => pairs.iter().any(|(_, made)| made == path),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    // (not `use super::*`: the toolkit's glob brings an attribute named `test` that shadows the real one)
    use super::{PathBuf, Transfer, UndoItem, UndoOp, present_items, top_made};

    fn recycled(bin: &str) -> UndoOp {
        UndoOp::Recycled { pairs: vec![("source".into(), bin.into())] }
    }

    // Never use the live history or real bin. Run alone in a fresh test process.
    #[test]
    #[ignore = "manual SF-022-E private commit measurement"]
    fn recycle_history_private_commit() {
        let private = || rf_win::bench::process_memory(std::process::id()).unwrap().1;
        let base = private();
        let sample = |stage: &str| println!("SF022_HISTORY {stage} delta={}", i128::from(private()) - i128::from(base));
        let mut history = super::History::new();
        for batch in 0..4 {
            let pairs = (0..100_000).map(|i| {
                let source = format!(r"C:\fixture\folder-{batch}\sample-{i:06}.txt");
                let bin = format!(r"C:\fixture\mock-bin-{batch}\$R{i:06}.txt");
                (PathBuf::from(source), PathBuf::from(bin))
            }).collect();
            history.push(UndoOp::Recycled { pairs });
            sample(&format!("batches_{}", batch + 1));
        }
        let (UndoOp::Recycled { pairs }, ticket) = history.take(false).unwrap() else { panic!() };
        assert_eq!(pairs.len(), 100_000);
        history.restored(&ticket, pairs, &rf_win::recycle::Restored { done: 100_000, ..Default::default() });
        drop(ticket);
        assert_eq!((history.undo.len(), history.redo.len()), (3, 1));
        sample("three_undo_one_redo");
        drop(history);
        sample("released");
        std::thread::sleep(std::time::Duration::from_secs(2));
        sample("idle_2s");
    }

    #[test]
    fn recycle_replay_waits_for_fresh_results_and_preserves_other_redos() {
        let mut h = super::History::new();
        h.push(recycled("old"));
        h.redo.push(UndoOp::Renamed { from: "a".into(), to: "b".into() });
        let (UndoOp::Recycled { pairs }, ticket) = h.take(false).unwrap() else { panic!() };
        assert!(h.take(true).is_none());
        h.restored(&ticket, pairs, &rf_win::recycle::Restored { done: 1, ..Default::default() });
        drop(ticket);
        let (UndoOp::Recycled { pairs }, ticket) = h.take(true).unwrap() else { panic!() };
        assert!(h.undo.is_empty());
        assert!(h.take(true).is_none());
        let history = super::Mutex::new(h);
        let mut work = super::PendingReplay { history: &history, ticket, pairs: Some(pairs), redo: true };
        drop(work.begin());
        work.recycled(recycled("fresh"));
        let mut h = history.into_inner();
        assert!(!top_made(&h.undo, std::path::Path::new("old")));
        assert!(top_made(&h.undo, std::path::Path::new("fresh")));
        assert!(matches!(h.take(true), Some((UndoOp::Renamed { .. }, _))));
    }

    #[test]
    fn recycle_replay_excludes_conflicts_missing_and_cancelled_items() {
        let mut h = super::History::new();
        h.push(UndoOp::Recycled { pairs: (0..4).map(|i| (format!("src{i}").into(), format!("bin{i}").into())).collect() });
        let (UndoOp::Recycled { pairs }, ticket) = h.take(false).unwrap() else { panic!() };
        let result = rf_win::recycle::Restored { done: 1, gone: 1, taken: vec![pairs[2].clone()] };
        h.restored(&ticket, pairs, &result);
        drop(ticket);
        assert!(h.take(true).is_none());
        let (UndoOp::Recycled { pairs }, ticket) = h.take(false).unwrap() else { panic!() };
        assert_eq!(pairs, vec![(PathBuf::from("src3"), PathBuf::from("bin3"))]);
        h.push(recycled("newer"));
        h.restored(&ticket, pairs, &rf_win::recycle::Restored { done: 1, ..Default::default() });
        drop(ticket);
        assert!(h.take(true).is_none());
        assert!(top_made(&h.undo, std::path::Path::new("newer")));
    }

    #[test]
    fn recycle_replay_releases_failed_worker_and_keeps_history_bounded() {
        let mut h = super::History::new();
        for i in 0..=super::MAX {
            h.push(recycled(&i.to_string()));
        }
        assert_eq!(h.undo.len(), super::MAX);
        assert!(top_made(&h.undo[..1], std::path::Path::new("1")));
        drop(h.take(false).unwrap());
        assert!(h.take(true).is_none());
        assert!(h.take(false).is_some());
    }

    #[test]
    fn recycle_replay_returns_unstarted_work_to_its_own_stack() {
        let history = super::Mutex::new(super::History::new());
        for redo in [false, true] {
            if redo {
                history.lock().redo.push(recycled("old"));
            } else {
                history.lock().push(recycled("old"));
            }
            let (UndoOp::Recycled { pairs }, ticket) = history.lock().take(redo).unwrap() else { panic!() };
            drop(super::PendingReplay { history: &history, ticket, pairs: Some(pairs), redo });
            let (UndoOp::Recycled { pairs }, ticket) = history.lock().take(redo).unwrap() else { panic!() };
            let mut work = super::PendingReplay { history: &history, ticket, pairs: Some(pairs), redo };
            assert_eq!(work.begin()[0].1, std::path::Path::new("old"));
            drop(work);
            assert!(history.lock().take(redo).is_none());
        }
    }

    #[test]
    fn redo_of_a_transfer_does_not_return_its_stale_identities_to_undo() {
        let mut h = super::History::new();
        let item = UndoItem::plain(PathBuf::from("src.bin"), PathBuf::from("dst.bin"), None, false);
        h.push(UndoOp::Transferred { kind: Transfer::Copy, items: vec![item] });
        let (op, ticket) = h.take(false).expect("undo");
        assert!(matches!(op, UndoOp::Transferred { .. }));
        assert_eq!(h.redo.len(), 1, "the undo went to the redo stack");
        drop(ticket);
        let (op, ticket) = h.take(true).expect("redo");
        assert!(matches!(op, UndoOp::Transferred { .. }));
        drop(ticket);
        assert!(h.undo.is_empty(), "a redone transfer has new objects and cannot be undone from the old record");
        assert!(h.redo.is_empty());
    }

    #[test]
    fn present_items_drops_destinations_that_are_already_gone() {
        let dir = std::env::temp_dir().join(format!("rf-undo-present-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let there = dir.join("there.txt");
        let gone = dir.join("gone.txt");
        std::fs::write(&there, b"x").unwrap();
        let items = vec![
            UndoItem::plain(dir.join("s1"), there.clone(), None, false),
            UndoItem::plain(dir.join("s2"), gone, None, false),
        ];
        assert_eq!(present_items(items), vec![UndoItem::plain(dir.join("s1"), there, None, false)]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_undo_button_of_a_card_needs_its_own_record_on_top_of_the_stack() {
        let made = PathBuf::from(r"C:\rf-test-card\made.bin");
        let copy = UndoOp::Transferred {
            kind: Transfer::Copy,
            items: vec![UndoItem::plain(PathBuf::from(r"C:\rf-test-card\src.bin"), made.clone(), None, false)],
        };
        let bin = UndoOp::Recycled { pairs: vec![(PathBuf::from(r"C:\rf-test-card\gone.bin"), PathBuf::from(r"C:\$Recycle.Bin\S-1\$R123.bin"))] };
        assert!(!top_made(&[], &made), "an empty stack");
        assert!(top_made(&[copy.clone()], &made));
        assert!(!top_made(&[copy.clone()], std::path::Path::new(r"C:\rf-test-card\src.bin")), "the source is not what the copy made");
        assert!(top_made(std::slice::from_ref(&bin), std::path::Path::new(r"C:\$Recycle.Bin\S-1\$R123.bin")));
        // a newer operation on top: the button would undo that one instead
        assert!(!top_made(&[copy.clone(), UndoOp::Created { path: PathBuf::from(r"C:\rf-test-card\other") }], &made));
        assert!(top_made(&[bin, copy], &made));
    }
}

/// Takes one folder organizer run off the undo stack (the "Geri al" button of its Status Center row
/// undoes it itself) and keeps it for Ctrl+Y. False when it is not on the stack: it ran by itself, or
/// 50 newer operations have pushed it off, or it was undone already.
pub fn forget_organized(token: u64) -> bool {
    // (one lock for the search and the removal: a push from another thread cannot slip in between)
    let mut history = HISTORY.lock();
    let Some(at) = history.undo.iter().rposition(|op| matches!(op, UndoOp::Organized { rec } if rec.token == token)) else { return false };
    let op = history.undo.remove(at);
    history.redo.push(op);
    true
}

/// Drops items whose destination is already gone (removed by the user after a crash or resume):
/// Undo must not fail on them or touch anything else (SF-027-C.1).
fn present_items(items: Vec<UndoItem>) -> Vec<UndoItem> {
    items.into_iter().filter(|it| std::fs::symlink_metadata(&it.dst).is_ok()).collect()
}

fn undo_transferred(kind: Transfer, items: Vec<UndoItem>, cx: &mut App) {
    if items.is_empty() {
        return;
    }
    let what = match kind {
        Transfer::Copy => t!("Kopyalama"),
        Transfer::Move => t!("Taşıma"),
    };
    let prefix = format!("{} {what}", t!("Geri alınıyor:"));
    let report: Arc<std::sync::Mutex<Option<UndoReport>>> = Arc::default();
    let shared = report.clone();
    let id_cell = std::rc::Rc::new(std::cell::Cell::new(0u64));
    let id_done = id_cell.clone();
    let title_done = prefix.clone();
    let id = crate::status_center::start_with_id(
        cx,
        prefix,
        move |t| {
            // Checking every destination exists is disk work: do it on the worker instead of
            // blocking the interface thread for a large undo (SF-027-D+E).
            let items = present_items(items);
            let cancel = t.cancel.clone();
            let stopped = || cancel.load(std::sync::atomic::Ordering::Relaxed);
            let r = match kind {
                Transfer::Copy => rf_win::undofs::undo_copy(&items, &stopped),
                Transfer::Move => rf_win::undofs::undo_move(&items, &stopped),
            };
            let cancelled = stopped();
            *shared.lock().unwrap() = Some(r);
            Ok(!cancelled)
        },
        Some(Box::new(move |_ok, cx: &mut App| {
            let Some(r) = report.lock().unwrap().take() else { return };
            let id = id_done.get();
            if id == 0 {
                return;
            }
            let others = r.excluded.iter().filter(|e| !matches!(e, UndoExclusion::ReplacedOriginal)).count();
            let replaced = r.excluded.iter().any(|e| matches!(e, UndoExclusion::ReplacedOriginal));
            let partial = (others > 0).then(|| {
                crate::organizer::plural(
                    others,
                    t!("Undo is partial: 1 item was changed or could not be verified and was left untouched."),
                    t!("Undo is partial: {n} items were changed or could not be verified and were left untouched."),
                )
            });
            let replaced_note = replaced.then(|| t!("Undo removed the new item(s); replaced originals are not restored.").to_string());
            let note = match (partial, replaced_note) {
                (Some(a), Some(b)) => Some(format!("{a} {b}")),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            };
            if let Some(note) = note {
                crate::status_center::set_result(cx, id, Some(format!("{title_done} — {note}")), None);
            }
        })),
    );
    id_cell.set(id);
}

fn undo_op(op: UndoOp, ticket: Arc<()>, cx: &mut App) {
    match op {
        UndoOp::Renamed { from, to } => {
            let name = from.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            crate::status_center::start(cx, format!("{} {name}", t!("Geri alınıyor: yeniden adlandırma →")), move |_| {
                rf_win::fileops::rename(&to, &name)
            });
        }
        UndoOp::Created { path } => crate::status_center::delete_ex(cx, vec![path], false, false),
        UndoOp::CreatedAll { paths } => crate::status_center::delete_ex(cx, paths, false, false),
        UndoOp::Transferred { kind, items } => undo_transferred(kind, items, cx),
        UndoOp::Recycled { pairs } => {
            let n = pairs.len();
            let mut work = PendingReplay { history: &HISTORY, ticket, pairs: Some(pairs), redo: false };
            crate::status_center::start(cx, format!("{} {}", t!("Geri dönüşüm kutusundan geri yükleniyor:"), crate::i18n::items(n)), move |t| {
                // each item moved back by us, one at a time and cancellable (issue 571: the shell's verb could wait for ever)
                let cancel = t.cancel.clone();
                let pairs = work.begin();
                let r = rf_win::recycle::restore_moved(&pairs, &|| cancel.load(std::sync::atomic::Ordering::Relaxed));
                HISTORY.lock().restored(&work.ticket, pairs, &r);
                if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    return Ok(false);
                }
                // an item whose old place is taken goes to the shell's restore, which asks what to do
                if !r.taken.is_empty() {
                    let wanted: Vec<String> = r.taken.iter().map(|(_, bin)| bin.to_string_lossy().to_lowercase()).collect();
                    let items: Vec<_> = rf_win::recycle::list()?
                        .into_iter()
                        .filter(|it| wanted.contains(&it.parsing_path.to_lowercase()))
                        .collect();
                    if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                        return Ok(false);
                    }
                    if !items.is_empty() {
                        rf_win::recycle::restore(&items)?;
                    }
                }
                anyhow::ensure!(r.done > 0 || !r.taken.is_empty() || r.gone == 0, t!("öğeler geri dönüşüm kutusunda bulunamadı"));
                Ok(true)
            });
        }
        UndoOp::Flattened { dir, rec } => {
            let name = rf_core::history::display_name(&dir);
            crate::status_center::start(cx, format!("{} {name}", t!("Geri alınıyor: düzleştirme →")), move |_| crate::ops::unflatten(&rec));
        }
        UndoOp::Organized { rec } => crate::organizer::undo_run(rec, None, cx),
    }
}

/// Repeats the last undone operation.
pub fn redo(cx: &mut App) {
    let Some((op, ticket)) = HISTORY.lock().take(true) else { return };
    match op {
        UndoOp::Renamed { from, to } => {
            let name = to.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            crate::status_center::start(cx, format!("{} {name}", t!("Yineleniyor: yeniden adlandırma →")), move |_| {
                rf_win::fileops::rename(&from, &name)
            });
        }
        UndoOp::Created { .. } | UndoOp::CreatedAll { .. } => {}
        UndoOp::Transferred { kind, items } => {
            let mut groups: std::collections::BTreeMap<PathBuf, Vec<PathBuf>> = Default::default();
            for it in items {
                let (from, to) = match kind {
                    Transfer::Copy => (it.src, it.dst.parent().map(|p| p.to_path_buf())),
                    Transfer::Move => (it.dst, it.src.parent().map(|p| p.to_path_buf())),
                };
                if let Some(dir) = to {
                    groups.entry(dir).or_default().push(from);
                }
            }
            for (dir, sources) in groups {
                crate::status_center::transfer_ex(cx, kind, sources, dir, false);
            }
        }
        UndoOp::Recycled { pairs } => {
            let paths = pairs.iter().map(|(orig, _)| orig.clone()).collect();
            let work = PendingReplay { history: &HISTORY, ticket, pairs: Some(pairs), redo: true };
            crate::status_center::delete_recorded(cx, paths, false, crate::status_center::DeleteRecord::Replay(work));
        }
        UndoOp::Flattened { dir, rec } => {
            let name = rf_core::history::display_name(&dir);
            crate::status_center::start(cx, format!("{} {name}", t!("Yineleniyor: düzleştirme →")), move |_| crate::ops::reflatten(&rec));
        }
        UndoOp::Organized { rec } => crate::organizer::redo_run(rec, cx),
    }
}
