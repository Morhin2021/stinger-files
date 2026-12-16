//! Our own copy / move engine: many files at once with `CopyFile2` (attributes, times and
//! alternate data streams come along), instead of the shell engine's one-file-at-a-time
//! pipeline. Names that already exist at the destination are ours to handle too (like Files):
//! folders merge, and every clashing file is put to the user once, in one list (replace, skip
//! or keep both).
//!
//! * Moves on one volume are renames (instant); onto another volume a copy, after which each
//!   source file is deleted only once its copy checks out.
//! * "Replace" copies to a temporary name first and swaps it in at the end, so a failed or
//!   cancelled copy never costs the file that was there.
//! * Small files are spread over folders: threads writing into the same folder wait on its
//!   lock (20 000 files: ~3 400/s in folder order, ~6 500/s spread).
//! * Pause, a speed limit and byte-accurate progress run in CopyFile2's progress callback.
//! * Crash-safe: the planned job list goes to a journal (synced to disk) before the first byte
//!   is copied, and finished files are recorded as they complete. If the app dies mid-copy,
//!   [`interrupted`] finds the job on the next start and [`resume`] carries it on with the same
//!   decisions (conflicts aren't asked again); every file the journal or the destination says
//!   is done is re-checked against its source before it's skipped.
//!
//! Left to the shell engine, so behavior stays Explorer's where it matters: items containing
//! links / junctions, a folder into itself, paths that aren't plain file system paths, and
//! files that fail here (access denied, in use, …) — retried through the shell at the end,
//! which can ask for elevation.
//!
//! Blocking: call from a worker thread.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::{Mutex, OnceLock};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime};

use windows::Win32::Storage::FileSystem::{
    COPY_FILE_RESTARTABLE, COPYFILE2_CALLBACK_CHUNK_FINISHED, COPYFILE2_EXTENDED_PARAMETERS, COPYFILE2_MESSAGE,
    COPYFILE2_MESSAGE_ACTION, COPYFILE2_PROGRESS_CANCEL, COPYFILE2_PROGRESS_CONTINUE, CopyFile2, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_FLAGS_AND_ATTRIBUTES, SetFileAttributesW,
};
use windows::core::PCWSTR;

use crate::fileid::{self, FileId};
use crate::fileops::{Tracker, Transfer, TreeEntry, TreeProof, UndoItem};
use crate::wide::long_path;

/// Files above this size are copied unbuffered (no point filling the cache with them).
/// Files above this size are started first (they set the pace; small ones fill the gaps).
const BIG: u64 = 8 << 20;
/// With a journal, files above this size are copied restartably (Windows keeps the progress in
/// the target), so a copy cut off by a crash carries on mid-file instead of starting over. The
/// bookkeeping costs about 30 % (1 GB: 364 ms against 285 ms), and a file under 2 GB copies
/// again in about a second, so only the files where carrying on saves real time use it.
const RESTARTABLE_MIN: u64 = 2 << 30;
/// A rename counts like this many bytes of progress.
const RENAME_WEIGHT: u64 = 64 << 10;

/// How copies are checked after writing.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
#[repr(u8)]
pub enum Verify {
    #[default]
    Off,
    /// Same size and modification time.
    Quick,
    /// Same bytes, read back from the disk (not from the cache).
    Full,
}

/// A name that already exists at the destination.
#[derive(Clone, Debug)]
pub struct Conflict {
    pub src: PathBuf,
    pub dst: PathBuf,
    pub src_dir: bool,
    pub dst_dir: bool,
    pub src_size: u64,
    pub dst_size: u64,
    pub src_time: Option<SystemTime>,
    pub dst_time: Option<SystemTime>,
}

impl Conflict {
    /// A file against a folder (or the other way round): it can't replace, only skip or keep both.
    pub fn mismatched(&self) -> bool {
        self.src_dir != self.dst_dir
    }

    /// The incoming item's modification time is later than the destination's.
    pub fn src_is_newer(&self) -> bool {
        matches!((self.src_time, self.dst_time), (Some(a), Some(b)) if a > b)
    }

    /// What an abstract answer means for this clash: "keep newer"/"keep older" are decided here once, from the
    /// times, so the engine and the interface agree. A file against a folder never replaces (it would lose
    /// data): it keeps both.
    pub fn effective(&self, answer: Resolve) -> Resolve {
        let r = match answer {
            // the incoming one wins when it is newer, else the destination stays as it is
            Resolve::KeepNewer => if self.src_is_newer() { Resolve::Replace } else { Resolve::Skip },
            // the destination stays when it is newer, else the incoming one replaces it (equal times keep the destination)
            Resolve::KeepOlder => if !self.mismatched() && self.dst_newer() { Resolve::Skip } else if self.mismatched() { Resolve::KeepBoth } else { Resolve::Replace },
            other => other,
        };
        if r == Resolve::Replace && self.mismatched() { Resolve::KeepBoth } else { r }
    }

    /// The destination's modification time is later than the incoming item's (or equal).
    fn dst_newer(&self) -> bool {
        matches!((self.src_time, self.dst_time), (Some(a), Some(b)) if b >= a)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Resolve {
    Replace,
    Skip,
    KeepBoth,
    /// Replace where the incoming item is newer, skip the rest (decided by [`Conflict::effective`]).
    KeepNewer,
    /// Keep whichever version is older: the destination stays when it is newer, else the incoming
    /// item replaces it (equal times keep the destination). Decided by [`Conflict::effective`].
    KeepOlder,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Op {
    Copy,
    Rename,
}

/// One file to copy, or one item to rename into place.
#[derive(Clone, Debug)]
struct Job {
    src: PathBuf,
    dst: PathBuf,
    size: u64,
    op: Op,
    /// The destination exists and is to be replaced.
    replace: bool,
    /// A restartable copy cut off earlier: carry it on where it stopped.
    resume: bool,
    /// Whether this job has its own `(source, destination)` undo pair (SF-027-C). Files inside a
    /// new folder tree are covered by the folder's pair and leave this false.
    undo: bool,
    /// Identity of the source when the plan was made (renames; SF-027-C.1).
    src_id: Option<FileId>,
    /// Identity of the object at `dst` when a conflict was planned for replacement (SF-027-C.1).
    planned_dst_id: Option<FileId>,
    /// Identity of the destination file (or `.rfpart` temporary) this run created before writing
    /// its data (`X` record; SF-027-C.1). A partial file left by a cut is removed or carried on
    /// only while its identity still matches this one.
    started_id: Option<FileId>,
    /// The job runs without an undo proof of its destination (an older journal that carries no
    /// identities): a failure is not handed to the shell, which could overwrite the destination
    /// (SF-027-C.1).
    undo_skipped: bool,
    /// Loaded from a journal after a crash: nothing at its destination is assumed to be ours
    /// without a recorded identity (SF-027-C.1).
    resumed: bool,
}

/// What a transfer will do, worked out before anything is written.
#[derive(Default)]
struct Plan {
    #[cfg(test)]
    stop_after_jobs: Option<usize>,
    cancel: Arc<AtomicBool>,
    /// Folders to create (copies), parents first.
    dirs: Vec<PathBuf>,
    jobs: Vec<Job>,
    conflicts: Vec<(Conflict, Job)>,
    /// New folder roots (from `new_tree`): one undo item covers the whole tree (SF-027-C).
    undo_dirs: Vec<(PathBuf, PathBuf)>,
    /// Identity of every folder this operation created (from `T` records and this run; SF-027-C.1).
    dir_ids: HashMap<PathBuf, FileId>,
    /// (source folder, its new copy): attributes are copied once the contents are in.
    new_dirs: Vec<(PathBuf, PathBuf)>,
    /// Source folders whose contents are taken file by file (moves remove them when empty).
    src_dirs: Vec<PathBuf>,
    /// Source items the user chose to leave at the source (`Resolve::Skip`).
    skipped: Vec<PathBuf>,
    /// Top-level sources for the shell engine.
    whole: Vec<PathBuf>,
    /// Destination paths this plan writes (lowercase), so "keep both" picks a free name.
    taken: HashSet<String>,
}

/// Whether two paths are the same file or folder (volume serial and file index).
fn same_file(a: &Path, b: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};
    // (std opens long paths and resolves `..`; no access rights needed, folders too)
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    let id = |p: &Path| -> Option<(u32, u32, u32)> {
        let f = std::fs::OpenOptions::new()
            .access_mode(0)
            .share_mode(7)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(p)
            .ok()?;
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        unsafe { GetFileInformationByHandle(HANDLE(f.as_raw_handle()), &mut info) }.ok()?;
        Some((info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow))
    };
    matches!((id(a), id(b)), (Some(x), Some(y)) if x == y)
}

fn key(p: &Path) -> String {
    p.to_string_lossy().to_lowercase()
}

/// Shared with `fileops::lands_inside`: a junction or link at the source is not followed when
/// resolving a destination that may lead back into it (SF-029-A, issue 3283).
pub(crate) fn is_reparse(m: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
}

/// A link or junction somewhere in the tree: the shell copes with those.
struct HasLink;

impl Plan {
    fn stopping(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// Plans one top-level source; on a link inside it, nothing of it is kept and it goes to
    /// the shell whole.
    fn top(&mut self, src: &Path, dest_dir: &Path, rename: bool) {
        let Some(name) = src.file_name() else {
            self.whole.push(src.to_path_buf());
            return;
        };
        let dst = dest_dir.join(name);
        let meta = match std::fs::symlink_metadata(src) {
            Ok(m) if !is_reparse(&m) => m,
            _ => {
                self.whole.push(src.to_path_buf());
                return;
            }
        };
        // a folder into itself or below itself: the app-level entries (`transfer`, `fileops::transfer_tracked`)
        // refuse it before planning (SF-029-A); a direct `copy()` hands it to the shell, which refuses it too
        if meta.is_dir() && inside(dest_dir, src) {
            self.whole.push(src.to_path_buf());
            return;
        }
        let mut sub = Plan { cancel: self.cancel.clone(), taken: std::mem::take(&mut self.taken), ..Default::default() };
        match sub.visit(src, &dst, &meta, rename) {
            Ok(()) => {
                self.taken = std::mem::take(&mut sub.taken);
                self.dirs.extend(sub.dirs);
                self.jobs.extend(sub.jobs);
                self.conflicts.extend(sub.conflicts);
                self.undo_dirs.extend(sub.undo_dirs);
                self.dir_ids.extend(sub.dir_ids);
                self.new_dirs.extend(sub.new_dirs);
                self.src_dirs.extend(sub.src_dirs);
            }
            Err(HasLink) => {
                if self.stopping() { return; }
                // drop what it reserved
                let mut taken = std::mem::take(&mut sub.taken);
                for j in sub.jobs.iter().chain(sub.conflicts.iter().map(|c| &c.1)) {
                    taken.remove(&key(&j.dst));
                }
                for d in &sub.dirs {
                    taken.remove(&key(d));
                }
                self.taken = taken;
                self.whole.push(src.to_path_buf());
            }
        }
    }

    fn visit(&mut self, src: &Path, dst: &Path, meta: &std::fs::Metadata, rename: bool) -> Result<(), HasLink> {
        if self.stopping() { return Ok(()); }
        // already planned by another source of this transfer (same name from two folders)
        if self.taken.contains(&key(dst)) {
            let free = self.free_name(dst, meta.is_dir());
            return self.visit(src, &free, meta, rename);
        }
        let there = std::fs::symlink_metadata(dst).ok();
        // the destination IS the source, reached by another path (Z: and \\nas\share, a
        // junction, subst): nothing to do. As a conflict, "Replace" wrote the file over itself
        // and a move then deleted the "source", the only copy.
        if there.is_some() && same_file(src, dst) {
            return Ok(());
        }
        match there {
            None if rename => {
                self.taken.insert(key(dst));
                self.jobs.push(Job {
                    src: src.into(),
                    dst: dst.into(),
                    size: RENAME_WEIGHT,
                    op: Op::Rename,
                    replace: false,
                    resume: false,
                    undo: true,
                    src_id: fileid::proof_of_path(src),
                    planned_dst_id: None,
                    started_id: None,
                    undo_skipped: false,
                    resumed: false,
                });
            }
            None if meta.is_dir() => {
                self.new_tree(src, dst)?;
                self.undo_dirs.push((src.into(), dst.into()));
            }
            None => {
                self.taken.insert(key(dst));
                self.jobs.push(Job {
                    src: src.into(),
                    dst: dst.into(),
                    size: meta.len(),
                    op: Op::Copy,
                    replace: false,
                    resume: false,
                    undo: true,
                    src_id: None,
                    planned_dst_id: None,
                    started_id: None,
                    undo_skipped: false,
                    resumed: false,
                });
            }
            // folder onto folder: merge, item by item
            Some(d) if meta.is_dir() && d.is_dir() && !is_reparse(&d) => {
                self.src_dirs.push(src.into());
                let rd = std::fs::read_dir(src).map_err(|_| HasLink)?;
                for e in rd.flatten() {
                    if self.stopping() { return Ok(()); }
                    let m = std::fs::symlink_metadata(e.path()).map_err(|_| HasLink)?;
                    if is_reparse(&m) {
                        return Err(HasLink);
                    }
                    self.visit(&e.path(), &dst.join(e.file_name()), &m, rename)?;
                }
            }
            Some(d) => {
                use std::os::windows::fs::MetadataExt;
                let c = Conflict {
                    src: src.into(),
                    dst: dst.into(),
                    src_dir: meta.is_dir(),
                    dst_dir: d.is_dir(),
                    src_size: if meta.is_dir() { 0 } else { meta.len() },
                    dst_size: if d.is_dir() { 0 } else { d.file_size() },
                    src_time: meta.modified().ok(),
                    dst_time: d.modified().ok(),
                };
                if meta.is_dir() {
                    // walked now, so a link inside is found before anything is asked
                    check_tree(src, &self.cancel)?;
                }
                let size = if rename { RENAME_WEIGHT } else { meta.len() };
                self.conflicts.push((c, Job {
                    src: src.into(),
                    dst: dst.into(),
                    size,
                    op: if rename { Op::Rename } else { Op::Copy },
                    replace: false,
                    resume: false,
                    undo: true,
                    src_id: rename.then(|| fileid::proof_of_path(src)).flatten(),
                    planned_dst_id: fileid::proof_of_path(dst),
                    started_id: None,
                    undo_skipped: false,
                    resumed: false,
                }));
            }
        }
        Ok(())
    }

    /// A whole new folder: its folders and files (copies).
    fn new_tree(&mut self, src: &Path, dst: &Path) -> Result<(), HasLink> {
        self.taken.insert(key(dst));
        self.dirs.push(dst.into());
        self.new_dirs.push((src.into(), dst.into()));
        let mut stack = vec![(src.to_path_buf(), dst.to_path_buf())];
        while let Some((from, to)) = stack.pop() {
            if self.stopping() { return Ok(()); }
            let rd = std::fs::read_dir(&from).map_err(|_| HasLink)?;
            for e in rd.flatten() {
                if self.stopping() { return Ok(()); }
                let m = e.metadata().map_err(|_| HasLink)?;
                if is_reparse(&m) {
                    return Err(HasLink);
                }
                let (a, b) = (e.path(), to.join(e.file_name()));
                if m.is_dir() {
                    self.dirs.push(b.clone());
                    self.new_dirs.push((a.clone(), b.clone()));
                    stack.push((a, b));
                } else {
                    self.jobs.push(Job {
                        src: a,
                        dst: b,
                        size: m.len(),
                        op: Op::Copy,
                        replace: false,
                        resume: false,
                        undo: false,
                        src_id: None,
                        planned_dst_id: None,
                        started_id: None,
                        undo_skipped: false,
                        resumed: false,
                    });
                    #[cfg(test)]
                    if self.stop_after_jobs == Some(self.jobs.len()) {
                        self.cancel.store(true, Ordering::Relaxed);
                    }
                }
            }
        }
        Ok(())
    }

    /// Applies the user's answers to the conflicts.
    fn resolve(&mut self, answers: &[Resolve]) {
        let conflicts = std::mem::take(&mut self.conflicts);
        for ((c, mut job), r) in conflicts.into_iter().zip(answers.iter().copied()) {
            if self.stopping() { break; }
            // "keep newer"/"keep older" resolve to replace or skip here (the interface shows the same outcome)
            let mut r = c.effective(r);
            // SF-029-A (issue 2190): two sources of one name into one existing destination (a\rapor.txt and
            // b\rapor.txt over hedef\rapor.txt) were each asked; "Replace" to both planned two writes onto one
            // path, the second overwrote the first, and a move then deleted both sources leaving one file.
            // The first "Replace" reserves the name; a later one is kept beside it as "Keep both" does.
            if r == Resolve::Replace && self.taken.contains(&key(&job.dst)) {
                r = Resolve::KeepBoth;
            }
            match r {
                Resolve::Skip => { self.skipped.push(c.src.clone()); }
                Resolve::Replace => {
                    job.replace = true;
                    self.taken.insert(key(&job.dst));
                    self.jobs.push(job);
                }
                Resolve::KeepBoth => {
                    let dst = self.free_name(&c.dst, c.src_dir);
                    if job.op == Op::Rename || !c.src_dir {
                        self.taken.insert(key(&dst));
                        self.jobs.push(Job { dst, planned_dst_id: None, ..job });
                    } else if self.new_tree(&c.src, &dst).is_ok() {
                        self.undo_dirs.push((c.src.clone(), dst));
                    }
                }
                // already turned into replace or skip by `Conflict::effective` above
                Resolve::KeepNewer | Resolve::KeepOlder => {}
            }
        }
    }

    /// "name (2).ext", "name (3).ext", … : the first that neither exists nor is planned.
    fn free_name(&self, dst: &Path, is_dir: bool) -> PathBuf {
        let dir = dst.parent().unwrap_or(Path::new(""));
        let name = dst.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let (stem, ext) = match name.rfind('.') {
            Some(i) if i > 0 && !is_dir => (name[..i].to_string(), name[i..].to_string()),
            _ => (name.clone(), String::new()),
        };
        (2..)
            .map(|n| dir.join(format!("{stem} ({n}){ext}")))
            .find(|p| self.stopping() || (!self.taken.contains(&key(p)) && std::fs::symlink_metadata(p).is_err()))
            .expect("a free name")
    }
}

/// Errors if there is a link or junction anywhere under `dir`.
fn check_tree(dir: &Path, cancel: &AtomicBool) -> Result<(), HasLink> {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        if cancel.load(Ordering::Relaxed) { return Ok(()); }
        for e in std::fs::read_dir(&d).map_err(|_| HasLink)?.flatten() {
            if cancel.load(Ordering::Relaxed) { return Ok(()); }
            let m = e.metadata().map_err(|_| HasLink)?;
            if is_reparse(&m) {
                return Err(HasLink);
            }
            if m.is_dir() {
                stack.push(e.path());
            }
        }
    }
    Ok(())
}

/// Plans `sources` into `dest_dir`: what goes where, and what clashes.
#[cfg(test)]
fn plan(sources: &[PathBuf], dest_dir: &Path, rename: bool) -> Plan {
    plan_until(sources, dest_dir, rename, Default::default())
}

fn plan_until(sources: &[PathBuf], dest_dir: &Path, rename: bool, cancel: Arc<AtomicBool>) -> Plan {
    let mut p = Plan { cancel, ..Default::default() };
    for s in sources {
        if p.stopping() { break; }
        p.top(s, dest_dir, rename);
    }
    p
}

/// Big files first, then the rest taken from each folder in turn.
#[cfg(test)]
fn order(jobs: Vec<Job>) -> Vec<Job> {
    order_until(jobs, &AtomicBool::new(false))
}

fn order_until(jobs: Vec<Job>, cancel: &AtomicBool) -> Vec<Job> {
    let (mut big, small): (Vec<Job>, Vec<Job>) = jobs.into_iter().take_while(|_| !cancel.load(Ordering::Relaxed)).partition(|j| j.size >= BIG);
    if cancel.load(Ordering::Relaxed) { return Vec::new(); }
    big.sort_by_key(|j| std::cmp::Reverse(j.size));
    let mut folders: Vec<std::collections::VecDeque<Job>> = Vec::new();
    let mut at: std::collections::HashMap<PathBuf, usize> = Default::default();
    for j in small {
        if cancel.load(Ordering::Relaxed) { return Vec::new(); }
        let parent = j.dst.parent().map(Path::to_path_buf).unwrap_or_default();
        let ix = *at.entry(parent).or_insert_with(|| {
            folders.push(Default::default());
            folders.len() - 1
        });
        folders[ix].push_back(j);
    }
    let mut out = big;
    loop {
        let before = out.len();
        folders.retain_mut(|q| {
            if let Some(j) = q.pop_front() {
                out.push(j);
            }
            !q.is_empty()
        });
        if out.len() == before || cancel.load(Ordering::Relaxed) {
            break;
        }
    }
    out
}

/// Progress, pause, speed limit and cancel, shared by the copy threads.
struct Run<'a> {
    tracker: &'a Tracker,
    /// In temporary names (".name.<tag>.rfpart"): the journal's id (the same when the job is
    /// resumed, so a restartable copy finds its partial file again), else the process id.
    tag: String,
    /// Journaled: big files are copied restartably.
    restartable: bool,
    total: u64,
    done: AtomicU64,
    /// Turned non-zero to stop CopyFile2 (it removes the partial file).
    cancel: AtomicI32,
    /// Speed limit clock: (since, bytes counted since then).
    clock: Mutex<(Instant, u64)>,
    /// Report throttle (SF-027-D+E): `report_epoch` starts one second in the past so the first
    /// chunk reports at once; `last_report_ms` is the elapsed millisecond of the last report.
    /// An atomic compare-exchange replaces a mutex taken on every CopyFile2 callback.
    report_epoch: Instant,
    last_report_ms: AtomicU64,
}

impl Run<'_> {
    fn cancelled(&self) -> bool {
        if self.tracker.cancel.load(Ordering::Relaxed) {
            self.cancel.store(1, Ordering::Relaxed);
        }
        self.cancel.load(Ordering::Relaxed) != 0
    }

    /// Blocks while paused; the paused time doesn't count against the speed limit.
    fn wait_if_paused(&self) {
        if !self.tracker.paused.load(Ordering::Relaxed) {
            return;
        }
        let from = Instant::now();
        while self.tracker.paused.load(Ordering::Relaxed) && !self.cancelled() {
            std::thread::sleep(Duration::from_millis(100));
        }
        let mut c = self.clock.lock().unwrap();
        c.0 += from.elapsed();
    }

    fn add(&self, bytes: u64, name: Option<&Path>) {
        self.done.fetch_add(bytes, Ordering::Relaxed);
        let limit = self.tracker.limit.load(Ordering::Relaxed);
        if limit > 0 {
            let wait = {
                let mut c = self.clock.lock().unwrap();
                c.1 += bytes;
                let due = Duration::from_secs_f64(c.1 as f64 / limit as f64);
                due.saturating_sub(c.0.elapsed())
            };
            if !wait.is_zero() {
                std::thread::sleep(wait.min(Duration::from_millis(500)));
            }
        }
        let now = self.report_epoch.elapsed().as_millis() as u64;
        let last = self.last_report_ms.load(Ordering::Relaxed);
        if now.saturating_sub(last) >= 50
            && self.last_report_ms.compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed).is_ok()
        {
            self.report(name);
        }
    }

    fn report(&self, name: Option<&Path>) {
        let d = self.done.load(Ordering::Relaxed).min(self.total);
        let permille = (d as u128 * 1000 / self.total.max(1) as u128) as u32;
        // the bytes first: the interface reads them when the report below reaches it
        self.tracker.bytes.set(d, self.total);
        (self.tracker.on_progress)(1000, permille, name.and_then(|n| n.file_name()).map(|n| n.to_string_lossy().into_owned()));
    }
}

/// CopyFile2's per-file callback context.
struct FileCtx<'a> {
    run: &'a Run<'a>,
    name: &'a Path,
    sent: Cell<u64>,
}

unsafe extern "system" fn on_chunk(msg: *const COPYFILE2_MESSAGE, ctx: *const core::ffi::c_void) -> COPYFILE2_MESSAGE_ACTION {
    // SAFETY: CopyFile2 calls back on the copying thread while `ctx` (a FileCtx on that
    // thread's stack) is alive.
    let (msg, ctx) = unsafe { (&*msg, &*(ctx as *const FileCtx)) };
    if msg.Type == COPYFILE2_CALLBACK_CHUNK_FINISHED {
        let total = unsafe { msg.Info.ChunkFinished.uliTotalBytesTransferred };
        let delta = total.saturating_sub(ctx.sent.replace(total));
        ctx.run.add(delta, Some(ctx.name));
    }
    ctx.run.wait_if_paused();
    if ctx.run.cancelled() { COPYFILE2_PROGRESS_CANCEL } else { COPYFILE2_PROGRESS_CONTINUE }
}

/// A handle on `src` held while it is copied, that lets it be read and written but not deleted, moved or renamed: issue 608, a
/// source deleted mid-copy (CopyFile2 lets it go) was copied on to the end and only then reported missing. Now deleting it says it is
/// in use, as Explorer does while it copies a file. It has read access, never used: a handle with attributes access alone keeps no
/// sharing, so it would hold nothing. `None` when it can't be had, and the copy goes on without it.
fn hold_source(src: &Path) -> Option<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_SHARE_READ_WRITE: u32 = 1 | 2;
    std::fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ_WRITE).open(src).ok()
}

/// Sources at least this big are held while they are copied ([`hold_source`]).
const HOLD_MIN: u64 = 1 << 20;

/// Whether a file is copied restartably ([`RESTARTABLE_MIN`]): with a journal, big enough, and not onto the network. On an SMB share
/// Windows writes a restartable copy in 64 KB pieces instead of 1 MB ones, and a 2.5 GB file went at 35 MB/s instead of 100 (issue
/// 938). A network copy cut off by a crash starts that one file over, as every file under 2 GB does; the journal still skips the
/// files that were done.
fn copies_restartably(journal: bool, size: u64, dst: &Path) -> bool {
    journal && size >= RESTARTABLE_MIN && !crate::drives::is_network_path(dst)
}

/// Copies `src` into `dst`, a file this operation created or opened itself (so its name cannot be
/// swapped while it is written; SF-027-C.1).
fn copy_file(src: &Path, dst: &Path, size: u64, run: &Run) -> windows::core::Result<()> {
    // (let go when this returns: a move deletes the source after it). Only a file big enough to take a while is held: the second
    // handle more than doubled the time of each small file (10,000 files of 4 KB to another NVMe: 2.46 s held, 1.03 s not;
    // robocopy /MT:16 0.97 s), most likely because CopyFile2 then can't take its oplock on the source, and a file copied in well
    // under a millisecond has no time to be deleted halfway (issue 608 was about big files).
    let _held = (size >= HOLD_MIN).then(|| hold_source(src)).flatten();
    let (s, d) = (long_path(src), long_path(dst));
    // Buffered, like Explorer: unbuffered writes of big files measured twice as slow
    // (1 GB: 755 ms against Windows' 348 ms; buffered 285 against 265).
    let mut flags = 0u32;
    if copies_restartably(run.restartable, size, dst) {
        flags |= COPY_FILE_RESTARTABLE.0;
    }
    let ctx = FileCtx { run, name: src, sent: Cell::new(0) };
    let params = COPYFILE2_EXTENDED_PARAMETERS {
        dwSize: std::mem::size_of::<COPYFILE2_EXTENDED_PARAMETERS>() as u32,
        dwCopyFlags: windows::Win32::Storage::FileSystem::COPYFILE_FLAGS(flags),
        pfCancel: run.cancel.as_ptr() as *mut windows_core::BOOL,
        pProgressRoutine: Some(on_chunk),
        pvCallbackContext: &ctx as *const FileCtx as *mut core::ffi::c_void,
    };
    let r = unsafe { CopyFile2(PCWSTR(s.as_ptr()), PCWSTR(d.as_ptr()), Some(&params)) };
    // whatever the callback didn't count (an empty file reports no chunk)
    run.add(size.max(1).saturating_sub(ctx.sent.get()), None);
    r
}

/// A temporary name next to `dst` for a copy that replaces it.
fn part_name(dst: &Path, tag: &str) -> PathBuf {
    let name = dst.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    dst.with_file_name(format!(".{name}.{tag}.rfpart"))
}

/// A temporary name next to `dst` the original is moved to while a replace swaps in the new copy
/// (SF-027-C.1).
fn old_part_name(dst: &Path, tag: &str) -> PathBuf {
    part_name(dst, &format!("{tag}-old"))
}

/// Whether a replace job's original is already moved aside at its temporary name (a cut between
/// the two swaps, or a swap that could not put it back). Cancelling or failing such a job must not
/// delete its temporary or close the journal, or the user's original would stay hidden with
/// nothing left to resume (SF-027-C.1). The temporary name carries this journal's unique tag, and
/// a completed job is handled as done before this check.
fn old_displaced(j: &Job, tag: &str) -> bool {
    j.replace && std::fs::symlink_metadata(old_part_name(&j.dst, tag)).is_ok()
}

/// [`old_displaced`] for a job resumed from a journal (only those can have an original displaced
/// by an earlier cut; SF-027-C.1).
fn stranded_old(j: &Job, tag: &str) -> bool {
    j.resumed && old_displaced(j, tag)
}

/// Removes the file at `path` only through a handle whose identity still matches `id`: a swapped
/// path or an unproven file system leaves the object alone. On a file system without identities
/// the file was created exclusively under this name and is removed through an opened handle
/// (SF-027-C.1).
fn remove_verified(path: &Path, id: Option<FileId>) {
    if id.is_none() && fileid::is_weak(path) {
        if let Ok((f, _)) = fileid::open_exclusive(path, None) {
            let _ = fileid::delete_handle(f);
        }
        return;
    }
    if let Ok(f) = fileid::open_verified(path, id, fileid::DELETE) {
        let _ = fileid::delete_handle(f);
    }
}

/// Removes a stale temporary file through an opened handle; a foreign object swapped into the
/// name between the identity read and the open is left alone. On a file system without
/// identities the unique tagged name is the only ownership there is, and the delete still goes
/// through the opened handle (SF-027-C.1).
fn remove_part(path: &Path) {
    if let Some(id) = fileid::proof_of_path(path) {
        if let Ok(f) = fileid::open_verified(path, Some(id), fileid::DELETE) {
            let _ = fileid::delete_handle(f);
        }
    } else if fileid::is_weak(path) {
        if let Ok((f, _)) = fileid::open_exclusive(path, None) {
            let _ = fileid::delete_handle(f);
        }
    }
}

/// Removes a temporary `.rfpart` left by a cut only when it is the object this run created: its
/// identity must match the `X` record (v4). An older journal has no identities and keeps removing
/// its unique temporary name through a handle (SF-027-C.1).
fn clean_part(path: &Path, undo_capable: bool, started: Option<FileId>) {
    if undo_capable {
        if let (Some(recorded), Some(actual)) = (started, fileid::proof_of_path(path)) {
            if recorded == actual {
                remove_verified(path, Some(actual));
            }
        } else if started.is_none() && fileid::is_weak(path) {
            // A file system without identities cannot give the temporary an identity; the
            // unique tagged name is all there is (as for an older journal; SF-027-C.1).
            remove_part(path);
        }
    } else {
        remove_part(path);
    }
}

/// Removes the replaced original left at a temporary name by an earlier cut, only when its
/// identity proves it is the object planned for replacement; on a file system without
/// identities only the unique tagged name identifies it (SF-027-C.1).
fn remove_old(path: &Path, planned: Option<FileId>) {
    if planned.is_some() {
        if let Ok(h) = fileid::open_verified_exclusive(path, planned) {
            let _ = fileid::delete_handle(h);
        }
    } else if fileid::is_weak(path) {
        if let Ok((h, _)) = fileid::open_exclusive(path, None) {
            let _ = fileid::delete_handle(h);
        }
    }
}

/// A copy into `to` (a file this job creates: `j.dst` for a plain copy, the temporary `.rfpart`
/// for a replace). The file is created exclusively and held open with a handle that denies
/// delete sharing, so a swapped path can neither receive the data nor be claimed as ours; a
/// resumed restartable copy opens the partial file the same way and carries on (SF-027-C.1).
/// Returns the identity of the file the copy wrote (None on a file system without identities).
fn copy_or_resume(j: &Job, to: &Path, run: &Run, started: Option<(&Jr, usize)>) -> Result<Option<FileId>, JobFail> {
    if j.resume {
        match fileid::open_for_write(to) {
            Ok((held, id)) => {
                // The partial file must still be the object this run created: a swapped file or
                // an identity that cannot be compared is left alone (SF-027-C.1). An older
                // journal has no identities at all and keeps its previous behaviour.
                if id != j.started_id && !j.undo_skipped {
                    return Err(JobFail::Unverified);
                }
                let r = copy_file(&j.src, to, j.size, run);
                drop(held);
                match r {
                    Ok(()) => {
                        log::info!("fastcopy: carried on {} where it stopped", j.dst.display());
                        return Ok(id);
                    }
                    Err(e) if run.cancelled() => {
                        // Cancelling leaves nothing to resume: remove the partial file this
                        // verified handle wrote, by its identity (SF-027-C.1). A replace job
                        // whose original is already moved aside keeps its temporary: the journal
                        // stays for a later resume (SF-027-C.1).
                        if !old_displaced(j, &run.tag) {
                            remove_verified(to, id);
                        }
                        return Err(JobFail::Shell(e));
                    }
                    Err(e) => {
                        log::info!("fastcopy: resume of {} failed ({e}), copying it again", j.dst.display());
                        // Only a file whose identity was proven (or one on a file system without
                        // identities that was opened exclusively) is removed; anything else is
                        // left alone (and the fresh copy below then fails without touching it).
                        remove_verified(to, id);
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Err(JobFail::Unverified),
            Err(e) => return Err(JobFail::Shell(windows::core::Error::from(e))),
        }
    }
    let (held, id) = match fileid::create_exclusive(to) {
        Ok(v) => v,
        // Something else took the name: never overwrite it and never hand it to the shell
        // (SF-027-C.1).
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Err(JobFail::Unverified),
        Err(e) => return Err(JobFail::Shell(windows::core::Error::from(e))),
    };
    // Record the identity of the file just created before writing into it, so a cut leaves a
    // provable partial file that a resume may finish or remove (SF-027-C.1).
    if let (Some(id), Some((jr, ji))) = (id, started) {
        jr.created(ji, id);
    }
    let r = copy_file(&j.src, to, j.size, run);
    drop(held);
    if r.is_err() && !(run.cancelled() && old_displaced(j, &run.tag)) {
        remove_verified(to, id);
    }
    r.map_err(JobFail::Shell)?;
    Ok(id)
}

/// Whether a copy into a WSL distribution drops the download mark Windows writes beside it (Settings > Files & folders). Set by
/// the app before each transfer.
pub static DROP_WSL_ZONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether `p` is inside a WSL distribution (`\\wsl.localhost\<distro>` or `\\wsl$\<distro>`, also in the `\\?\UNC\` spelling).
pub fn on_wsl(p: &Path) -> bool {
    let s = p.to_string_lossy().to_lowercase();
    let s = s.strip_prefix(r"\\?\unc\").or_else(|| s.strip_prefix(r"\\")).unwrap_or("");
    s.starts_with(r"wsl.localhost\") || s.starts_with(r"wsl$\")
}

/// The files the download mark becomes beside `file` on a WSL drive, in both spellings.
///
/// WHY (a user on Discord, 2026-11-20: "Automatically delete Zone.Identifier files that Windows creates after every new file is
/// copied into a WSL drive"): CopyFile2 brings a downloaded file's `Zone.Identifier` stream along. A WSL distribution's file system
/// has no streams, so its file server stores the stream as a file of its own named "file:Zone.Identifier", which Windows lists with
/// the colon as U+F03A (the private-use stand-in WSL gives characters Windows names can't have). Both spellings are tried: the
/// stream's own (the file server maps it to that file) and the listed one.
fn wsl_zone_files(file: &Path) -> [PathBuf; 2] {
    let mut a = file.as_os_str().to_owned();
    a.push(":Zone.Identifier");
    let mut b = file.as_os_str().to_owned();
    b.push("\u{F03A}Zone.Identifier");
    [PathBuf::from(a), PathBuf::from(b)]
}

/// Removes the download mark's file beside a copy that landed on a WSL drive, when the setting asks for it.
fn drop_wsl_zone(dst: &Path) {
    if !DROP_WSL_ZONE.load(Ordering::Relaxed) || !on_wsl(dst) {
        return;
    }
    for f in wsl_zone_files(dst) {
        if std::fs::remove_file(&f).is_ok() {
            log::info!("fastcopy: dropped the download mark beside {}", dst.display());
            break;
        }
    }
}

/// What one finished job left at its destination: the identity Undo and a later resume check
/// before acting on it (SF-027-C.1). `None` when the file system gives no strong identity.
#[derive(Clone, Copy, Debug, Default)]
struct JobProof {
    id: Option<FileId>,
}

/// Why a job did not finish: a Windows failure leaves the item to the shell's engine; an
/// unverified destination must be left alone and reported instead (SF-027-C.1).
#[derive(Debug)]
enum JobFail {
    Shell(windows::core::Error),
    Unverified,
}

/// Whether a rename error means the destination name is taken: either Windows says so or
/// something is at the path (access denied on an occupied name is still an occupied name).
fn occupied(e: &std::io::Error, path: &Path) -> bool {
    fileid::is_destination_occupied(e) || std::fs::symlink_metadata(path).is_ok()
}

/// Opens the destination of a replace job: `Some(handle)` when it exists and is still the object
/// planned for replacement, `None` when it is gone (a resume after a crash between the swaps).
/// A fresh job on a file system without an identity still replaces through the handle it opens;
/// a resumed job, a different object, an identity that was not recorded at planning and any
/// failure to check are all reported unverified: the destination is left alone and never handed
/// to the shell (SF-027-C.1).
fn open_replace_target(dst: &Path, planned: Option<FileId>, resumed: bool) -> Result<Option<std::fs::File>, JobFail> {
    match planned {
        Some(planned) => match fileid::open_verified_exclusive(dst, Some(planned)) {
            Ok(f) => Ok(Some(f)),
            Err(fileid::VerifyError::Missing) => Ok(None),
            Err(_) => Err(JobFail::Unverified),
        },
        None => match fileid::open_exclusive(dst, None) {
            // A strong file system gives an identity that was not recorded at planning, so the
            // object cannot be confirmed as the planned one.
            Ok((_, Some(_))) => Err(JobFail::Unverified),
            Ok((f, None)) if !resumed => Ok(Some(f)),
            Ok((_, None)) => Err(JobFail::Unverified),
            Err(fileid::VerifyError::Missing) => Ok(None),
            Err(_) => Err(JobFail::Unverified),
        },
    }
}

/// Puts the object of the open handle `from` at `dst` for a replace job, once the destination
/// was opened as the planned object (`old`). Both are open handles: the verified original is
/// moved aside through its handle, `from` takes the free name through its handle without
/// replacing anything that may have appeared there, and the original is deleted through its
/// handle. A failed swap puts the original back; a crash between the two renames leaves the
/// original at a temporary name and `from` in place, which a resume finishes and cleans up
/// (SF-027-C.1).
fn swap_in(from: &std::fs::File, dst: &Path, planned: Option<FileId>, old: Option<std::fs::File>, tag: &str) -> Result<(), JobFail> {
    let old_name = old_part_name(dst, tag);
    let Some(h) = old else {
        // the original was already moved aside by a cut: finish into the free name, then remove
        // the verified original from its temporary name
        return match fileid::rename_handle_keep(from, dst, false) {
            Ok(()) => {
                remove_old(&old_name, planned);
                Ok(())
            }
            // A name that became occupied is not ours to overwrite (SF-027-C.1).
            Err(e) if occupied(&e, dst) => Err(JobFail::Unverified),
            Err(e) => Err(JobFail::Shell(windows::core::Error::from(e))),
        };
    };
    if let Err(e) = fileid::rename_handle_keep(&h, &old_name, false) {
        // A temporary name taken by something else: the destination stays as it was.
        return if occupied(&e, &old_name) {
            Err(JobFail::Unverified)
        } else {
            Err(JobFail::Shell(windows::core::Error::from(e)))
        };
    }
    match fileid::rename_handle_keep(from, dst, false) {
        Ok(()) => {
            let _ = fileid::delete_handle(h);
            Ok(())
        }
        Err(e) => {
            // Put the original back when its name is still free; if something else took the
            // name meanwhile, leave the original at the temporary name (never deleted by path)
            // and report the destination as unverified instead of handing it to the shell.
            match fileid::rename_handle_keep(&h, dst, false) {
                Ok(()) => Err(JobFail::Shell(windows::core::Error::from(e))),
                Err(_) => Err(JobFail::Unverified),
            }
        }
    }
}

/// One job; `Err` = leave it to the shell, or an unverified destination that must stay untouched.
#[cfg(test)]
fn run_job(j: &Job, run: &Run) -> Result<JobProof, JobFail> {
    run_job_started(j, run, None)
}

/// Like [`run_job`], recording the identity of a destination file it creates in the journal
/// before writing its data (SF-027-C.1).
fn run_job_started(j: &Job, run: &Run, started: Option<(&Jr, usize)>) -> Result<JobProof, JobFail> {
    let r = run_job_inner(j, run, started);
    if r.is_ok() && j.op == Op::Copy {
        drop_wsl_zone(&j.dst);
    }
    r
}

fn run_job_inner(j: &Job, run: &Run, started: Option<(&Jr, usize)>) -> Result<JobProof, JobFail> {
    match j.op {
        Op::Rename => {
            // Open the source through a handle and check it is the planned object before it is
            // moved: a source path swapped after planning or a crash is never moved in its place
            // (SF-027-C.1).
            let (src_h, src_id) = match fileid::open_exclusive(&j.src, j.src_id) {
                // The source had no recorded identity when planned, but this file system can
                // prove one now: the path may have been swapped since, so leave it alone
                // (SF-027-C.1).
                Ok((_, Some(_))) if j.src_id.is_none() => return Err(JobFail::Unverified),
                Ok(v) => v,
                Err(fileid::VerifyError::Missing) => {
                    // ERROR_FILE_NOT_FOUND: the shell reports a vanished source as before.
                    return Err(JobFail::Shell(windows::core::Error::from(std::io::Error::from_raw_os_error(2))));
                }
                // Mismatch, an unproven source and a failure to check it all leave the source
                // alone; the shell would move whatever is at the path (SF-027-C.1).
                Err(_) => return Err(JobFail::Unverified),
            };
            let old = if j.replace { open_replace_target(&j.dst, j.planned_dst_id, j.resumed)? } else { None };
            let r = if j.replace {
                swap_in(&src_h, &j.dst, j.planned_dst_id, old, &run.tag).map_err(|e| match e {
                    // Once the destination was opened as the planned original it is never handed
                    // to the shell, which would replace whatever is at the path (SF-027-C.1).
                    JobFail::Shell(err) => {
                        log::warn!("fastcopy: {} not replaced: {err}", j.dst.display());
                        JobFail::Unverified
                    }
                    other => other,
                })
            } else {
                match fileid::rename_handle_keep(&src_h, &j.dst, false) {
                    Ok(()) => Ok(()),
                    // A destination that appeared meanwhile is left alone, never handed to the
                    // shell (SF-027-C.1).
                    Err(e) if occupied(&e, &j.dst) => Err(JobFail::Unverified),
                    Err(e) => Err(JobFail::Shell(windows::core::Error::from(e))),
                }
            };
            drop(src_h);
            run.add(j.size, Some(&j.src));
            r?;
            // a rename keeps the object's identity: the destination is the source itself
            Ok(JobProof { id: src_id })
        }
        Op::Copy if j.replace => {
            // The destination is checked and held before the copy: its name cannot be swapped
            // while the copy runs, and a foreign or unprovable object is never touched.
            let old = open_replace_target(&j.dst, j.planned_dst_id, j.resumed)?;
            let tmp = part_name(&j.dst, &run.tag);
            if !j.resume {
                // A temporary left by an earlier attempt is removed only when its identity is
                // the one recorded for it; a legacy journal keeps its old name-based cleanup
                // (SF-027-C.1).
                clean_part(&tmp, j.started_id.is_some() || !j.undo_skipped, j.started_id);
            }
            let id = match copy_or_resume(j, &tmp, run, started) {
                Ok(id) => id,
                Err(JobFail::Shell(err)) => {
                    // The destination was already opened as the planned original: a failure of
                    // the copy is never handed to the shell, which would replace the path
                    // without checking it (SF-027-C.1).
                    drop(old);
                    log::warn!("fastcopy: {} not replaced: {err}", j.dst.display());
                    return Err(JobFail::Unverified);
                }
                Err(e) => {
                    drop(old);
                    return Err(e);
                }
            };
            if run.cancelled() {
                drop(old);
                if !old_displaced(j, &run.tag) {
                    remove_verified(&tmp, id);
                }
                return Err(JobFail::Shell(windows::Win32::Foundation::E_ABORT.into()));
            }
            drop_wsl_zone(&tmp);
            // Pin the temporary file through a handle carrying the identity we wrote and swap
            // that exact object into place: a path swapped meanwhile cannot redirect the swap
            // (SF-027-C.1).
            let (tmp_h, tmp_id) = match fileid::open_exclusive(&tmp, id) {
                // No identity was recorded for the copy, yet the file system now gives one: the
                // temporary file cannot be proven to be the one written.
                Ok((_, Some(_))) if id.is_none() => {
                    drop(old);
                    return Err(JobFail::Unverified);
                }
                Ok(v) => v,
                Err(_) => {
                    drop(old);
                    remove_verified(&tmp, id);
                    return Err(JobFail::Unverified);
                }
            };
            let proof = JobProof { id: tmp_id };
            if let Err(e) = swap_in(&tmp_h, &j.dst, j.planned_dst_id, old, &run.tag) {
                drop(tmp_h);
                remove_verified(&tmp, tmp_id);
                return Err(match e {
                    JobFail::Shell(err) => {
                        log::warn!("fastcopy: {} not replaced: {err}", j.dst.display());
                        JobFail::Unverified
                    }
                    other => other,
                });
            }
            drop(tmp_h);
            Ok(proof)
        }
        Op::Copy => {
            let id = copy_or_resume(j, &j.dst, run, started)?;
            Ok(JobProof { id })
        }
    }
}

/// What a transfer did here: undo items, files copied (source, copy), and what is left for
/// the shell.
#[derive(Default)]
pub struct Outcome {
    pub directory_error: Option<(PathBuf, std::io::Error)>,
    pub undo: Vec<UndoItem>,
    /// Single files that failed here: (source, destination folder).
    pub failed: Vec<(PathBuf, PathBuf)>,
    /// Top-level sources the shell should transfer whole.
    pub whole: Vec<PathBuf>,
    /// Files left untouched because their destination could not be confirmed as this
    /// operation's own object (SF-027-C.1).
    pub unverified: usize,
    copied: Vec<(PathBuf, PathBuf)>,
    src_dirs: Vec<PathBuf>,
    skipped: Vec<PathBuf>,
    cancelled: bool,
}

/// Plans, asks about conflicts, journals the plan and runs a transfer with our engine (`rename`
/// = a move on one volume). Everything it can't do is in the returned leftovers. The journal is
/// returned open: the caller closes it once `finish` is done (a crash before that leaves it).
fn execute(kind: Transfer, sources: &[PathBuf], dest_dir: &Path, tracker: &Tracker, threads: usize, rename: bool) -> (Outcome, Option<Jr>) {
    let stopped = || (Outcome { cancelled: true, ..Default::default() }, None);
    let mut p = plan_until(sources, dest_dir, rename, tracker.cancel.clone());
    if p.stopping() { return stopped(); }
    if !p.conflicts.is_empty() {
        let list: Vec<Conflict> = p.conflicts.iter().take_while(|_| !p.stopping()).map(|c| c.0.clone()).collect();
        if p.stopping() { return stopped(); }
        let answers = match &tracker.ask {
            Some(ask) => ask(&list),
            None => Some(vec![Resolve::KeepBoth; list.len()]),
        };
        match answers {
            Some(a) => p.resolve(&a),
            None => return (Outcome { cancelled: true, ..Default::default() }, None),
        }
    }
    if p.stopping() { return stopped(); }
    p.jobs = order_until(std::mem::take(&mut p.jobs), &tracker.cancel);
    if p.stopping() { return stopped(); }
    let jr = journal_start(kind, rename, tracker.verify_mode(), sources, dest_dir, &p);
    if p.stopping() { return (stopped().0, jr); }
    let out = run_jobs(p, tracker, threads, jr.as_ref().map(|j| (j, None)), Vec::new());
    (out, jr)
}

/// Creates the plan's folders and runs its jobs (already ordered) on `threads` threads.
/// `journal`: where finished jobs are recorded, and (for a resumed job) each run index's index in
/// the journal; `None` means the run order is the journal order.
/// `already`: (source, copy) pairs done before (a resumed job), checked and finished like the
/// rest.
fn run_jobs(p: Plan, tracker: &Tracker, threads: usize, journal: Option<(&Jr, Option<Vec<u32>>)>, already: Vec<(PathBuf, PathBuf)>) -> Outcome {
    run_jobs_prior(p, tracker, threads, journal, already, Vec::new(), Vec::new())
}

/// The undo record of a transfer: work claimed before a resume, then each new folder tree with
/// the identity of every folder and file it holds, then each finished job with its own item.
/// Only objects whose identity was recorded are offered to Undo; an unproven tree root leaves
/// only its proven files (SF-027-C.1).
/// `done` is sorted by job index. The undo roots are indexed once and every entry walks only its
/// own ancestors, so many folder roots no longer rescan every folder and job per root
/// (SF-027-D+E).
fn collect_undo(
    p: &Plan,
    done: &[(usize, Option<FileId>)],
    prior_undo: Vec<UndoItem>,
    prior_done_ids: &[(PathBuf, PathBuf, FileId)],
) -> Vec<UndoItem> {
    debug_assert!(done.windows(2).all(|w| w[0].0 < w[1].0), "done indices are sorted and unique");
    let mut undo = prior_undo;
    let roots_len = p.undo_dirs.len();
    let root_ids: Vec<Option<FileId>> = p.undo_dirs.iter().map(|(_, d)| p.dir_ids.get(d).copied()).collect();
    let mut trees: Vec<Vec<TreeEntry>> = vec![Vec::new(); roots_len];
    let mut plains: Vec<Vec<UndoItem>> = vec![Vec::new(); roots_len];
    let mut root_index: HashMap<&Path, Vec<usize>> = HashMap::with_capacity(roots_len);
    for (k, (_, dst_root)) in p.undo_dirs.iter().enumerate() {
        root_index.entry(dst_root.as_path()).or_default().push(k);
    }
    if roots_len > 0 {
        for (dir, id) in &p.dir_ids {
            let mut cur = dir.parent();
            while let Some(at) = cur {
                if let Some(ks) = root_index.get(at) {
                    for &k in ks {
                        if root_ids[k].is_some()
                            && let Ok(rel) = dir.strip_prefix(&p.undo_dirs[k].1)
                        {
                            trees[k].push(TreeEntry { rel: rel.to_path_buf(), id: *id, is_dir: true });
                        }
                    }
                }
                cur = at.parent();
            }
        }
    }
    let mut tail: Vec<UndoItem> = Vec::new();
    {
        let mut add_done = |src: &Path, dst: &Path, id: FileId| {
            let mut cur = Some(dst);
            while let Some(at) = cur {
                if let Some(ks) = root_index.get(at) {
                    for &k in ks {
                        match root_ids[k] {
                            Some(_) => {
                                if let Ok(rel) = dst.strip_prefix(&p.undo_dirs[k].1) {
                                    trees[k].push(TreeEntry { rel: rel.to_path_buf(), id, is_dir: false });
                                }
                            }
                            None => {
                                if dst.starts_with(&p.undo_dirs[k].1) {
                                    plains[k].push(UndoItem::plain(src.to_path_buf(), dst.to_path_buf(), Some(id), false));
                                }
                            }
                        }
                    }
                }
                cur = at.parent();
            }
        };
        let mut di = 0usize;
        for (i, j) in p.jobs.iter().enumerate() {
            while di < done.len() && done[di].0 < i {
                di += 1;
            }
            let entry = match done.get(di) {
                Some(&(d, proof)) if d == i => Some(proof),
                _ => None,
            };
            let Some(proof) = entry else { continue };
            if let Some(id) = proof
                && roots_len > 0
            {
                add_done(&j.src, &j.dst, id);
            }
            if j.undo {
                let mut item = UndoItem::plain(j.src.clone(), j.dst.clone(), proof, false);
                item.replace = j.replace;
                tail.push(item);
            }
        }
        if roots_len > 0 {
            for (src, dst, id) in prior_done_ids {
                add_done(src, dst, *id);
            }
        }
    }
    for k in 0..roots_len {
        let (src_root, dst_root) = &p.undo_dirs[k];
        match root_ids[k] {
            Some(root_id) => {
                let entries = std::mem::take(&mut trees[k]);
                undo.push(UndoItem {
                    src: src_root.clone(),
                    dst: dst_root.clone(),
                    proof: Some(root_id),
                    is_dir: true,
                    tree: Some(Arc::new(TreeProof { root: dst_root.clone(), root_id, entries })),
                    replace: false,
                });
            }
            None => undo.append(&mut plains[k]),
        }
    }
    undo.extend(tail);
    undo
}

/// Like [`run_jobs`], plus what a resumed job already finished before the crash: `prior_undo`
/// items belong to the resumed operation's undo record, `prior_done_ids` are destinations of
/// earlier finished jobs (files covered by a folder's undo item), kept when a resume is cancelled
/// after some work (SF-027-C).
fn run_jobs_prior(mut p: Plan, tracker: &Tracker, threads: usize, journal: Option<(&Jr, Option<Vec<u32>>)>, already: Vec<(PathBuf, PathBuf)>, prior_undo: Vec<UndoItem>, prior_done_ids: Vec<(PathBuf, PathBuf, FileId)>) -> Outcome {
    let mut created: Vec<(PathBuf, FileId)> = Vec::new();
    let tag = journal.as_ref().and_then(|(jr, _)| jr.path.file_stem()).map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| std::process::id().to_string());
    for i in 0..p.dirs.len() {
        if i % 1024 == 0 {
            let shown = p.dirs[i].display().to_string();
            (tracker.on_progress)(0, 0, Some(shown));
        }
        if tracker.cancel.load(Ordering::Relaxed) {
            // A resumed job may already have changed files before the crash: keep their undo
            // coverage even when the resume is stopped while making folders (SF-027-C). A
            // replace job whose original was already moved aside counts as left so the journal
            // is kept for it instead of stranding the original (SF-027-C.1).
            let stranded: Vec<PathBuf> = p.jobs.iter().filter(|j| stranded_old(j, &tag)).map(|j| j.src.clone()).collect();
            if !stranded.is_empty() {
                set_limit(tracker, UndoLimit::UnverifiedDestination);
            }
            let unverified = stranded.len();
            if let Some((jr, _)) = &journal {
                jr.dirs_batch(&created);
            }
            let undo = collect_undo(&p, &[], prior_undo, &prior_done_ids);
            return Outcome { undo, cancelled: true, unverified, skipped: stranded, ..Default::default() };
        }
        let d = p.dirs[i].clone();
        match std::fs::create_dir(&d) {
            Ok(()) => {
                if let Some(id) = fileid::proof_of_path(&d) {
                    p.dir_ids.insert(d.clone(), id);
                    created.push((d, id));
                }
            }
            Err(e) => {
                if e.kind() != std::io::ErrorKind::AlreadyExists || !std::fs::symlink_metadata(&d).is_ok_and(|m| m.is_dir() && !is_reparse(&m)) {
                    // Even an empty source directory must survive a failed destination mkdir.
                    if let Some((jr, _)) = &journal {
                        jr.dirs_batch(&created);
                    }
                    let undo = collect_undo(&p, &[], prior_undo, &prior_done_ids);
                    return Outcome { directory_error: Some((d, e)), undo, ..Default::default() };
                }
            }
        }
    }
    if let Some((jr, _)) = &journal {
        jr.dirs_batch(&created);
    }
    let jobs = std::mem::take(&mut p.jobs);
    let run = Run {
        tracker,
        tag,
        restartable: journal.is_some(),
        total: jobs.iter().map(|j| j.size.max(1)).sum::<u64>().max(1),
        done: AtomicU64::new(0),
        cancel: AtomicI32::new(0),
        clock: Mutex::new((Instant::now(), 0)),
        report_epoch: Instant::now() - Duration::from_secs(1),
        last_report_ms: AtomicU64::new(0),
    };
    let next = AtomicUsize::new(0);
    let failed = Mutex::new(Vec::new());
    let unverified = AtomicUsize::new(0);
    let unverified_paths = Mutex::new(Vec::new());
    let done = Mutex::new(Vec::new());
    // Jobs already counted as failed or unverified while running, so the post-cancel check does
    // not count the same stranded job twice (SF-027-C.1). A bitset (SF-027-D+E) keeps the
    // post-cancel scan linear instead of a linear search per job.
    let counted = Mutex::new(DoneSet::default());
    std::thread::scope(|s| {
        for _ in 0..threads.clamp(1, jobs.len().max(1)) {
            s.spawn(|| {
                let mut batch: Vec<(usize, Option<FileId>)> = Vec::with_capacity(JOURNAL_BATCH);
                let mut local_done: Vec<(usize, Option<FileId>)> = Vec::new();
                loop {
                    run.wait_if_paused();
                    if run.cancelled() {
                        break;
                    }
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(j) = jobs.get(i) else { break };
                    let started = journal.as_ref().map(|(jr, ix)| (*jr, ix.as_ref().map_or(i, |v| v[i] as usize)));
                    match run_job_started(j, &run, started) {
                        Ok(proof) => {
                            local_done.push((i, proof.id));
                            if let Some((jr, ix)) = &journal {
                                let ji = ix.as_ref().map_or(i, |v| v[i] as usize);
                                batch.push((ji, proof.id));
                                // v4 records each finished identity as soon as it is known, so a
                                // killed process keeps the proof of every file it completed
                                // (SF-027-C.1); older formats keep their batches.
                                if jr.format == JournalFormat::V4 || batch.len() >= JOURNAL_BATCH {
                                    jr.done_batch(&mut batch);
                                    #[cfg(test)]
                                    jr.after_done();
                                }
                            }
                        }
                        Err(JobFail::Shell(e)) => {
                            if !run.cancelled() {
                                if j.undo_skipped {
                                    // A job resumed from an older journal has no proof of its
                                    // destination; the shell could overwrite it, so it is left
                                    // alone and counted as skipped instead (SF-027-C.1).
                                    log::info!("fastcopy: {} left untouched: destination not verified ({e})", j.src.display());
                                    set_limit(&tracker, UndoLimit::UnverifiedDestination);
                                    unverified.fetch_add(1, Ordering::Relaxed);
                                    unverified_paths.lock().unwrap().push(j.src.clone());
                                    counted.lock().unwrap().insert(i);
                                } else {
                                    log::info!("fastcopy: {} → shell ({e})", j.src.display());
                                    failed.lock().unwrap().push(i);
                                    counted.lock().unwrap().insert(i);
                                }
                            }
                        }
                        Err(JobFail::Unverified) => {
                            if !run.cancelled() {
                                // A destination that is no longer ours is left alone and reported,
                                // never handed to the shell (which would overwrite it).
                                log::info!("fastcopy: {} left untouched: destination not verified", j.src.display());
                                set_limit(&tracker, UndoLimit::UnverifiedDestination);
                                unverified.fetch_add(1, Ordering::Relaxed);
                                unverified_paths.lock().unwrap().push(j.src.clone());
                                counted.lock().unwrap().insert(i);
                            }
                        }
                    }
                }
                if !local_done.is_empty() {
                    done.lock().unwrap().extend(local_done);
                }
                if let Some((jr, _)) = &journal {
                    jr.done_batch(&mut batch);
                }
            });
        }
    });
    run.report(None);
    if let Some((jr, _)) = &journal {
        jr.sync();
    }
    let mut done = done.into_inner().unwrap();
    done.sort_unstable_by_key(|&(i, _)| i);
    if run.cancelled() {
        // Cancelling a resumed replace job whose original was already moved aside must not close
        // the journal and leave the original hidden under its temporary name: count it as left
        // so the journal stays for a later resume (SF-027-C.1). Jobs already counted while
        // running are not counted again.
        let mut done_set = DoneSet::default();
        for &(i, _) in &done {
            done_set.insert(i);
        }
        let counted_now = counted.into_inner().unwrap();
        let stranded: Vec<PathBuf> = jobs
            .iter()
            .enumerate()
            .filter(|(i, j)| !done_set.contains(*i) && !counted_now.contains(*i) && stranded_old(j, &run.tag))
            .map(|(_, j)| j.src.clone())
            .collect();
        if !stranded.is_empty() {
            set_limit(tracker, UndoLimit::UnverifiedDestination);
            unverified.fetch_add(stranded.len(), Ordering::Relaxed);
            unverified_paths.lock().unwrap().extend(stranded);
        }
    }
    // folder attributes (hidden, read-only, …) once their contents are in
    for (src, dst) in &p.new_dirs {
        if run.cancelled() { break; }
        if let Ok(m) = std::fs::metadata(src) {
            use std::os::windows::fs::MetadataExt;
            let w = long_path(dst);
            unsafe {
                let _ = SetFileAttributesW(PCWSTR(w.as_ptr()), FILE_FLAGS_AND_ATTRIBUTES(m.file_attributes()));
            }
        }
    }
    let cancelled = run.cancelled();
    let failed: Vec<(PathBuf, PathBuf)> = failed
        .into_inner()
        .unwrap()
        .into_iter()
        .filter_map(|i| jobs[i].dst.parent().map(|d| (jobs[i].src.clone(), d.to_path_buf())))
        .collect();
    p.jobs = jobs;
    let undo = collect_undo(&p, &done, prior_undo, &prior_done_ids);
    let mut copied = already;
    if !cancelled {
        if done.len() == p.jobs.len() {
            copied.extend(p.jobs.iter().filter(|j| j.op == Op::Copy).map(|j| (j.src.clone(), j.dst.clone())));
        } else {
            copied.extend(done.iter().filter(|&&(i, _)| p.jobs[i].op == Op::Copy).map(|&(i, _)| (p.jobs[i].src.clone(), p.jobs[i].dst.clone())));
        }
        // Only prune directories present in the plan, not new arrivals discovered by a second walk.
        p.src_dirs.extend(p.new_dirs.into_iter().map(|(src, _)| src));
    }
    // Items skipped while running keep their sources too: `finish` must not count their parent
    // folders as extra stayed items.
    let mut skipped = std::mem::take(&mut p.skipped);
    skipped.extend(unverified_paths.into_inner().unwrap());
    Outcome { undo, failed, whole: p.whole, unverified: unverified.into_inner(), copied, src_dirs: p.src_dirs, skipped, cancelled, directory_error: None }
}

/// Tells the shell once about each folder a transfer changed: the sources' folders, then the destination. Once per folder, not per
/// item: every call costs the shell a look at the folder, about 9 ms in one of 50,000 files, which made the notes of a 2,000-file move
/// take 18 s.
fn notify_folders<'a>(parents: impl Iterator<Item = &'a Path>, dest_dir: &Path) {
    let mut seen: HashSet<&Path> = HashSet::new();
    for p in parents {
        if p != dest_dir && seen.insert(p) {
            crate::shell::notify_updated(p);
        }
    }
    crate::shell::notify_updated(dest_dir);
}

/// Copies `sources` into `dest_dir` in parallel (conflicts as `tracker.ask` says; without it
/// both are kept). Returns the undo pairs and the leftovers for the shell.
pub fn copy(sources: &[PathBuf], dest_dir: &Path, tracker: &Tracker, threads: usize) -> Outcome {
    let (out, jr) = execute(Transfer::Copy, sources, dest_dir, tracker, threads, false);
    if let Some(j) = jr {
        j.close();
    }
    out
}

/// Copy or move with our engine where it can, the shell engine for the rest. Returns like
/// `fileops::transfer_tracked`; undo pairs land in `tracker.results`. A verification failure
/// is an `Err` (the copies stay).
pub fn transfer(kind: Transfer, sources: &[PathBuf], dest_dir: &Path, tracker: Arc<Tracker>) -> anyhow::Result<bool> {
    let stopping = || tracker.cancel.load(Ordering::Relaxed);
    if stopping() { return Ok(false); }
    // SF-029-A (issue 3283): a folder into itself or one of its own subfolders is refused before the destination
    // is made or a byte is read. `Plan::top` compared names only, and a path that got past it (a junction, subst,
    // `..`, an 8.3 name) reached an engine that walks what it has just written. Shell names and a tree with links
    // go to the shell engine below, so the refusal sits at both engine entries (`fileops::transfer_tracked` too).
    crate::fileops::refuse_into_own_folder(sources, dest_dir)?;
    // pasting where the items already are ("x - Copy"), and anything not on a plain file
    // system path: the shell's way
    let same_dir = sources.iter().all(|s| s.parent() == Some(dest_dir));
    if same_dir || !local_fs(dest_dir) || !sources.iter().all(|s| local_fs(s)) {
        return crate::fileops::transfer_tracked(kind, sources, dest_dir, tracker);
    }
    let (here, there): (Vec<PathBuf>, Vec<PathBuf>) = sources.iter().take_while(|_| !stopping()).cloned().partition(|s| kind == Transfer::Move && same_volume(s, dest_dir));
    if stopping() { return Ok(false); }
    let mut ok = true;
    if !here.is_empty() {
        // one thread: renames into one folder from several threads at once wait on each other in NTFS (2,000 files from a folder
        // of 50,000 into its subfolder: 42.7 s on 4 threads, 0.59 s on 1, where a plain loop of renames takes 0.61 s)
        let (out, jr) = execute(Transfer::Move, &here, dest_dir, &tracker, 1, true);
        let r = finish(Transfer::Move, &here, dest_dir, &tracker, out);
        if let Some(j) = jr {
            j.close();
        }
        ok &= r?;
    }
    if ok && !there.is_empty() && !stopping() {
        let threads = threads_for(&there, dest_dir);
        let (out, jr) = execute(kind, &there, dest_dir, &tracker, threads, false);
        let r = finish(kind, &there, dest_dir, &tracker, out);
        if let Some(j) = jr {
            j.close();
        }
        ok &= r?;
    }
    notify_folders(sources.iter().filter_map(|s| s.parent()), dest_dir);
    Ok(ok && !tracker.cancel.load(Ordering::Relaxed))
}

/// After our engine: the shell for the leftovers, verification, and for moves the removal of
/// what was moved.
fn finish(kind: Transfer, _sources: &[PathBuf], dest_dir: &Path, tracker: &Arc<Tracker>, out: Outcome) -> anyhow::Result<bool> {
    finish_with_shell(kind, dest_dir, tracker, out, crate::fileops::transfer_tracked)
}

fn finish_with_shell(kind: Transfer, dest_dir: &Path, tracker: &Arc<Tracker>, out: Outcome,
    shell: impl Fn(Transfer, &[PathBuf], &Path, Arc<Tracker>) -> anyhow::Result<bool>) -> anyhow::Result<bool> {
    // Record undo before reporting an error: a resumed job may already have files from before the
    // crash whose undo record must survive a later failure (SF-027-C).
    let unverified = out.unverified;
    tracker.results.lock().unwrap().extend(out.undo);
    if let Some((dir, error)) = out.directory_error {
        return Err(anyhow::Error::new(error).context(dir.display().to_string()));
    }
    if out.cancelled || tracker.cancel.load(Ordering::Relaxed) {
        return Ok(false);
    }
    // our byte counting is over: what follows (the shell's leftovers, the check, the removal of
    // a move's sources) reports other units on this tracker, and a byte count left standing at
    // its last value would read as a speed of 0 with no time left while the percentage moves
    tracker.bytes.set(0, 0);
    let mut ok = true;
    // Leftovers go to the shell's engine. With no shell it refuses them, and our engine has ALREADY copied the rest: the refusal is
    // counted and the verification and (for a move) the removal of the verified sources still happen, then the user is told how many
    // items are left (`PartlyDone`), instead of being told nothing changed while the copies sit at the destination.
    let mut left = 0usize;
    let mut unconfirmed = Vec::new();
    if !out.whole.is_empty() {
        let r = shell(kind, &out.whole, dest_dir, tracker.clone());
        if matches!(r, Ok(false)) { return Ok(false); }
        ok &= absorb_no_shell(r, out.whole.len(), &mut left)?;
        if kind == Transfer::Move && left == 0 {
            unconfirmed.extend(unconfirmed_moves(&out.whole, tracker));
        }
    }
    // failed single files: one shell call per destination folder
    let mut by_dir: Vec<(PathBuf, Vec<PathBuf>)> = Vec::new();
    let mut by_dir_ix: HashMap<PathBuf, usize> = HashMap::new();
    for (f, d) in &out.failed {
        if tracker.cancel.load(Ordering::Relaxed) { return Ok(false); }
        let ix = match by_dir_ix.get(d) {
            Some(&ix) => ix,
            None => {
                let ix = by_dir.len();
                by_dir_ix.insert(d.clone(), ix);
                by_dir.push((d.clone(), Vec::new()));
                ix
            }
        };
        by_dir[ix].1.push(f.clone());
    }
    for (d, fs) in by_dir {
        if tracker.cancel.load(Ordering::Relaxed) { return Ok(false); }
        // progress is isolated per folder, but the finished pairs still belong to the parent's undo record
        let t = Arc::new(Tracker::new(Box::new(|_, _, _| {}), tracker.cancel.clone()));
        let r = shell(kind, &fs, &d, t.clone());
        tracker.results.lock().unwrap().extend(t.take_finished_results());
        if matches!(r, Ok(false)) { return Ok(false); }
        let completed = absorb_no_shell(r, fs.len(), &mut left)?;
        ok &= completed;
        if kind == Transfer::Move && completed {
            unconfirmed.extend(unconfirmed_moves(&fs, tracker));
        }
    }
    // A shell abort is a stop even when it did not originate in our UI.
    if tracker.cancel.load(Ordering::Relaxed) { return Ok(false); }
    // checks: asked for, or a move about to delete its sources
    let mode = match (tracker.verify_mode(), kind) {
        (Verify::Off, Transfer::Move) => Verify::Quick,
        (m, _) => m,
    };
    let bad = check(&out.copied, mode, tracker);
    if tracker.cancel.load(Ordering::Relaxed) {
        return Ok(false);
    }
    if kind == Transfer::Move {
        // only sources whose copy checked out go; skipped and failed ones stay
        let bad_set: HashSet<&PathBuf> = bad.iter().collect();
        let files: Vec<_> = out.copied.into_iter().filter(|(s, _)| !bad_set.contains(s)).collect();
        // folders emptied by the move: merged ones, and whole ones copied across volumes
        let mut dirs = out.src_dirs;
        if tracker.cancel.load(Ordering::Relaxed) { return Ok(false); }
        dirs.sort_by(|a, b| a.components().count().cmp(&b.components().count()).then_with(|| a.cmp(b)));
        dirs.dedup();
        let (files_stayed, dirs_stayed) = crate::fastdelete::remove_verified(&files, &dirs, tracker);
        if tracker.cancel.load(Ordering::Relaxed) { return Ok(false); }
        // A locked file can keep a whole chain of parents non-empty. Count the cause once.
        unconfirmed.extend(files_stayed);
        let mut stayed = unconfirmed.len();
        if !dirs_stayed.is_empty() {
            let mut parents = HashSet::new();
            for path in unconfirmed.iter().chain(&out.skipped).chain(&dirs_stayed) {
                if tracker.cancel.load(Ordering::Relaxed) { return Ok(false); }
                parents.extend(path.ancestors().skip(1));
            }
            stayed += dirs_stayed.iter().filter(|d| !parents.contains(d.as_path())).count();
        }
        if stayed > 0 {
            log::info!("fastcopy: {stayed} move source(s) stay (failed or changed meanwhile)");
            // a verification failure or items left for a missing shell are reported below with their own message
            if bad.is_empty() && left == 0 {
                if unverified > 0 {
                    // Skipped jobs keep their source too; sum both counts so neither the skipped
                    // items nor the other stayed ones are hidden.
                    return Err(SkippedFiles { left: unverified + stayed }.into());
                }
                return Err(MoveIncomplete { left: stayed }.into());
            }
        } else if !dirs_stayed.is_empty() {
            log::info!("fastcopy: {} source folder(s) stay for the user's skipped item(s)", dirs_stayed.len());
        }
    }
    if !bad.is_empty() {
        let names: Vec<String> = bad.iter().take(5).filter_map(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).collect();
        anyhow::bail!("{}: {} ({})", NOT_VERIFIED, bad.len(), names.join(", "));
    }
    if left > 0 {
        let op = if kind == Transfer::Copy { crate::engine_guard::Op::Copy } else { crate::engine_guard::Op::Move };
        return Err(crate::engine_guard::PartlyDone { op, left: Some(left) }.into());
    }
    if unverified > 0 {
        return Err(SkippedFiles { left: unverified }.into());
    }
    Ok(ok)
}

/// Windows can finish without aborting even when individual items did not move.
/// Only NotFound confirms removal; an inaccessible source is not proof of success.
fn unconfirmed_moves<'a>(sources: &'a [PathBuf], tracker: &'a Tracker) -> impl Iterator<Item = PathBuf> + 'a {
    sources.iter().take_while(|_| !tracker.cancel.load(Ordering::Relaxed)).filter(|p| {
        !std::fs::symlink_metadata(p).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    }).cloned()
}

/// The answer of a leftover hand-over to the shell's engine, with "no shell is running" turned into a count of items left (`false`: not
/// everything is done) and every other error passed on as it was.
fn absorb_no_shell(r: anyhow::Result<bool>, items: usize, left: &mut usize) -> anyhow::Result<bool> {
    match r {
        Err(e) if e.downcast_ref::<crate::engine_guard::NoShellEngine>().is_some() => {
            *left += items;
            Ok(false)
        }
        other => other,
    }
}

// ---------------------------------------------------------------- crash-safe job journal
//
// One file per running plan in the journal folder. Old `.jrn` journals (v1) keep loading:
//   B kind(c|m) rename(0|1) verify(0|1|2) dest sources…   the job
//   D dir · N src dst · S src_dir · W whole                 the plan's folders and shell items
//   J op(c|r) replace(0|1) size src dst                    one per job, in run order
//   P                                                       the plan is complete (synced)
//   F index                                                 job `index` finished (batched)
// `.jrn2` journals (SF-027-B) use the same records, but paths are encoded as `@root:rel`
// (or `!absolute` when outside every root), `J`/`N` store one token when the destination is
// the source's usual place under the destination folder, and batched `F` records list indices
// separated by commas. `.jrn2` keeps old builds from misreading (and deleting) a new journal.
// `.jrn3` journals (SF-027-C) use the v2 path encoding and records, plus what full Undo after
// Resume needs: `U src dst` (compact when usual) for every new folder root whose one pair covers
// the whole tree, and an uppercase `J` op (`C`/`R`) for files inside such a tree whose undo is
// covered by that folder pair (`c`/`r` jobs have their own pair).
// `.jrn4` journals (SF-027-C.1) add object identities: `I <index> <vol> <index> <created>` (a
// rename's source), `O <index> …` (the destination a replace conflict planned to overwrite),
// `T <vol> <index> <created> <token>` (a folder the run created), `X <index> <vol> <index>
// <created>` (a destination file or temporary this run created before writing its data) and an
// `F` entry carrying the destination's identity (`index:vol:index:created`). Without an identity
// a destination is never claimed as ours on resume. A journal without P never started copying.
// Closing a journal deletes it, so what's left in the folder is exactly the jobs that were cut
// off.

/// Which journal encoding a file uses. v1/v2 stay resumable but lack explicit undo coverage;
/// v3 records it (SF-027-C); v4 records object identities so Undo and Resume can verify them
/// (SF-027-C.1).
#[derive(Clone, Copy, PartialEq, Eq)]
enum JournalFormat {
    V1,
    V2,
    V3,
    V4,
}

impl JournalFormat {
    fn of(path: &Path) -> Self {
        match path.extension().and_then(|x| x.to_str()) {
            Some("jrn2") => Self::V2,
            Some("jrn3") => Self::V3,
            Some("jrn4") => Self::V4,
            _ => Self::V1,
        }
    }

    fn token_paths(self) -> bool {
        self != Self::V1
    }

    fn batched_f(self) -> bool {
        self != Self::V1
    }

    /// Whether the journal carries the identities needed for a safe Undo after a resume
    /// (SF-027-C.1: only v4 does; older formats have no proof of what a destination is).
    fn undo_capable(self) -> bool {
        self == Self::V4
    }

    fn rank(self) -> u8 {
        match self {
            Self::V1 => 0,
            Self::V2 => 1,
            Self::V3 => 2,
            Self::V4 => 3,
        }
    }
}

/// Why Undo after a resumed job is limited (SF-027-C).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UndoLimit {
    /// The journal was written by an older version without explicit undo coverage.
    LegacyJournal,
    /// A source disappeared without a finished record; its destination was not claimed as ours.
    SourceMissing,
    /// A destination could not be confirmed as ours (or changed since planning) and was left
    /// untouched (SF-027-C.1).
    UnverifiedDestination,
}

/// Records the first limitation of a resumed job; an older journal keeps its broader warning.
fn set_limit(tracker: &Tracker, limit: UndoLimit) {
    let mut g = tracker.undo_limited.lock().unwrap();
    if g.is_none() {
        *g = Some(limit);
    }
}

static JOURNAL_DIR: OnceLock<PathBuf> = OnceLock::new();
#[cfg(test)]
thread_local! {
    /// Tests run in parallel in one process; each gets its own journal folder so one test's
    /// `interrupted()` scan cannot briefly lock another test's journal (SF-027-C.1).
    static TEST_JOURNAL_DIR: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
    /// Test-only hook run after a resume prepared its jobs and before it checks whether the user
    /// cancelled while preparing (SF-027-C.1).
    static AFTER_PREP: std::cell::RefCell<Option<Box<dyn Fn()>>> = const { std::cell::RefCell::new(None) };
}
#[cfg(test)]
fn after_prep_hook() {
    AFTER_PREP.with(|h| {
        let borrowed = h.borrow();
        if let Some(f) = borrowed.as_ref() {
            f();
        }
    });
}
/// Finished-file records are flushed to disk at most this often (a lost one only means that
/// file is checked again on resume).
const JOURNAL_SYNC: Duration = Duration::from_millis(250);
/// How many finished indices a worker collects before writing one `F` record (SF-027-B).
const JOURNAL_BATCH: usize = 64;

/// Where journals live; set once at startup. Without it nothing is journaled.
pub fn set_journal_dir(dir: PathBuf) {
    let _ = std::fs::create_dir_all(&dir);
    #[cfg(test)]
    {
        TEST_JOURNAL_DIR.with(|d| *d.borrow_mut() = Some(dir));
    }
    #[cfg(not(test))]
    {
        let _ = JOURNAL_DIR.set(dir);
    }
}

fn journal_dir() -> Option<PathBuf> {
    #[cfg(test)]
    if let Some(d) = TEST_JOURNAL_DIR.with(|d| d.borrow().clone()) {
        return Some(d);
    }
    JOURNAL_DIR.get().cloned()
}

struct JrState {
    w: crate::journal::Writer,
    last_sync: Instant,
}

struct Jr {
    w: Mutex<JrState>,
    path: PathBuf,
    /// A resumed old `.jrn` keeps its v1 single-index `F` records; v2/v3 batch them (SF-027-B/C);
    /// v4 adds identities (SF-027-C.1).
    format: JournalFormat,
    /// The transfer's roots, for encoding the paths of `T` records in a v4 journal.
    sources: Vec<PathBuf>,
    dest: PathBuf,
    /// Test-only barrier run after a v4 finished record is flushed (SF-027-C.1).
    #[cfg(test)]
    hook: Mutex<Option<std::sync::Arc<dyn Fn() + Send + Sync>>>,
}

impl Jr {
    /// Writes the identity of every folder this run created (v4; SF-027-C.1). A folder without
    /// a `T` record is not proven ours when a later resume or Undo looks at it.
    fn dirs_batch(&self, items: &[(PathBuf, FileId)]) {
        if self.format != JournalFormat::V4 || items.is_empty() {
            return;
        }
        let mut roots = Roots::new(&self.sources, &self.dest);
        let mut g = self.w.lock().unwrap();
        for (dir, id) in items {
            let tok = roots.token(dir);
            let (v, i, c) = (id.volume.to_string(), id.index.to_string(), id.created.to_string());
            let _ = g.w.record(&["T", &v, &i, &c, &tok]);
        }
        if g.last_sync.elapsed() >= JOURNAL_SYNC {
            let _ = g.w.sync();
            g.last_sync = Instant::now();
        } else {
            let _ = g.w.flush();
        }
    }

    /// Writes the identity of a destination file (or `.rfpart` temporary) this run created
    /// before writing its data, and pushes it to the file at once so a killed process keeps it
    /// (v4; SF-027-C.1). A partial file left by a cut is only removed or carried on while its
    /// identity still matches this record.
    fn created(&self, index: usize, id: FileId) {
        if self.format != JournalFormat::V4 {
            return;
        }
        let (v, n, c) = (id.volume.to_string(), id.index.to_string(), id.created.to_string());
        let mut g = self.w.lock().unwrap();
        let _ = g.w.record(&["X", &index.to_string(), &v, &n, &c]);
        if g.last_sync.elapsed() >= JOURNAL_SYNC {
            let _ = g.w.sync();
            g.last_sync = Instant::now();
        } else {
            let _ = g.w.flush();
        }
    }

    fn done_batch(&self, batch: &mut Vec<(usize, Option<FileId>)>) {
        if batch.is_empty() {
            return;
        }
        let mut g = self.w.lock().unwrap();
        if self.format == JournalFormat::V4 {
            let mut line = String::new();
            {
                use std::fmt::Write as _;
                for (i, (index, id)) in batch.iter().enumerate() {
                    if i > 0 {
                        line.push(',');
                    }
                    match id {
                        Some(id) => {
                            let _ = write!(&mut line, "{index}:{id}");
                        }
                        None => {
                            let _ = write!(&mut line, "{index}");
                        }
                    }
                }
            }
            let _ = g.w.record(&["F", &line]);
        } else if self.format.batched_f() {
            let mut line = String::new();
            {
                use std::fmt::Write as _;
                for (i, (index, _)) in batch.iter().enumerate() {
                    if i > 0 {
                        line.push(',');
                    }
                    let _ = write!(&mut line, "{index}");
                }
            }
            let _ = g.w.record(&["F", &line]);
        } else {
            for (index, _) in batch.iter() {
                let _ = g.w.record(&["F", &index.to_string()]);
            }
        }
        batch.clear();
        if g.last_sync.elapsed() >= JOURNAL_SYNC {
            let _ = g.w.sync();
            g.last_sync = Instant::now();
        } else {
            let _ = g.w.flush();
        }
    }

    #[cfg(test)]
    fn done(&self, index: usize, id: Option<FileId>) {
        self.done_batch(&mut vec![(index, id)]);
    }

    #[cfg(test)]
    fn after_done(&self) {
        let h = self.hook.lock().unwrap().clone();
        if let Some(h) = h {
            h();
        }
    }

    fn sync(&self) {
        let mut g = self.w.lock().unwrap();
        let _ = g.w.sync();
        g.last_sync = Instant::now();
    }

    /// The job ended (done, failed or cancelled by the user): nothing to resume.
    fn close(self) {
        let Jr { w, path, .. } = self;
        drop(w);
        let _ = std::fs::remove_file(&path);
    }

    /// The job could not finish every file safely: close the journal without deleting it, so the
    /// operation stays listed for a later resume or discard (SF-027-C.1).
    fn keep(self) {
        let Jr { w, .. } = self;
        drop(w);
    }
}

fn ps(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// Encodes paths of a v2 journal relative to the transfer's sources and destination. The
/// source roots are `0..sources.len()` and the destination is the last root.
struct Roots<'a> {
    roots: Vec<&'a Path>,
    map: HashMap<PathBuf, usize>,
    /// For each source root: `dest\<source name>`, where its usual destination starts.
    bases: Vec<Option<PathBuf>>,
    last: Option<usize>,
    dest_index: usize,
}

fn token_at(root: usize, rel: &Path) -> String {
    format!("@{root}:{}", rel.to_string_lossy())
}

fn implied_dst(root: &Path, rel: &Path, dest: &Path) -> Option<PathBuf> {
    let name = root.file_name()?;
    let base = dest.join(name);
    Some(if rel.as_os_str().is_empty() { base } else { base.join(rel) })
}

impl<'a> Roots<'a> {
    fn new(sources: &'a [PathBuf], dest: &'a Path) -> Self {
        let mut roots: Vec<&'a Path> = sources.iter().map(PathBuf::as_path).collect();
        let dest_index = roots.len();
        roots.push(dest);
        let mut map = HashMap::with_capacity(roots.len());
        for (i, r) in roots.iter().enumerate() {
            map.insert((*r).to_path_buf(), i);
        }
        let bases = roots.iter().enumerate().map(|(i, r)| (i < dest_index).then(|| r.file_name().map(|n| dest.join(n))).flatten()).collect();
        Self { roots, map, bases, last: None, dest_index }
    }

    fn usual_dest(&self, i: usize, rel: &Path, dst: &Path) -> bool {
        self.bases.get(i).and_then(|b| b.as_ref()).is_some_and(|base| dst.strip_prefix(base).ok() == Some(rel))
    }

    fn token(&mut self, p: &Path) -> String {
        if let Some(i) = self.last
            && let Ok(rel) = p.strip_prefix(self.roots[i])
        {
            return token_at(i, rel);
        }
        let mut cur = p;
        loop {
            if let Some(&i) = self.map.get(cur) {
                self.last = Some(i);
                let rel = p.strip_prefix(cur).unwrap_or(Path::new(""));
                return token_at(i, rel);
            }
            match cur.parent() {
                Some(parent) => cur = parent,
                None => break,
            }
        }
        format!("!{}", ps(p))
    }

    /// One token when `dst` is exactly `dest\<source name>\<rel>`; `None` for a renamed
    /// destination (`KeepBoth`) or a path outside the source roots.
    fn compact_pair(&mut self, src: &Path, dst: &Path) -> Option<String> {
        if let Some(i) = self.last
            && i < self.dest_index
            && let Ok(rel) = src.strip_prefix(self.roots[i])
            && self.usual_dest(i, rel, dst)
        {
            return Some(token_at(i, rel));
        }
        let mut cur = src;
        loop {
            if let Some(&i) = self.map.get(cur)
                && i < self.dest_index
            {
                let rel = src.strip_prefix(cur).unwrap_or(Path::new(""));
                if self.usual_dest(i, rel, dst) {
                    self.last = Some(i);
                    return Some(token_at(i, rel));
                }
            }
            match cur.parent() {
                Some(parent) => cur = parent,
                None => break,
            }
        }
        None
    }
}

fn decode_token(tok: &str, roots: &[PathBuf]) -> Option<PathBuf> {
    if let Some(rest) = tok.strip_prefix('!') {
        return Some(PathBuf::from(rest));
    }
    let rest = tok.strip_prefix('@')?;
    let (idx, rel) = rest.split_once(':')?;
    let root = roots.get(idx.parse::<usize>().ok()?)?;
    Some(if rel.is_empty() { root.clone() } else { root.join(rel) })
}

fn decode_compact(tok: &str, roots: &[PathBuf], dest: &Path) -> Option<(PathBuf, PathBuf)> {
    let rest = tok.strip_prefix('@')?;
    let (idx, rel) = rest.split_once(':')?;
    let i = idx.parse::<usize>().ok()?;
    if i >= roots.len().checked_sub(1)? {
        return None;
    }
    let root = &roots[i];
    let src = if rel.is_empty() { root.clone() } else { root.join(rel) };
    let dst = implied_dst(root, Path::new(rel), dest)?;
    Some((src, dst))
}

fn journal_start(kind: Transfer, rename: bool, verify: Verify, sources: &[PathBuf], dest: &Path, p: &Plan) -> Option<Jr> {
    let dir = journal_dir()?;
    static N: AtomicUsize = AtomicUsize::new(0);
    let stamp = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    let path = dir.join(format!("{}-{stamp}-{}.jrn4", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    let mut w = crate::journal::Writer::create(&path).map_err(|e| log::warn!("journal: {}: {e}", path.display())).ok()?;
    let b = |x: bool| if x { "1" } else { "0" };
    let mut roots = Roots::new(sources, dest);
    let written = (|| -> std::io::Result<()> {
        let checkpoint = || if p.stopping() { Err(std::io::ErrorKind::Interrupted.into()) } else { Ok::<_, std::io::Error>(()) };
        checkpoint()?;
        let mut head = vec!["B".to_string(), (if kind == Transfer::Move { "m" } else { "c" }).into(), b(rename).into(), (verify as u8).to_string(), ps(dest)];
        for x in sources {
            checkpoint()?;
            head.push(ps(x));
        }
        w.record(&head.iter().map(String::as_str).collect::<Vec<_>>())?;
        for d in &p.dirs {
            checkpoint()?;
            let tok = roots.token(d);
            w.record(&["D", &tok])?;
        }
        for (a, c) in &p.new_dirs {
            checkpoint()?;
            if let Some(tok) = roots.compact_pair(a, c) {
                w.record(&["N", &tok])?;
            } else {
                let at = roots.token(a);
                let ct = roots.token(c);
                w.record(&["N", &at, &ct])?;
            }
        }
        for d in &p.src_dirs {
            checkpoint()?;
            let tok = roots.token(d);
            w.record(&["S", &tok])?;
        }
        for x in &p.whole {
            checkpoint()?;
            let tok = roots.token(x);
            w.record(&["W", &tok])?;
        }
        for x in &p.skipped {
            checkpoint()?;
            let tok = roots.token(x);
            w.record(&["K", &tok])?;
        }
        for (a, c) in &p.undo_dirs {
            checkpoint()?;
            if let Some(tok) = roots.compact_pair(a, c) {
                w.record(&["U", &tok])?;
            } else {
                let at = roots.token(a);
                let ct = roots.token(c);
                w.record(&["U", &at, &ct])?;
            }
        }
        for (i, j) in p.jobs.iter().enumerate() {
            checkpoint()?;
            let op = match (j.op, j.undo) {
                (Op::Copy, true) => "c",
                (Op::Rename, true) => "r",
                (Op::Copy, false) => "C",
                (Op::Rename, false) => "R",
            };
            let replace = b(j.replace);
            let size = j.size.to_string();
            if let Some(tok) = roots.compact_pair(&j.src, &j.dst) {
                w.record(&["J", op, replace, &size, &tok])?;
            } else {
                let st = roots.token(&j.src);
                let dt = roots.token(&j.dst);
                w.record(&["J", op, replace, &size, &st, &dt])?;
            }
            if let Some(id) = j.src_id {
                checkpoint()?;
                let (ix, v, n, c) = (i.to_string(), id.volume.to_string(), id.index.to_string(), id.created.to_string());
                w.record(&["I", &ix, &v, &n, &c])?;
            }
            if let Some(id) = j.planned_dst_id {
                checkpoint()?;
                let (ix, v, n, c) = (i.to_string(), id.volume.to_string(), id.index.to_string(), id.created.to_string());
                w.record(&["O", &ix, &v, &n, &c])?;
            }
        }
        checkpoint()?;
        w.record(&["P"])?;
        w.sync()
    })();
    if let Err(e) = written {
        log::warn!("journal: {}: {e}", path.display());
        drop(w);
        let _ = std::fs::remove_file(&path);
        return None;
    }
    Some(Jr {
        w: Mutex::new(JrState { w, last_sync: Instant::now() }),
        path,
        format: JournalFormat::V4,
        sources: sources.to_vec(),
        dest: dest.to_path_buf(),
        #[cfg(test)]
        hook: Mutex::new(None),
    })
}

/// A job that was cut off (the app closed or crashed while it ran).
#[derive(Clone, Debug)]
pub struct Interrupted {
    pub journal: PathBuf,
    pub kind: Transfer,
    pub verify: Verify,
    pub sources: Vec<PathBuf>,
    pub dest: PathBuf,
    /// Jobs in the plan, and how many were recorded as finished.
    pub files: usize,
    pub done: usize,
    /// The journal records explicit undo coverage (v3); an older journal cannot be undone safely
    /// after resuming and the interface says so (SF-027-C).
    pub undo: bool,
}

/// Finished job indices without the memory of a hash set: about 0.7 MiB for 5.5 million files.
#[derive(Default)]
struct DoneSet {
    bits: Vec<u64>,
    count: usize,
}

impl DoneSet {
    fn insert(&mut self, i: usize) {
        let word = i / 64;
        if word >= self.bits.len() {
            self.bits.resize(word + 1, 0);
        }
        let mask = 1u64 << (i % 64);
        if self.bits[word] & mask == 0 {
            self.bits[word] |= mask;
            self.count += 1;
        }
    }

    fn contains(&self, i: usize) -> bool {
        self.bits.get(i / 64).is_some_and(|w| w & (1u64 << (i % 64)) != 0)
    }

    fn len(&self) -> usize {
        self.count
    }
}

fn parse_f(fields: &[&str], done: &mut DoneSet, files: usize) {
    for field in &fields[1..] {
        for part in field.split(',') {
            // v4 entries are `index:vol:index:created`; older ones are just the index.
            let head = part.split(':').next().unwrap_or(part);
            if let Ok(i) = head.parse::<usize>()
                && i < files
            {
                done.insert(i);
            }
        }
    }
}

/// Reads a v4 `F` record: each entry is `index` (no identity) or `index:vol:index:created`.
fn parse_f_v4(fields: &[&str], done: &mut DoneSet, ids: &mut HashMap<usize, Option<FileId>>, files: usize) {
    for field in &fields[1..] {
        for part in field.split(',') {
            let (head, rest) = match part.split_once(':') {
                Some((h, r)) => (h, Some(r)),
                None => (part, None),
            };
            let Ok(i) = head.parse::<usize>() else { continue };
            if i >= files {
                continue;
            }
            done.insert(i);
            match rest.and_then(FileId::parse) {
                Some(id) => {
                    ids.insert(i, Some(id));
                }
                None => {
                    ids.entry(i).or_insert(None);
                }
            }
        }
    }
}

struct Summary {
    head: Vec<String>,
    files: usize,
    done: usize,
}

/// Reads just what the resume prompt needs, streaming the journal (no record list in memory).
fn summarize(path: &Path) -> Option<Summary> {
    let mut first = true;
    let mut head: Option<Vec<String>> = None;
    let mut files = 0usize;
    let mut done = DoneSet::default();
    let mut has_p = false;
    crate::journal::scan(path, |r| {
        if first {
            first = false;
            if r.len() >= 5 && r[0] == "B" {
                head = Some(r.iter().map(|s| s.to_string()).collect());
            } else {
                return false;
            }
        }
        match r.first().copied() {
            Some("J") => files += 1,
            Some("F") => parse_f(r, &mut done, files),
            Some("P") => has_p = true,
            _ => {}
        }
        true
    })
    .ok()?;
    let head = head?;
    if !has_p {
        return None;
    }
    Some(Summary { head, files, done: done.len() })
}

fn summary_info(path: &Path, s: &Summary) -> Interrupted {
    let head = &s.head;
    let kind = if head[1] == "m" { Transfer::Move } else { Transfer::Copy };
    let verify = match head[3].as_str() {
        "1" => Verify::Quick,
        "2" => Verify::Full,
        _ => Verify::Off,
    };
    Interrupted {
        journal: path.to_path_buf(),
        kind,
        verify,
        sources: head[5..].iter().map(PathBuf::from).collect(),
        dest: PathBuf::from(&head[4]),
        files: s.files,
        done: s.done,
        undo: JournalFormat::of(path) == JournalFormat::V4,
    }
}

/// Jobs left unfinished by an earlier run. Journals that never got past planning (nothing was
/// copied) are removed; journals still open (a running job, maybe in another window's process)
/// are left alone; and journals of the *same* operation (the same kind, destination and sources,
/// left by repeated attempts that were each cut off) are merged into one: keeping them all asked
/// the user three times and, answered each time, ran three identical moves side by side (SF-009).
pub fn interrupted() -> Vec<Interrupted> {
    let Some(dir) = journal_dir() else { return Vec::new() };
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut by_op: HashMap<String, Interrupted> = HashMap::new();
    for e in rd.flatten() {
        let path = e.path();
        let ext = path.extension().and_then(|x| x.to_str());
        if !matches!(ext, Some("jrn") | Some("jrn2") | Some("jrn3") | Some("jrn4")) || crate::journal::in_use(&path) {
            continue;
        }
        match summarize(&path) {
            Some(s) => {
                let info = summary_info(&path, &s);
                let key = op_fingerprint(info.kind, &info.dest, &info.sources);
                if is_running(&key) {
                    continue; // an active resume owns it; never offer or delete it as interrupted
                }
                match by_op.get_mut(&key) {
                    // keep the attempt that got furthest (it skips the most already-done work);
                    // between a newer and an older journal prefer the newer format, which can be
                    // undone and carries identities (SF-027-C / C.1); with nothing to choose
                    // between them, keep the first one seen
                    Some(prev) => {
                        let (pr, ir) = (JournalFormat::of(&prev.journal).rank(), JournalFormat::of(&info.journal).rank());
                        let better = if pr != ir { ir > pr } else { info.done > prev.done };
                        if better {
                            log::info!("journal: {} repeats the operation of {} ({} done against {}); that one is dropped", prev.journal.display(), path.display(), info.done, prev.done);
                            let old = std::mem::replace(prev, info);
                            let _ = std::fs::remove_file(&old.journal);
                        } else {
                            log::info!("journal: {} repeats the operation of {} ({} done against {}); dropped", path.display(), prev.journal.display(), info.done, prev.done);
                            let _ = std::fs::remove_file(&path);
                        }
                    }
                    None => {
                        by_op.insert(key, info);
                    }
                }
            }
            None => {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
    let mut out: Vec<Interrupted> = by_op.into_values().collect();
    out.sort_by(|a, b| a.journal.cmp(&b.journal));
    out
}

/// A stable identity of one operation (its kind, destination and sources), so a journal left by
/// another attempt at the very same operation is recognised. Two hashes, not one, so a collision
/// cannot silently merge two different jobs.
fn op_fingerprint(kind: Transfer, dest: &Path, sources: &[PathBuf]) -> String {
    let lower = |s: &Path| s.to_string_lossy().to_lowercase();
    let (mut a, mut b) = (0xcbf29ce484222325u64, 0x9e3779b97f4a7c15u64);
    let mut feed = |s: &str| {
        for byte in s.bytes().chain(std::iter::once(0xff)) {
            a ^= u64::from(byte);
            a = a.wrapping_mul(0x100000001b3);
            b ^= u64::from(byte).wrapping_add(a);
            b = b.rotate_left(7).wrapping_mul(0x9e3779b185ebca87);
        }
    };
    feed(if kind == Transfer::Move { "move" } else { "copy" });
    feed(&lower(dest));
    for s in sources {
        feed(&lower(s));
    }
    format!("{a:016x}{b:016x}:{}", sources.len())
}

/// The operations being resumed right now in this process, by [`op_fingerprint`]: answering two
/// prompts about one job must not start it twice.
static RUNNING: Mutex<Option<HashSet<String>>> = Mutex::new(None);

/// Holds an operation's place in [`RUNNING`] until it ends.
struct RunTicket(String);

impl Drop for RunTicket {
    fn drop(&mut self) {
        let mut g = RUNNING.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(set) = g.as_mut() {
            set.remove(&self.0);
        }
    }
}

fn claim(kind: Transfer, dest: &Path, sources: &[PathBuf]) -> Option<RunTicket> {
    let key = op_fingerprint(kind, dest, sources);
    let mut g = RUNNING.lock().unwrap_or_else(|p| p.into_inner());
    if !g.get_or_insert_with(HashSet::new).insert(key.clone()) {
        return None;
    }
    Some(RunTicket(key))
}

fn is_running(key: &str) -> bool {
    RUNNING.lock().unwrap_or_else(|p| p.into_inner()).as_ref().is_some_and(|s| s.contains(key))
}

/// Forget an interrupted job (what it copied stays).
pub fn discard(journal: &Path) {
    let _ = std::fs::remove_file(journal);
}

struct Parsed {
    plan: Plan,
    done: DoneSet,
    valid_len: u64,
    /// Destination identity from `F` records (v4; SF-027-C.1).
    ids: HashMap<usize, Option<FileId>>,
    /// Source identity recorded at plan time for renames (`I`; v4).
    src_ids: HashMap<usize, FileId>,
    /// Destination identity recorded at plan time for a replace conflict (`O`; v4).
    planned_ids: HashMap<usize, FileId>,
    /// Identity of a destination file or temporary this run created before writing it (`X`; v4).
    created_ids: HashMap<usize, FileId>,
}

enum LoadedJournal {
    Valid(Parsed),
    Invalid,
    Cancelled,
}

fn read_head(path: &Path) -> Option<Vec<String>> {
    let mut head = None;
    let _ = crate::journal::scan(path, |r| {
        if r.len() >= 5 && r[0] == "B" {
            head = Some(r.iter().map(|s| s.to_string()).collect());
        }
        false
    });
    head
}

/// Streams the plan straight into a `Plan` (no `Vec<Vec<String>>` copy) and keeps the offset of
/// the last intact record so a torn tail can be cut off before appending (SF-027-B).
fn load_resume(path: &Path, format: JournalFormat, cancel: &AtomicBool) -> LoadedJournal {
    let v2 = format.token_paths();
    let v3 = format != JournalFormat::V1 && format != JournalFormat::V2;
    let v4 = format == JournalFormat::V4;
    let mut first = true;
    let mut head: Option<Vec<String>> = None;
    let mut roots: Vec<PathBuf> = Vec::new();
    let mut plan = Plan::default();
    let mut done = DoneSet::default();
    let mut ids: HashMap<usize, Option<FileId>> = HashMap::new();
    let mut src_ids: HashMap<usize, FileId> = HashMap::new();
    let mut planned_ids: HashMap<usize, FileId> = HashMap::new();
    let mut created_ids: HashMap<usize, FileId> = HashMap::new();
    let mut files = 0usize;
    let mut has_p = false;
    let mut malformed = false;
    let mut cancelled = false;
    let scan = crate::journal::scan(path, |r| {
        if cancel.load(Ordering::Relaxed) {
            cancelled = true;
            return false;
        }
        if first {
            first = false;
            if r.len() >= 5 && r[0] == "B" {
                let h: Vec<String> = r.iter().map(|s| s.to_string()).collect();
                if v2 {
                    let mut rs: Vec<PathBuf> = h[5..].iter().map(PathBuf::from).collect();
                    rs.push(PathBuf::from(&h[4]));
                    roots = rs;
                }
                head = Some(h);
            } else {
                return false;
            }
        }
        let decode = |tok: &str| -> Option<PathBuf> {
            if v2 {
                decode_token(tok, &roots)
            } else {
                Some(PathBuf::from(tok))
            }
        };
        match (r[0], r.len()) {
            ("D", 2) => match decode(r[1]) {
                Some(p) => plan.dirs.push(p),
                None => {
                    malformed = true;
                    return false;
                }
            },
            ("N", 2) if v2 => {
                let dest = roots.last().map(PathBuf::as_path).unwrap_or(Path::new(""));
                match decode_compact(r[1], &roots, dest) {
                    Some(pair) => plan.new_dirs.push(pair),
                    None => {
                        malformed = true;
                        return false;
                    }
                }
            }
            ("N", 3) => match (decode(r[1]), decode(r[2])) {
                (Some(a), Some(c)) => plan.new_dirs.push((a, c)),
                _ => {
                    malformed = true;
                    return false;
                }
            },
            ("S", 2) => match decode(r[1]) {
                Some(p) => plan.src_dirs.push(p),
                None => {
                    malformed = true;
                    return false;
                }
            },
            ("W", 2) => match decode(r[1]) {
                Some(p) => plan.whole.push(p),
                None => {
                    malformed = true;
                    return false;
                }
            },
            ("K", 2) => match decode(r[1]) {
                Some(p) => plan.skipped.push(p),
                None => {
                    malformed = true;
                    return false;
                }
            },
            ("U", 2) if v3 => {
                let dest = roots.last().map(PathBuf::as_path).unwrap_or(Path::new(""));
                match decode_compact(r[1], &roots, dest) {
                    Some(pair) => {
                        plan.undo_dirs.push(pair);
                    }
                    None => {
                        malformed = true;
                        return false;
                    }
                }
            }
            ("U", 3) if v3 => match (decode(r[1]), decode(r[2])) {
                (Some(a), Some(c)) => {
                    plan.undo_dirs.push((a, c));
                }
                _ => {
                    malformed = true;
                    return false;
                }
            },
            ("T", 5) if v4 => match (r[1].parse::<u32>(), r[2].parse::<u64>(), r[3].parse::<u64>(), decode(r[4])) {
                (Ok(volume), Ok(index), Ok(created), Some(p)) => {
                    plan.dir_ids.insert(p, FileId { volume, index, created });
                }
                _ => {
                    malformed = true;
                    return false;
                }
            },
            ("I", 5) | ("O", 5) | ("X", 5) if v4 => match (r[1].parse::<usize>(), r[2].parse::<u32>(), r[3].parse::<u64>(), r[4].parse::<u64>()) {
                (Ok(i), Ok(volume), Ok(index), Ok(created)) if i < files => {
                    let id = FileId { volume, index, created };
                    match r[0] {
                        "I" => src_ids.insert(i, id),
                        "O" => planned_ids.insert(i, id),
                        _ => created_ids.insert(i, id),
                    };
                }
                _ => {
                    malformed = true;
                    return false;
                }
            },
            ("J", 5) if v2 => {
                let dest = roots.last().map(PathBuf::as_path).unwrap_or(Path::new(""));
                let Some((src, dst)) = decode_compact(r[4], &roots, dest) else {
                    malformed = true;
                    return false;
                };
                plan.jobs.push(Job {
                    op: if matches!(r[1], "r" | "R") { Op::Rename } else { Op::Copy },
                    replace: r[2] == "1",
                    size: r[3].parse().unwrap_or(0),
                    src,
                    dst,
                    resume: false,
                    undo: v3 && matches!(r[1], "c" | "r"),
                    src_id: None,
                    planned_dst_id: None,
                    started_id: None,
                    undo_skipped: false,
                    resumed: false,
                });
                files += 1;
            }
            ("J", 6) => match (decode(r[4]), decode(r[5])) {
                (Some(src), Some(dst)) => {
                    plan.jobs.push(Job {
                        op: if matches!(r[1], "r" | "R") { Op::Rename } else { Op::Copy },
                        replace: r[2] == "1",
                        size: r[3].parse().unwrap_or(0),
                        src,
                        dst,
                        resume: false,
                        undo: v3 && matches!(r[1], "c" | "r"),
                        src_id: None,
                        planned_dst_id: None,
                        started_id: None,
                        undo_skipped: false,
                        resumed: false,
                    });
                    files += 1;
                }
                _ => {
                    malformed = true;
                    return false;
                }
            },
            ("F", n) if n >= 2 && v4 => parse_f_v4(r, &mut done, &mut ids, files),
            ("F", n) if n >= 2 => parse_f(r, &mut done, files),
            ("P", _) => has_p = true,
            _ => {}
        }
        true
    });
    if cancelled {
        return LoadedJournal::Cancelled;
    }
    let Ok(scan) = scan else { return LoadedJournal::Invalid };
    if head.is_none() {
        return LoadedJournal::Invalid;
    }
    if !has_p || malformed {
        return LoadedJournal::Invalid;
    }
    LoadedJournal::Valid(Parsed { plan, done, valid_len: scan.valid_len, ids, src_ids, planned_ids, created_ids })
}

/// Remembers whether a folder exists while a resume prepares its jobs, so paths under a folder
/// that is missing are not looked up one by one (SF-027-B follow-up: for a 200,000-job plan whose
/// sources were gone, the per-job path lookups took ~8.8 s of the 9.7 s resume).
#[derive(Default)]
struct DirPresence {
    known: HashMap<PathBuf, bool>,
}

impl DirPresence {
    fn exists(&mut self, dir: &Path) -> bool {
        if let Some(&known) = self.known.get(dir) {
            return known;
        }
        let exists = std::fs::symlink_metadata(dir).is_ok();
        self.known.insert(dir.to_path_buf(), exists);
        exists
    }

    fn file_exists(&mut self, path: &Path) -> bool {
        if let Some(parent) = path.parent()
            && self.known.get(parent) == Some(&false)
        {
            return false;
        }
        if std::fs::symlink_metadata(path).is_ok() {
            return true;
        }
        if let Some(parent) = path.parent() {
            self.exists(parent);
        }
        false
    }
}

fn sharing_violation(e: &std::io::Error) -> bool {
    matches!(e.raw_os_error(), Some(32) | Some(33))
}

/// Carries an interrupted job on with its original plan: no conflict is asked again. A file is
/// skipped only when the journal says it finished (and its copy is checked in `finish` for every
/// file, skipped or not). Anything else at a destination is a partial copy from the cut, and is
/// replaced (through a temporary name, as always). Moves delete sources only after the check.
pub fn resume(journal: &Path, tracker: Arc<Tracker>) -> anyhow::Result<bool> {
    if tracker.cancel.load(Ordering::Relaxed) { return Ok(false); }
    // Hold the journal open before reading it: another process (or prompt) resuming the same
    // journal then gets a sharing violation instead of racing through the load and starting the
    // same jobs twice (SF-027-B follow-up).
    let file = match crate::journal::Writer::lock(journal) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            discard(journal);
            return Ok(true);
        }
        Err(e) if sharing_violation(&e) => {
            log::warn!("fastcopy: {} is already running; it is not started again", journal.display());
            anyhow::bail!("{}", ALREADY_RUNNING);
        }
        Err(e) => {
            log::warn!("journal: {}: {e}", journal.display());
            discard(journal);
            return Ok(true);
        }
    };
    let Some(head) = read_head(journal) else {
        drop(file);
        discard(journal);
        return Ok(true);
    };
    let kind = if head[1] == "m" { Transfer::Move } else { Transfer::Copy };
    let verify = match head[3].as_str() {
        "1" => Verify::Quick,
        "2" => Verify::Full,
        _ => Verify::Off,
    };
    let sources: Vec<PathBuf> = head[5..].iter().map(PathBuf::from).collect();
    let dest = PathBuf::from(&head[4]);
    let rename = head[2] == "1";
    // the same job must not run twice at once (two prompts, a resumed job and its duplicate journal)
    let Some(_ticket) = claim(kind, &dest, &sources) else {
        drop(file);
        log::warn!("fastcopy: {} is already running here; it is not started again", journal.display());
        anyhow::bail!("{}", ALREADY_RUNNING);
    };
    let format = JournalFormat::of(journal);
    let undo_capable = format.undo_capable();
    if !undo_capable {
        // Older journals have no explicit undo coverage or identities: say so instead of guessing
        // (SF-027-C / C.1).
        set_limit(&tracker, UndoLimit::LegacyJournal);
    }
    let Parsed { plan: mut p, done: finished, valid_len, ids, src_ids, planned_ids, created_ids } = match load_resume(journal, format, &tracker.cancel) {
        LoadedJournal::Cancelled => {
            drop(file);
            return Ok(false);
        }
        LoadedJournal::Invalid => {
            drop(file);
            discard(journal);
            return Ok(true);
        }
        LoadedJournal::Valid(parsed) => parsed,
    };
    if !undo_capable {
        // An older journal has no recorded identities: nothing this resume does is offered to
        // Undo (SF-027-C.1).
        p.undo_dirs.clear();
        p.dir_ids.clear();
    }
    // Cut a torn tail in place and keep writing through the handle that is already locked.
    let w = crate::journal::Writer::from_file_at(file, valid_len)?;
    let tag = journal.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let jobs = std::mem::take(&mut p.jobs);
    let mut already = Vec::new();
    let mut prior_undo: Vec<UndoItem> = Vec::new();
    let mut prior_done_ids: Vec<(PathBuf, PathBuf, FileId)> = Vec::new();
    let mut index: Vec<u32> = Vec::new();
    let mut dirs = DirPresence::default();
    let mut skipped_files = 0usize;
    let mut skipped_srcs: Vec<PathBuf> = Vec::new();
    for (i, mut j) in jobs.into_iter().enumerate() {
        j.src_id = src_ids.get(&i).copied();
        j.planned_dst_id = planned_ids.get(&i).copied();
        j.started_id = created_ids.get(&i).copied();
        j.resumed = true;
        if !undo_capable {
            j.undo = false;
            j.undo_skipped = true;
        }
        let src_there = dirs.file_exists(&j.src);
        match j.op {
            Op::Rename => {
                if !src_there {
                    // Renamed before the cut: only a destination whose identity is the source
                    // recorded at planning (or in its finished record) is proven ours. Anything
                    // else at the path is not claimed and not touched (SF-027-C.1).
                    let dst_there = dirs.file_exists(&j.dst);
                    if dst_there {
                        if !undo_capable {
                            // An older journal has no identities: a finished record is all the
                            // proof there is; a replace rename cannot be told from a foreign file.
                            if j.replace && !finished.contains(i) {
                                skipped_files += 1;
                                skipped_srcs.push(j.src.clone());
                            }
                            continue;
                        }
                        let dst_id = fileid::proof_of_path(&j.dst);
                        let proven = match (dst_id, j.src_id, ids.get(&i)) {
                            (Some(id), Some(src_id), _) if src_id == id => Some(id),
                            (Some(id), _, Some(Some(recorded))) if *recorded == id => Some(id),
                            _ => None,
                        };
                        if let Some(id) = proven {
                            if j.replace {
                                // The replace swap finished: an original left at the temporary
                                // name by a cut is the planned object and is cleaned up.
                                remove_old(&old_part_name(&j.dst, &tag), planned_ids.get(&i).copied());
                            }
                            prior_done_ids.push((j.src.clone(), j.dst.clone(), id));
                            if j.undo {
                                let mut item = UndoItem::plain(j.src.clone(), j.dst.clone(), Some(id), false);
                                item.replace = j.replace;
                                prior_undo.push(item);
                            }
                        } else if dst_id.is_none()
                            && j.src_id.is_none()
                            && fileid::is_weak(&j.dst)
                            && (!j.replace || finished.contains(i))
                        {
                            // A file system without identities cannot prove the rename; the
                            // previous rule applies (a non-replace rename that left its source
                            // moved, a replace one only with a finished record) and Undo stays
                            // limited (SF-027-C.1).
                            if j.undo {
                                set_limit(&tracker, UndoLimit::UnverifiedDestination);
                            }
                            if j.replace {
                                remove_old(&old_part_name(&j.dst, &tag), planned_ids.get(&i).copied());
                            }
                        } else {
                            if j.undo {
                                set_limit(&tracker, UndoLimit::UnverifiedDestination);
                            }
                            skipped_files += 1;
                            skipped_srcs.push(j.src.clone());
                        }
                    } else if j.replace && dirs.file_exists(&old_part_name(&j.dst, &tag)) {
                        // A replace rename whose source vanished while the displaced original
                        // was already moved aside: the original is still at its temporary name
                        // and the destination is empty. Never delete it or drop the job; keep
                        // the journal so a later resume can finish it (SF-027-C.1).
                        if undo_capable {
                            set_limit(&tracker, UndoLimit::UnverifiedDestination);
                        }
                        skipped_files += 1;
                        skipped_srcs.push(j.src.clone());
                    }
                    continue;
                }
                let dst_there = dirs.file_exists(&j.dst);
                if dst_there {
                    if undo_capable {
                        let dst_id = fileid::proof_of_path(&j.dst);
                        // The rename may have finished and a new object appeared at the source path.
                        let already_ours = match (dst_id, j.src_id, ids.get(&i)) {
                            (Some(id), Some(src_id), _) if src_id == id => Some(id),
                            (Some(id), _, Some(Some(recorded))) if *recorded == id => Some(id),
                            _ => None,
                        };
                        if let Some(id) = already_ours {
                            if j.replace {
                                remove_old(&old_part_name(&j.dst, &tag), planned_ids.get(&i).copied());
                            }
                            prior_done_ids.push((j.src.clone(), j.dst.clone(), id));
                            if j.undo {
                                let mut item = UndoItem::plain(j.src.clone(), j.dst.clone(), Some(id), false);
                                item.replace = j.replace;
                                prior_undo.push(item);
                            }
                            continue;
                        }
                        // A replace rename may only overwrite the exact object planned for
                        // replacement; anything else at the destination is left alone.
                        let planned_match = matches!((planned_ids.get(&i), dst_id), (Some(planned), Some(actual)) if *planned == actual);
                        if !(j.replace && planned_match) {
                            if j.undo {
                                set_limit(&tracker, UndoLimit::UnverifiedDestination);
                            }
                            skipped_files += 1;
                            skipped_srcs.push(j.src.clone());
                            continue;
                        }
                    } else {
                        // An older journal cannot tell what the object at the destination is:
                        // never rename over it (SF-027-C.1).
                        skipped_files += 1;
                        skipped_srcs.push(j.src.clone());
                        continue;
                    }
                }
            }
            Op::Copy => {
                let dst_there = dirs.file_exists(&j.dst);
                let dst_id = if dst_there { fileid::proof_of_path(&j.dst) } else { None };
                // Only a replace job has a temporary name; keeping the empty path allocation-free
                // matters for a 200,000-job resume preparation.
                let tmp_path = if j.replace { part_name(&j.dst, &tag) } else { PathBuf::new() };
                let tmp_there = j.replace && dirs.file_exists(&tmp_path);
                // Identity of the object this run created before writing into it (`X`): for a
                // replace job that is its `.rfpart` temporary, otherwise the destination itself
                // (SF-027-C.1).
                let started = created_ids.get(&i).copied();
                if !src_there {
                    // a move that already deleted it: its copy checked out then. Only a recorded
                    // identity that matches the destination proves the copy is ours; a vanished
                    // source with anything else there is not guessed at.
                    if dst_there {
                        if !undo_capable {
                            // A finished record is all an older journal has; an unrecorded file
                            // at the destination is not claimed and counted as left.
                            if !finished.contains(i) {
                                skipped_files += 1;
                                skipped_srcs.push(j.src.clone());
                            }
                            continue;
                        }
                        let proven = match (ids.get(&i), dst_id) {
                            (Some(Some(recorded)), Some(actual)) if *recorded == actual => Some(actual),
                            _ => None,
                        };
                        // A copy that finished and deleted its source before its `F` record
                        // reached disk still carries the identity recorded when it was created
                        // (`X`, and the same object after a replace swap; SF-027-C.1).
                        let proven = proven.or_else(|| match (started, dst_id) {
                            (Some(recorded), Some(actual)) if recorded == actual => Some(actual),
                            _ => None,
                        });
                        if let Some(id) = proven {
                            if j.replace {
                                clean_part(&tmp_path, undo_capable, started);
                                remove_old(&old_part_name(&j.dst, &tag), planned_ids.get(&i).copied());
                            }
                            prior_done_ids.push((j.src.clone(), j.dst.clone(), id));
                            if j.undo {
                                let mut item = UndoItem::plain(j.src.clone(), j.dst.clone(), Some(id), false);
                                item.replace = j.replace;
                                prior_undo.push(item);
                            }
                        } else if dst_id.is_none()
                            && started.is_none()
                            && finished.contains(i)
                            && fileid::is_weak(&j.dst)
                        {
                            // A file system without identities cannot prove the copy; a finished
                            // record is all there is (as for an older journal) and Undo stays
                            // limited (SF-027-C.1).
                            if j.undo {
                                set_limit(&tracker, UndoLimit::UnverifiedDestination);
                            }
                            if j.replace {
                                clean_part(&tmp_path, undo_capable, started);
                                remove_old(&old_part_name(&j.dst, &tag), planned_ids.get(&i).copied());
                            }
                        } else {
                            // A record with an identity that does not match, or a record without
                            // an identity, means the destination is not verified; only a job with
                            // no record at all is a source that vanished (SF-027-C.1).
                            match ids.get(&i) {
                                Some(Some(_)) | Some(None) => set_limit(&tracker, UndoLimit::UnverifiedDestination),
                                None if started.is_some() => set_limit(&tracker, UndoLimit::UnverifiedDestination),
                                None => if j.undo { set_limit(&tracker, UndoLimit::SourceMissing); },
                            }
                            skipped_files += 1;
                            skipped_srcs.push(j.src.clone());
                        }
                    } else if j.replace && (tmp_there || dirs.file_exists(&old_part_name(&j.dst, &tag))) {
                        // A replace job whose source vanished before its swap finished: the
                        // displaced original and/or the new copy may still be at their temporary
                        // names. They are never deleted here (a cut between the two swaps leaves
                        // the user's original there); leave the job for a later resume or discard.
                        if undo_capable {
                            set_limit(&tracker, UndoLimit::UnverifiedDestination);
                        }
                        skipped_files += 1;
                        skipped_srcs.push(j.src.clone());
                    }
                    continue;
                }
                if dst_there {
                    let proven = match (ids.get(&i), dst_id) {
                        (Some(Some(recorded)), Some(actual)) if *recorded == actual => Some(actual),
                        _ => None,
                    };
                    if finished.contains(i) {
                        if undo_capable {
                            match proven {
                                Some(id) => {
                                    if j.replace {
                                        clean_part(&tmp_path, undo_capable, started);
                                        remove_old(&old_part_name(&j.dst, &tag), planned_ids.get(&i).copied());
                                    }
                                    already.push((j.src.clone(), j.dst.clone()));
                                    prior_done_ids.push((j.src.clone(), j.dst.clone(), id));
                                    if j.undo {
                                        let mut item = UndoItem::plain(j.src.clone(), j.dst.clone(), Some(id), false);
                                        item.replace = j.replace;
                                        prior_undo.push(item);
                                    }
                                    continue;
                                }
                                None => {
                                    if dst_id.is_none()
                                        && started.is_none()
                                        && fileid::is_weak(&j.dst)
                                    {
                                        // A file system without identities cannot prove the copy;
                                        // a finished record is all there is (as for an older
                                        // journal) and Undo stays limited (SF-027-C.1).
                                        if j.undo {
                                            set_limit(&tracker, UndoLimit::UnverifiedDestination);
                                        }
                                        if j.replace {
                                            clean_part(&tmp_path, undo_capable, started);
                                            remove_old(&old_part_name(&j.dst, &tag), planned_ids.get(&i).copied());
                                        }
                                        already.push((j.src.clone(), j.dst.clone()));
                                        continue;
                                    }
                                    // The finished record does not prove this destination: leave
                                    // it untouched, say Undo is partial and keep it resumable.
                                    set_limit(&tracker, UndoLimit::UnverifiedDestination);
                                    skipped_files += 1;
                                    skipped_srcs.push(j.src.clone());
                                    continue;
                                }
                            }
                        }
                        // Legacy journal: a finished record is all the proof it carries.
                        if j.replace {
                            clean_part(&tmp_path, undo_capable, started);
                            remove_old(&old_part_name(&j.dst, &tag), planned_ids.get(&i).copied());
                        }
                        already.push((j.src.clone(), j.dst.clone()));
                        continue;
                    }
                    // Not recorded as finished. If its identity still matches the object this
                    // run created (`X`), it is our own partial copy (or, for a replace job, the
                    // new copy already swapped in before its `F` record reached disk).
                    let ours = match (started, dst_id) {
                        (Some(recorded), Some(actual)) if recorded == actual => Some(actual),
                        _ => None,
                    };
                    if let Some(id) = ours {
                        if j.replace {
                            // The swap already finished: claim it like a finished record and
                            // clean up what the cut left behind.
                            clean_part(&tmp_path, undo_capable, started);
                            remove_old(&old_part_name(&j.dst, &tag), planned_ids.get(&i).copied());
                            already.push((j.src.clone(), j.dst.clone()));
                            prior_done_ids.push((j.src.clone(), j.dst.clone(), id));
                            if j.undo {
                                let mut item = UndoItem::plain(j.src.clone(), j.dst.clone(), Some(id), false);
                                item.replace = j.replace;
                                prior_undo.push(item);
                            }
                            continue;
                        }
                        // Our own partial copy: a big file carries on, a small one starts again
                        // after removing the verified partial file.
                        if j.size >= RESTARTABLE_MIN {
                            j.resume = true;
                        } else {
                            remove_verified(&j.dst, Some(id));
                        }
                    } else if !j.replace
                        && started.is_none()
                        && dst_id.is_none()
                        && fileid::is_weak(&j.dst)
                    {
                        // A file system without identities: the previous rule treats the existing
                        // destination as the cut's partial copy (big carries on, small starts
                        // again) and Undo stays limited (SF-027-C.1).
                        if j.undo {
                            set_limit(&tracker, UndoLimit::UnverifiedDestination);
                        }
                        if j.size >= RESTARTABLE_MIN {
                            j.resume = true;
                        } else {
                            remove_verified(&j.dst, None);
                        }
                    } else {
                        // A foreign object, or one whose identity cannot be compared: only a
                        // replace job may overwrite the object planned for replacement. The
                        // displaced original is not touched here: the replacement has not been
                        // proven to have happened (SF-027-C.1).
                        let planned_match = matches!((planned_ids.get(&i), dst_id), (Some(planned), Some(actual)) if *planned == actual);
                        if !(j.replace && planned_match) {
                            if undo_capable {
                                set_limit(&tracker, UndoLimit::UnverifiedDestination);
                            }
                            skipped_files += 1;
                            skipped_srcs.push(j.src.clone());
                            continue;
                        }
                    }
                }
                // A replace job's partial temporary: only continue or remove it when its
                // identity is the object this run created; anything else at the name is left
                // alone (SF-027-C.1).
                if tmp_there {
                    if undo_capable {
                        let ours_tmp = match (started, fileid::proof_of_path(&tmp_path)) {
                            (Some(recorded), Some(actual)) if recorded == actual => Some(actual),
                            _ => None,
                        };
                        match ours_tmp {
                            Some(_) if j.size >= RESTARTABLE_MIN => j.resume = true,
                            Some(id) => remove_verified(&tmp_path, Some(id)),
                            None if started.is_none()
                                && fileid::is_weak(&tmp_path) =>
                            {
                                // A file system without identities: the unique tagged name is
                                // the only ownership there is (as for an older journal).
                                if j.undo {
                                    set_limit(&tracker, UndoLimit::UnverifiedDestination);
                                }
                                if j.size >= RESTARTABLE_MIN {
                                    j.resume = true;
                                } else {
                                    remove_part(&tmp_path);
                                }
                            }
                            None => {
                                set_limit(&tracker, UndoLimit::UnverifiedDestination);
                                skipped_files += 1;
                                skipped_srcs.push(j.src.clone());
                                continue;
                            }
                        }
                    } else if j.size >= RESTARTABLE_MIN {
                        // Legacy journal: keep its previous behaviour for the unique temporary.
                        j.resume = true;
                    }
                }
                // small partial copies (or replace jobs) start again; run_job removes a stale
                // temporary copy before writing one.
            }
        }
        let Ok(ix) = u32::try_from(i) else {
            anyhow::bail!("too many jobs in one journal");
        };
        index.push(ix);
        p.jobs.push(j);
    }
    // The journal records are no longer needed once preparation is done; releasing the maps
    // before running the remaining jobs lowers the memory held during a large resume
    // (SF-027-D+E).
    drop(ids);
    drop(src_ids);
    drop(planned_ids);
    drop(created_ids);
    drop(finished);
    // Items skipped while preparing keep their sources too: `finish` must not count their
    // parent folders as extra stayed items.
    p.skipped.extend(skipped_srcs);
    let jr = Jr {
        w: Mutex::new(JrState { w, last_sync: Instant::now() }),
        path: journal.to_path_buf(),
        format,
        sources: sources.clone(),
        dest: dest.clone(),
        #[cfg(test)]
        hook: Mutex::new(None),
    };
    #[cfg(test)]
    after_prep_hook();
    let kind = if rename { Transfer::Move } else { kind };
    if tracker.cancel.load(Ordering::Relaxed) {
        // Cancelled while preparing: record undo for work already done before the crash and
        // finish like any cancelled resume (SF-027-C). A replace job whose displaced original is
        // still at its temporary name keeps its journal too: closing it would leave the original
        // hidden with nothing to resume (SF-027-C.1).
        let stranded = p.jobs.iter().filter(|j| stranded_old(j, &tag)).count();
        if stranded > 0 {
            set_limit(&tracker, UndoLimit::UnverifiedDestination);
            skipped_files += stranded;
        }
        let undo = collect_undo(&p, &[], prior_undo, &prior_done_ids);
        let out = Outcome { cancelled: true, undo, ..Default::default() };
        let r = finish(kind, &sources, &dest, &tracker, out);
        if skipped_files > 0 {
            // Files the resume could not verify were left untouched: keep the journal so the job
            // stays listed for a later resume or discard, and say why (SF-027-C.1).
            jr.keep();
            notify_folders(sources.iter().filter_map(|s| s.parent()), &dest);
            return Err(SkippedFiles { left: skipped_files }.into());
        }
        jr.close();
        notify_folders(sources.iter().filter_map(|s| s.parent()), &dest);
        return r;
    }
    tracker.set_verify(verify);
    let threads = if rename { 4 } else { threads_for(&sources, &dest) };
    let out = run_jobs_prior(p, &tracker, threads, Some((&jr, Some(index))), already, prior_undo, prior_done_ids);
    let run_unverified = out.unverified;
    let r = finish(kind, &sources, &dest, &tracker, out);
    if !undo_capable {
        // Shell leftovers also record undo items; a legacy journal must not offer any.
        tracker.results.lock().unwrap().clear();
    }
    let skipped = skipped_files + run_unverified;
    if skipped > 0 {
        // Not every file could be confirmed as ours: nothing was overwritten, the journal stays
        // for a later resume or discard, and the user is told how many were left (SF-027-C.1).
        jr.keep();
        notify_folders(sources.iter().filter_map(|s| s.parent()), &dest);
        return match r {
            // A move that only stayed because of the skipped items, or the skipped items alone,
            // is reported as skipped with the full count: items skipped while preparing plus
            // everything `finish` reported left (`finish` already counts the jobs skipped while
            // running, so its count is added to the preparing ones only).
            Err(e) if e.downcast_ref::<SkippedFiles>().is_some() => {
                let left = e.downcast_ref::<SkippedFiles>().map(|s| s.left).unwrap_or(0);
                Err(SkippedFiles { left: skipped_files + left }.into())
            }
            Err(e) if e.downcast_ref::<MoveIncomplete>().is_some() => {
                let left = e.downcast_ref::<MoveIncomplete>().map(|m| m.left).unwrap_or(0);
                Err(SkippedFiles { left: skipped + left }.into())
            }
            // A failure of the resume itself (a folder that could not be created, files that did
            // not verify) is not hidden by the skipped count.
            Err(e) => Err(e),
            Ok(_) => Err(SkippedFiles { left: skipped }.into()),
        };
    }
    // done, failed or cancelled by the user: either way nothing is left to resume
    jr.close();
    notify_folders(sources.iter().filter_map(|s| s.parent()), &dest);
    r
}

/// Error text for copies that didn't verify (translated by the app).
pub const NOT_VERIFIED: &str = "Doğrulanamayan dosyalar";
/// Some sources stayed or Windows did not confirm their removal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MoveIncomplete {
    /// Unconfirmed sources, excluding parents retained by those items.
    pub left: usize,
}

impl std::fmt::Display for MoveIncomplete {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Could not confirm the move of {} item(s); check the source and destination", self.left)
    }
}

impl std::error::Error for MoveIncomplete {}

/// Items left untouched because their destination could not be confirmed as this operation's own
/// object (SF-027-C.1). Nothing was overwritten; a resumed job keeps its journal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SkippedFiles {
    /// Items skipped or left untouched, including those only found unverified while running.
    pub left: usize,
}

impl std::fmt::Display for SkippedFiles {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} item(s) were left untouched: their destination could not be confirmed as part of this operation", self.left)
    }
}

impl std::error::Error for SkippedFiles {}

/// Error text for a job asked to resume while the same job runs (translated by the app).
pub const ALREADY_RUNNING: &str = "Bu işlem zaten çalışıyor";
/// Shown while copies are read back.
pub const VERIFYING: &str = "Doğrulanıyor…";

/// Sources whose copy doesn't match.
fn check(pairs: &[(PathBuf, PathBuf)], mode: Verify, tracker: &Tracker) -> Vec<PathBuf> {
    if mode == Verify::Off || pairs.is_empty() {
        return Vec::new();
    }
    if mode == Verify::Full {
        (tracker.on_progress)(1000, 0, Some(VERIFYING.to_string()));
    }
    let next = AtomicUsize::new(0);
    let bad = Mutex::new(Vec::new());
    // (reading both copies back: as many at once as the copy itself took, a spinning disk one)
    let threads = pairs.first().map_or(2, |(a, b)| threads_for(std::slice::from_ref(a), b)).min(8);
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                loop {
                    if tracker.cancel.load(Ordering::Relaxed) {
                        return;
                    }
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some((a, b)) = pairs.get(i) else { return };
                    let same = match mode {
                        Verify::Quick => same_meta(a, b),
                        _ => same_meta(a, b) && same_bytes(a, b, &tracker.cancel).unwrap_or(false),
                    };
                    if !same {
                        log::warn!("fastcopy: {} does not match {}", b.display(), a.display());
                        bad.lock().unwrap().push(a.clone());
                    }
                    if mode == Verify::Full && i % 16 == 0 {
                        (tracker.on_progress)(1000, (i * 1000 / pairs.len()) as u32, None);
                    }
                }
            });
        }
    });
    bad.into_inner().unwrap()
}

/// Same size and modification time (CopyFile2 keeps it; 2 s of slack for FAT/exFAT sticks).
pub(crate) fn same_meta(a: &Path, b: &Path) -> bool {
    let (Ok(ma), Ok(mb)) = (std::fs::symlink_metadata(a), std::fs::symlink_metadata(b)) else { return false };
    if !ma.is_file() || !mb.is_file() || is_reparse(&ma) || is_reparse(&mb) || ma.len() != mb.len() {
        return false;
    }
    match (ma.modified(), mb.modified()) {
        (Ok(x), Ok(y)) => x.duration_since(y).or_else(|_| y.duration_since(x)).is_ok_and(|d| d <= Duration::from_secs(2)),
        _ => false,
    }
}

#[cfg(test)]
fn same_readers(fa: &mut impl std::io::Read, fb: &mut impl std::io::Read, ba: &mut [u8], bb: &mut [u8]) -> std::io::Result<bool> {
    compare_until(fa, fb, ba, bb, &AtomicBool::new(false))
}

fn compare_until(fa: &mut impl std::io::Read, fb: &mut impl std::io::Read, ba: &mut [u8], bb: &mut [u8], cancel: &AtomicBool) -> std::io::Result<bool> {
    loop {
        if cancel.load(Ordering::Relaxed) { return Ok(false); }
        let n = fb.read(bb)?;
        if n == 0 {
            return Ok(fa.read(&mut ba[..1])? == 0);
        }
        let mut m = 0;
        while m < n {
            let k = fa.read(&mut ba[m..n])?;
            if k == 0 {
                return Ok(false);
            }
            m += k;
        }
        if ba[..n] != bb[..n] {
            return Ok(false);
        }
    }
}

/// Same bytes; the copy is read past the cache (what the disk holds, not what was just
/// written to memory).
fn same_bytes(a: &Path, b: &Path, cancel: &AtomicBool) -> std::io::Result<bool> {
    use std::os::windows::fs::OpenOptionsExt;
    const CHUNK: usize = 1 << 20;
    const FILE_FLAG_NO_BUFFERING: u32 = 0x2000_0000;
    const FILE_FLAG_SEQUENTIAL_SCAN: u32 = 0x0800_0000;
    struct Aligned(*mut u8, std::alloc::Layout);
    impl Drop for Aligned {
        fn drop(&mut self) {
            unsafe { std::alloc::dealloc(self.0, self.1) }
        }
    }
    let mut fa = std::fs::OpenOptions::new().read(true).custom_flags(FILE_FLAG_SEQUENTIAL_SCAN).open(a)?;
    let mut fb = std::fs::OpenOptions::new().read(true).custom_flags(FILE_FLAG_NO_BUFFERING).open(b)?;
    // unbuffered reads need a sector-aligned buffer
    let layout = std::alloc::Layout::from_size_align(CHUNK, 4096).expect("layout");
    let buf = Aligned(unsafe { std::alloc::alloc(layout) }, layout);
    if buf.0.is_null() {
        return Ok(false);
    }
    let bb = unsafe { std::slice::from_raw_parts_mut(buf.0, CHUNK) };
    let mut ba = vec![0u8; CHUNK];
    compare_until(&mut fa, &mut fb, &mut ba, bb, cancel)
}

/// `inner` is `outer` or inside it, comparing like Windows does (case-insensitive, either
/// separator).
fn inside(inner: &Path, outer: &Path) -> bool {
    let norm = |p: &Path| p.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_lowercase();
    let (i, o) = (norm(inner), norm(outer));
    i == o || i.strip_prefix(&o).is_some_and(|rest| rest.starts_with('\\'))
}

/// Same drive letter or same `\\server\share`: a move there is a rename.
fn same_volume(a: &Path, b: &Path) -> bool {
    use std::path::Component;
    let root = |p: &Path| match p.components().next() {
        Some(Component::Prefix(x)) => Some(x.as_os_str().to_string_lossy().to_lowercase()),
        _ => None,
    };
    root(a).is_some() && root(a) == root(b)
}

/// The kinds chosen by hand for drives (Settings › Advanced), by volume key ("E:"): they win over what Windows reports.
static DISK_OVERRIDES: std::sync::RwLock<Vec<(String, crate::drives::DiskKind)>> = std::sync::RwLock::new(Vec::new());

/// Sets the hand-chosen disk kinds (the app, before each transfer).
pub fn set_disk_overrides(list: Vec<(String, crate::drives::DiskKind)>) {
    *DISK_OVERRIDES.write().unwrap_or_else(|e| e.into_inner()) = list;
}

/// The kind of disk the engine sizes its work for at `p`: the one chosen by hand, or what Windows reports.
pub fn kind_for(p: &Path) -> crate::drives::DiskKind {
    let key = volume_key(p);
    let chosen = DISK_OVERRIDES.read().unwrap_or_else(|e| e.into_inner()).iter().find(|(k, _)| k.eq_ignore_ascii_case(&key)).map(|(_, kind)| *kind);
    chosen.unwrap_or_else(|| crate::drives::disk_kind(p))
}

/// How many files at once on a kind of disk, with `cores` processor threads. A spinning disk takes one (two make its head jump
/// between them); removable media, network shares and unknown disks two; a SATA SSD up to 8; an NVMe SSD up to 16. A DRAM-less NVMe
/// drive takes as many as one with DRAM: measured with 10,000 small files on one (WD Blue SN5000), 16 at once was fastest (4.1 s,
/// 8 at once 5.7 s, 4 at once 9.5 s).
pub fn threads_for_kind(kind: crate::drives::DiskKind, cores: usize) -> usize {
    use crate::drives::DiskKind::*;
    match kind {
        Hdd => 1,
        UsbStick | Network | Unknown => 2,
        SataSsd => cores.clamp(4, 8),
        NvmeSsd | DramlessSsd => cores.clamp(4, 16),
    }
}

/// Parallel copies pay off on SSDs. A spinning disk on either side copies ONE file at a time: two at once already make its head
/// jump between them, and the copy turns from sequential into random reads (issue 679: an HDD and an HDD-backed NAS were much slower
/// than Explorer). So does a USB disk that does not say what it is (most likely a spinning one in an enclosure). Network shares
/// (whose disks we can't ask about) and USB sticks take two.
fn threads_for(sources: &[PathBuf], dest: &Path) -> usize {
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    let paths = sources.iter().map(PathBuf::as_path).chain(std::iter::once(dest));
    // the fewest any side allows; once per drive or share (5,000 files selected in one folder asked the same disk 5,000 times,
    // each a volume open and a query, before the first byte)
    let mut most = cores.clamp(4, 16);
    let mut seen = std::collections::HashSet::new();
    for p in paths {
        if !seen.insert(volume_key(p)) {
            continue;
        }
        most = most.min(threads_for_kind(kind_for(p), cores));
    }
    most
}

/// The drive (`C:`) or share (`\\server\share`) a path is on, to ask about each once.
fn volume_key(p: &Path) -> String {
    let s = p.to_string_lossy();
    let s = s.strip_prefix(r"\\?\UNC\").map(|r| format!(r"\\{r}")).unwrap_or_else(|| s.strip_prefix(r"\\?\").unwrap_or(&s).to_string());
    if s.len() >= 2 && s.as_bytes()[1] == b':' {
        return s[..2].to_ascii_uppercase();
    }
    if let Some(rest) = s.strip_prefix(r"\\") {
        let mut parts = rest.split('\\');
        return format!(r"\\{}\{}", parts.next().unwrap_or(""), parts.next().unwrap_or("")).to_lowercase();
    }
    s
}

/// Whether `p` is on a local or network file system path we can copy into directly (not a
/// shell namespace, library, phone, …).
fn local_fs(p: &Path) -> bool {
    let s = p.to_string_lossy();
    (s.len() >= 3 && s.as_bytes()[1] == b':') || s.starts_with(r"\\") && !s.starts_with(r"\\?\")
}

#[cfg(test)]
mod tests {

    /// Issue 938: a big file goes restartably to a local disk only; onto a share (by its name, long form or a mapped letter's kind)
    /// it is copied plainly, in Windows' 1 MB pieces.
    #[test]
    fn only_big_files_to_a_local_disk_are_copied_restartably() {
        use std::path::Path;
        let big = super::RESTARTABLE_MIN;
        let local = std::env::temp_dir().join("big.bin");
        assert!(super::copies_restartably(true, big, &local));
        assert!(!super::copies_restartably(true, big - 1, &local), "under 2 GB: plain");
        assert!(!super::copies_restartably(false, big, &local), "no journal: plain");
        assert!(!super::copies_restartably(true, big, Path::new(r"\\server\share\big.bin")));
        assert!(!super::copies_restartably(true, big, Path::new(r"\\?\UNC\server\share\big.bin")));
    }

    /// Issue 608: while a file is copied it can't be deleted or renamed away, and can still be read and copied.
    #[test]
    fn a_file_being_copied_cannot_be_deleted() {
        let dir = std::env::temp_dir().join(format!("rf-hold-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("a.bin");
        std::fs::write(&src, vec![7u8; 4096]).unwrap();
        let held = hold_source(&src).expect("held");
        assert_eq!(std::fs::remove_file(&src).unwrap_err().raw_os_error(), Some(32), "in use");
        assert!(std::fs::rename(&src, dir.join("b.bin")).is_err());
        assert_eq!(std::fs::read(&src).unwrap().len(), 4096);
        let (s, d) = (long_path(&src), long_path(&dir.join("c.bin")));
        unsafe { CopyFile2(PCWSTR(s.as_ptr()), PCWSTR(d.as_ptr()), None) }.unwrap();
        drop(held);
        std::fs::remove_file(&src).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn each_kind_of_disk_gets_its_number_of_files_at_once() {
        use crate::drives::DiskKind::*;
        assert_eq!(super::threads_for_kind(Hdd, 32), 1);
        assert_eq!(super::threads_for_kind(UsbStick, 32), 2);
        assert_eq!(super::threads_for_kind(Network, 32), 2);
        assert_eq!(super::threads_for_kind(SataSsd, 32), 8);
        assert_eq!(super::threads_for_kind(NvmeSsd, 32), 16);
        assert_eq!(super::threads_for_kind(DramlessSsd, 2), 4);
        // a kind chosen by hand wins over what Windows says
        super::set_disk_overrides(vec![("Q:".into(), Hdd)]);
        assert_eq!(super::kind_for(std::path::Path::new(r"q:\x\y")), Hdd);
        super::set_disk_overrides(Vec::new());
    }

    #[test]
    fn volume_keys_group_by_drive_and_share() {
        use super::volume_key;
        use std::path::Path;
        assert_eq!(volume_key(Path::new(r"c:\a\b.txt")), "C:");
        assert_eq!(volume_key(Path::new(r"\\?\C:\uzun\yol")), "C:");
        assert_eq!(volume_key(Path::new(r"\\NAS\Paylaşım\x")), r"\\nas\paylaşım");
        assert_eq!(volume_key(Path::new(r"\\?\UNC\nas\paylaşım\y")), r"\\nas\paylaşım");
    }

    use super::*;

    #[test]
    fn wsl_paths_and_their_download_mark_files() {
        assert!(on_wsl(Path::new(r"\\wsl.localhost\Ubuntu\home\me\a.jpg")));
        assert!(on_wsl(Path::new(r"\\WSL$\Ubuntu\tmp")));
        assert!(on_wsl(Path::new(r"\\?\UNC\wsl.localhost\Debian\x")));
        assert!(!on_wsl(Path::new(r"C:\wsl.localhost\x")));
        assert!(!on_wsl(Path::new(r"\\nas\wsl.localhost")));
        let [a, b] = wsl_zone_files(Path::new(r"\\wsl.localhost\Ubuntu\a.jpg"));
        assert_eq!(a, Path::new(r"\\wsl.localhost\Ubuntu\a.jpg:Zone.Identifier"));
        assert_eq!(b.to_string_lossy(), "\\\\wsl.localhost\\Ubuntu\\a.jpg\u{F03A}Zone.Identifier");
    }

    /// The same file by two spellings is one file; two files are two.
    #[test]
    fn same_file_through_another_path() {
        let dir = std::env::temp_dir().join(format!("rf-samefile-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let (a, b) = (dir.join("a.txt"), dir.join("b.txt"));
        std::fs::write(&a, "x").unwrap();
        std::fs::write(&b, "x").unwrap();
        assert!(same_file(&a, &dir.join("sub").join("..").join("A.TXT")));
        assert!(same_file(&dir, &dir.join("sub").join("..")));
        assert!(!same_file(&a, &b));
        assert!(!same_file(&a, &dir.join("missing")));
        let _ = std::fs::remove_dir_all(&dir);
    }
    use std::sync::atomic::AtomicBool;

    #[test]
    #[ignore = "manual SF-027-A timing, synthetic files only"]
    fn sf027_baseline() {
        let root = std::env::temp_dir().join(format!("sf027-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let src = root.join("src");
        std::fs::create_dir(&src).unwrap();
        for i in 0..512 { std::fs::write(src.join(i.to_string()), [7; 4096]).unwrap(); }
        for i in 0..5 {
            let dst = root.join(format!("dst{i}"));
            std::fs::create_dir(&dst).unwrap();
            let start = Instant::now();
            let out = copy(std::slice::from_ref(&src), &dst, &tracker(), 4);
            eprintln!("512 x 4KiB, 4 workers: {:?}", start.elapsed());
            assert_eq!(out.copied.len(), 512);
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    /// SF-027-B: synthetic journal size, plan write, startup scan and resume load.
    /// Run alone (`--ignored --nocapture`) because `set_journal_dir` is process-wide.
    #[test]
    #[ignore = "manual SF-027-B journaling benchmark, synthetic data only"]
    fn sf027b_journal_bench() {
        let base = std::env::temp_dir().join(format!("sf027b-bench-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let jobs_dir = base.join("jobs");
        let src = base.join("source-with-a-reasonably-long-folder-name");
        let dst = base.join("destination-with-a-reasonably-long-folder-name");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        set_journal_dir(jobs_dir);
        let n = 200_000;
        let mut p = Plan::default();
        for i in 0..n {
            let rel = format!(r"folder-{:03}\subfolder-{:03}\some-rather-long-file-name-{i:07}.bin", i % 1000, i % 100);
            let s = src.join(&rel);
            let d = dst.join("source-with-a-reasonably-long-folder-name").join(&rel);
            p.jobs.push(Job { src: s, dst: d, size: 4096, op: Op::Copy, replace: false, resume: false, undo: true, src_id: None, planned_dst_id: None, started_id: None, undo_skipped: false, resumed: false });
        }
        let start = Instant::now();
        let jr = journal_start(Transfer::Copy, false, Verify::Quick, std::slice::from_ref(&src), &dst, &p).expect("journal");
        let write = start.elapsed();
        let journal = jr.path.clone();
        let bytes = std::fs::metadata(&journal).unwrap().len();
        drop(jr);
        let start = Instant::now();
        let found = interrupted();
        let scan = start.elapsed();
        let entry = found.iter().find(|i| i.journal == journal).expect("found");
        eprintln!("SF027B plan: jobs={n} journal={bytes} bytes write={write:?} interrupted={scan:?} files={} done={}", entry.files, entry.done);
        let start = Instant::now();
        let r = resume(&journal, Arc::new(tracker()));
        let resume_time = start.elapsed();
        eprintln!("SF027B resume: {resume_time:?} result={r:?} journal_left={}", journal.exists());

        // end-to-end small-file copy with the journal enabled
        let cs = base.join("copysrc");
        std::fs::create_dir_all(&cs).unwrap();
        for i in 0..2000 {
            std::fs::write(cs.join(format!("f{i:04}.bin")), [7; 4096]).unwrap();
        }
        let mut times = Vec::new();
        for i in 0..3 {
            let cd = base.join(format!("copydst{i}"));
            std::fs::create_dir_all(&cd).unwrap();
            let start = Instant::now();
            let out = copy(std::slice::from_ref(&cs), &cd, &tracker(), 4);
            times.push(start.elapsed());
            assert_eq!(out.copied.len(), 2000);
        }
        eprintln!("SF027B copy 2000x4KiB with journal: {times:?}");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// SF-027-D+E: synthetic scale benchmark (no physical files) for planning order, undo
    /// collection, progress reporting, journal write and resume preparation.
    /// Run alone (`--ignored --nocapture`). `SF027DE_SIZES=10000,100000,1000000` overrides sizes.
    #[test]
    #[ignore = "manual SF-027-D+E scale benchmark, synthetic data only"]
    fn sf027de_scale_bench() {
        let sizes: Vec<usize> = std::env::var("SF027DE_SIZES")
            .ok()
            .map(|s| s.split(',').filter_map(|x| x.trim().parse().ok()).collect())
            .filter(|v: &Vec<usize>| !v.is_empty())
            .unwrap_or_else(|| vec![10_000, 100_000]);
        let base = std::env::temp_dir().join(format!("sf027de-bench-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let src = base.join("source-with-a-reasonably-long-folder-name");
        let dst = base.join("destination-with-a-reasonably-long-folder-name");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        set_journal_dir(base.join("jobs"));
        for &n in &sizes {
            // 1. planning order: many folders, mixed sizes
            let mut jobs = Vec::with_capacity(n);
            for i in 0..n {
                let folder = i % 500;
                jobs.push(Job {
                    src: src.join(format!("dir-{folder:03}/file-{i:07}.bin")),
                    dst: dst.join(format!("dir-{folder:03}/file-{i:07}.bin")),
                    size: if i % 97 == 0 { 16 << 20 } else { 4096 },
                    op: Op::Copy,
                    replace: false,
                    resume: false,
                    undo: true,
                    src_id: None,
                    planned_dst_id: None,
                    started_id: None,
                    undo_skipped: false,
                    resumed: false,
                });
            }
            let start = Instant::now();
            let ordered = order_until(jobs, &AtomicBool::new(false));
            let order_ms = start.elapsed().as_secs_f64() * 1000.0;
            assert_eq!(ordered.len(), n);
            drop(ordered);

            // 2. undo collection: one folder tree root per 100 jobs, plus subfolders and files
            let roots = (n / 100).max(1);
            let mut p = Plan::default();
            let mut done = Vec::with_capacity(n);
            for r in 0..roots {
                let s = src.join(format!("root-{r:05}"));
                let d = dst.join(format!("root-{r:05}"));
                p.undo_dirs.push((s, d.clone()));
                p.dir_ids.insert(d.clone(), FileId { volume: 7, index: r as u64 + 1, created: 11 });
                p.dir_ids.insert(d.join("sub"), FileId { volume: 7, index: 1_000_000 + r as u64, created: 11 });
            }
            for i in 0..n {
                let r = i % roots;
                let rel = if i % 10 == 0 { format!("sub/f-{i:07}.bin") } else { format!("f-{i:07}.bin") };
                p.jobs.push(Job {
                    src: src.join(format!("root-{r:05}/{rel}")),
                    dst: dst.join(format!("root-{r:05}/{rel}")),
                    size: 4096,
                    op: Op::Copy,
                    replace: false,
                    resume: false,
                    undo: false,
                    src_id: None,
                    planned_dst_id: None,
                    started_id: None,
                    undo_skipped: false,
                    resumed: false,
                });
                done.push((i, Some(FileId { volume: 7, index: i as u64 + 1, created: 22 })));
            }
            let (undo_items, collect) = crate::bench::measure_in_process(|| collect_undo(&p, &done, Vec::new(), &[]));
            eprintln!(
                "SF027DE n={n} order={order_ms:.1}ms collect_undo={:.1}ms (+{:.1}MB) roots={roots} items={}",
                collect.ms,
                collect.extra_mb,
                undo_items.len()
            );
            drop(undo_items);
            drop(p);
            drop(done);

            // 3. progress reporting: Run::add from 4 threads
            let t = tracker();
            let run = Run {
                tracker: &t,
                tag: "bench".into(),
                restartable: false,
                total: u64::MAX,
                done: AtomicU64::new(0),
                cancel: AtomicI32::new(0),
                clock: Mutex::new((Instant::now(), 0)),
                report_epoch: Instant::now() - Duration::from_secs(1),
                last_report_ms: AtomicU64::new(0),
            };
            let path = src.join("progress.bin");
            let start = Instant::now();
            std::thread::scope(|s| {
                for _ in 0..4 {
                    s.spawn(|| {
                        for _ in 0..n / 4 {
                            run.add(4096, Some(&path));
                        }
                    });
                }
            });
            let add_ms = start.elapsed().as_secs_f64() * 1000.0;
            eprintln!("SF027DE n={n} run_add_4threads={add_ms:.1}ms");
            drop(run);

            // 4. journal write + startup scan + resume preparation (sources absent, cached by folder)
            let mut p = Plan::default();
            for i in 0..n {
                let rel = format!("folder-{:03}/subfolder-{:03}/file-{i:07}.bin", i % 1000, i % 100);
                p.jobs.push(Job {
                    src: src.join(&rel),
                    dst: dst.join("source-with-a-reasonably-long-folder-name").join(&rel),
                    size: 4096,
                    op: Op::Copy,
                    replace: false,
                    resume: false,
                    undo: true,
                    src_id: None,
                    planned_dst_id: None,
                    started_id: None,
                    undo_skipped: false,
                    resumed: false,
                });
            }
            let start = Instant::now();
            let jr = journal_start(Transfer::Copy, false, Verify::Off, std::slice::from_ref(&src), &dst, &p).expect("journal");
            let write_ms = start.elapsed().as_secs_f64() * 1000.0;
            let journal = jr.path.clone();
            let bytes = std::fs::metadata(&journal).unwrap().len();
            drop(jr);
            drop(p);
            let start = Instant::now();
            let found = interrupted();
            let scan_ms = start.elapsed().as_secs_f64() * 1000.0;
            assert!(found.iter().any(|i| i.journal == journal));
            let (r, resume) = crate::bench::measure_in_process(|| resume(&journal, Arc::new(tracker())));
            eprintln!(
                "SF027DE n={n} journal={bytes}B write={write_ms:.1}ms interrupted={scan_ms:.1}ms resume={:.1}ms (+{:.1}MB) ok={} left={}",
                resume.ms,
                resume.extra_mb,
                r.is_ok(),
                journal.exists()
            );
            drop(found);
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    fn tracker() -> Tracker {
        Tracker::new(Box::new(|_, _, _| {}), Arc::new(AtomicBool::new(false)))
    }

    /// Undo items as sorted `(src, dst)` pairs for comparisons.
    fn pair_list(mut items: Vec<UndoItem>) -> Vec<(PathBuf, PathBuf)> {
        items.sort_by(|a, b| (&a.src, &a.dst).cmp(&(&b.src, &b.dst)));
        items.into_iter().map(|it| (it.src, it.dst)).collect()
    }

    /// A copy cut off half-way (some files finished and recorded, one partial at its real name,
    /// a replace whose temporary copy was left behind), then resumed: everything not proven ours
    /// is left untouched and reported, everything else matches an uncut copy, nothing is asked
    /// again, the user's "replace" answer still holds, and the journal stays for a later resume.
    #[test]
    fn resume_after_a_crash() {
        let b = base("resume");
        let src = b.join("kaynak");
        tree(&src);
        let dst = b.join("hedef");
        std::fs::create_dir_all(dst.join("kaynak")).unwrap();
        // an older file the user chose to replace
        std::fs::write(dst.join("kaynak/kök.txt"), b"eski").unwrap();
        set_journal_dir(b.join("journal"));
        let t = answering(Resolve::Replace);
        let mut p = plan(std::slice::from_ref(&src), &dst, false);
        let list: Vec<Conflict> = p.conflicts.iter().map(|c| c.0.clone()).collect();
        p.resolve(&vec![Resolve::Replace; list.len()]);
        p.jobs = order(std::mem::take(&mut p.jobs));
        let jr = journal_start(Transfer::Copy, false, Verify::Full, std::slice::from_ref(&src), &dst, &p).expect("journal");
        let mut created = Vec::new();
        for d in &p.dirs {
            let _ = std::fs::create_dir(d);
            if let Some(id) = fileid::proof_of_path(d) {
                created.push((d.clone(), id));
            }
        }
        jr.dirs_batch(&created);
        // the "crash": about a third of the files done (most recorded), one partial, one torn temp
        let tag = jr.path.file_stem().unwrap().to_string_lossy().into_owned();
        let run = Run { tracker: &t, tag: tag.clone(), restartable: true, total: 1, done: AtomicU64::new(0), cancel: AtomicI32::new(0), clock: Mutex::new((Instant::now(), 0)), report_epoch: Instant::now(), last_report_ms: AtomicU64::new(0) };
        let n = p.jobs.len();
        let rep_idx = p.jobs.iter().position(|j| j.replace).expect("the replace job");
        let pre: Vec<usize> = (0..n).filter(|&i| i != rep_idx).take(n / 3).collect();
        let partial_idx = (0..n).find(|i| *i != rep_idx && !pre.contains(i)).expect("a job for the partial copy");
        for &i in &pre {
            let proof = run_job(&p.jobs[i], &run).unwrap();
            if i % 4 != 0 {
                jr.done(i, proof.id); // every 4th finished file's record is lost
            }
        }
        let partial = p.jobs[partial_idx].clone();
        std::fs::write(&partial.dst, b"yarim").unwrap();
        let rep = p.jobs[rep_idx].dst.clone();
        let name = rep.file_name().unwrap().to_string_lossy().into_owned();
        let rep_tmp = rep.with_file_name(format!(".{name}.{tag}.rfpart"));
        std::fs::write(&rep_tmp, b"yarim").unwrap();
        // The temporary was created by this run before its data was written (`X`), so resume
        // can prove it is ours and remove it.
        if let Some(id) = fileid::proof_of_path(&rep_tmp) {
            jr.created(rep_idx, id);
        }
        jr.sync();
        let journal = jr.path.clone();
        drop(jr); // the process dies: the journal stays
        let found = interrupted().into_iter().find(|i| i.journal == journal).expect("the cut job is found");
        assert_eq!(found.dest, dst);
        assert!(found.done > 0 && found.done < found.files);
        // resume: nothing is asked (an `ask` that panics proves it)
        let mut t2 = tracker();
        t2.ask = Some(Box::new(|_| panic!("resume must not ask")));
        let t2 = Arc::new(t2);
        // The partial file and every finished file whose `F` record was lost have no proof of
        // being ours: resume leaves them untouched, reports them, keeps the journal and copies
        // everything else (SF-027-C.1).
        let lost = pre.iter().filter(|&&i| i % 4 == 0).count();
        let e = resume(&journal, t2.clone()).expect_err("the unproven files are left and reported");
        assert_eq!(e.downcast_ref::<SkippedFiles>().map(|s| s.left), Some(lost + 1), "{e}");
        assert_eq!(std::fs::read(&partial.dst).unwrap(), b"yarim");
        assert_eq!(*t2.undo_limited.lock().unwrap(), Some(UndoLimit::UnverifiedDestination));
        let mut stack = vec![(src.clone(), dst.join("kaynak"))];
        while let Some((a, b)) = stack.pop() {
            for e in std::fs::read_dir(&a).unwrap().flatten() {
                let x = e.path();
                let y = b.join(e.file_name());
                if e.file_type().unwrap().is_dir() {
                    stack.push((x, y));
                } else if y != partial.dst {
                    assert_eq!(std::fs::read(&x).unwrap(), std::fs::read(&y).unwrap(), "{}", y.display());
                }
            }
        }
        assert!(journal.exists(), "the journal stays for a later resume or discard");
        let leftovers = std::fs::read_dir(dst.join("kaynak")).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().ends_with(".rfpart")).count();
        assert_eq!(leftovers, 0);
        let _ = std::fs::remove_dir_all(&b);
    }

    fn answering(r: Resolve) -> Tracker {
        let mut t = tracker();
        t.ask = Some(Box::new(move |c| Some(vec![r; c.len()])));
        t
    }

    fn base(name: &str) -> PathBuf {
        let b = std::env::temp_dir().join(format!("rf-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&b);
        std::fs::create_dir_all(&b).unwrap();
        b
    }

    /// Clears the resume preparation hook when the test ends, even on a panic.
    struct PrepHook;
    impl Drop for PrepHook {
        fn drop(&mut self) {
            AFTER_PREP.with(|h| *h.borrow_mut() = None);
        }
    }

    fn tree(root: &Path) {
        let _ = std::fs::remove_dir_all(root);
        std::fs::create_dir_all(root.join("a/b/c")).unwrap();
        std::fs::create_dir_all(root.join("boş klasör")).unwrap();
        std::fs::write(root.join("kök.txt"), b"merhaba").unwrap();
        std::fs::write(root.join("a/boş.dat"), b"").unwrap();
        let big: Vec<u8> = (0..3_000_000u32).map(|i| (i * 31 % 251) as u8).collect();
        std::fs::write(root.join("a/b/büyük.bin"), &big).unwrap();
        for i in 0..300 {
            std::fs::write(root.join(format!("a/b/c/f{i}.txt")), format!("dosya {i}").repeat(i + 1)).unwrap();
        }
    }

    fn same(a: &Path, b: &Path) {
        let ma = std::fs::metadata(a).unwrap();
        let mb = std::fs::metadata(b).unwrap();
        assert_eq!(ma.is_dir(), mb.is_dir(), "{}", b.display());
        if ma.is_dir() {
            let mut na: Vec<_> = std::fs::read_dir(a).unwrap().map(|e| e.unwrap().file_name()).collect();
            let mut nb: Vec<_> = std::fs::read_dir(b).unwrap().map(|e| e.unwrap().file_name()).collect();
            na.sort();
            nb.sort();
            assert_eq!(na, nb, "{}", b.display());
            for n in na {
                same(&a.join(&n), &b.join(&n));
            }
        } else {
            assert_eq!(std::fs::read(a).unwrap(), std::fs::read(b).unwrap(), "{}", b.display());
            assert_eq!(ma.modified().unwrap(), mb.modified().unwrap(), "{}", b.display());
        }
    }

    fn same_bytes_tree(a: &Path, b: &Path) {
        let mut stack = vec![(a.to_path_buf(), b.to_path_buf())];
        while let Some((x, y)) = stack.pop() {
            for e in std::fs::read_dir(&x).unwrap() {
                let e = e.unwrap();
                let (p, q) = (e.path(), y.join(e.file_name()));
                if p.is_dir() {
                    stack.push((p, q));
                } else {
                    assert_eq!(std::fs::read(&p).unwrap(), std::fs::read(&q).unwrap(), "{}", q.display());
                }
            }
        }
    }

    #[test]
    fn copies_a_tree_exactly() {
        let base = base("fastcopy");
        let (src, dst) = (base.join("kaynak"), base.join("hedef"));
        tree(&src);
        std::fs::create_dir_all(&dst).unwrap();
        let t = tracker();
        let out = copy(&[src.clone(), src.join("kök.txt")], &dst, &t, 8);
        assert!(out.whole.is_empty() && out.failed.is_empty());
        assert_eq!(out.undo.len(), 2);
        same(&src, &dst.join("kaynak"));
        same(&src.join("kök.txt"), &dst.join("kök.txt"));
        // again into the same place, nobody asked: the folder merges, every file gets a twin
        let out = copy(&[src.clone()], &dst, &t, 8);
        assert!(out.whole.is_empty());
        assert!(dst.join("kaynak/kök (2).txt").exists());
        assert!(dst.join("kaynak/a/b/c/f7 (2).txt").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// The byte counts the interface turns into a speed: all of them by the end, never more than the total.
    #[test]
    fn the_tracker_ends_with_every_byte_counted() {
        let base = base("fastcopy-bytes");
        let (src, dst) = (base.join("kaynak"), base.join("hedef"));
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(src.join("a.bin"), vec![7u8; 300_000]).unwrap();
        std::fs::write(src.join("b.bin"), vec![9u8; 120_000]).unwrap();
        let t = tracker();
        assert_eq!(t.bytes.get(), (0, 0), "nothing is counted before a report");
        let out = copy(&[src.join("a.bin"), src.join("b.bin")], &dst, &t, 2);
        assert!(out.whole.is_empty() && out.failed.is_empty());
        assert_eq!(t.bytes.get(), (420_000, 420_000));
        let _ = std::fs::remove_dir_all(&base);
    }

    /// The whole transfer, not only the copy stage: when our byte counting is over the counter
    /// is cleared so the interface goes on with the units of what follows.
    #[test]
    fn the_byte_count_is_cleared_when_the_copy_stage_is_over() {
        let base = base("fastcopy-bytes-end");
        let (src, dst) = (base.join("kaynak"), base.join("hedef"));
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(src.join("a.bin"), vec![7u8; 200_000]).unwrap();
        let t = Arc::new(tracker());
        let ok = transfer(Transfer::Copy, &[src.join("a.bin")], &dst, t.clone()).unwrap();
        assert!(ok);
        assert!(dst.join("a.bin").exists());
        assert_eq!(t.bytes.get(), (0, 0));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn conflicts_replace_skip_keep_both() {
        let base = base("conflicts");
        let (src, dst) = (base.join("kaynak"), base.join("hedef"));
        std::fs::create_dir_all(src.join("alt")).unwrap();
        std::fs::create_dir_all(dst.join("kaynak/alt")).unwrap();
        std::fs::write(src.join("alt/aynı.txt"), b"yeni").unwrap();
        std::fs::write(src.join("alt/yeni.txt"), b"sadece kaynakta").unwrap();
        std::fs::write(dst.join("kaynak/alt/aynı.txt"), b"eski").unwrap();
        std::fs::write(dst.join("kaynak/alt/sadece hedefte.txt"), "kalır".as_bytes()).unwrap();
        let asked = Arc::new(Mutex::new(Vec::new()));
        // skip: the old file stays, the new one arrives, the merge keeps the rest
        let mut t = tracker();
        let a2 = asked.clone();
        t.ask = Some(Box::new(move |c| {
            a2.lock().unwrap().extend(c.iter().map(|c| c.dst.clone()));
            Some(vec![Resolve::Skip; c.len()])
        }));
        transfer(Transfer::Copy, &[src.clone()], &dst, Arc::new(t)).unwrap();
        assert_eq!(*asked.lock().unwrap(), vec![dst.join("kaynak/alt/aynı.txt")], "only the clashing file is asked");
        assert_eq!(std::fs::read(dst.join("kaynak/alt/aynı.txt")).unwrap(), b"eski");
        assert_eq!(std::fs::read(dst.join("kaynak/alt/yeni.txt")).unwrap(), b"sadece kaynakta");
        assert!(dst.join("kaynak/alt/sadece hedefte.txt").exists());
        // keep both
        transfer(Transfer::Copy, &[src.clone()], &dst, Arc::new(answering(Resolve::KeepBoth))).unwrap();
        assert_eq!(std::fs::read(dst.join("kaynak/alt/aynı (2).txt")).unwrap(), b"yeni");
        assert_eq!(std::fs::read(dst.join("kaynak/alt/aynı.txt")).unwrap(), b"eski");
        // replace (a read-only target included), no temporary file left behind
        let target = dst.join("kaynak/alt/aynı.txt");
        let mut perm = std::fs::metadata(&target).unwrap().permissions();
        perm.set_readonly(true);
        std::fs::set_permissions(&target, perm).unwrap();
        transfer(Transfer::Copy, &[src.clone()], &dst, Arc::new(answering(Resolve::Replace))).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"yeni");
        let leftovers = std::fs::read_dir(dst.join("kaynak/alt")).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().ends_with(".rfpart")).count();
        assert_eq!(leftovers, 0);
        // cancel at the question: nothing written
        let mut t = tracker();
        t.ask = Some(Box::new(|_| None));
        std::fs::write(src.join("alt/başka.txt"), b"x").unwrap();
        assert!(!transfer(Transfer::Copy, &[src.clone()], &dst, Arc::new(t)).unwrap());
        assert!(!dst.join("kaynak/alt/başka.txt").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// SF-016: a source that disappears between the question and the copy must not leave the
    /// destination half-written or replaced: the old target file stays exactly as it was.
    #[test]
    fn a_source_that_disappears_before_a_replace_leaves_the_target_intact() {
        let base = base("sf016-source-gone");
        let (src, dst) = (base.join("kaynak"), base.join("hedef"));
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let from = src.join("same.txt");
        let to = dst.join("same.txt");
        std::fs::write(&from, b"new content").unwrap();
        std::fs::write(&to, b"old content").unwrap();
        let mut t = tracker();
        let gone = from.clone();
        t.ask = Some(Box::new(move |_| {
            // the user takes a moment: the source is removed before the copy starts
            std::fs::remove_file(&gone).unwrap();
            Some(vec![Resolve::Replace])
        }));
        let _ = transfer(Transfer::Copy, &[src.clone()], &dst, Arc::new(t));
        assert_eq!(std::fs::read(&to).unwrap(), b"old content", "the target was not touched");
        let parts = std::fs::read_dir(&dst).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().ends_with(".rfpart")).count();
        assert_eq!(parts, 0, "no temporary copy was left behind");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn keep_newer_and_older_decide_by_the_times() {
        use std::time::{Duration, SystemTime};
        let stamp = |s: u64| SystemTime::UNIX_EPOCH + Duration::from_secs(s);
        let set = |p: &Path, t: SystemTime| std::fs::File::options().write(true).open(p).unwrap().set_modified(t).unwrap();
        let file = |size: u64, t: Option<SystemTime>| Conflict {
            src: PathBuf::from(r"C:\a\f.txt"),
            dst: PathBuf::from(r"C:\b\f.txt"),
            src_dir: false,
            dst_dir: false,
            src_size: size,
            dst_size: size,
            src_time: t,
            dst_time: t,
        };
        let (old, new) = (Some(stamp(1_000_000)), Some(stamp(2_000_000)));
        // where the incoming one is newer
        let mut c = file(1, None);
        c.src_time = new;
        c.dst_time = old;
        assert!(c.src_is_newer());
        assert_eq!(c.effective(Resolve::KeepNewer), Resolve::Replace);
        assert_eq!(c.effective(Resolve::KeepOlder), Resolve::Replace, "the destination is older, so the incoming replaces it");
        // where the destination is newer
        c.src_time = old;
        c.dst_time = new;
        assert_eq!(c.effective(Resolve::KeepNewer), Resolve::Skip, "the older incoming is skipped");
        assert_eq!(c.effective(Resolve::KeepOlder), Resolve::Skip, "the destination stays (it is newer)");
        // equal times: the destination is kept
        c.src_time = new;
        c.dst_time = new;
        assert_eq!(c.effective(Resolve::KeepNewer), Resolve::Skip);
        assert_eq!(c.effective(Resolve::KeepOlder), Resolve::Skip);
        // a file against a folder never replaces, whatever the times
        let mut mism = file(1, None);
        mism.dst_dir = true;
        mism.src_time = new;
        mism.dst_time = old;
        assert_eq!(mism.effective(Resolve::KeepNewer), Resolve::KeepBoth);
        assert_eq!(mism.effective(Resolve::KeepOlder), Resolve::KeepBoth);
        assert_eq!(mism.effective(Resolve::Replace), Resolve::KeepBoth);

        // and through the real engine: only the newer incoming file replaces
        let base = base("keepnewer");
        let (src, dst) = (base.join("kaynak"), base.join("hedef"));
        std::fs::create_dir_all(src.join("alt")).unwrap();
        std::fs::create_dir_all(dst.join("kaynak/alt")).unwrap();
        std::fs::write(src.join("alt/bu-yeni.txt"), b"gelen yeni").unwrap();
        std::fs::write(dst.join("kaynak/alt/bu-yeni.txt"), b"hedef eski").unwrap();
        set(&src.join("alt/bu-yeni.txt"), stamp(2_000_000_000));
        set(&dst.join("kaynak/alt/bu-yeni.txt"), stamp(1_000_000_000));
        std::fs::write(src.join("alt/bu-eski.txt"), b"gelen eski").unwrap();
        std::fs::write(dst.join("kaynak/alt/bu-eski.txt"), b"hedef yeni").unwrap();
        set(&src.join("alt/bu-eski.txt"), stamp(1_000_000_000));
        set(&dst.join("kaynak/alt/bu-eski.txt"), stamp(2_000_000_000));
        transfer(Transfer::Copy, &[src.clone()], &dst, Arc::new(answering(Resolve::KeepNewer))).unwrap();
        assert_eq!(std::fs::read(dst.join("kaynak/alt/bu-yeni.txt")).unwrap(), b"gelen yeni");
        assert_eq!(std::fs::read(dst.join("kaynak/alt/bu-eski.txt")).unwrap(), b"hedef yeni");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn keep_both_never_takes_a_planned_name() {
        let base = base("freename");
        let (src, dst) = (base.join("kaynak"), base.join("hedef"));
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        // "a (2).txt" is copied in this same run; the clashing "a.txt" must become "a (3).txt"
        std::fs::write(src.join("a.txt"), b"yeni a").unwrap();
        std::fs::write(src.join("a (2).txt"), b"kaynaktaki a (2)").unwrap();
        std::fs::write(dst.join("a.txt"), b"eski a").unwrap();
        transfer(Transfer::Copy, &[src.join("a.txt"), src.join("a (2).txt")], &dst, Arc::new(answering(Resolve::KeepBoth))).unwrap();
        assert_eq!(std::fs::read(dst.join("a.txt")).unwrap(), b"eski a");
        assert_eq!(std::fs::read(dst.join("a (2).txt")).unwrap(), b"kaynaktaki a (2)");
        assert_eq!(std::fs::read(dst.join("a (3).txt")).unwrap(), b"yeni a");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// SF-029-A (issue 2190): two sources with one name into a folder that already has it. "Replace" to
    /// both must not plan two writes onto one destination (the second would overwrite the first).
    #[test]
    fn two_sources_of_one_name_are_not_planned_onto_one_destination() {
        let base = base("twonames-plan");
        let (a, b, dst) = (base.join("a"), base.join("b"), base.join("hedef"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(a.join("rapor.txt"), b"birinci").unwrap();
        std::fs::write(b.join("rapor.txt"), b"ikinci").unwrap();
        std::fs::write(dst.join("rapor.txt"), b"eski").unwrap();
        let mut p = plan(&[a.join("rapor.txt"), b.join("rapor.txt")], &dst, false);
        let n = p.conflicts.len();
        assert_eq!(n, 2, "both sources clash with the file there");
        p.resolve(&vec![Resolve::Replace; n]);
        let mut dsts: Vec<PathBuf> = p.jobs.iter().map(|j| j.dst.clone()).collect();
        dsts.sort();
        dsts.dedup();
        assert_eq!(dsts.len(), 2, "one destination per source: {:?}", p.jobs.iter().map(|j| &j.dst).collect::<Vec<_>>());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// SF-029-A (issue 2190): on a move, "Replace" twice used to leave one file and delete both sources.
    #[test]
    fn a_move_replacing_two_sources_of_one_name_keeps_both() {
        let base = base("twonames-move");
        let (a, b, dst) = (base.join("a"), base.join("b"), base.join("hedef"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let (x, y) = (a.join("rapor.txt"), b.join("rapor.txt"));
        std::fs::write(&x, b"birinci").unwrap();
        std::fs::write(&y, b"ikinci").unwrap();
        std::fs::write(dst.join("rapor.txt"), b"eski").unwrap();
        assert!(transfer(Transfer::Move, &[x.clone(), y.clone()], &dst, Arc::new(answering(Resolve::Replace))).unwrap());
        assert!(!x.exists() && !y.exists(), "both sources moved");
        assert_eq!(std::fs::read(dst.join("rapor.txt")).unwrap(), b"birinci");
        assert_eq!(std::fs::read(dst.join("rapor (2).txt")).unwrap(), b"ikinci");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// SF-029-A: a copy of two same-name files answered "Replace" keeps both too (the first takes the
    /// existing name, the second is kept beside it, as "Keep both" does); a source file itself is not a folder.
    #[test]
    fn a_copy_replacing_two_sources_of_one_name_keeps_both() {
        let base = base("twonames-copy");
        let (a, b, dst) = (base.join("a"), base.join("b"), base.join("hedef"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let (x, y) = (a.join("rapor.txt"), b.join("rapor.txt"));
        std::fs::write(&x, b"birinci").unwrap();
        std::fs::write(&y, b"ikinci").unwrap();
        std::fs::write(dst.join("rapor.txt"), b"eski").unwrap();
        assert!(transfer(Transfer::Copy, &[x.clone(), y.clone()], &dst, Arc::new(answering(Resolve::Replace))).unwrap());
        assert_eq!(std::fs::read(&x).unwrap(), b"birinci");
        assert_eq!(std::fs::read(&y).unwrap(), b"ikinci");
        assert_eq!(std::fs::read(dst.join("rapor.txt")).unwrap(), b"birinci");
        assert_eq!(std::fs::read(dst.join("rapor (2).txt")).unwrap(), b"ikinci");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn moves_on_one_volume_rename_and_merge() {
        let base = base("rename");
        let (src, dst) = (base.join("kaynak"), base.join("hedef"));
        tree(&src);
        std::fs::create_dir_all(dst.join("kaynak/a")).unwrap();
        std::fs::write(dst.join("kaynak/kök.txt"), b"eski").unwrap();
        std::fs::write(dst.join("kaynak/a/hedefte.txt"), "kalır".as_bytes()).unwrap();
        let t = Arc::new(answering(Resolve::Skip));
        assert!(transfer(Transfer::Move, &[src.clone()], &dst, t.clone()).unwrap());
        // merged: the clash skipped (stays in the source), the rest moved
        assert_eq!(std::fs::read(dst.join("kaynak/kök.txt")).unwrap(), b"eski");
        assert_eq!(std::fs::read(src.join("kök.txt")).unwrap(), b"merhaba");
        assert!(dst.join("kaynak/a/b/c/f299.txt").exists());
        assert!(dst.join("kaynak/a/hedefte.txt").exists());
        assert!(!src.join("a").exists(), "emptied folders go");
        assert!(src.exists(), "the source keeps the skipped file");
        // undo pairs name what was moved, never the merged folder itself
        let res = t.results.lock().unwrap().clone();
        assert!(!res.iter().any(|it| it.dst == dst.join("kaynak")), "{res:?}");
        // a plain rename of a whole folder
        let lone = base.join("tek");
        std::fs::create_dir_all(lone.join("iç")).unwrap();
        assert!(transfer(Transfer::Move, &[lone.clone()], &dst, Arc::new(tracker())).unwrap());
        assert!(!lone.exists() && dst.join("tek/iç").is_dir());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn move_deletes_sources_only_after_everything_arrived() {
        let base = base("fastmove");
        let (src, keep, dst) = (base.join("kaynak"), base.join("kopya-referans"), base.join("hedef"));
        tree(&src);
        tree(&keep);
        std::fs::create_dir_all(&dst).unwrap();
        let lone = base.join("tek dosya.txt");
        std::fs::write(&lone, b"tek").unwrap();
        // the cross-volume path, exercised on one volume
        let t = Arc::new(tracker());
        let (out, jr) = execute(Transfer::Move, &[src.clone(), lone.clone()], &dst, &t, 8, false);
        assert!(finish(Transfer::Move, &[src.clone(), lone.clone()], &dst, &t, out).unwrap());
        if let Some(j) = jr {
            j.close();
        }
        assert!(!src.exists() && !lone.exists(), "sources removed");
        same_bytes_tree(&keep, &dst.join("kaynak"));
        assert_eq!(std::fs::read(dst.join("tek dosya.txt")).unwrap(), b"tek");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn verify_catches_a_changed_copy() {
        let base = base("verify");
        let (src, dst) = (base.join("kaynak"), base.join("hedef"));
        tree(&src);
        std::fs::create_dir_all(&dst).unwrap();
        let t = tracker();
        t.set_verify(Verify::Full);
        assert!(transfer(Transfer::Copy, &[src.clone()], &dst, Arc::new(t)).unwrap(), "a clean copy verifies");
        let pairs = vec![(src.join("a/b/büyük.bin"), dst.join("kaynak/a/b/büyük.bin"))];
        assert!(check(&pairs, Verify::Full, &tracker()).is_empty());
        // flip one byte in the middle, keep size and time
        let f = dst.join("kaynak/a/b/büyük.bin");
        let time = std::fs::metadata(&f).unwrap().modified().unwrap();
        let mut bytes = std::fs::read(&f).unwrap();
        bytes[1_500_000] ^= 0xFF;
        std::fs::write(&f, &bytes).unwrap();
        std::fs::File::options().write(true).open(&f).unwrap().set_modified(time).unwrap();
        assert!(check(&pairs, Verify::Quick, &tracker()).is_empty(), "size and time still match");
        assert_eq!(check(&pairs, Verify::Full, &tracker()), vec![src.join("a/b/büyük.bin")]);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn pause_holds_and_speed_limit_slows() {
        let base = base("pause");
        let src = base.join("kaynak");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(base.join("hedef")).unwrap();
        std::fs::write(src.join("2mb.bin"), vec![1u8; 2 << 20]).unwrap();
        // 4 MB/s limit: 2 MB take ~0.5 s
        let t = tracker();
        t.limit.store(4 << 20, Ordering::Relaxed);
        let start = Instant::now();
        copy(&[src.join("2mb.bin")], &base.join("hedef"), &t, 2);
        assert!(start.elapsed() >= Duration::from_millis(350), "{:?}", start.elapsed());
        // paused: nothing happens until resumed
        let t = Arc::new(tracker());
        t.paused.store(true, Ordering::Relaxed);
        let t2 = t.clone();
        let (s2, d2) = (src.clone(), base.join("hedef2"));
        std::fs::create_dir_all(&d2).unwrap();
        let h = std::thread::spawn(move || copy(&[s2.join("2mb.bin")], &d2, &t2, 2).undo.len());
        std::thread::sleep(Duration::from_millis(400));
        assert!(!base.join("hedef2/2mb.bin").exists(), "nothing copied while paused");
        t.paused.store(false, Ordering::Relaxed);
        assert_eq!(h.join().unwrap(), 1);
        assert!(base.join("hedef2/2mb.bin").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn order_spreads_small_files_over_folders() {
        let j = |d: &str, f: &str, size: u64| Job { src: PathBuf::from(format!("s/{d}/{f}")), dst: PathBuf::from(format!("d/{d}/{f}")), size, op: Op::Copy, replace: false, resume: false, undo: true, src_id: None, planned_dst_id: None, started_id: None, undo_skipped: false, resumed: false };
        let jobs = vec![j("a", "1", 10), j("a", "2", 10), j("a", "3", 10), j("b", "1", 10), j("b", "2", 10), j("c", "big", 100 << 20)];
        let order: Vec<String> = order(jobs).iter().map(|j| j.dst.to_string_lossy().replace('\\', "/")).collect();
        assert_eq!(order, ["d/c/big", "d/a/1", "d/b/1", "d/a/2", "d/b/2", "d/a/3"]);
    }

    #[test]
    fn inside_is_case_insensitive() {
        assert!(inside(Path::new(r"c:\a\alt"), Path::new(r"C:\A")));
        assert!(inside(Path::new(r"C:\A"), Path::new(r"c:/a/")));
        assert!(!inside(Path::new(r"C:\ab"), Path::new(r"C:\a")));
    }

    #[test]
    fn volumes_and_self_nesting() {
        assert!(same_volume(Path::new(r"C:\a"), Path::new(r"c:\b\c")));
        assert!(!same_volume(Path::new(r"C:\a"), Path::new(r"D:\a")));
        assert!(same_volume(Path::new(r"\\nas\paylaşım\a"), Path::new(r"\\NAS\paylaşım\b")));
        assert!(!same_volume(Path::new(r"\\nas\a\x"), Path::new(r"\\nas\b\x")));
        // a folder into its own subfolder is left to the shell (which refuses it)
        let base = base("fastnest");
        std::fs::create_dir_all(base.join("a/alt")).unwrap();
        let t = tracker();
        let out = copy(&[base.join("a")], &base.join("a/alt"), &t, 2);
        assert!(out.undo.is_empty() && out.whole == vec![base.join("a")]);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn sf027_stop_before_scan_or_windows_delegation() {
        let t = Arc::new(tracker());
        t.cancel.store(true, Ordering::Relaxed);
        let src = [PathBuf::from("nonexistent")];
        let dst = Path::new("unused");
        let p = plan_until(&src, dst, false, t.cancel.clone());
        assert!(p.whole.is_empty() && p.jobs.is_empty());
        assert!(!crate::fileops::transfer_tracked(Transfer::Move, &src, dst, t.clone()).unwrap());
        assert!(!transfer(Transfer::Move, &src, dst, t).unwrap());
    }

    #[test]
    fn sf027_failed_mkdir_keeps_empty_source() {
        let root = base("sf027-empty");
        let src = root.join("empty");
        let dst = root.join("blocked");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(&dst, b"not a directory").unwrap();
        let t = Arc::new(tracker());
        let p = Plan { dirs: vec![dst.clone()], new_dirs: vec![(src.clone(), dst.clone())], ..Default::default() };
        let out = run_jobs(p, &t, 1, None, vec![]);
        assert!(finish(Transfer::Move, &[], &root, &t, out).is_err());
        assert!(src.is_dir() && dst.is_file());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn sf027_stop_at_directory_barrier_creates_nothing() {
        let root = base("sf027-mkdir");
        let dir = root.join("child");
        std::fs::create_dir_all(&root).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let t = Tracker::new(Box::new(move |_, _, _| flag.store(true, Ordering::Relaxed)), cancel);
        let p = Plan { dirs: vec![dir.clone()], ..Default::default() };
        assert!(run_jobs(p, &t, 4, None, vec![]).cancelled);
        assert!(!dir.exists());
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn sf027_stop_at_verification_never_removes_sources() {
        let root = base("sf027-check");
        std::fs::create_dir_all(&root).unwrap();
        let (src, dst) = (root.join("src"), root.join("dst"));
        std::fs::write(&src, b"before").unwrap();
        std::fs::copy(&src, &dst).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let t = Arc::new(Tracker::new(Box::new(move |_, _, _| flag.store(true, Ordering::Relaxed)), cancel));
        t.set_verify(Verify::Full);
        let pairs = vec![(src.clone(), dst.clone())];
        let out = Outcome { copied: pairs.clone(), ..Default::default() };
        assert!(!finish(Transfer::Move, &[], &root, &t, out).unwrap());
        assert!(t.cancel.load(Ordering::Relaxed));
        let (f, d) = crate::fastdelete::remove_verified(&pairs, &[], &t);
        assert!(f.is_empty() && d.is_empty() && src.exists());
        std::fs::remove_file(dst).unwrap();
        let (f, d) = crate::fastdelete::remove_verified(&pairs, &[], &tracker());
        assert_eq!(f, [src.clone()]);
        assert!(d.is_empty());
        assert_eq!(std::fs::read(src).unwrap(), b"before");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn sf027_cancel_inside_directory_scan() {
        let root = base("sf027-scan");
        let (src, dst) = (root.join("src"), root.join("dst"));
        std::fs::create_dir(&src).unwrap();
        for i in 0..32 { std::fs::write(src.join(i.to_string()), b"scan").unwrap(); }
        let t = tracker();
        let mut plan = Plan { cancel: t.cancel.clone(), stop_after_jobs: Some(3), ..Default::default() };
        assert!(plan.new_tree(&src, &dst).is_ok());
        assert_eq!(plan.jobs.len(), 3);
        assert!(run_jobs(plan, &t, 2, None, vec![]).cancelled);
        assert!(!dst.exists());
        assert_eq!(std::fs::read_dir(src).unwrap().count(), 32);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn sf027_worker_stop_keeps_sources_and_joins_before_return() {
        let root = base("sf027-workers");
        let (src, dst) = (root.join("src"), root.join("dst"));
        std::fs::create_dir_all(&src).unwrap();
        let other = std::env::var_os("SF027_TEST_VOLUME");
        let dst = if let Some(volume) = &other {
            let path = PathBuf::from(volume).join(format!("sf027-synthetic-{}", std::process::id()));
            assert!(!same_volume(&src, &path));
            path
        } else { dst };
        std::fs::create_dir(&dst).unwrap();
        let mut files = vec![];
        for i in 0..64 {
            let f = src.join(i.to_string());
            std::fs::write(&f, [1; 4096]).unwrap();
            files.push(f);
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let paused = Arc::new(AtomicBool::new(false));
        let pause = paused.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        // The first CopyFile2 callback can precede even the first completed file.
        let cross = other.is_some();
        let mut t = Tracker::new(Box::new(move |_, done, _| {
            if cross && done < 500 { return; }
            pause.store(true, Ordering::Relaxed);
            let _ = tx.send(());
        }), cancel.clone());
        if cross { t.limit.store(128 * 1024, Ordering::Relaxed); }
        t.paused = paused;
        let t = Arc::new(t);
        std::thread::scope(|scope| {
            let job = scope.spawn(|| {
                if other.is_some() {
                    return transfer(Transfer::Move, &files, &dst, t.clone());
                }
                let (out, jr) = execute(Transfer::Move, &files, &dst, &t, 4, false);
                assert!(out.cancelled);
                let result = finish(Transfer::Move, &files, &dst, &t, out);
                if let Some(j) = jr { j.close(); }
                result
            });
            let active = rx.recv_timeout(Duration::from_secs(10));
            // Cancel from outside the worker, including while its peers are paused.
            cancel.store(true, Ordering::Relaxed);
            active.unwrap();
            assert!(!job.join().unwrap().unwrap());
        });
        assert!(files.iter().all(|p| std::fs::read(p).unwrap() == [1; 4096]));
        let entries = std::fs::read_dir(&dst).unwrap().collect::<Result<Vec<_>, _>>().unwrap();
        assert!(entries.len() < files.len());
        if other.is_some() {
            eprintln!("{} -> {}: {} complete of {}", src.display(), dst.display(), entries.len(), files.len());
            assert!(!entries.is_empty());
        }
        for entry in entries {
            assert_eq!(std::fs::read(entry.path()).unwrap(), [1; 4096]);
        }
        if other.is_some() { std::fs::remove_dir_all(dst).unwrap(); }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn cancel_stops_without_partial_files() {
        let base = base("fastcopy-c");
        let (src, dst) = (base.join("kaynak"), base.join("hedef"));
        tree(&src);
        std::fs::create_dir_all(&dst).unwrap();
        let t = tracker();
        t.cancel.store(true, Ordering::Relaxed);
        let _ = copy(&[src.clone()], &dst, &t, 4);
        // whatever exists is complete: no file differs from its source
        let mut stack = vec![dst.join("kaynak")];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else {
                    let rel = p.strip_prefix(dst.join("kaynak")).unwrap();
                    assert_eq!(std::fs::read(&p).unwrap(), std::fs::read(src.join(rel)).unwrap());
                }
            }
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Our engine has done its part; what it could not do goes to the shell's engine, and with no shell that is refused. The user must
    /// then be told what is true: the rest WAS done.
    fn done_by_us(base: &Path) -> (PathBuf, PathBuf, Outcome) {
        let (src, dst) = (base.join("kaynak"), base.join("hedef"));
        std::fs::create_dir_all(src.join("tree")).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(src.join("done.txt"), b"copied by our engine").unwrap();
        std::fs::write(src.join("locked.txt"), b"our engine could not copy this one").unwrap();
        std::fs::copy(src.join("done.txt"), dst.join("done.txt")).unwrap();
        let pair = (src.join("done.txt"), dst.join("done.txt"));
        let out = Outcome {
            undo: vec![UndoItem::plain(src.join("done.txt"), dst.join("done.txt"), fileid::proof_of_path(&dst.join("done.txt")), false)],
            failed: vec![(src.join("locked.txt"), dst.clone())],
            whole: vec![src.join("tree")],
            unverified: 0,
            copied: vec![pair],
            src_dirs: Vec::new(),
            skipped: Vec::new(),
            cancelled: false,
            directory_error: None,
        };
        (src, dst, out)
    }

    #[test]
    fn a_copy_whose_leftovers_need_a_missing_shell_says_how_many_are_left_and_not_that_nothing_changed() {
        let base = base("fastcopy-noshell-copy");
        let (src, dst, out) = done_by_us(&base);
        let t = Arc::new(tracker());
        let sources = [src.join("done.txt"), src.join("locked.txt"), src.join("tree")];
        let r = crate::engine_guard::with_no_shell(|| finish(Transfer::Copy, &sources, &dst, &t, out));
        let e = r.expect_err("two items could not be copied");
        let partly = e.downcast_ref::<crate::engine_guard::PartlyDone>().expect("the typed error, not the shell's refusal");
        assert_eq!((partly.op, partly.left), (crate::engine_guard::Op::Copy, Some(2)));
        assert!(!e.to_string().contains("Nothing was changed"), "{e}");
        assert!(dst.join("done.txt").exists(), "what our engine copied stays");
        assert_eq!(t.results.lock().unwrap().len(), 1, "and its undo pair was recorded");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_move_with_leftovers_the_shell_must_do_still_removes_the_sources_that_were_copied_and_checked() {
        let base = base("fastcopy-noshell-move");
        let (src, dst, out) = done_by_us(&base);
        let t = Arc::new(tracker());
        let sources = [src.join("done.txt"), src.join("locked.txt"), src.join("tree")];
        let r = crate::engine_guard::with_no_shell(|| finish(Transfer::Move, &sources, &dst, &t, out));
        let e = r.expect_err("two items could not be moved");
        assert_eq!(e.downcast_ref::<crate::engine_guard::PartlyDone>().map(|p| (p.op, p.left)), Some((crate::engine_guard::Op::Move, Some(2))));
        assert!(!src.join("done.txt").exists(), "the move is not left half done: the checked copy's source is gone");
        assert!(dst.join("done.txt").exists());
        assert!(src.join("locked.txt").exists() && src.join("tree").exists(), "what was not moved stays where it was");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn sf027_changed_source_after_verification_is_kept() {
        let root = base("sf027-changed");
        let (src, dst) = (root.join("src"), root.join("dst"));
        std::fs::write(&src, b"before").unwrap();
        std::fs::copy(&src, &dst).unwrap();
        let pairs = [(src.clone(), dst)];
        let t = tracker();
        assert!(check(&pairs, Verify::Full, &t).is_empty());
        std::fs::write(&src, b"new contents").unwrap();
        assert_eq!(crate::fastdelete::remove_verified(&pairs, &[], &t).0, [src.clone()]);
        assert_eq!(std::fs::read(src).unwrap(), b"new contents");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn sf027_locked_file_does_not_count_its_parents() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = base("sf027-locked");
        let src = root.join("A");
        let sub = src.join("B");
        std::fs::create_dir_all(&sub).unwrap();
        let file = sub.join("held");
        let copy = root.join("copy");
        std::fs::write(&file, b"held").unwrap();
        std::fs::copy(&file, &copy).unwrap();
        let lock = std::fs::OpenOptions::new().read(true).share_mode(1).open(&file).unwrap();
        let out = Outcome { copied: vec![(file.clone(), copy)], src_dirs: vec![src, sub], ..Default::default() };
        let e = finish(Transfer::Move, &[], &root, &Arc::new(tracker()), out).unwrap_err();
        assert_eq!(e.downcast_ref::<MoveIncomplete>().unwrap().left, 1);
        assert_eq!(std::fs::read(file).unwrap(), b"held");
        drop(lock);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn sf027_shell_success_does_not_prove_a_move() {
        let root = base("sf027-whole");
        let dir = root.join("whole");
        std::fs::create_dir(&dir).unwrap();
        let file = root.join("failed");
        std::fs::write(&file, b"held").unwrap();
        let out = Outcome { whole: vec![dir, root.join("gone")], failed: vec![(file, root.clone())], ..Default::default() };
        let e = finish_with_shell(Transfer::Move, &root, &Arc::new(tracker()), out, |_, _, _, _| Ok(true)).unwrap_err();
        assert_eq!(e.downcast_ref::<MoveIncomplete>().unwrap().left, 2);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn sf027_move_whose_source_folder_stays_is_reported_as_incomplete() {
        let base = base("sf027-move-incomplete");
        let (src, dst) = (base.join("kaynak"), base.join("hedef"));
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(src.join("moved.txt"), b"moved by our engine").unwrap();
        std::fs::copy(src.join("moved.txt"), dst.join("moved.txt")).unwrap();
        // something new appeared in the source folder while the move ran: the folder must stay
        std::fs::write(src.join("new.txt"), b"arrived meanwhile").unwrap();
        let pair = (src.join("moved.txt"), dst.join("moved.txt"));
        let out = Outcome {
            undo: vec![UndoItem::plain(src.join("moved.txt"), dst.join("moved.txt"), fileid::proof_of_path(&dst.join("moved.txt")), false)],
            copied: vec![pair.clone()],
            src_dirs: vec![src.clone()],
            ..Default::default()
        };
        let t = Arc::new(tracker());
        let r = finish(Transfer::Move, &[src.clone()], &dst, &t, out);
        let e = r.expect_err("a source folder stayed, so the move is not done");
        assert_eq!(e.downcast_ref::<MoveIncomplete>().map(|m| m.left), Some(1), "{e}");
        assert!(dst.join("moved.txt").exists() && !src.join("moved.txt").exists(), "the verified copy's source was removed");
        assert!(src.join("new.txt").exists(), "what appeared in the folder meanwhile stays");
        assert!(t.results.lock().unwrap().iter().any(|it| it.dst == dst.join("moved.txt")), "the completed copy stays undoable");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn sf027_a_skip_elsewhere_does_not_hide_an_unexpected_source_folder() {
        let base = base("sf027-skip-unrelated");
        let (src, other, dst) = (base.join("kaynak"), base.join("baska"), base.join("hedef"));
        for d in [&src, &other, &dst] { std::fs::create_dir_all(d).unwrap(); }
        std::fs::write(src.join("moved.txt"), b"moved").unwrap();
        std::fs::copy(src.join("moved.txt"), dst.join("moved.txt")).unwrap();
        std::fs::write(src.join("new.txt"), b"arrived meanwhile").unwrap();
        std::fs::write(other.join("kept.txt"), b"the user skipped this one").unwrap();
        let pair = (src.join("moved.txt"), dst.join("moved.txt"));
        let out = Outcome {
            undo: vec![UndoItem::plain(src.join("moved.txt"), dst.join("moved.txt"), fileid::proof_of_path(&dst.join("moved.txt")), false)],
            copied: vec![pair],
            src_dirs: vec![src.clone()],
            skipped: vec![other.join("kept.txt")],
            ..Default::default()
        };
        let t = Arc::new(tracker());
        let e = finish(Transfer::Move, &[src.clone()], &dst, &t, out).expect_err("an unrelated source folder stayed");
        assert_eq!(e.downcast_ref::<MoveIncomplete>().map(|m| m.left), Some(1), "{e}");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn sf027_shell_delegated_failed_file_keeps_its_undo_pair() {
        if crate::engine_guard::not_run_without_shell("fastcopy::tests::sf027_shell_delegated_failed_file_keeps_its_undo_pair") {
            return;
        }
        let base = base("sf027-shell-undo");
        let (src, dst) = (base.join("kaynak"), base.join("hedef"));
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(src.join("f.txt"), b"shell copies this one").unwrap();
        let out = Outcome { failed: vec![(src.join("f.txt"), dst.clone())], ..Default::default() };
        let t = Arc::new(tracker());
        let r = finish(Transfer::Copy, &[src.join("f.txt")], &dst, &t, out);
        assert!(r.unwrap());
        assert!(dst.join("f.txt").exists());
        let items = t.take_finished_results();
        assert!(
            items.iter().any(|it| it.src.file_name().is_some_and(|n| n == "f.txt") && it.dst.file_name().is_some_and(|n| n == "f.txt") && it.dst.exists()),
            "{items:?}"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn other_errors_from_the_shell_engine_still_end_the_finish_as_before() {
        let mut left = 0;
        assert!(absorb_no_shell(Err(anyhow::anyhow!("disk full")), 3, &mut left).is_err());
        assert_eq!(left, 0);
        assert!(absorb_no_shell(Ok(true), 3, &mut left).unwrap());
        assert!(!absorb_no_shell(Err(crate::engine_guard::NoShellEngine { op: crate::engine_guard::Op::Copy }.into()), 3, &mut left).unwrap());
        assert_eq!(left, 3);
    }

    #[test]
    fn cancelled_replace_does_not_record_untouched_undo() {
        let base = base("fastcopy-cancel-replace-undo");
        let (src, dst) = (base.join("kaynak"), base.join("hedef"));
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(src.join("a.txt"), b"new").unwrap();
        std::fs::write(dst.join("a.txt"), b"old").unwrap();
        let t = answering(Resolve::Replace);
        t.cancel.store(true, Ordering::Relaxed);
        let t = Arc::new(t);
        let ok = transfer(Transfer::Copy, &[src.join("a.txt")], &dst, t.clone()).unwrap();
        assert!(!ok);
        assert!(t.results.lock().unwrap().is_empty(), "cancelled replace must not record untouched undo pairs");
        assert_eq!(std::fs::read(dst.join("a.txt")).unwrap(), b"old");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn resume_does_not_skip_unrecorded_replace_with_same_meta() {
        let base = base("fastcopy-resume-replace");
        let (src, dst) = (base.join("kaynak"), base.join("hedef"));
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let src_file = src.join("a.txt");
        let dst_file = dst.join("a.txt");
        std::fs::write(&src_file, b"AAAA").unwrap();
        std::fs::write(&dst_file, b"BBBB").unwrap();
        let mtime = std::fs::metadata(&src_file).unwrap().modified().unwrap();
        std::fs::File::options().write(true).open(&dst_file).unwrap().set_modified(mtime).unwrap();

        set_journal_dir(base.join("journal"));
        let mut p = plan(std::slice::from_ref(&src_file), &dst, false);
        let len = p.conflicts.len();
        p.resolve(&vec![Resolve::Replace; len]);
        let jr = journal_start(Transfer::Move, false, Verify::Quick, std::slice::from_ref(&src_file), &dst, &p).expect("journal");
        let journal = jr.path.clone();
        drop(jr);

        assert!(resume(&journal, Arc::new(tracker())).unwrap());
        assert_eq!(std::fs::read(&dst_file).unwrap(), b"AAAA", "unrecorded replace with same size+mtime must not be skipped");
        assert!(!src_file.exists(), "move deletes verified source after replacing");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn resume_cross_volume_move_removes_empty_source_dirs() {
        let base = base("fastcopy-resume-dirs");
        let (src, dst) = (base.join("kaynak"), base.join("hedef"));
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(src.join("sub/f.txt"), b"data").unwrap();

        set_journal_dir(base.join("journal"));
        let p = plan(std::slice::from_ref(&src), &dst, false);
        let jr = journal_start(Transfer::Move, false, Verify::Quick, std::slice::from_ref(&src), &dst, &p).expect("journal");
        let journal = jr.path.clone();
        drop(jr);

        assert!(resume(&journal, Arc::new(tracker())).unwrap());
        assert_eq!(std::fs::read(dst.join("kaynak/sub/f.txt")).unwrap(), b"data");
        assert!(!src.exists(), "resumed cross-volume move must remove empty source folders");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn sf027_resumed_move_keeps_a_skipped_conflict_out_of_the_failure() {
        let base = base("sf027-resume-skip");
        let (src, dst) = (base.join("kaynak"), base.join("hedef"));
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(dst.join("kaynak")).unwrap();
        std::fs::write(src.join("a.txt"), b"moved").unwrap();
        std::fs::write(src.join("b.txt"), b"skip me").unwrap();
        std::fs::write(dst.join("kaynak/b.txt"), b"kept").unwrap();

        set_journal_dir(base.join("journal"));
        let mut p = plan(std::slice::from_ref(&src), &dst, false);
        let len = p.conflicts.len();
        assert_eq!(len, 1);
        p.resolve(&[Resolve::Skip]);
        assert_eq!(p.skipped.len(), 1);
        assert!(p.skipped[0].ends_with("b.txt"));
        let jr = journal_start(Transfer::Move, false, Verify::Quick, std::slice::from_ref(&src), &dst, &p).expect("journal");
        let journal = jr.path.clone();
        drop(jr);

        assert!(resume(&journal, Arc::new(tracker())).unwrap(), "the user's skip is not a failed move");
        assert_eq!(std::fs::read(dst.join("kaynak/a.txt")).unwrap(), b"moved");
        assert_eq!(std::fs::read(dst.join("kaynak/b.txt")).unwrap(), b"kept");
        assert_eq!(std::fs::read(src.join("b.txt")).unwrap(), b"skip me");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn same_readers_handles_short_reads() {
        struct ShortReader<'a> {
            data: &'a [u8],
            step: usize,
        }
        impl std::io::Read for ShortReader<'_> {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let n = self.data.len().min(buf.len()).min(self.step);
                buf[..n].copy_from_slice(&self.data[..n]);
                self.data = &self.data[n..];
                Ok(n)
            }
        }
        let a: Vec<u8> = (0..100u8).collect();
        let mut b_diff = a.clone();
        b_diff[95] ^= 0xFF;
        let mut ba = [0u8; 64];
        let mut bb = [0u8; 64];

        assert!(same_readers(&mut ShortReader { data: &a, step: 7 }, &mut ShortReader { data: &a, step: 13 }, &mut ba, &mut bb).unwrap());
        assert!(!same_readers(&mut ShortReader { data: &a, step: 7 }, &mut ShortReader { data: &b_diff, step: 13 }, &mut ba, &mut bb).unwrap());
        assert!(!same_readers(&mut ShortReader { data: &a, step: 7 }, &mut ShortReader { data: &a[..99], step: 13 }, &mut ba, &mut bb).unwrap());
        assert!(!same_readers(&mut ShortReader { data: &a[..99], step: 7 }, &mut ShortReader { data: &a, step: 13 }, &mut ba, &mut bb).unwrap());
    }

    /// SF-009: attempts at one operation each left a journal; only one may be offered (and run).
    #[test]
    fn repeated_journals_of_one_operation_are_offered_once() {
        let base = std::env::temp_dir().join(format!("rf-journals-dup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        set_journal_dir(base.join("journal"));
        let (src, dst) = (base.join("a.txt"), base.join("dst"));
        std::fs::write(&src, b"x").unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let p = plan(std::slice::from_ref(&src), &dst, false);
        let a = journal_start(Transfer::Copy, false, Verify::Off, std::slice::from_ref(&src), &dst, &p).expect("journal a");
        let b = journal_start(Transfer::Copy, false, Verify::Off, std::slice::from_ref(&src), &dst, &p).expect("journal b");
        let (pa, pb) = (a.path.clone(), b.path.clone());
        drop(a); // the writers end as a crash would leave them
        drop(b);
        let mine: Vec<Interrupted> = interrupted().into_iter().filter(|i| i.dest == dst && i.sources == [src.clone()]).collect();
        assert_eq!(mine.len(), 1, "one operation, one prompt: {mine:?}");
        assert_eq!(u8::from(pa.exists()) + u8::from(pb.exists()), 1, "the duplicate journal is gone, one stays to resume");
        discard(&mine[0].journal);
        // The journal folder is process-wide and set only once; the resume tests that run after this one write
        // their journals here too, so it has to stay (removing it made all three of them fail in a full run).
    }

    /// SF-027-B: compact v2 records round-trip both the usual destination and `KeepBoth` names
    /// (including a folder that had to be renamed around an existing file).
    #[test]
    fn sf027b_keep_both_journal_resumes_with_explicit_destinations() {
        let b = base("sf027b-keepboth");
        let src = b.join("kaynak");
        let dst = b.join("hedef");
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::create_dir_all(dst.join("kaynak")).unwrap();
        std::fs::write(src.join("a.txt"), b"new").unwrap();
        std::fs::write(src.join("sub/child.txt"), b"kid").unwrap();
        std::fs::write(dst.join("kaynak/a.txt"), b"old").unwrap();
        std::fs::write(dst.join("kaynak/sub"), b"blocker").unwrap();
        set_journal_dir(b.join("journal"));
        let mut p = plan(std::slice::from_ref(&src), &dst, false);
        let len = p.conflicts.len();
        assert_eq!(len, 2);
        p.resolve(&vec![Resolve::KeepBoth; len]);
        let file_kept = dst.join("kaynak/a (2).txt");
        let dir_kept = dst.join("kaynak/sub (2)");
        assert!(p.jobs.iter().any(|j| j.dst == file_kept));
        assert!(p.jobs.iter().any(|j| j.dst == dir_kept.join("child.txt")));
        let jr = journal_start(Transfer::Copy, false, Verify::Off, std::slice::from_ref(&src), &dst, &p).expect("journal");
        let journal = jr.path.clone();
        assert_eq!(journal.extension().and_then(|x| x.to_str()), Some("jrn4"));
        drop(jr);
        assert!(resume(&journal, Arc::new(tracker())).unwrap());
        assert_eq!(std::fs::read(dst.join("kaynak/a.txt")).unwrap(), b"old");
        assert_eq!(std::fs::read(&file_kept).unwrap(), b"new");
        assert_eq!(std::fs::read(dst.join("kaynak/sub")).unwrap(), b"blocker");
        assert_eq!(std::fs::read(dir_kept.join("child.txt")).unwrap(), b"kid");
        assert!(!journal.exists());
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-B: an old `.jrn` journal (absolute paths, single-index `F`) still loads and resumes.
    #[test]
    fn sf027b_old_jrn_journal_still_loads_and_resumes() {
        let b = base("sf027b-legacy");
        let src_dir = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let src = src_dir.join("a.txt");
        std::fs::write(&src, b"legacy").unwrap();
        // The journal folder is process-wide: in a full run an earlier test may already have set it.
        set_journal_dir(b.join("journal"));
        let jdir = journal_dir().expect("journal dir");
        let journal = jdir.join(format!("legacy-{}.jrn", std::process::id()));
        let _ = std::fs::remove_file(&journal);
        {
            let mut w = crate::journal::Writer::create(&journal).unwrap();
            let dest = ps(&dst);
            let source = ps(&src_dir);
            w.record(&["B", "c", "0", "0", &dest, &source]).unwrap();
            w.record(&["J", "c", "0", "6", &ps(&src), &ps(&dst.join("a.txt"))]).unwrap();
            w.record(&["P"]).unwrap();
            w.sync().unwrap();
        }
        let found = interrupted().into_iter().find(|i| i.journal == journal).expect("legacy journal found");
        assert_eq!((found.files, found.done), (1, 0));
        assert!(!found.undo, "an old .jrn journal cannot promise Undo after resume");
        let t = Arc::new(tracker());
        assert!(resume(&journal, t.clone()).unwrap());
        assert_eq!(std::fs::read(dst.join("a.txt")).unwrap(), b"legacy");
        assert_eq!(*t.undo_limited.lock().unwrap(), Some(UndoLimit::LegacyJournal));
        assert!(t.take_finished_results().is_empty());
        assert!(!journal.exists());
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-B: resuming an old `.jrn` keeps writing v1 single-index `F` records into it.
    #[test]
    fn sf027b_old_jrn_resume_keeps_single_index_f_records() {
        let b = base("sf027b-legacy-f");
        set_journal_dir(b.join("journal"));
        let jdir = journal_dir().expect("journal dir");
        let journal = jdir.join(format!("legacy-f-{}.jrn", std::process::id()));
        let _ = std::fs::remove_file(&journal);
        let w = crate::journal::Writer::create(&journal).unwrap();
        let jr = Jr {
            w: Mutex::new(JrState { w, last_sync: Instant::now() }),
            path: journal.clone(),
            format: JournalFormat::V1,
            sources: Vec::new(),
            dest: PathBuf::new(),
            #[cfg(test)]
            hook: Mutex::new(None),
        };
        let mut batch = vec![(0, None), (1, None), (0, None)];
        jr.done_batch(&mut batch);
        jr.sync();
        drop(jr);
        let records = crate::journal::read(&journal).unwrap();
        assert_eq!(
            records,
            vec![vec!["F".to_string(), "0".into()], vec!["F".to_string(), "1".into()], vec!["F".to_string(), "0".into()]]
        );
        let _ = std::fs::remove_file(&journal);
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-B: an active resume is not offered again (and its journal is not deleted as a duplicate).
    #[test]
    fn sf027b_interrupted_skips_a_running_resume() {
        let b = base("sf027b-running");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(src.join("a.txt"), b"x").unwrap();
        set_journal_dir(b.join("journal"));
        let p = plan(std::slice::from_ref(&src), &dst, false);
        let jr = journal_start(Transfer::Copy, false, Verify::Off, std::slice::from_ref(&src), &dst, &p).expect("journal");
        let journal = jr.path.clone();
        drop(jr);
        let ticket = claim(Transfer::Copy, &dst, std::slice::from_ref(&src)).expect("claim");
        assert!(interrupted().iter().all(|i| i.journal != journal), "a running resume is not offered again");
        assert!(journal.exists(), "its journal stays");
        drop(ticket);
        assert!(interrupted().iter().any(|i| i.journal == journal), "offered again once the claim ends");
        discard(&journal);
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-B: an out-of-range `F` index cannot grow the done bitset or crash the scan.
    #[test]
    fn sf027b_out_of_range_f_index_is_ignored() {
        let b = base("sf027b-frange");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(src.join("a.txt"), b"x").unwrap();
        set_journal_dir(b.join("journal"));
        let p = plan(std::slice::from_ref(&src), &dst, false);
        let jr = journal_start(Transfer::Copy, false, Verify::Off, std::slice::from_ref(&src), &dst, &p).expect("journal");
        let journal = jr.path.clone();
        drop(jr);
        {
            let mut w = crate::journal::Writer::append(&journal).unwrap();
            w.record(&["F", "18446744073709551615"]).unwrap();
            w.sync().unwrap();
        }
        let found = interrupted().into_iter().find(|i| i.journal == journal).expect("found");
        assert_eq!((found.files, found.done), (1, 0));
        discard(&journal);
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-B: a torn tail after `P` is cut off in place; the plan stays and resume completes.
    #[test]
    fn sf027b_torn_tail_after_p_is_dropped_without_losing_the_plan() {
        let b = base("sf027b-torn");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(src.join("a.txt"), b"data").unwrap();
        set_journal_dir(b.join("journal"));
        let p = plan(std::slice::from_ref(&src), &dst, false);
        let jr = journal_start(Transfer::Copy, false, Verify::Off, std::slice::from_ref(&src), &dst, &p).expect("journal");
        let journal = jr.path.clone();
        drop(jr);
        let intact = std::fs::metadata(&journal).unwrap().len();
        {
            use std::io::Write as _;
            let mut file = std::fs::OpenOptions::new().append(true).open(&journal).unwrap();
            file.write_all(b"deadbeef\tF\t0").unwrap();
        }
        let scan = crate::journal::scan(&journal, |_| true).unwrap();
        assert!(!scan.clean);
        assert_eq!(scan.valid_len, intact);
        let found = interrupted().into_iter().find(|i| i.journal == journal).expect("plan survives the torn tail");
        assert_eq!((found.files, found.done), (1, 0));
        assert!(resume(&journal, Arc::new(tracker())).unwrap());
        assert_eq!(std::fs::read(dst.join("src/a.txt")).unwrap(), b"data");
        assert!(!journal.exists());
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-B: worker batches become one `F` record and duplicate indices count once.
    #[test]
    fn sf027b_batched_f_records_are_deduplicated_and_counted() {
        let b = base("sf027b-fbatch");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        for name in ["a", "b", "c"] {
            std::fs::write(src.join(name), b"x").unwrap();
        }
        set_journal_dir(b.join("journal"));
        let p = plan(std::slice::from_ref(&src), &dst, false);
        let jr = journal_start(Transfer::Copy, false, Verify::Off, std::slice::from_ref(&src), &dst, &p).expect("journal");
        let journal = jr.path.clone();
        let mut batch = vec![(0, None), (1, None), (0, None), (2, None)];
        jr.done_batch(&mut batch);
        jr.sync();
        drop(jr);
        let mut f_records = 0;
        crate::journal::scan(&journal, |r| {
            if r[0] == "F" {
                f_records += 1;
                assert_eq!(r[1], "0,1,0,2");
            }
            true
        })
        .unwrap();
        assert_eq!(f_records, 1);
        let found = interrupted().into_iter().find(|i| i.journal == journal).expect("found");
        assert_eq!((found.files, found.done), (3, 3));
        discard(&journal);
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-B follow-up: a second resume of the same journal is refused before loading or
    /// preparing, and its journal is neither deleted nor offered while the first holds it.
    #[test]
    fn sf027b_second_resume_of_a_locked_journal_is_refused() {
        let b = base("sf027b-locked");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(src.join("a.txt"), b"locked").unwrap();
        set_journal_dir(b.join("journal"));
        let p = plan(std::slice::from_ref(&src), &dst, false);
        let jr = journal_start(Transfer::Copy, false, Verify::Off, std::slice::from_ref(&src), &dst, &p).expect("journal");
        let journal = jr.path.clone();
        drop(jr);
        let lock = crate::journal::Writer::lock(&journal).expect("lock");
        let err = resume(&journal, Arc::new(tracker())).unwrap_err().to_string();
        assert_eq!(err, ALREADY_RUNNING);
        assert!(journal.exists(), "a refused resume leaves the journal for the active one");
        assert!(interrupted().iter().all(|i| i.journal != journal), "a locked journal is in use");
        discard(&journal);
        assert!(journal.exists(), "a discard prompt cannot delete the active journal");
        drop(lock);
        assert!(resume(&journal, Arc::new(tracker())).unwrap());
        assert_eq!(std::fs::read(dst.join("src/a.txt")).unwrap(), b"locked");
        assert!(!journal.exists());
        let _ = std::fs::remove_dir_all(&b);
    }

    /// Runs `count` planned jobs without flushing any `F` batch (a crash before the batch of 64
    /// reaches the journal); `recorded` indices are written as one synced batch.
    fn run_before_batch_flush(jr: &Jr, t: &Tracker, p: &Plan, count: usize, recorded: &[usize]) {
        let mut created = Vec::new();
        for d in &p.dirs {
            if std::fs::create_dir(d).is_ok()
                && let Some(id) = fileid::proof_of_path(d)
            {
                created.push((d.clone(), id));
            }
        }
        jr.dirs_batch(&created);
        let tag = jr.path.file_stem().unwrap().to_string_lossy().into_owned();
        let run = Run {
            tracker: t,
            tag,
            restartable: true,
            total: 1,
            done: AtomicU64::new(0),
            cancel: AtomicI32::new(0),
            clock: Mutex::new((Instant::now(), 0)),
            report_epoch: Instant::now(),
            last_report_ms: AtomicU64::new(0),
        };
        let mut proofs: Vec<Option<FileId>> = Vec::new();
        for j in p.jobs.iter().take(count) {
            proofs.push(run_job(j, &run).unwrap().id);
        }
        if !recorded.is_empty() {
            let mut batch: Vec<(usize, Option<FileId>)> = recorded.iter().map(|&i| (i, proofs.get(i).copied().flatten())).collect();
            jr.done_batch(&mut batch);
            jr.sync();
        }
    }

    fn no_rfpart(root: &Path) -> usize {
        let mut n = 0;
        let mut stack = vec![root.to_path_buf()];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).unwrap().flatten() {
                if e.file_type().is_ok_and(|f| f.is_dir()) {
                    stack.push(e.path());
                } else if e.file_name().to_string_lossy().ends_with(".rfpart") {
                    n += 1;
                }
            }
        }
        n
    }

    /// SF-027-C.1: a copy cut off before its `F` batch cannot prove the existing destinations
    /// are ours; resume leaves them untouched, warns that Undo is partial, keeps the source and
    /// leaves no temporary files.
    #[test]
    fn sf027b_crash_before_batch_f_copy_leaves_unproven_destinations() {
        let b = base("sf027b-copy-batch");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(src.join("a.txt"), b"alpha").unwrap();
        std::fs::write(src.join("sub/b.txt"), b"beta").unwrap();
        set_journal_dir(b.join("journal"));
        let t = tracker();
        let mut p = plan(std::slice::from_ref(&src), &dst, false);
        p.jobs = order(std::mem::take(&mut p.jobs));
        let jr = journal_start(Transfer::Copy, false, Verify::Off, std::slice::from_ref(&src), &dst, &p).expect("journal");
        let journal = jr.path.clone();
        run_before_batch_flush(&jr, &t, &p, p.jobs.len(), &[]);
        drop(jr); // the process dies before any `F` record reaches the disk
        assert_eq!(std::fs::read(dst.join("src/a.txt")).unwrap(), b"alpha");
        assert_eq!(std::fs::read(dst.join("src/sub/b.txt")).unwrap(), b"beta");
        let t2 = Arc::new(tracker());
        let e = resume(&journal, t2.clone()).expect_err("unproven destinations are left and reported");
        assert_eq!(e.downcast_ref::<SkippedFiles>().map(|s| s.left), Some(2), "{e}");
        same(&src, &dst.join("src"));
        assert_eq!(*t2.undo_limited.lock().unwrap(), Some(UndoLimit::UnverifiedDestination));
        let items = t2.take_finished_results();
        assert!(items.iter().all(|it| it.tree.is_some() && it.proof.is_some()), "only the folder's own identity is offered");
        assert_eq!(std::fs::read(src.join("a.txt")).unwrap(), b"alpha", "copy keeps its source");
        assert_eq!(no_rfpart(&dst), 0);
        assert!(journal.exists(), "the journal stays for a later resume or discard");
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C.1: a move across volumes cut off before its `F` batch leaves the unproven
    /// destinations untouched, keeps every source and warns that Undo is partial.
    #[test]
    fn sf027b_crash_before_batch_f_move_keeps_sources() {
        let b = base("sf027b-move-batch");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::create_dir_all(src.join("empty")).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(src.join("a.txt"), b"alpha").unwrap();
        std::fs::write(src.join("sub/b.txt"), b"beta").unwrap();
        set_journal_dir(b.join("journal"));
        let t = tracker();
        let mut p = plan(std::slice::from_ref(&src), &dst, false);
        p.jobs = order(std::mem::take(&mut p.jobs));
        let jr = journal_start(Transfer::Move, false, Verify::Quick, std::slice::from_ref(&src), &dst, &p).expect("journal");
        let journal = jr.path.clone();
        run_before_batch_flush(&jr, &t, &p, p.jobs.len(), &[]);
        drop(jr);
        assert!(src.join("a.txt").exists() && src.join("sub/b.txt").exists(), "no source is deleted before finish");
        let t2 = Arc::new(tracker());
        let e = resume(&journal, t2.clone()).expect_err("unproven destinations are left and reported");
        assert_eq!(e.downcast_ref::<SkippedFiles>().map(|s| s.left), Some(2), "{e}");
        assert_eq!(std::fs::read(dst.join("src/a.txt")).unwrap(), b"alpha");
        assert_eq!(std::fs::read(dst.join("src/sub/b.txt")).unwrap(), b"beta");
        assert!(dst.join("src/empty").is_dir());
        assert!(src.join("a.txt").exists() && src.join("sub/b.txt").exists(), "unproven copies do not remove their sources");
        assert_eq!(*t2.undo_limited.lock().unwrap(), Some(UndoLimit::UnverifiedDestination));
        assert_eq!(no_rfpart(&dst), 0);
        assert!(journal.exists(), "the journal stays for a later resume or discard");
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-B follow-up: a move cut off during source removal (after `F` was synced) skips
    /// sources already gone, verifies the rest and deletes only what checks out.
    #[test]
    fn sf027b_resume_after_partial_move_source_removal() {
        let b = base("sf027b-move-partial");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(src.join("a.txt"), b"alpha").unwrap();
        std::fs::write(src.join("b.txt"), b"beta").unwrap();
        set_journal_dir(b.join("journal"));
        let t = tracker();
        let mut p = plan(std::slice::from_ref(&src), &dst, false);
        p.jobs = order(std::mem::take(&mut p.jobs));
        let jr = journal_start(Transfer::Move, false, Verify::Quick, std::slice::from_ref(&src), &dst, &p).expect("journal");
        let journal = jr.path.clone();
        let all: Vec<usize> = (0..p.jobs.len()).collect();
        run_before_batch_flush(&jr, &t, &p, p.jobs.len(), &all);
        drop(jr);
        std::fs::remove_file(src.join("a.txt")).unwrap(); // finish got this far before the cut
        assert!(resume(&journal, Arc::new(tracker())).unwrap());
        assert_eq!(std::fs::read(dst.join("src/a.txt")).unwrap(), b"alpha");
        assert_eq!(std::fs::read(dst.join("src/b.txt")).unwrap(), b"beta");
        assert!(!src.exists(), "the remaining verified source is removed too");
        assert_eq!(no_rfpart(&dst), 0);
        assert!(!journal.exists());
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-B follow-up: a finished move copy that no longer matches its source is reported
    /// and the source is kept.
    #[test]
    fn sf027b_resume_keeps_a_move_source_when_the_copy_does_not_match() {
        let b = base("sf027b-move-bad");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(src.join("a.txt"), b"good").unwrap();
        set_journal_dir(b.join("journal"));
        let t = tracker();
        let mut p = plan(std::slice::from_ref(&src), &dst, false);
        p.jobs = order(std::mem::take(&mut p.jobs));
        let jr = journal_start(Transfer::Move, false, Verify::Quick, std::slice::from_ref(&src), &dst, &p).expect("journal");
        let journal = jr.path.clone();
        let all: Vec<usize> = (0..p.jobs.len()).collect();
        run_before_batch_flush(&jr, &t, &p, p.jobs.len(), &all);
        drop(jr);
        std::fs::write(dst.join("src/a.txt"), b"changed!").unwrap();
        let err = resume(&journal, Arc::new(tracker())).unwrap_err().to_string();
        assert!(err.contains(NOT_VERIFIED), "{err}");
        assert_eq!(std::fs::read(src.join("a.txt")).unwrap(), b"good", "the source stays when its copy does not match");
        assert!(!journal.exists());
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-B follow-up: a same-volume move cut off before its `F` batch skips already renamed
    /// files and finishes the rest.
    #[test]
    fn sf027b_crash_before_batch_f_rename_move_finishes_the_rest() {
        let b = base("sf027b-rename-batch");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let sources: Vec<PathBuf> = ["a.txt", "b.txt", "c.txt"].iter().map(|n| src.join(n)).collect();
        for (i, s) in sources.iter().enumerate() {
            std::fs::write(s, format!("file {i}")).unwrap();
        }
        set_journal_dir(b.join("journal"));
        let t = tracker();
        let mut p = plan(&sources, &dst, true);
        p.jobs = order(std::mem::take(&mut p.jobs));
        let jr = journal_start(Transfer::Move, true, Verify::Off, &sources, &dst, &p).expect("journal");
        let journal = jr.path.clone();
        run_before_batch_flush(&jr, &t, &p, 2, &[]);
        drop(jr);
        assert!(!sources[0].exists() && !sources[1].exists(), "two renames happened before the cut");
        assert!(sources[2].exists());
        assert!(resume(&journal, Arc::new(tracker())).unwrap());
        for (i, s) in sources.iter().enumerate() {
            let name = s.file_name().unwrap();
            assert_eq!(std::fs::read(dst.join(name)).unwrap(), format!("file {i}").into_bytes());
            assert!(!s.exists());
        }
        assert_eq!(std::fs::read_dir(&dst).unwrap().count(), 3, "no duplicate destinations");
        assert!(!journal.exists());
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-B follow-up: a torn `F` batch is dropped in place; recorded files are skipped and
    /// the rest copied, with no duplicate or temporary left behind.
    #[test]
    fn sf027b_torn_f_batch_keeps_recorded_files_and_redoes_the_rest() {
        let b = base("sf027b-torn-f");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(src.join("a.txt"), b"alpha").unwrap();
        std::fs::write(src.join("b.txt"), b"beta").unwrap();
        set_journal_dir(b.join("journal"));
        let t = tracker();
        let mut p = plan(std::slice::from_ref(&src), &dst, false);
        p.jobs = order(std::mem::take(&mut p.jobs));
        let jr = journal_start(Transfer::Copy, false, Verify::Off, std::slice::from_ref(&src), &dst, &p).expect("journal");
        let journal = jr.path.clone();
        run_before_batch_flush(&jr, &t, &p, 1, &[0]);
        drop(jr);
        {
            use std::io::Write as _;
            let mut f = std::fs::OpenOptions::new().append(true).open(&journal).unwrap();
            f.write_all(b"deadbeef\tF\t1,1").unwrap(); // torn while appending the next batch
        }
        let found = interrupted().into_iter().find(|i| i.journal == journal).expect("found");
        assert_eq!((found.files, found.done), (2, 1));
        assert!(resume(&journal, Arc::new(tracker())).unwrap());
        same(&src, &dst.join("src"));
        assert_eq!(no_rfpart(&dst), 0);
        assert!(!journal.exists());
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-B follow-up: a journaled copy with a replaced file records exactly the destination
    /// files in its undo pairs (the temporary replace copy is not undoable).
    #[test]
    fn sf027b_journaled_copy_keeps_exact_undo_pairs() {
        let b = base("sf027b-undo");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let (x, y) = (src.join("x.txt"), src.join("y.txt"));
        std::fs::write(&x, b"new x").unwrap();
        std::fs::write(&y, b"new y").unwrap();
        std::fs::write(dst.join("x.txt"), b"old x").unwrap();
        set_journal_dir(b.join("journal"));
        let t = Arc::new(answering(Resolve::Replace));
        assert!(transfer(Transfer::Copy, &[x.clone(), y.clone()], &dst, t.clone()).unwrap());
        let pairs = pair_list(t.take_finished_results());
        let mut expected = vec![(x.clone(), dst.join("x.txt")), (y.clone(), dst.join("y.txt"))];
        expected.sort();
        assert_eq!(pairs, expected, "undo pairs name exactly the destination files");
        assert_eq!(std::fs::read(dst.join("x.txt")).unwrap(), b"new x");
        assert_eq!(std::fs::read(dst.join("y.txt")).unwrap(), b"new y");
        assert_eq!(no_rfpart(&dst), 0);
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C: a resumed copy keeps undo pairs for files finished before the crash (both
    /// recorded and unrecorded ones) and for the rest of the run; `.jrn3` marks the job undoable.
    #[test]
    fn sf027c_resumed_copy_undo_covers_pre_crash_and_resumed_files() {
        let b = base("sf027c-copy-undo");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let sources: Vec<PathBuf> = ["a.txt", "b.txt", "c.txt", "d.txt"].iter().map(|n| src.join(n)).collect();
        for (i, s) in sources.iter().enumerate() {
            std::fs::write(s, format!("file {i}")).unwrap();
        }
        set_journal_dir(b.join("journal"));
        let t = tracker();
        let mut p = plan(&sources, &dst, false);
        p.jobs = order(std::mem::take(&mut p.jobs));
        let jr = journal_start(Transfer::Copy, false, Verify::Off, &sources, &dst, &p).expect("journal");
        let journal = jr.path.clone();
        assert_eq!(journal.extension().and_then(|x| x.to_str()), Some("jrn4"));
        let mut saw_undo_job = false;
        crate::journal::scan(&journal, |r| {
            if r[0] == "J" && r[1] == "c" {
                saw_undo_job = true;
            }
            true
        })
        .unwrap();
        assert!(saw_undo_job, "v4 marks jobs that carry their own undo pair");
        // Two files finished before the cut, both recorded with their destination's identity.
        run_before_batch_flush(&jr, &t, &p, 2, &[0, 1]);
        drop(jr);
        let found = interrupted().into_iter().find(|i| i.journal == journal).expect("found");
        assert!(found.undo, "a .jrn4 journal records undo coverage");
        let t2 = Arc::new(tracker());
        assert!(resume(&journal, t2.clone()).unwrap());
        let pairs = pair_list(t2.take_finished_results());
        let mut expected: Vec<(PathBuf, PathBuf)> = sources.iter().map(|s| (s.clone(), dst.join(s.file_name().unwrap()))).collect();
        expected.sort();
        assert_eq!(pairs, expected, "undo covers files from before and after the crash");
        for (_, d) in &pairs {
            assert_eq!(std::fs::read(d).unwrap().len(), 6);
        }
        assert_eq!(*t2.undo_limited.lock().unwrap(), None);
        assert!(!journal.exists());
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C: a new folder copied by the plan is recorded as one `U` pair covering its whole
    /// tree; resuming returns that pair and undoing removes the folder the operation created.
    #[test]
    fn sf027c_resumed_folder_copy_uses_one_folder_undo_pair() {
        let b = base("sf027c-folder-undo");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(src.join("a.txt"), b"alpha").unwrap();
        std::fs::write(src.join("sub/b.txt"), b"beta").unwrap();
        set_journal_dir(b.join("journal"));
        let t = tracker();
        let mut p = plan(std::slice::from_ref(&src), &dst, false);
        p.jobs = order(std::mem::take(&mut p.jobs));
        let jr = journal_start(Transfer::Copy, false, Verify::Off, std::slice::from_ref(&src), &dst, &p).expect("journal");
        let journal = jr.path.clone();
        let mut saw_u = false;
        crate::journal::scan(&journal, |r| {
            if r[0] == "U" {
                saw_u = true;
            }
            if r[0] == "J" {
                assert_eq!(r[1], "C", "files covered by the folder pair do not carry their own undo");
            }
            true
        })
        .unwrap();
        assert!(saw_u, "v4 records the folder's undo pair");
        run_before_batch_flush(&jr, &t, &p, 1, &[0]);
        drop(jr);
        let t2 = Arc::new(tracker());
        assert!(resume(&journal, t2.clone()).unwrap());
        let items = t2.take_finished_results();
        assert_eq!(pair_list(items.clone()), vec![(src.clone(), dst.join("src"))]);
        assert!(items[0].tree.is_some() && items[0].proof.is_some(), "the folder carries the tree proof");
        assert_eq!(std::fs::read(dst.join("src/sub/b.txt")).unwrap(), b"beta");
        // Undo of a copy removes the destination tree; the source is untouched.
        std::fs::remove_dir_all(dst.join("src")).unwrap();
        assert!(src.join("sub/b.txt").exists());
        assert!(!journal.exists());
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C: a same-volume move cut off before its `F` records still returns undo pairs for
    /// the renames that already happened; undoing moves every file back to its source.
    #[test]
    fn sf027c_resumed_rename_move_undo_includes_pre_crash_renames() {
        let b = base("sf027c-rename-undo");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let sources: Vec<PathBuf> = ["a.txt", "b.txt", "c.txt"].iter().map(|n| src.join(n)).collect();
        for (i, s) in sources.iter().enumerate() {
            std::fs::write(s, format!("file {i}")).unwrap();
        }
        set_journal_dir(b.join("journal"));
        let t = tracker();
        let mut p = plan(&sources, &dst, true);
        p.jobs = order(std::mem::take(&mut p.jobs));
        let jr = journal_start(Transfer::Move, true, Verify::Off, &sources, &dst, &p).expect("journal");
        let journal = jr.path.clone();
        run_before_batch_flush(&jr, &t, &p, 2, &[]);
        drop(jr);
        assert!(!sources[0].exists() && !sources[1].exists() && sources[2].exists());
        let found = interrupted().into_iter().find(|i| i.journal == journal).expect("found");
        assert!(found.undo);
        let t2 = Arc::new(tracker());
        assert!(resume(&journal, t2.clone()).unwrap());
        let pairs = pair_list(t2.take_finished_results());
        let mut expected: Vec<(PathBuf, PathBuf)> = sources.iter().map(|s| (s.clone(), dst.join(s.file_name().unwrap()))).collect();
        expected.sort();
        assert_eq!(pairs, expected);
        // Undo a move: each destination goes back to its original folder.
        for (s, d) in &pairs {
            std::fs::rename(d, s).unwrap();
        }
        for (i, s) in sources.iter().enumerate() {
            assert_eq!(std::fs::read(s).unwrap(), format!("file {i}").into_bytes());
        }
        assert_eq!(std::fs::read_dir(&dst).unwrap().count(), 0);
        assert!(!journal.exists());
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C: a cross-volume move cut off after its copies and one source removal resumes
    /// without touching the user's files and returns undo pairs for every moved item.
    #[test]
    fn sf027c_resumed_move_after_partial_source_removal_keeps_undo_pairs() {
        let b = base("sf027c-move-undo");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let sources: Vec<PathBuf> = ["a.txt", "b.txt", "c.txt"].iter().map(|n| src.join(n)).collect();
        for (i, s) in sources.iter().enumerate() {
            std::fs::write(s, format!("file {i}")).unwrap();
        }
        set_journal_dir(b.join("journal"));
        let t = tracker();
        let mut p = plan(&sources, &dst, false);
        p.jobs = order(std::mem::take(&mut p.jobs));
        let jr = journal_start(Transfer::Move, false, Verify::Quick, &sources, &dst, &p).expect("journal");
        let journal = jr.path.clone();
        let all: Vec<usize> = (0..p.jobs.len()).collect();
        run_before_batch_flush(&jr, &t, &p, p.jobs.len(), &all);
        drop(jr);
        std::fs::remove_file(&sources[0]).unwrap(); // the cut happened while finish removed sources
        let t2 = Arc::new(tracker());
        assert!(resume(&journal, t2.clone()).unwrap());
        let pairs = pair_list(t2.take_finished_results());
        let mut expected: Vec<(PathBuf, PathBuf)> = sources.iter().map(|s| (s.clone(), dst.join(s.file_name().unwrap()))).collect();
        expected.sort();
        assert_eq!(pairs, expected, "a source removed by the cut is still part of the undo record");
        for (i, s) in sources.iter().enumerate() {
            assert!(!s.exists(), "source {i} must be gone after the move");
            let name = s.file_name().unwrap();
            assert_eq!(std::fs::read(dst.join(name)).unwrap(), format!("file {i}").into_bytes());
        }
        assert_eq!(*t2.undo_limited.lock().unwrap(), None);
        assert!(!journal.exists());
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C: a replace-rename whose source vanished without a finished record cannot be
    /// proven ours: the destination is left alone and Undo is reported as limited.
    #[test]
    fn sf027c_vanished_replace_rename_is_not_claimed_for_undo() {
        let b = base("sf027c-replace-missing");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let source = src.join("a.txt");
        let target = dst.join("a.txt");
        std::fs::write(&source, b"new").unwrap();
        std::fs::write(&target, b"old").unwrap();
        set_journal_dir(b.join("journal"));
        let mut p = plan(std::slice::from_ref(&source), &dst, true);
        let n = p.conflicts.len();
        assert_eq!(n, 1);
        p.resolve(&vec![Resolve::Replace; n]);
        let jr = journal_start(Transfer::Move, true, Verify::Off, std::slice::from_ref(&source), &dst, &p).expect("journal");
        let journal = jr.path.clone();
        drop(jr);
        // The rename happened before the crash, but its F record never reached the disk; then
        // something else took the destination's place.
        std::fs::remove_file(&target).unwrap();
        std::fs::rename(&source, &target).unwrap();
        std::fs::remove_file(&target).unwrap();
        std::fs::write(&target, b"someone else").unwrap();
        let t2 = Arc::new(tracker());
        let e = resume(&journal, t2.clone()).expect_err("the unproven destination is left and reported");
        assert_eq!(e.downcast_ref::<SkippedFiles>().map(|s| s.left), Some(1), "{e}");
        assert_eq!(std::fs::read(&target).unwrap(), b"someone else");
        assert_eq!(*t2.undo_limited.lock().unwrap(), Some(UndoLimit::UnverifiedDestination));
        assert!(t2.take_finished_results().is_empty(), "an unconfirmed destination is not offered for undo");
        assert!(journal.exists(), "the journal stays for a later resume or discard");
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C: resuming an older `.jrn2` journal still works but says Undo is unavailable
    /// instead of inventing undo pairs.
    #[test]
    fn sf027c_legacy_jrn2_resume_reports_undo_unavailable() {
        let b = base("sf027c-jrn2");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let source = src.join("a.txt");
        std::fs::write(&source, b"legacy2").unwrap();
        set_journal_dir(b.join("journal"));
        let p = plan(std::slice::from_ref(&source), &dst, false);
        let jr = journal_start(Transfer::Copy, false, Verify::Off, std::slice::from_ref(&source), &dst, &p).expect("journal");
        let old = jr.path.clone();
        drop(jr);
        let journal = old.with_extension("jrn2");
        let _ = std::fs::remove_file(&journal);
        std::fs::rename(&old, &journal).unwrap();
        let found = interrupted().into_iter().find(|i| i.journal == journal).expect("found");
        assert!(!found.undo, "an older journal cannot promise Undo after resume");
        let t2 = Arc::new(tracker());
        assert!(resume(&journal, t2.clone()).unwrap());
        assert_eq!(std::fs::read(dst.join("a.txt")).unwrap(), b"legacy2");
        assert_eq!(*t2.undo_limited.lock().unwrap(), Some(UndoLimit::LegacyJournal));
        assert!(t2.take_finished_results().is_empty(), "no undo pairs are synthesised for a legacy journal");
        assert!(!journal.exists());
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C / C.1: duplicate journals of the same operation prefer the newer `.jrn4` one so
    /// the resumed job keeps full Undo.
    #[test]
    fn sf027c_interrupted_prefers_a_v3_duplicate() {
        let b = base("sf027c-duplicate");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let source = src.join("a.txt");
        std::fs::write(&source, b"data").unwrap();
        set_journal_dir(b.join("journal"));
        let p = plan(std::slice::from_ref(&source), &dst, false);
        let jr1 = journal_start(Transfer::Copy, false, Verify::Off, std::slice::from_ref(&source), &dst, &p).expect("journal1");
        jr1.done(0, None);
        jr1.sync();
        let old = jr1.path.clone();
        drop(jr1);
        let old_jrn2 = old.with_extension("jrn2");
        let _ = std::fs::remove_file(&old_jrn2);
        std::fs::rename(&old, &old_jrn2).unwrap();
        let jr2 = journal_start(Transfer::Copy, false, Verify::Off, std::slice::from_ref(&source), &dst, &p).expect("journal2");
        jr2.done(0, None);
        jr2.sync();
        let v3 = jr2.path.clone();
        drop(jr2);
        let found = interrupted().into_iter().find(|i| i.journal == v3 || i.journal == old_jrn2);
        let kept = found.expect("one merged entry");
        assert_eq!(kept.journal, v3, "the undo-capable journal is kept");
        assert!(kept.undo);
        assert!(!old_jrn2.exists(), "the older duplicate is dropped");
        discard(&v3);
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C: cancelling a resume before running its jobs still records undo for files the
    /// original run finished before the crash.
    #[test]
    fn sf027c_cancelled_resume_keeps_prior_undo_coverage() {
        let b = base("sf027c-cancel-undo");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(src.join("sub/a.txt"), b"alpha").unwrap();
        set_journal_dir(b.join("journal"));
        let t = tracker();
        let mut p = plan(std::slice::from_ref(&src), &dst, false);
        p.jobs = order(std::mem::take(&mut p.jobs));
        let jr = journal_start(Transfer::Copy, false, Verify::Off, std::slice::from_ref(&src), &dst, &p).expect("journal");
        let journal = jr.path.clone();
        // No `F` record reached the disk before the cut.
        run_before_batch_flush(&jr, &t, &p, p.jobs.len(), &[]);
        drop(jr);
        let cancel = Arc::new(AtomicBool::new(false));
        let c2 = cancel.clone();
        let t2 = Arc::new(Tracker::new(Box::new(move |_, _, _| c2.store(true, Ordering::Relaxed)), cancel));
        let e = resume(&journal, t2.clone()).expect_err("the unproven file is left and reported");
        assert_eq!(e.downcast_ref::<SkippedFiles>().map(|s| s.left), Some(1), "{e}");
        assert_eq!(pair_list(t2.take_finished_results()), vec![(src.clone(), dst.join("src"))]);
        assert_eq!(std::fs::read(dst.join("src/sub/a.txt")).unwrap(), b"alpha");
        assert!(journal.exists(), "the journal stays for a later resume or discard");
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C.1: a cancelled resume does not claim a file copied before the crash without its
    /// `F` record, but a new folder recorded with its `T` identity stays undoable as a tree.
    #[test]
    fn sf027c_cancelled_resume_keeps_unrecorded_file_and_folder_undo() {
        let b = base("sf027c-cancel-mixed");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(src.join("tree")).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let file = src.join("a.txt");
        let folder = src.join("tree");
        std::fs::write(&file, b"alpha").unwrap();
        std::fs::write(folder.join("b.txt"), b"beta").unwrap();
        set_journal_dir(b.join("journal"));
        let t = tracker();
        let sources = vec![file.clone(), folder.clone()];
        let mut p = plan(&sources, &dst, false);
        p.jobs = order(std::mem::take(&mut p.jobs));
        let jr = journal_start(Transfer::Copy, false, Verify::Off, &sources, &dst, &p).expect("journal");
        let journal = jr.path.clone();
        run_before_batch_flush(&jr, &t, &p, p.jobs.len(), &[]);
        drop(jr);
        let cancel = Arc::new(AtomicBool::new(false));
        let c2 = cancel.clone();
        let t2 = Arc::new(Tracker::new(Box::new(move |_, _, _| c2.store(true, Ordering::Relaxed)), cancel));
        let e = resume(&journal, t2.clone()).expect_err("the unproven files are left and reported");
        assert_eq!(e.downcast_ref::<SkippedFiles>().map(|s| s.left), Some(2), "{e}");
        let items = t2.take_finished_results();
        assert_eq!(pair_list(items.clone()), vec![(folder.clone(), dst.join("tree"))], "only the proven folder is claimed");
        assert!(items[0].tree.is_some() && items[0].proof.is_some());
        assert_eq!(*t2.undo_limited.lock().unwrap(), Some(UndoLimit::UnverifiedDestination));
        assert_eq!(std::fs::read(dst.join("a.txt")).unwrap(), b"alpha");
        assert_eq!(std::fs::read(dst.join("tree/b.txt")).unwrap(), b"beta");
        assert!(journal.exists(), "the journal stays for a later resume or discard");
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C review: a folder created by this resume stays undoable when creating a later
    /// folder fails; a foreign file blocking that later folder is not claimed.
    #[test]
    fn sf027c_directory_error_keeps_created_folder_undo() {
        let b = base("sf027c-dir-error");
        let src = b.join("src");
        let dst = b.join("dst");
        let (one, two) = (src.join("one"), src.join("two"));
        std::fs::create_dir_all(&one).unwrap();
        std::fs::create_dir_all(&two).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(one.join("a.txt"), b"one").unwrap();
        std::fs::write(two.join("b.txt"), b"two").unwrap();
        set_journal_dir(b.join("journal"));
        let sources = vec![one.clone(), two.clone()];
        let p = plan(&sources, &dst, false);
        let jr = journal_start(Transfer::Copy, false, Verify::Off, &sources, &dst, &p).expect("journal");
        let journal = jr.path.clone();
        drop(jr);
        std::fs::write(dst.join("two"), b"foreign blocker").unwrap();
        let t2 = Arc::new(tracker());
        let err = resume(&journal, t2.clone()).expect_err("the second folder cannot be created");
        assert!(err.to_string().contains("two"), "{err}");
        let items = t2.take_finished_results();
        assert_eq!(pair_list(items.clone()), vec![(one.clone(), dst.join("one"))]);
        assert!(items[0].tree.is_some());
        assert!(dst.join("one").is_dir());
        assert_eq!(std::fs::read(dst.join("two")).unwrap(), b"foreign blocker");
        assert!(!journal.exists());
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C review: a vanished source without a finished record is reported as limited and
    /// a user file at the destination is not claimed for undo (cross-volume Move).
    #[test]
    fn sf027c_vanished_move_source_is_not_claimed_for_undo() {
        let b = base("sf027c-move-missing");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let source = src.join("a.txt");
        let target = dst.join("a.txt");
        std::fs::write(&source, b"ours").unwrap();
        set_journal_dir(b.join("journal"));
        let p = plan(std::slice::from_ref(&source), &dst, false);
        let jr = journal_start(Transfer::Move, false, Verify::Off, std::slice::from_ref(&source), &dst, &p).expect("journal");
        let journal = jr.path.clone();
        drop(jr);
        std::fs::remove_file(&source).unwrap();
        std::fs::write(&target, b"user file").unwrap();
        let t2 = Arc::new(tracker());
        let e = resume(&journal, t2.clone()).expect_err("the unproven destination is left and reported");
        assert_eq!(e.downcast_ref::<SkippedFiles>().map(|s| s.left), Some(1), "{e}");
        assert_eq!(*t2.undo_limited.lock().unwrap(), Some(UndoLimit::SourceMissing));
        assert!(t2.take_finished_results().is_empty());
        assert_eq!(std::fs::read(&target).unwrap(), b"user file");
        assert!(journal.exists(), "the journal stays for a later resume or discard");
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C review: a replace-rename whose finished record survived the crash returns its
    /// undo pair.
    #[test]
    fn sf027c_finished_replace_rename_returns_undo_pair() {
        let b = base("sf027c-replace-finished");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let source = src.join("a.txt");
        let target = dst.join("a.txt");
        std::fs::write(&source, b"new").unwrap();
        std::fs::write(&target, b"old").unwrap();
        set_journal_dir(b.join("journal"));
        let mut p = plan(std::slice::from_ref(&source), &dst, true);
        let n = p.conflicts.len();
        p.resolve(&vec![Resolve::Replace; n]);
        let jr = journal_start(Transfer::Move, true, Verify::Off, std::slice::from_ref(&source), &dst, &p).expect("journal");
        let journal = jr.path.clone();
        std::fs::remove_file(&target).unwrap();
        std::fs::rename(&source, &target).unwrap();
        let id = fileid::proof_of_path(&target);
        assert!(id.is_some(), "the finished rename records its destination identity");
        jr.done(0, id);
        jr.sync();
        drop(jr);
        let t2 = Arc::new(tracker());
        assert!(resume(&journal, t2.clone()).unwrap());
        let items = t2.take_finished_results();
        assert_eq!(pair_list(items.clone()), vec![(source.clone(), target.clone())]);
        assert!(items[0].replace, "the replaced original is reported, not restored");
        assert_eq!(*t2.undo_limited.lock().unwrap(), None);
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
        assert!(!source.exists());
        assert!(!journal.exists());
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C review: a KeepBoth folder (non-compact `U` pair) is resumed and undone as one
    /// folder pair while the existing destination folder stays untouched.
    #[test]
    fn sf027c_keep_both_folder_resumes_with_undo_pair() {
        let b = base("sf027c-keepboth-folder");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(src.join("a.txt"), b"new").unwrap();
        // A file blocks the folder name: KeepBoth creates `src (2)` as a new folder tree.
        std::fs::write(dst.join("src"), b"blocker").unwrap();
        set_journal_dir(b.join("journal"));
        let mut p = plan(std::slice::from_ref(&src), &dst, false);
        let n = p.conflicts.len();
        assert_eq!(n, 1);
        p.resolve(&vec![Resolve::KeepBoth; n]);
        let kept = dst.join("src (2)");
        assert!(p.jobs.iter().all(|j| j.dst.starts_with(&kept)));
        let jr = journal_start(Transfer::Copy, false, Verify::Off, std::slice::from_ref(&src), &dst, &p).expect("journal");
        let journal = jr.path.clone();
        drop(jr);
        let t2 = Arc::new(tracker());
        assert!(resume(&journal, t2.clone()).unwrap());
        let items = t2.take_finished_results();
        assert_eq!(pair_list(items.clone()), vec![(src.clone(), kept.clone())]);
        assert!(items[0].tree.is_some() && items[0].proof.is_some());
        assert_eq!(std::fs::read(kept.join("a.txt")).unwrap(), b"new");
        assert_eq!(std::fs::read(dst.join("src")).unwrap(), b"blocker");
        // Undo removes the new folder only.
        std::fs::remove_dir_all(&kept).unwrap();
        assert_eq!(std::fs::read(dst.join("src")).unwrap(), b"blocker");
        assert!(src.join("a.txt").exists());
        assert!(!journal.exists());
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C / C.1: two crash cycles on one `.jrn4` journal still return every undo item;
    /// recorded destinations keep their exact `FileId` through the resume.
    #[test]
    fn sf027c_repeated_crash_resume_keeps_full_undo() {
        let b = base("sf027c-repeat");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let sources: Vec<PathBuf> = ["a.txt", "b.txt", "c.txt"].iter().map(|n| src.join(n)).collect();
        for (i, s) in sources.iter().enumerate() {
            std::fs::write(s, format!("file {i}")).unwrap();
        }
        set_journal_dir(b.join("journal"));
        let t = tracker();
        let mut p = plan(&sources, &dst, false);
        p.jobs = order(std::mem::take(&mut p.jobs));
        let jr = journal_start(Transfer::Copy, false, Verify::Off, &sources, &dst, &p).expect("journal");
        let journal = jr.path.clone();
        // First cut: two files copied; only the first `F` record with its identity reached disk.
        run_before_batch_flush(&jr, &t, &p, 2, &[0]);
        drop(jr);
        // A later resume finished the second file and died before recording the rest.
        let second = fileid::proof_of_path(&p.jobs[1].dst).expect("identity of the second file");
        {
            let mut w = crate::journal::Writer::append(&journal).unwrap();
            let rec = format!("1:{second}");
            w.record(&["F", &rec]).unwrap();
            w.sync().unwrap();
        }
        let t2 = Arc::new(tracker());
        assert!(resume(&journal, t2.clone()).unwrap());
        let items = t2.take_finished_results();
        let pairs = pair_list(items.clone());
        let mut expected: Vec<(PathBuf, PathBuf)> = sources.iter().map(|s| (s.clone(), dst.join(s.file_name().unwrap()))).collect();
        expected.sort();
        assert_eq!(pairs, expected);
        for it in &items {
            assert_eq!(it.proof, fileid::proof_of_path(&it.dst), "every item carries the destination identity");
        }
        assert!(!journal.exists());
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C / C.1: a torn `F` tail on a `.jrn4` journal is dropped, resume finishes the plan
    /// and still returns the complete undo record.
    #[test]
    fn sf027c_torn_v4_journal_resumes_with_full_undo() {
        let b = base("sf027c-torn");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let sources: Vec<PathBuf> = ["a.txt", "b.txt"].iter().map(|n| src.join(n)).collect();
        std::fs::write(&sources[0], b"alpha").unwrap();
        std::fs::write(&sources[1], b"beta").unwrap();
        set_journal_dir(b.join("journal"));
        let t = tracker();
        let mut p = plan(&sources, &dst, false);
        p.jobs = order(std::mem::take(&mut p.jobs));
        let jr = journal_start(Transfer::Copy, false, Verify::Off, &sources, &dst, &p).expect("journal");
        let journal = jr.path.clone();
        run_before_batch_flush(&jr, &t, &p, 1, &[0]);
        drop(jr);
        {
            use std::io::Write as _;
            let mut f = std::fs::OpenOptions::new().append(true).open(&journal).unwrap();
            f.write_all(b"deadbeef\tF\t1").unwrap();
        }
        let t2 = Arc::new(tracker());
        assert!(resume(&journal, t2.clone()).unwrap());
        let pairs = pair_list(t2.take_finished_results());
        let mut expected: Vec<(PathBuf, PathBuf)> = sources.iter().map(|s| (s.clone(), dst.join(s.file_name().unwrap()))).collect();
        expected.sort();
        assert_eq!(pairs, expected);
        assert!(!journal.exists());
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C.1: a non-replace copy resumed while something else occupies the destination
    /// leaves it untouched, does not claim it for Undo and says Undo is partial.
    #[test]
    fn sf027c1_resume_non_replace_copy_does_not_overwrite_foreign_dst() {
        let b = base("sf027c1-copy-foreign");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let source = src.join("a.txt");
        std::fs::write(&source, b"ours").unwrap();
        set_journal_dir(b.join("journal"));
        let p = plan(std::slice::from_ref(&source), &dst, false);
        assert!(p.jobs.iter().all(|j| !j.replace));
        let jr = journal_start(Transfer::Copy, false, Verify::Off, std::slice::from_ref(&source), &dst, &p).expect("journal");
        let journal = jr.path.clone();
        drop(jr);
        std::fs::write(dst.join("a.txt"), b"foreign").unwrap();
        let t2 = Arc::new(tracker());
        let e = resume(&journal, t2.clone()).expect_err("the unproven destination is left and reported");
        assert_eq!(e.downcast_ref::<SkippedFiles>().map(|s| s.left), Some(1), "{e}");
        assert_eq!(std::fs::read(dst.join("a.txt")).unwrap(), b"foreign");
        assert_eq!(std::fs::read(&source).unwrap(), b"ours", "the source stays");
        assert_eq!(*t2.undo_limited.lock().unwrap(), Some(UndoLimit::UnverifiedDestination));
        assert!(t2.take_finished_results().is_empty(), "the foreign file is not claimed");
        assert!(journal.exists(), "the journal stays for a later resume or discard");
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C.1: a same-volume rename whose source vanished is not claimed when the destination
    /// is a different object.
    #[test]
    fn sf027c1_resume_does_not_claim_foreign_dst_after_vanished_rename() {
        let b = base("sf027c1-rename-foreign");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let source = src.join("a.txt");
        std::fs::write(&source, b"ours").unwrap();
        set_journal_dir(b.join("journal"));
        let p = plan(std::slice::from_ref(&source), &dst, true);
        let jr = journal_start(Transfer::Move, true, Verify::Off, std::slice::from_ref(&source), &dst, &p).expect("journal");
        let journal = jr.path.clone();
        drop(jr);
        std::fs::remove_file(&source).unwrap();
        std::fs::write(dst.join("a.txt"), b"foreign").unwrap();
        let t2 = Arc::new(tracker());
        let e = resume(&journal, t2.clone()).expect_err("the unproven destination is left and reported");
        assert_eq!(e.downcast_ref::<SkippedFiles>().map(|s| s.left), Some(1), "{e}");
        assert_eq!(std::fs::read(dst.join("a.txt")).unwrap(), b"foreign");
        assert_eq!(*t2.undo_limited.lock().unwrap(), Some(UndoLimit::UnverifiedDestination));
        assert!(t2.take_finished_results().is_empty(), "the foreign destination is not claimed");
        assert!(journal.exists(), "the journal stays for a later resume or discard");
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C.1: a replace copy resumes only while the destination is still the exact object
    /// recorded at planning; the replaced original is flagged, not restored.
    #[test]
    fn sf027c1_resume_replace_checks_original_dst_id() {
        let b = base("sf027c1-replace-match");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let source = src.join("a.txt");
        let target = dst.join("a.txt");
        std::fs::write(&source, b"new").unwrap();
        std::fs::write(&target, b"old").unwrap();
        set_journal_dir(b.join("journal"));
        let mut p = plan(std::slice::from_ref(&source), &dst, false);
        assert_eq!(p.conflicts.len(), 1);
        p.resolve(&[Resolve::Replace]);
        let jr = journal_start(Transfer::Copy, false, Verify::Off, std::slice::from_ref(&source), &dst, &p).expect("journal");
        let journal = jr.path.clone();
        drop(jr);
        let t2 = Arc::new(tracker());
        assert!(resume(&journal, t2.clone()).unwrap());
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
        let items = t2.take_finished_results();
        assert_eq!(pair_list(items.clone()), vec![(source.clone(), target.clone())]);
        assert!(items[0].replace, "the replaced original is flagged");
        assert_eq!(*t2.undo_limited.lock().unwrap(), None);
        assert!(!journal.exists());
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C.1: a replace copy whose destination was swapped after planning is skipped and
    /// the foreign object stays untouched.
    #[test]
    fn sf027c1_resume_replace_with_foreign_dst_is_skipped() {
        let b = base("sf027c1-replace-swapped");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let source = src.join("a.txt");
        let target = dst.join("a.txt");
        std::fs::write(&source, b"new").unwrap();
        std::fs::write(&target, b"old").unwrap();
        set_journal_dir(b.join("journal"));
        let mut p = plan(std::slice::from_ref(&source), &dst, false);
        p.resolve(&[Resolve::Replace]);
        let jr = journal_start(Transfer::Copy, false, Verify::Off, std::slice::from_ref(&source), &dst, &p).expect("journal");
        let journal = jr.path.clone();
        drop(jr);
        std::fs::remove_file(&target).unwrap();
        std::fs::write(&target, b"someone else").unwrap();
        let t2 = Arc::new(tracker());
        let e = resume(&journal, t2.clone()).expect_err("the unproven destination is left and reported");
        assert_eq!(e.downcast_ref::<SkippedFiles>().map(|s| s.left), Some(1), "{e}");
        assert_eq!(std::fs::read(&target).unwrap(), b"someone else");
        assert_eq!(std::fs::read(&source).unwrap(), b"new");
        assert_eq!(*t2.undo_limited.lock().unwrap(), Some(UndoLimit::UnverifiedDestination));
        assert!(t2.take_finished_results().is_empty());
        assert!(journal.exists(), "the journal stays for a later resume or discard");
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C.1: a replace rename resumes only while the destination is the planned original;
    /// a swapped destination is left alone.
    #[test]
    fn sf027c1_resume_replace_rename_checks_planned_dst_id() {
        for swapped in [false, true] {
            let b = base(if swapped { "sf027c1-replace-rename-b" } else { "sf027c1-replace-rename-a" });
            let src = b.join("src");
            let dst = b.join("dst");
            std::fs::create_dir_all(&src).unwrap();
            std::fs::create_dir_all(&dst).unwrap();
            let source = src.join("a.txt");
            let target = dst.join("a.txt");
            std::fs::write(&source, b"new").unwrap();
            std::fs::write(&target, b"old").unwrap();
            set_journal_dir(b.join("journal"));
            let mut p = plan(std::slice::from_ref(&source), &dst, true);
            assert_eq!(p.conflicts.len(), 1);
            p.resolve(&[Resolve::Replace]);
            let jr = journal_start(Transfer::Move, true, Verify::Off, std::slice::from_ref(&source), &dst, &p).expect("journal");
            let journal = jr.path.clone();
            drop(jr);
            if swapped {
                std::fs::remove_file(&target).unwrap();
                std::fs::write(&target, b"someone else").unwrap();
            }
            let t2 = Arc::new(tracker());
            if swapped {
                let e = resume(&journal, t2.clone()).expect_err("the swapped destination is left and reported");
                assert_eq!(e.downcast_ref::<SkippedFiles>().map(|s| s.left), Some(1), "{e}");
                assert_eq!(std::fs::read(&target).unwrap(), b"someone else");
                assert_eq!(std::fs::read(&source).unwrap(), b"new");
                assert_eq!(*t2.undo_limited.lock().unwrap(), Some(UndoLimit::UnverifiedDestination));
                assert!(t2.take_finished_results().is_empty());
                assert!(journal.exists(), "the journal stays for a later resume or discard");
            } else {
                assert!(resume(&journal, t2.clone()).unwrap());
                assert_eq!(std::fs::read(&target).unwrap(), b"new");
                assert!(!source.exists());
                let items = t2.take_finished_results();
                assert_eq!(pair_list(items.clone()), vec![(source.clone(), target.clone())]);
                assert!(items[0].replace);
                assert_eq!(*t2.undo_limited.lock().unwrap(), None);
                assert!(!journal.exists());
            }
            let _ = std::fs::remove_dir_all(&b);
        }
    }

    /// SF-027-C.1: a finished record whose identity does not match the destination is not
    /// claimed for Undo; the destination is left untouched.
    #[test]
    fn sf027c1_resume_f_record_id_mismatch_is_not_claimed() {
        let b = base("sf027c1-f-mismatch");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let source = src.join("a.txt");
        std::fs::write(&source, b"ours").unwrap();
        set_journal_dir(b.join("journal"));
        let t = tracker();
        let mut p = plan(std::slice::from_ref(&source), &dst, false);
        p.jobs = order(std::mem::take(&mut p.jobs));
        let jr = journal_start(Transfer::Copy, false, Verify::Off, std::slice::from_ref(&source), &dst, &p).expect("journal");
        let journal = jr.path.clone();
        run_before_batch_flush(&jr, &t, &p, 1, &[0]);
        drop(jr);
        let target = dst.join("a.txt");
        std::fs::remove_file(&target).unwrap();
        std::fs::write(&target, b"foreign").unwrap();
        let t2 = Arc::new(tracker());
        let e = resume(&journal, t2.clone()).expect_err("the unproven destination is left and reported");
        assert_eq!(e.downcast_ref::<SkippedFiles>().map(|s| s.left), Some(1), "{e}");
        assert_eq!(std::fs::read(&target).unwrap(), b"foreign");
        assert_eq!(std::fs::read(&source).unwrap(), b"ours");
        assert_eq!(*t2.undo_limited.lock().unwrap(), Some(UndoLimit::UnverifiedDestination));
        assert!(t2.take_finished_results().is_empty(), "a mismatched finished record is not claimed");
        assert!(journal.exists(), "the journal stays for a later resume or discard");
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C.1: a finished record without an identity (weak file system or unreadable id)
    /// cannot prove the destination and is not claimed for Undo.
    #[test]
    fn sf027c1_resume_weak_fs_or_missing_id_excludes_undo() {
        let b = base("sf027c1-missing-id");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let source = src.join("a.txt");
        std::fs::write(&source, b"ours").unwrap();
        set_journal_dir(b.join("journal"));
        let t = tracker();
        let mut p = plan(std::slice::from_ref(&source), &dst, false);
        p.jobs = order(std::mem::take(&mut p.jobs));
        let jr = journal_start(Transfer::Copy, false, Verify::Off, std::slice::from_ref(&source), &dst, &p).expect("journal");
        let journal = jr.path.clone();
        run_before_batch_flush(&jr, &t, &p, 1, &[]);
        jr.done(0, None); // the F record carries no identity
        jr.sync();
        drop(jr);
        let target = dst.join("a.txt");
        assert_eq!(std::fs::read(&target).unwrap(), b"ours");
        let t2 = Arc::new(tracker());
        let e = resume(&journal, t2.clone()).expect_err("the unproven destination is left and reported");
        assert_eq!(e.downcast_ref::<SkippedFiles>().map(|s| s.left), Some(1), "{e}");
        assert_eq!(std::fs::read(&target).unwrap(), b"ours");
        assert_eq!(*t2.undo_limited.lock().unwrap(), Some(UndoLimit::UnverifiedDestination));
        assert!(t2.take_finished_results().is_empty(), "an item without proof is not offered for Undo");
        assert!(journal.exists(), "the journal stays for a later resume or discard");
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C.1: an older `.jrn3` journal resumes without touching user files and offers no
    /// Undo at all.
    #[test]
    fn sf027c1_jrn3_resume_has_no_undo() {
        let b = base("sf027c1-jrn3");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let source = src.join("a.txt");
        std::fs::write(&source, b"legacy3").unwrap();
        set_journal_dir(b.join("journal"));
        let p = plan(std::slice::from_ref(&source), &dst, false);
        let jr = journal_start(Transfer::Copy, false, Verify::Off, std::slice::from_ref(&source), &dst, &p).expect("journal");
        let old = jr.path.clone();
        drop(jr);
        let journal = old.with_extension("jrn3");
        let _ = std::fs::remove_file(&journal);
        std::fs::rename(&old, &journal).unwrap();
        let found = interrupted().into_iter().find(|i| i.journal == journal).expect("found");
        assert!(!found.undo, "a .jrn3 journal cannot promise Undo after resume");
        let t2 = Arc::new(tracker());
        assert!(resume(&journal, t2.clone()).unwrap());
        assert_eq!(std::fs::read(dst.join("a.txt")).unwrap(), b"legacy3");
        assert_eq!(*t2.undo_limited.lock().unwrap(), Some(UndoLimit::LegacyJournal));
        assert!(t2.take_finished_results().is_empty());
        assert!(!journal.exists());
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C.1: identities recorded before a second crash survive the next resume; every
    /// item returned for Undo carries the destination identity it was checked against.
    #[test]
    fn sf027c1_repeated_crash_resume_keeps_proofs() {
        let b = base("sf027c1-repeat-proofs");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let sources: Vec<PathBuf> = ["a.txt", "b.txt", "c.txt"].iter().map(|n| src.join(n)).collect();
        for (i, s) in sources.iter().enumerate() {
            std::fs::write(s, format!("file {i}")).unwrap();
        }
        set_journal_dir(b.join("journal"));
        let t = tracker();
        let mut p = plan(&sources, &dst, false);
        p.jobs = order(std::mem::take(&mut p.jobs));
        let jr = journal_start(Transfer::Copy, false, Verify::Off, &sources, &dst, &p).expect("journal");
        let journal = jr.path.clone();
        run_before_batch_flush(&jr, &t, &p, 1, &[0]);
        drop(jr);
        // A second run copied the next file and died before recording the rest.
        let second = p.jobs[1].clone();
        std::fs::copy(&second.src, &second.dst).unwrap();
        let second_id = fileid::proof_of_path(&second.dst).expect("identity of the second file");
        {
            let mut w = crate::journal::Writer::append(&journal).unwrap();
            let rec = format!("1:{second_id}");
            w.record(&["F", &rec]).unwrap();
            w.sync().unwrap();
        }
        let t2 = Arc::new(tracker());
        assert!(resume(&journal, t2.clone()).unwrap());
        let items = t2.take_finished_results();
        let mut expected: Vec<(PathBuf, PathBuf)> = sources.iter().map(|s| (s.clone(), dst.join(s.file_name().unwrap()))).collect();
        expected.sort();
        assert_eq!(pair_list(items.clone()), expected);
        for it in &items {
            assert!(it.proof.is_some(), "every item keeps a strong proof");
            assert_eq!(it.proof, fileid::proof_of_path(&it.dst));
        }
        assert_eq!(*t2.undo_limited.lock().unwrap(), None);
        assert!(!journal.exists());
        let _ = std::fs::remove_dir_all(&b);
    }

    #[test]
    fn one_operation_is_claimed_only_once_at_a_time() {
        let (src, dst) = (PathBuf::from(r"C:\a\one"), PathBuf::from(r"C:\b"));
        let first = claim(Transfer::Move, &dst, std::slice::from_ref(&src)).expect("the first claim");
        assert!(claim(Transfer::Move, &dst, std::slice::from_ref(&src)).is_none(), "a second run of the same job is refused");
        // another operation (another destination) is not blocked by it
        let other = claim(Transfer::Move, Path::new(r"C:\c"), std::slice::from_ref(&src)).expect("another job");
        drop(first);
        drop(other);
        assert!(claim(Transfer::Move, &dst, std::slice::from_ref(&src)).is_some(), "free again once the run ended");
    }

    /// SF-027-C.1: a replace copy whose destination is swapped between planning and running
    /// leaves the foreign object alone and reports it instead of overwriting it.
    #[test]
    fn sf027c1_regular_replace_copy_with_swapped_dst_leaves_it_untouched() {
        let b = base("sf027c1-regular-replace-copy");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let source = src.join("a.txt");
        let target = dst.join("a.txt");
        std::fs::write(&source, b"new").unwrap();
        std::fs::write(&target, b"old").unwrap();
        set_journal_dir(b.join("journal"));
        let target2 = target.clone();
        let mut t = tracker();
        t.ask = Some(Box::new(move |_| {
            // another program replaces the destination while the user is asked
            std::fs::remove_file(&target2).unwrap();
            std::fs::write(&target2, b"foreign").unwrap();
            Some(vec![Resolve::Replace])
        }));
        let t = Arc::new(t);
        let e = transfer(Transfer::Copy, std::slice::from_ref(&source), &dst, t.clone())
            .expect_err("the swapped destination is left and reported");
        assert_eq!(e.downcast_ref::<SkippedFiles>().map(|s| s.left), Some(1), "{e}");
        assert_eq!(std::fs::read(&target).unwrap(), b"foreign");
        assert_eq!(std::fs::read(&source).unwrap(), b"new");
        assert_eq!(*t.undo_limited.lock().unwrap(), Some(UndoLimit::UnverifiedDestination));
        assert!(t.take_finished_results().is_empty(), "a foreign destination is never claimed");
        assert_eq!(no_rfpart(&dst), 0);
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C.1: a replace rename whose destination is swapped between planning and running
    /// keeps the source, leaves the foreign object alone and reports it.
    #[test]
    fn sf027c1_regular_replace_rename_with_swapped_dst_leaves_it_untouched() {
        let b = base("sf027c1-regular-replace-rename");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let source = src.join("a.txt");
        let target = dst.join("a.txt");
        std::fs::write(&source, b"new").unwrap();
        std::fs::write(&target, b"old").unwrap();
        set_journal_dir(b.join("journal"));
        let target2 = target.clone();
        let mut t = tracker();
        t.ask = Some(Box::new(move |_| {
            std::fs::remove_file(&target2).unwrap();
            std::fs::write(&target2, b"foreign").unwrap();
            Some(vec![Resolve::Replace])
        }));
        let t = Arc::new(t);
        let e = transfer(Transfer::Move, std::slice::from_ref(&source), &dst, t.clone())
            .expect_err("the swapped destination is left and reported");
        assert_eq!(e.downcast_ref::<SkippedFiles>().map(|s| s.left), Some(1), "{e}");
        assert_eq!(std::fs::read(&target).unwrap(), b"foreign");
        assert_eq!(std::fs::read(&source).unwrap(), b"new", "the source is not removed");
        assert_eq!(*t.undo_limited.lock().unwrap(), Some(UndoLimit::UnverifiedDestination));
        assert!(t.take_finished_results().is_empty(), "a foreign destination is never claimed");
        assert_eq!(no_rfpart(&dst), 0);
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C.1: a plain copy never overwrites a file that appeared at its destination after
    /// planning: the other item still finishes and the occupied one is reported untouched.
    #[test]
    fn sf027c1_regular_copy_does_not_overwrite_a_file_that_appeared_meanwhile() {
        let b = base("sf027c1-regular-copy-occupied");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let a = src.join("a.txt");
        let bb = src.join("b.txt");
        std::fs::write(&a, b"new a").unwrap();
        std::fs::write(&bb, b"new b").unwrap();
        std::fs::write(dst.join("a.txt"), b"old a").unwrap();
        set_journal_dir(b.join("journal"));
        let appeared = dst.join("b.txt");
        let mut t = tracker();
        t.ask = Some(Box::new(move |_| {
            // b.txt had no conflict at planning; another program creates it meanwhile
            std::fs::write(&appeared, b"foreign b").unwrap();
            Some(vec![Resolve::Replace])
        }));
        let t = Arc::new(t);
        let e = transfer(Transfer::Copy, &[a.clone(), bb.clone()], &dst, t.clone())
            .expect_err("the occupied destination is left and reported");
        assert_eq!(e.downcast_ref::<SkippedFiles>().map(|s| s.left), Some(1), "{e}");
        assert_eq!(std::fs::read(dst.join("a.txt")).unwrap(), b"new a", "the planned replace still finishes");
        assert_eq!(std::fs::read(dst.join("b.txt")).unwrap(), b"foreign b", "the file that appeared is never overwritten");
        assert_eq!(std::fs::read(&bb).unwrap(), b"new b", "the copy keeps its source");
        let items = t.take_finished_results();
        assert_eq!(pair_list(items.clone()), vec![(a.clone(), dst.join("a.txt"))]);
        assert!(items[0].replace);
        assert_eq!(*t.undo_limited.lock().unwrap(), Some(UndoLimit::UnverifiedDestination));
        assert_eq!(no_rfpart(&dst), 0);
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C.1: the replace swap acts only on the planned original: a different object, a
    /// missing identity on resume, or a taken temporary name leaves everything as it was, and
    /// the successful swap deletes the original through its verified handle.
    #[test]
    fn sf027c1_swap_in_replaces_only_the_planned_original() {
        let b = base("sf027c1-swap-in");
        let dir = b.join("d");
        std::fs::create_dir_all(&dir).unwrap();
        let dst = dir.join("a.txt");
        let src = b.join("new.txt");
        std::fs::write(&dst, b"old").unwrap();
        let old_id = fileid::proof_of_path(&dst).expect("identity");
        std::fs::write(&src, b"new").unwrap();
        let other = b.join("other.txt");
        std::fs::write(&other, b"other").unwrap();
        let other_id = fileid::proof_of_path(&other).expect("identity");
        // A resumed job without a planned identity never replaces: on a file system without
        // identities there is nothing to prove the object at the destination is ours. A fresh
        // job replaces only through the handle it opens, and only on a file system without
        // identities: on a strong one an identity that was not recorded at planning cannot be
        // confirmed as the planned object.
        assert!(matches!(open_replace_target(&dst, None, true), Err(JobFail::Unverified)), "no planned identity on resume, no replace");
        if fileid::strength(&dst) == Some(fileid::Strength::Strong) {
            assert!(matches!(open_replace_target(&dst, None, false), Err(JobFail::Unverified)), "an unrecorded identity is not replaced");
        }
        assert!(matches!(open_replace_target(&dst, Some(other_id), false), Err(JobFail::Unverified)), "a different object is not replaced");
        // A temporary name taken by something else keeps the destination as it was.
        let foreign_old = old_part_name(&dst, "tag");
        std::fs::write(&foreign_old, b"not ours").unwrap();
        let h = open_replace_target(&dst, Some(old_id), false).expect("planned original").expect("exists");
        let (from, _) = fileid::open_exclusive(&src, None).expect("new file handle");
        assert!(matches!(swap_in(&from, &dst, Some(old_id), Some(h), "tag"), Err(JobFail::Unverified)));
        drop(from);
        assert_eq!(std::fs::read(&dst).unwrap(), b"old");
        assert_eq!(fileid::proof_of_path(&dst), Some(old_id));
        assert_eq!(std::fs::read(&src).unwrap(), b"new");
        assert_eq!(std::fs::read(&foreign_old).unwrap(), b"not ours", "the foreign temporary file is not deleted");
        std::fs::remove_file(&foreign_old).unwrap();
        // The successful swap: the new file takes the name, the original is deleted.
        let h = open_replace_target(&dst, Some(old_id), false).expect("planned original").expect("exists");
        let (from, _) = fileid::open_exclusive(&src, None).expect("new file handle");
        swap_in(&from, &dst, Some(old_id), Some(h), "tag").expect("swap");
        drop(from);
        assert_eq!(std::fs::read(&dst).unwrap(), b"new");
        assert!(!src.exists());
        assert_ne!(fileid::proof_of_path(&dst), Some(old_id));
        assert_eq!(no_rfpart(&b), 0);
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C.1: a temporary original is removed only through a handle whose identity matches
    /// the planned object; anything else at that name (or a swapped destination) is left alone.
    #[test]
    fn sf027c1_remove_old_deletes_only_the_planned_original() {
        let b = base("sf027c1-remove-old");
        let old = b.join(".x.tag-old.rfpart");
        std::fs::write(&old, b"original").unwrap();
        let id = fileid::proof_of_path(&old).expect("identity");
        let other = b.join("other.txt");
        std::fs::write(&other, b"other").unwrap();
        let other_id = fileid::proof_of_path(&other).expect("identity");
        remove_old(&old, None);
        assert!(old.exists(), "no planned identity: the file is left alone");
        remove_old(&old, Some(other_id));
        assert!(old.exists(), "a different object is left alone");
        remove_verified(&old, Some(other_id));
        assert!(old.exists(), "a mismatched identity is never deleted");
        remove_verified(&old, None);
        assert!(old.exists(), "an unproven object is never deleted");
        remove_old(&old, Some(id));
        assert!(!old.exists(), "the planned original is removed");
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C.1: a finished record without an identity at a vanished source means the
    /// destination is unverified, not that the source is missing; the journal stays.
    #[test]
    fn sf027c1_missing_id_f_record_at_vanished_source_is_unverified() {
        let b = base("sf027c1-vanished-no-id");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let source = src.join("a.txt");
        let target = dst.join("a.txt");
        std::fs::write(&source, b"ours").unwrap();
        set_journal_dir(b.join("journal"));
        let t = tracker();
        let mut p = plan(std::slice::from_ref(&source), &dst, false);
        p.jobs = order(std::mem::take(&mut p.jobs));
        let jr = journal_start(Transfer::Move, false, Verify::Off, std::slice::from_ref(&source), &dst, &p).expect("journal");
        let journal = jr.path.clone();
        run_before_batch_flush(&jr, &t, &p, 1, &[]);
        jr.done(0, None); // the finished record carries no identity
        jr.sync();
        drop(jr);
        std::fs::remove_file(&source).unwrap(); // the move already deleted its source
        let t2 = Arc::new(tracker());
        let e = resume(&journal, t2.clone()).expect_err("the unproven destination is left and reported");
        assert_eq!(e.downcast_ref::<SkippedFiles>().map(|s| s.left), Some(1), "{e}");
        assert_eq!(std::fs::read(&target).unwrap(), b"ours");
        assert_eq!(*t2.undo_limited.lock().unwrap(), Some(UndoLimit::UnverifiedDestination), "a record without an id is unverified, not a missing source");
        assert!(t2.take_finished_results().is_empty());
        assert!(journal.exists(), "the journal stays for a later resume or discard");
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C.1: a resume that leaves unproven destinations keeps the journal listed, and a
    /// later resume reports the same items again without touching them.
    #[test]
    fn sf027c1_repeated_resume_after_skipped_files_reports_them_again() {
        let b = base("sf027c1-repeat-skipped");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let source = src.join("a.txt");
        std::fs::write(&source, b"ours").unwrap();
        set_journal_dir(b.join("journal"));
        let p = plan(std::slice::from_ref(&source), &dst, false);
        let jr = journal_start(Transfer::Copy, false, Verify::Off, std::slice::from_ref(&source), &dst, &p).expect("journal");
        let journal = jr.path.clone();
        drop(jr);
        std::fs::write(dst.join("a.txt"), b"foreign").unwrap();
        for round in 0..2 {
            let t = Arc::new(tracker());
            let e = resume(&journal, t.clone()).expect_err("the foreign destination is left and reported");
            assert_eq!(e.downcast_ref::<SkippedFiles>().map(|s| s.left), Some(1), "round {round}: {e}");
            assert_eq!(std::fs::read(dst.join("a.txt")).unwrap(), b"foreign");
            assert_eq!(std::fs::read(&source).unwrap(), b"ours");
            assert!(t.take_finished_results().is_empty());
            assert_eq!(*t.undo_limited.lock().unwrap(), Some(UndoLimit::UnverifiedDestination));
            assert!(journal.exists(), "round {round}: the journal stays");
            let found = interrupted().into_iter().find(|i| i.journal == journal).expect("still listed as interrupted");
            assert!(found.undo, "round {round}: Undo is still promised by the journal");
        }
        discard(&journal);
        assert!(!journal.exists(), "a discard still removes the journal");
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C.1: a job resumed from an older journal has no destination proof; a failure is
    /// counted as skipped and never handed to the shell, which could overwrite the destination.
    #[test]
    fn sf027c1_legacy_job_failure_is_not_handed_to_shell() {
        let b = base("sf027c1-legacy-shell");
        let dst = b.join("dst.txt");
        std::fs::write(&dst, b"user file").unwrap();
        let mut p = Plan::default();
        p.jobs.push(Job {
            src: b.join("missing.txt"),
            dst: dst.clone(),
            size: 9,
            op: Op::Rename,
            replace: false,
            resume: false,
            undo: false,
            src_id: None,
            planned_dst_id: None,
            started_id: None,
            undo_skipped: true,
            resumed: true,
        });
        let t = tracker();
        let out = run_jobs_prior(p, &t, 1, None, Vec::new(), Vec::new(), Vec::new());
        assert!(out.failed.is_empty(), "a legacy job is not handed to the shell: {:?}", out.failed);
        assert_eq!(out.unverified, 1);
        assert_eq!(*t.undo_limited.lock().unwrap(), Some(UndoLimit::UnverifiedDestination));
        assert_eq!(std::fs::read(&dst).unwrap(), b"user file");
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C.1: a destination (or source) that is locked by another program fails the
    /// identity check with an I/O error; the item is left untouched and reported as skipped,
    /// never handed to the shell which would overwrite whatever is at the path.
    #[test]
    fn sf027c1_locked_replace_destination_is_not_handed_to_shell() {
        use std::os::windows::fs::OpenOptionsExt;
        let b = base("sf027c1-locked-dst");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let source = src.join("a.txt");
        let target = dst.join("a.txt");
        std::fs::write(&source, b"new").unwrap();
        std::fs::write(&target, b"old").unwrap();
        set_journal_dir(b.join("journal"));
        let target2 = target.clone();
        let lock: Arc<std::sync::Mutex<Option<std::fs::File>>> = Arc::new(std::sync::Mutex::new(None));
        let lock2 = lock.clone();
        let mut t = tracker();
        t.ask = Some(Box::new(move |_| {
            // another program holds the destination open without sharing
            let f = std::fs::OpenOptions::new().read(true).share_mode(0).open(&target2).unwrap();
            *lock2.lock().unwrap() = Some(f);
            Some(vec![Resolve::Replace])
        }));
        let t = Arc::new(t);
        let e = transfer(Transfer::Copy, std::slice::from_ref(&source), &dst, t.clone())
            .expect_err("the locked destination is left and reported");
        assert_eq!(e.downcast_ref::<SkippedFiles>().map(|s| s.left), Some(1), "{e}");
        assert_eq!(std::fs::read(&source).unwrap(), b"new");
        assert_eq!(*t.undo_limited.lock().unwrap(), Some(UndoLimit::UnverifiedDestination));
        assert!(t.take_finished_results().is_empty());
        assert_eq!(no_rfpart(&dst), 0);
        drop(lock.lock().unwrap().take());
        assert_eq!(std::fs::read(&target).unwrap(), b"old", "the locked destination is not replaced");
        // The same for a same-volume rename replace whose destination is locked.
        let source2 = src.join("b.txt");
        let target2 = dst.join("b.txt");
        std::fs::write(&source2, b"new b").unwrap();
        std::fs::write(&target2, b"old b").unwrap();
        let target3 = target2.clone();
        let lock3: Arc<std::sync::Mutex<Option<std::fs::File>>> = Arc::new(std::sync::Mutex::new(None));
        let lock4 = lock3.clone();
        let mut t = tracker();
        t.ask = Some(Box::new(move |_| {
            let f = std::fs::OpenOptions::new().read(true).share_mode(0).open(&target3).unwrap();
            *lock4.lock().unwrap() = Some(f);
            Some(vec![Resolve::Replace])
        }));
        let t = Arc::new(t);
        let e = transfer(Transfer::Move, std::slice::from_ref(&source2), &dst, t.clone())
            .expect_err("the locked rename destination is left and reported");
        assert_eq!(e.downcast_ref::<SkippedFiles>().map(|s| s.left), Some(1), "{e}");
        assert_eq!(std::fs::read(&source2).unwrap(), b"new b", "the source is not moved");
        assert_eq!(*t.undo_limited.lock().unwrap(), Some(UndoLimit::UnverifiedDestination));
        assert!(t.take_finished_results().is_empty());
        drop(lock3.lock().unwrap().take());
        assert_eq!(std::fs::read(&target2).unwrap(), b"old b");
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C.1: a replace rename that finished before the cut cleans up the original left at
    /// the temporary name; only the planned object is removed.
    #[test]
    fn sf027c1_resume_rename_replace_cleans_up_the_old_original() {
        let b = base("sf027c1-rename-replace-old");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let source = src.join("a.txt");
        let target = dst.join("a.txt");
        std::fs::write(&source, b"new").unwrap();
        std::fs::write(&target, b"old").unwrap();
        set_journal_dir(b.join("journal"));
        let mut p = plan(std::slice::from_ref(&source), &dst, true);
        p.resolve(&[Resolve::Replace]);
        let jr = journal_start(Transfer::Move, true, Verify::Off, std::slice::from_ref(&source), &dst, &p).expect("journal");
        let journal = jr.path.clone();
        let tag = journal.file_stem().unwrap().to_string_lossy().into_owned();
        drop(jr);
        // Simulate the cut after the swap: the original was moved aside, the source took its
        // name, and the temporary original was not deleted yet.
        let old_name = old_part_name(&target, &tag);
        std::fs::rename(&target, &old_name).unwrap();
        std::fs::rename(&source, &target).unwrap();
        let t2 = Arc::new(tracker());
        assert!(resume(&journal, t2.clone()).expect("resume finishes"));
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
        assert!(!old_name.exists(), "the replaced original is removed");
        assert!(!journal.exists(), "the finished journal is closed");
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C.1: a replace rename whose source is swapped after planning leaves the foreign
    /// source and the destination alone and reports the item.
    #[test]
    fn sf027c1_rename_with_swapped_source_is_left_untouched() {
        let b = base("sf027c1-rename-src-swap");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let source = src.join("a.txt");
        let target = dst.join("a.txt");
        std::fs::write(&source, b"ours").unwrap();
        std::fs::write(&target, b"old").unwrap();
        set_journal_dir(b.join("journal"));
        let source2 = source.clone();
        let mut t = tracker();
        t.ask = Some(Box::new(move |_| {
            // another program swaps the source while the user is asked
            std::fs::remove_file(&source2).unwrap();
            std::fs::write(&source2, b"foreign").unwrap();
            Some(vec![Resolve::Replace])
        }));
        let t = Arc::new(t);
        let e = transfer(Transfer::Move, std::slice::from_ref(&source), &dst, t.clone())
            .expect_err("the swapped source is left and reported");
        assert_eq!(e.downcast_ref::<SkippedFiles>().map(|s| s.left), Some(1), "{e}");
        assert_eq!(std::fs::read(&source).unwrap(), b"foreign", "the foreign source is never moved");
        assert_eq!(std::fs::read(&target).unwrap(), b"old", "the destination is not replaced");
        assert_eq!(*t.undo_limited.lock().unwrap(), Some(UndoLimit::UnverifiedDestination));
        assert!(t.take_finished_results().is_empty());
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C.1: a folder that cannot be created is reported as itself even when other items
    /// of the same resume were skipped as unverified; the journal stays for a later resume.
    #[test]
    fn sf027c1_resume_directory_error_is_not_hidden_by_skipped_files() {
        let b = base("sf027c1-dir-error-skipped");
        let src = b.join("src");
        let dst = b.join("dst");
        let (one, two) = (src.join("one"), src.join("two"));
        std::fs::create_dir_all(&one).unwrap();
        std::fs::create_dir_all(&two).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(one.join("a.txt"), b"one").unwrap();
        std::fs::write(two.join("b.txt"), b"two").unwrap();
        let loose = src.join("c.txt");
        std::fs::write(&loose, b"c").unwrap();
        set_journal_dir(b.join("journal"));
        let sources = vec![one.clone(), two.clone(), loose.clone()];
        let p = plan(&sources, &dst, false);
        let jr = journal_start(Transfer::Copy, false, Verify::Off, &sources, &dst, &p).expect("journal");
        let journal = jr.path.clone();
        drop(jr);
        // one item's destination is occupied by a foreign file; a later folder cannot be made
        std::fs::write(dst.join("c.txt"), b"foreign").unwrap();
        std::fs::write(dst.join("two"), b"foreign blocker").unwrap();
        let t2 = Arc::new(tracker());
        let err = resume(&journal, t2.clone()).expect_err("the folder cannot be created");
        assert!(err.downcast_ref::<SkippedFiles>().is_none(), "the folder error is not hidden: {err:#}");
        assert!(format!("{err:#}").contains("two"), "{err:#}");
        assert_eq!(std::fs::read(dst.join("c.txt")).unwrap(), b"foreign");
        assert_eq!(std::fs::read(dst.join("two")).unwrap(), b"foreign blocker");
        assert!(journal.exists(), "the journal stays because an item was skipped");
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C.1: each finished file's identity reaches the journal as soon as the file is
    /// done, not when a batch fills or the worker thread ends, so a killed process keeps the
    /// proof of every completed file (tester finding: 16 of 128 files had no `F` record).
    #[test]
    fn sf027c1_worker_records_finished_identity_before_the_run_ends() {
        let b = base("sf027c1-f-flush");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let sources: Vec<PathBuf> = ["a.bin", "b.bin"].iter().map(|n| src.join(n)).collect();
        for s in &sources {
            std::fs::write(s, [3u8; 4096]).unwrap();
        }
        set_journal_dir(b.join("journal"));
        let mut p = plan(&sources, &dst, false);
        p.jobs = order(std::mem::take(&mut p.jobs));
        let jr = journal_start(Transfer::Copy, false, Verify::Off, &sources, &dst, &p).expect("journal");
        let journal = jr.path.clone();
        let t = Arc::new(tracker());
        // Hold the worker right after it flushes the first finished record: the proof must
        // already be on disk while the worker is still running.
        let reached = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        {
            let (reached, release) = (reached.clone(), release.clone());
            *jr.hook.lock().unwrap() = Some(Arc::new(move || {
                reached.store(true, Ordering::SeqCst);
                let deadline = Instant::now() + Duration::from_secs(10);
                while !release.load(Ordering::SeqCst) && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(5));
                }
            }));
        }
        let mut has_identity = false;
        let mut has_created = false;
        std::thread::scope(|s| {
            let handle = s.spawn(|| {
                let out = run_jobs_prior(p, t.as_ref(), 1, Some((&jr, None)), Vec::new(), Vec::new(), Vec::new());
                assert!(out.failed.is_empty());
                assert_eq!(out.unverified, 0);
            });
            let deadline = Instant::now() + Duration::from_secs(20);
            while Instant::now() < deadline && !reached.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(reached.load(Ordering::SeqCst), "the worker reached its first finished record");
            let _ = crate::journal::scan(&journal, |r| {
                match r.first() {
                    Some(&"F") if r.iter().any(|x| x.contains(':')) => has_identity = true,
                    Some(&"X") => has_created = true,
                    _ => {}
                }
                true
            });
            release.store(true, Ordering::SeqCst);
            handle.join().unwrap();
        });
        assert!(has_identity, "the finished identity was on disk before the worker ended");
        assert!(has_created, "the created identity was on disk before the worker ended");
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C.1: a partial copy left by a cut is finished by resume only when its identity is
    /// the object this run created (`X`).
    #[test]
    fn sf027c1_resume_finishes_its_own_partial_copy() {
        let b = base("sf027c1-own-partial");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let source = src.join("a.bin");
        let target = dst.join("a.bin");
        let content = vec![7u8; 4096];
        std::fs::write(&source, &content).unwrap();
        set_journal_dir(b.join("journal"));
        let p = plan(std::slice::from_ref(&source), &dst, false);
        let jr = journal_start(Transfer::Copy, false, Verify::Off, std::slice::from_ref(&source), &dst, &p).expect("journal");
        let journal = jr.path.clone();
        // The cut left a partial copy the run created before writing its data.
        std::fs::write(&target, b"partial").unwrap();
        let partial = fileid::proof_of_path(&target).expect("identity of the partial file");
        jr.created(0, partial);
        jr.sync();
        drop(jr);
        let t = Arc::new(tracker());
        assert!(resume(&journal, t.clone()).expect("resume finishes the partial copy"));
        assert_eq!(std::fs::read(&target).unwrap(), content);
        let items = t.take_finished_results();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].proof, fileid::proof_of_path(&target));
        assert_eq!(*t.undo_limited.lock().unwrap(), None);
        assert!(!journal.exists());
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C.1: a file at the destination whose identity is not the one recorded when this
    /// run created it is left alone and reported, even with a creation record present.
    #[test]
    fn sf027c1_resume_leaves_a_partial_copy_with_another_identity() {
        let b = base("sf027c1-foreign-partial");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let source = src.join("a.bin");
        let target = dst.join("a.bin");
        let other = b.join("other.bin");
        std::fs::write(&source, vec![7u8; 4096]).unwrap();
        std::fs::write(&other, b"other").unwrap();
        let other_id = fileid::proof_of_path(&other).expect("identity of another file");
        set_journal_dir(b.join("journal"));
        let p = plan(std::slice::from_ref(&source), &dst, false);
        let jr = journal_start(Transfer::Copy, false, Verify::Off, std::slice::from_ref(&source), &dst, &p).expect("journal");
        let journal = jr.path.clone();
        // A foreign file appeared at the destination after planning; the run recorded another
        // object's identity as the file it created.
        std::fs::write(&target, b"foreign").unwrap();
        jr.created(0, other_id);
        jr.sync();
        drop(jr);
        let t = Arc::new(tracker());
        let e = resume(&journal, t.clone()).expect_err("a different object is not ours");
        assert_eq!(e.downcast_ref::<SkippedFiles>().map(|s| s.left), Some(1), "{e}");
        assert_eq!(std::fs::read(&target).unwrap(), b"foreign");
        assert!(t.take_finished_results().is_empty());
        assert_eq!(*t.undo_limited.lock().unwrap(), Some(UndoLimit::UnverifiedDestination));
        assert!(journal.exists());
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C.1: a replace temporary left by a cut is removed and the replace is redone when
    /// its identity is the object this run created; a different object at the name is kept.
    #[test]
    fn sf027c1_resume_handles_a_replace_temporary_by_identity() {
        let b = base("sf027c1-replace-tmp");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let source = src.join("a.txt");
        let target = dst.join("a.txt");
        std::fs::write(&source, b"new").unwrap();
        std::fs::write(&target, b"old").unwrap();
        set_journal_dir(b.join("journal"));
        let mut p = plan(std::slice::from_ref(&source), &dst, false);
        p.resolve(&[Resolve::Replace]);
        let jr = journal_start(Transfer::Copy, false, Verify::Off, std::slice::from_ref(&source), &dst, &p).expect("journal");
        let journal = jr.path.clone();
        let tag = journal.file_stem().unwrap().to_string_lossy().into_owned();
        let tmp = part_name(&target, &tag);
        std::fs::write(&tmp, b"partial copy").unwrap();
        let tmp_id = fileid::proof_of_path(&tmp).expect("identity of the temporary");
        jr.created(0, tmp_id);
        jr.sync();
        drop(jr);
        let t = Arc::new(tracker());
        assert!(resume(&journal, t.clone()).expect("resume finishes the replace"));
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
        assert!(!tmp.exists());
        let items = t.take_finished_results();
        assert_eq!(items.len(), 1);
        assert!(items[0].replace);
        assert!(!journal.exists());

        // A different object at the temporary name is neither deleted nor replaced over.
        let target2 = dst.join("b.txt");
        let source2 = src.join("b.txt");
        std::fs::write(&source2, b"new b").unwrap();
        std::fs::write(&target2, b"old b").unwrap();
        let mut p = plan(std::slice::from_ref(&source2), &dst, false);
        p.resolve(&[Resolve::Replace]);
        let jr = journal_start(Transfer::Copy, false, Verify::Off, std::slice::from_ref(&source2), &dst, &p).expect("journal");
        let journal = jr.path.clone();
        let tag = journal.file_stem().unwrap().to_string_lossy().into_owned();
        let tmp = part_name(&target2, &tag);
        std::fs::write(&tmp, b"foreign temporary").unwrap();
        drop(jr);
        let t = Arc::new(tracker());
        let e = resume(&journal, t.clone()).expect_err("the foreign temporary is left and reported");
        assert_eq!(e.downcast_ref::<SkippedFiles>().map(|s| s.left), Some(1), "{e}");
        assert_eq!(std::fs::read(&target2).unwrap(), b"old b");
        assert_eq!(std::fs::read(&tmp).unwrap(), b"foreign temporary");
        assert!(t.take_finished_results().is_empty());
        assert!(journal.exists());
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C.1: a foreign file at the destination of a replace job is left alone and the
    /// displaced original at its temporary name is NOT deleted (the replacement never finished).
    #[test]
    fn sf027c1_resume_keeps_displaced_original_when_destination_is_foreign() {
        let b = base("sf027c1-old-foreign");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let source = src.join("a.txt");
        let target = dst.join("a.txt");
        std::fs::write(&source, b"new").unwrap();
        std::fs::write(&target, b"old").unwrap();
        set_journal_dir(b.join("journal"));
        let mut p = plan(std::slice::from_ref(&source), &dst, false);
        p.resolve(&[Resolve::Replace]);
        let jr = journal_start(Transfer::Copy, false, Verify::Off, std::slice::from_ref(&source), &dst, &p).expect("journal");
        let journal = jr.path.clone();
        let tag = journal.file_stem().unwrap().to_string_lossy().into_owned();
        let old_name = old_part_name(&target, &tag);
        // Cut after the original was moved aside; then something else took the destination.
        std::fs::rename(&target, &old_name).unwrap();
        std::fs::write(&target, b"foreign").unwrap();
        drop(jr);
        let t = Arc::new(tracker());
        let e = resume(&journal, t.clone()).expect_err("the foreign destination is left and reported");
        assert_eq!(e.downcast_ref::<SkippedFiles>().map(|s| s.left), Some(1), "{e}");
        assert_eq!(std::fs::read(&target).unwrap(), b"foreign");
        assert_eq!(std::fs::read(&old_name).unwrap(), b"old", "the displaced original is not deleted");
        assert_eq!(*t.undo_limited.lock().unwrap(), Some(UndoLimit::UnverifiedDestination));
        assert!(journal.exists(), "the journal stays for a later resume or discard");
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C.1: a replace job whose source vanished before its swap finished keeps the
    /// displaced original and the temporary copy; the job is reported and the journal kept.
    #[test]
    fn sf027c1_resume_keeps_original_and_temporary_when_source_vanished() {
        let b = base("sf027c1-old-vanished");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let source = src.join("a.txt");
        let target = dst.join("a.txt");
        std::fs::write(&source, b"new").unwrap();
        std::fs::write(&target, b"old").unwrap();
        set_journal_dir(b.join("journal"));
        let mut p = plan(std::slice::from_ref(&source), &dst, false);
        p.resolve(&[Resolve::Replace]);
        let jr = journal_start(Transfer::Copy, false, Verify::Off, std::slice::from_ref(&source), &dst, &p).expect("journal");
        let journal = jr.path.clone();
        let tag = journal.file_stem().unwrap().to_string_lossy().into_owned();
        let old_name = old_part_name(&target, &tag);
        let tmp = part_name(&target, &tag);
        std::fs::rename(&target, &old_name).unwrap();
        std::fs::write(&tmp, b"partial new").unwrap();
        let tmp_id = fileid::proof_of_path(&tmp).expect("identity of the temporary");
        jr.created(0, tmp_id);
        jr.sync();
        drop(jr);
        std::fs::remove_file(&source).unwrap();
        let t = Arc::new(tracker());
        let e = resume(&journal, t.clone()).expect_err("the unprovable replace is left and reported");
        assert_eq!(e.downcast_ref::<SkippedFiles>().map(|s| s.left), Some(1), "{e}");
        assert!(!target.exists());
        assert_eq!(std::fs::read(&old_name).unwrap(), b"old", "the displaced original is not deleted");
        assert_eq!(std::fs::read(&tmp).unwrap(), b"partial new", "the temporary is not deleted");
        assert_eq!(*t.undo_limited.lock().unwrap(), Some(UndoLimit::UnverifiedDestination));
        assert!(journal.exists(), "the journal stays for a later resume or discard");
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C.1: continuing a partial copy checks the opened object's identity: its own
    /// object is carried on (same identity), another object is left untouched.
    #[test]
    fn sf027c1_continue_partial_copy_checks_identity() {
        let b = base("sf027c1-continue");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let source = src.join("a.bin");
        let target = dst.join("a.bin");
        let content = vec![7u8; 4096];
        std::fs::write(&source, &content).unwrap();
        let t = tracker();
        let p = plan(std::slice::from_ref(&source), &dst, false);
        let mut j = p.jobs.into_iter().next().expect("a job");
        let run = Run {
            tracker: &t,
            tag: "t".into(),
            restartable: true,
            total: 1,
            done: AtomicU64::new(0),
            cancel: AtomicI32::new(0),
            clock: Mutex::new((Instant::now(), 0)),
            report_epoch: Instant::now(),
            last_report_ms: AtomicU64::new(0),
        };
        // Its own partial file: carried on, same object.
        std::fs::write(&target, b"partial").unwrap();
        let partial_id = fileid::proof_of_path(&target).expect("identity of the partial");
        j.resume = true;
        j.started_id = Some(partial_id);
        let got = copy_or_resume(&j, &target, &run, None).expect("own partial is carried on");
        assert_eq!(got, Some(partial_id));
        assert_eq!(std::fs::read(&target).unwrap(), content);
        assert_eq!(fileid::proof_of_path(&target), Some(partial_id), "the file was not recreated");
        // Another object at the name: never written into.
        let other = b.join("other.bin");
        std::fs::write(&other, b"other").unwrap();
        let other_id = fileid::proof_of_path(&other).expect("identity of another file");
        std::fs::write(&target, b"foreign").unwrap();
        let foreign_id = fileid::proof_of_path(&target).expect("identity of the foreign file");
        j.started_id = Some(other_id);
        let r = copy_or_resume(&j, &target, &run, None);
        assert!(matches!(r, Err(JobFail::Unverified)), "a different object is unverified");
        assert_eq!(std::fs::read(&target).unwrap(), b"foreign");
        assert_eq!(fileid::proof_of_path(&target), Some(foreign_id));
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C.1: a big partial copy is carried on by resume (the `j.resume` branch), keeping
    /// the partial file's identity.
    #[test]
    fn sf027c1_resume_continues_a_big_partial_copy() {
        let b = base("sf027c1-big-partial");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let source = src.join("a.bin");
        let target = dst.join("a.bin");
        let content = vec![7u8; 4096];
        std::fs::write(&source, &content).unwrap();
        set_journal_dir(b.join("journal"));
        let mut p = plan(std::slice::from_ref(&source), &dst, false);
        p.jobs[0].size = RESTARTABLE_MIN;
        let jr = journal_start(Transfer::Copy, false, Verify::Off, std::slice::from_ref(&source), &dst, &p).expect("journal");
        let journal = jr.path.clone();
        std::fs::write(&target, b"partial").unwrap();
        let partial_id = fileid::proof_of_path(&target).expect("identity of the partial file");
        jr.created(0, partial_id);
        jr.sync();
        drop(jr);
        let t = Arc::new(tracker());
        assert!(resume(&journal, t.clone()).expect("resume carries on the partial copy"));
        assert_eq!(std::fs::read(&target).unwrap(), content);
        assert_eq!(fileid::proof_of_path(&target), Some(partial_id), "the partial file was carried on, not recreated");
        assert_eq!(*t.undo_limited.lock().unwrap(), None);
        assert!(!journal.exists());
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C.1: a replace rename whose source vanished after the original was moved aside
    /// keeps the displaced original and the journal instead of dropping the job and closing it.
    #[test]
    fn sf027c1_resume_keeps_original_when_rename_source_vanished() {
        let b = base("sf027c1-rename-old-vanished");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let source = src.join("a.txt");
        let target = dst.join("a.txt");
        std::fs::write(&source, b"new").unwrap();
        std::fs::write(&target, b"old").unwrap();
        set_journal_dir(b.join("journal"));
        let mut p = plan(std::slice::from_ref(&source), &dst, true);
        p.resolve(&[Resolve::Replace]);
        let jr = journal_start(Transfer::Move, true, Verify::Off, std::slice::from_ref(&source), &dst, &p).expect("journal");
        let journal = jr.path.clone();
        let tag = journal.file_stem().unwrap().to_string_lossy().into_owned();
        drop(jr);
        let old_name = old_part_name(&target, &tag);
        // Cut between the two renames, then the user removed the source.
        std::fs::rename(&target, &old_name).unwrap();
        std::fs::remove_file(&source).unwrap();
        let t = Arc::new(tracker());
        let e = resume(&journal, t.clone()).expect_err("the displaced original is left and reported");
        assert_eq!(e.downcast_ref::<SkippedFiles>().map(|s| s.left), Some(1), "{e}");
        assert!(!target.exists());
        assert_eq!(std::fs::read(&old_name).unwrap(), b"old", "the displaced original is kept");
        assert_eq!(*t.undo_limited.lock().unwrap(), Some(UndoLimit::UnverifiedDestination));
        assert!(journal.exists(), "the journal stays for a later resume or discard");
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C.1: cancelling a resume while the displaced original is at its temporary name
    /// keeps the journal (and the original) instead of closing it and stranding the original.
    #[test]
    fn sf027c1_cancel_resume_keeps_displaced_original() {
        let b = base("sf027c1-cancel-old");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let source = src.join("a.txt");
        let target = dst.join("a.txt");
        std::fs::write(&source, b"new").unwrap();
        std::fs::write(&target, b"old").unwrap();
        set_journal_dir(b.join("journal"));
        let mut p = plan(std::slice::from_ref(&source), &dst, false);
        p.resolve(&[Resolve::Replace]);
        let jr = journal_start(Transfer::Copy, false, Verify::Off, std::slice::from_ref(&source), &dst, &p).expect("journal");
        let journal = jr.path.clone();
        let tag = journal.file_stem().unwrap().to_string_lossy().into_owned();
        drop(jr);
        let old_name = old_part_name(&target, &tag);
        std::fs::rename(&target, &old_name).unwrap();
        let t = Arc::new(tracker());
        let _hook = PrepHook;
        for round in 0..2 {
            t.cancel.store(false, Ordering::Relaxed);
            *t.undo_limited.lock().unwrap() = None;
            {
                let t_hook = t.clone();
                AFTER_PREP.with(|h| *h.borrow_mut() = Some(Box::new(move || t_hook.cancel.store(true, Ordering::Relaxed))));
            }
            let e = resume(&journal, t.clone()).expect_err("the displaced original keeps the journal");
            assert_eq!(e.downcast_ref::<SkippedFiles>().map(|s| s.left), Some(1), "round {round}: {e}");
            assert!(!target.exists());
            assert_eq!(std::fs::read(&old_name).unwrap(), b"old");
            assert_eq!(*t.undo_limited.lock().unwrap(), Some(UndoLimit::UnverifiedDestination));
            assert!(journal.exists(), "the journal stays for a later resume");
        }
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C.1: cancelling the workers of a resume whose replace job still has its original
    /// at the temporary name counts the job as left, so the caller keeps the journal.
    #[test]
    fn sf027c1_cancel_during_resume_keeps_displaced_original() {
        let b = base("sf027c1-cancel-run-old");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let source = src.join("a.txt");
        let target = dst.join("a.txt");
        std::fs::write(&source, b"new").unwrap();
        std::fs::write(&target, b"old").unwrap();
        set_journal_dir(b.join("journal"));
        let mut p = plan(std::slice::from_ref(&source), &dst, false);
        p.resolve(&[Resolve::Replace]);
        let jr = journal_start(Transfer::Copy, false, Verify::Off, std::slice::from_ref(&source), &dst, &p).expect("journal");
        let journal = jr.path.clone();
        let tag = journal.file_stem().unwrap().to_string_lossy().into_owned();
        let old_name = old_part_name(&target, &tag);
        std::fs::rename(&target, &old_name).unwrap();
        p.jobs[0].resumed = true;
        let t = tracker();
        t.cancel.store(true, Ordering::Relaxed);
        let out = run_jobs_prior(p, &t, 1, Some((&jr, None)), Vec::new(), Vec::new(), Vec::new());
        assert!(out.cancelled);
        assert_eq!(out.unverified, 1, "the stranded original's job is counted as left");
        assert_eq!(out.skipped, vec![source.clone()]);
        assert_eq!(*t.undo_limited.lock().unwrap(), Some(UndoLimit::UnverifiedDestination));
        assert_eq!(std::fs::read(&old_name).unwrap(), b"old");
        assert!(!target.exists());
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C.1: cancelling a resumed replace copy keeps its temporary when the original is
    /// already displaced and the destination is empty; without a displaced original the partial
    /// temporary is still removed.
    #[test]
    fn sf027c1_cancel_partial_replace_keeps_temporary_when_original_displaced() {
        let b = base("sf027c1-cancel-tmp");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let source = src.join("a.bin");
        let target = dst.join("a.bin");
        let content = vec![7u8; 1 << 20];
        std::fs::write(&source, &content).unwrap();
        let t = tracker();
        t.cancel.store(true, Ordering::Relaxed);
        let p = plan(std::slice::from_ref(&source), &dst, false);
        let mut j = p.jobs.into_iter().next().expect("a job");
        j.replace = true;
        j.resume = true;
        let run = Run {
            tracker: &t,
            tag: "t".into(),
            restartable: true,
            total: 1,
            done: AtomicU64::new(0),
            cancel: AtomicI32::new(0),
            clock: Mutex::new((Instant::now(), 0)),
            report_epoch: Instant::now() - Duration::from_secs(1),
            last_report_ms: AtomicU64::new(0),
        };
        let tmp = part_name(&target, "t");
        std::fs::write(&tmp, b"partial").unwrap();
        let tmp_id = fileid::proof_of_path(&tmp).expect("identity of the temporary");
        j.started_id = Some(tmp_id);
        let old_name = old_part_name(&target, "t");
        std::fs::write(&old_name, b"old").unwrap();
        let r = copy_or_resume(&j, &tmp, &run, None);
        assert!(matches!(r, Err(JobFail::Shell(_))), "the copy was cancelled");
        assert!(tmp.exists(), "the temporary is kept while the original is displaced");
        assert_eq!(std::fs::read(&old_name).unwrap(), b"old");
        // Without a displaced original the cancelled partial temporary is removed.
        std::fs::remove_file(&old_name).unwrap();
        let r = copy_or_resume(&j, &tmp, &run, None);
        assert!(matches!(r, Err(JobFail::Shell(_))), "the copy was cancelled");
        assert!(!tmp.exists(), "the partial temporary is removed when no original is displaced");
        // A fresh (not resumed) small replace copy cancelled with a displaced original keeps
        // its temporary too.
        std::fs::write(&old_name, b"old").unwrap();
        j.resume = false;
        j.started_id = None;
        let r = copy_or_resume(&j, &tmp, &run, None);
        assert!(matches!(r, Err(JobFail::Shell(_))), "the copy was cancelled");
        assert!(tmp.exists(), "the fresh temporary is kept while the original is displaced");
        assert_eq!(std::fs::read(&old_name).unwrap(), b"old");
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C.1: cancelling before the resume creates its folders still counts a replace job
    /// whose original was already moved aside, so the caller keeps the journal.
    #[test]
    fn sf027c1_cancel_before_resume_folders_keeps_displaced_original() {
        let b = base("sf027c1-cancel-dirs-old");
        let src = b.join("src");
        let folder = src.join("folder");
        let dst = b.join("dst");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(folder.join("x.bin"), b"x").unwrap();
        let source = src.join("a.txt");
        let target = dst.join("a.txt");
        std::fs::write(&source, b"new").unwrap();
        std::fs::write(&target, b"old").unwrap();
        set_journal_dir(b.join("journal"));
        let mut p = plan(&[folder.clone(), source.clone()], &dst, false);
        p.resolve(&[Resolve::Replace]);
        let jr = journal_start(Transfer::Copy, false, Verify::Off, &[folder, source.clone()], &dst, &p).expect("journal");
        let journal = jr.path.clone();
        let tag = journal.file_stem().unwrap().to_string_lossy().into_owned();
        let old_name = old_part_name(&target, &tag);
        std::fs::rename(&target, &old_name).unwrap();
        assert!(!p.dirs.is_empty(), "the folder copy has destination folders to make");
        for j in &mut p.jobs {
            j.resumed = true;
        }
        let t = tracker();
        t.cancel.store(true, Ordering::Relaxed);
        let out = run_jobs_prior(p, &t, 1, Some((&jr, None)), Vec::new(), Vec::new(), Vec::new());
        assert!(out.cancelled);
        assert_eq!(out.unverified, 1, "the stranded original's job is counted as left");
        assert_eq!(out.skipped, vec![source]);
        assert_eq!(*t.undo_limited.lock().unwrap(), Some(UndoLimit::UnverifiedDestination));
        assert_eq!(std::fs::read(&old_name).unwrap(), b"old");
        assert!(!target.exists());
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C.1: a legacy journal keeps the displaced original and its journal when a replace
    /// rename's source vanished, with the legacy Undo warning.
    #[test]
    fn sf027c1_legacy_resume_keeps_original_when_rename_source_vanished() {
        let b = base("sf027c1-legacy-rename-old-vanished");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let source = src.join("a.txt");
        let target = dst.join("a.txt");
        std::fs::write(&source, b"new").unwrap();
        std::fs::write(&target, b"old").unwrap();
        set_journal_dir(b.join("journal"));
        let mut p = plan(std::slice::from_ref(&source), &dst, true);
        p.resolve(&[Resolve::Replace]);
        let jr = journal_start(Transfer::Move, true, Verify::Off, std::slice::from_ref(&source), &dst, &p).expect("journal");
        let old = jr.path.clone();
        drop(jr);
        let journal = old.with_extension("jrn3");
        let _ = std::fs::remove_file(&journal);
        std::fs::rename(&old, &journal).unwrap();
        let tag = journal.file_stem().unwrap().to_string_lossy().into_owned();
        let old_name = old_part_name(&target, &tag);
        std::fs::rename(&target, &old_name).unwrap();
        std::fs::remove_file(&source).unwrap();
        let t = Arc::new(tracker());
        let e = resume(&journal, t.clone()).expect_err("the displaced original is left and reported");
        assert_eq!(e.downcast_ref::<SkippedFiles>().map(|s| s.left), Some(1), "{e}");
        assert!(!target.exists());
        assert_eq!(std::fs::read(&old_name).unwrap(), b"old", "the displaced original is kept");
        assert_eq!(*t.undo_limited.lock().unwrap(), Some(UndoLimit::LegacyJournal));
        assert!(journal.exists(), "the journal stays for a later resume");
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C.1: a displaced original is still recognized when something foreign took the
    /// destination: cancelling the resume keeps the journal and leaves the foreign file alone.
    #[test]
    fn sf027c1_cancel_resume_keeps_displaced_original_when_destination_is_foreign() {
        let b = base("sf027c1-cancel-old-foreign");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        let source = src.join("a.txt");
        let target = dst.join("a.txt");
        std::fs::write(&source, b"new").unwrap();
        std::fs::write(&target, b"old").unwrap();
        set_journal_dir(b.join("journal"));
        let mut p = plan(std::slice::from_ref(&source), &dst, false);
        p.resolve(&[Resolve::Replace]);
        let jr = journal_start(Transfer::Copy, false, Verify::Off, std::slice::from_ref(&source), &dst, &p).expect("journal");
        let journal = jr.path.clone();
        let tag = journal.file_stem().unwrap().to_string_lossy().into_owned();
        let old_name = old_part_name(&target, &tag);
        std::fs::rename(&target, &old_name).unwrap();
        std::fs::write(&target, b"foreign").unwrap();
        p.jobs[0].resumed = true;
        let t = tracker();
        t.cancel.store(true, Ordering::Relaxed);
        let out = run_jobs_prior(p, &t, 1, Some((&jr, None)), Vec::new(), Vec::new(), Vec::new());
        assert!(out.cancelled);
        assert_eq!(out.unverified, 1, "the displaced original's job is counted as left");
        assert_eq!(out.skipped, vec![source.clone()]);
        assert_eq!(std::fs::read(&target).unwrap(), b"foreign", "the foreign destination is untouched");
        assert_eq!(std::fs::read(&old_name).unwrap(), b"old");
        assert_eq!(*t.undo_limited.lock().unwrap(), Some(UndoLimit::UnverifiedDestination));
        let _ = std::fs::remove_dir_all(&b);
    }

    fn undo_job(src: &str, dst: &str, undo: bool, replace: bool) -> Job {
        Job {
            src: PathBuf::from(src),
            dst: PathBuf::from(dst),
            size: 1,
            op: Op::Copy,
            replace,
            resume: false,
            undo,
            src_id: None,
            planned_dst_id: None,
            started_id: None,
            undo_skipped: false,
            resumed: false,
        }
    }

    /// SF-027-D+E: undo collection walks only each entry's ancestors, so nested roots and
    /// many roots keep the documented order: prior undo items, then one item per root in plan
    /// order (proven root as a tree, folder entries, finished job entries in job order, prior
    /// finished destinations), then jobs with their own undo pair in job order.
    #[test]
    fn sf027de_collect_undo_nested_roots_keep_order() {
        let id = |index: u64, created: u64| FileId { volume: 7, index, created };
        let mut p = Plan::default();
        let outer_dst = PathBuf::from(r"C:\d\outer");
        let inner_dst = PathBuf::from(r"C:\d\outer\inner");
        p.undo_dirs.push((PathBuf::from(r"C:\s\outer"), outer_dst.clone()));
        p.undo_dirs.push((PathBuf::from(r"C:\s\inner"), inner_dst.clone()));
        p.dir_ids.insert(outer_dst.clone(), id(1, 10));
        p.dir_ids.insert(inner_dst.clone(), id(2, 10));
        p.dir_ids.insert(outer_dst.join("sub"), id(3, 10));
        p.dir_ids.insert(PathBuf::from(r"C:\d\elsewhere"), id(9, 10));
        p.jobs.push(undo_job(r"C:\s\outer\a.txt", r"C:\d\outer\a.txt", false, false));
        p.jobs.push(undo_job(r"C:\s\inner\b.txt", r"C:\d\outer\inner\b.txt", false, false));
        p.jobs.push(undo_job(r"C:\s\outer\c.txt", r"C:\d\outer\c.txt", false, false));
        p.jobs.push(undo_job(r"C:\s\outer\d.txt", r"C:\d\outer\d.txt", true, true));
        let prior_undo = vec![UndoItem::plain(PathBuf::from(r"C:\s\p"), PathBuf::from(r"C:\d\p"), Some(id(50, 1)), false)];
        // sorted by job index, sparse (job 2 was not finished)
        let done = vec![(0, Some(id(11, 20))), (1, Some(id(12, 20))), (3, Some(id(13, 20)))];
        let prior_done_ids = vec![
            (PathBuf::from(r"C:\s\outer\old.txt"), outer_dst.join("old.txt"), id(14, 30)),
            (PathBuf::from(r"C:\s\inner\old.txt"), inner_dst.join("old.txt"), id(15, 30)),
        ];
        let undo = collect_undo(&p, &done, prior_undo, &prior_done_ids);
        assert_eq!(undo.len(), 4, "prior item, two root items, one job undo pair");
        assert_eq!(undo[0].dst, PathBuf::from(r"C:\d\p"));

        let outer = undo[1].tree.as_ref().expect("outer root tree");
        assert_eq!(undo[1].src, PathBuf::from(r"C:\s\outer"));
        assert_eq!(undo[1].dst, outer_dst);
        assert_eq!(undo[1].proof, Some(id(1, 10)));
        assert!(undo[1].is_dir && !undo[1].replace);
        assert_eq!(outer.root, outer_dst);
        assert_eq!(outer.root_id, id(1, 10));
        // folder entries come from the identity map (unordered); the root itself is not an entry
        let mut dirs: Vec<(PathBuf, FileId)> = outer
            .entries
            .iter()
            .filter(|e| e.is_dir)
            .map(|e| (e.rel.clone(), e.id))
            .collect();
        dirs.sort();
        assert_eq!(dirs, vec![(PathBuf::from("inner"), id(2, 10)), (PathBuf::from("sub"), id(3, 10))]);
        let files: Vec<&TreeEntry> = outer.entries.iter().filter(|e| !e.is_dir).collect();
        assert_eq!(
            files.iter().map(|e| (e.rel.clone(), e.id)).collect::<Vec<_>>(),
            vec![
                (PathBuf::from(r"a.txt"), id(11, 20)),
                (PathBuf::from(r"inner\b.txt"), id(12, 20)),
                (PathBuf::from(r"d.txt"), id(13, 20)),
                (PathBuf::from(r"old.txt"), id(14, 30)),
                (PathBuf::from(r"inner\old.txt"), id(15, 30)),
            ]
        );

        let inner = undo[2].tree.as_ref().expect("nested root tree");
        assert_eq!(inner.root_id, id(2, 10));
        assert!(inner.entries.iter().all(|e| !e.is_dir));
        assert_eq!(
            inner.entries,
            vec![
                TreeEntry { rel: PathBuf::from("b.txt"), id: id(12, 20), is_dir: false },
                TreeEntry { rel: PathBuf::from("old.txt"), id: id(15, 30), is_dir: false },
            ]
        );

        assert_eq!(undo[3].dst, PathBuf::from(r"C:\d\outer\d.txt"));
        assert_eq!(undo[3].proof, Some(id(13, 20)));
        assert!(undo[3].replace && undo[3].tree.is_none());
    }

    /// SF-027-D+E: a root without its own recorded identity still offers only proven files:
    /// a subfolder identity alone proves nothing, unfinished jobs are left out, and a job
    /// with its own undo pair is recorded even without a proof (as before).
    #[test]
    fn sf027de_collect_undo_unproven_root_keeps_only_proven_files() {
        let id = |index: u64| FileId { volume: 7, index, created: 10 };
        let mut p = Plan::default();
        p.undo_dirs.push((PathBuf::from(r"C:\s\u"), PathBuf::from(r"C:\d\u")));
        p.dir_ids.insert(PathBuf::from(r"C:\d\u\sub"), id(2));
        p.jobs.push(undo_job(r"C:\s\u\a.txt", r"C:\d\u\a.txt", false, false));
        p.jobs.push(undo_job(r"C:\s\u\b.txt", r"C:\d\u\b.txt", true, false));
        p.jobs.push(undo_job(r"C:\s\u\c.txt", r"C:\d\u\c.txt", true, true));
        p.jobs.push(undo_job(r"C:\s\u\d.txt", r"C:\d\u\d.txt", true, false));
        // sparse and sorted: job 3 unfinished; job 1 finished without a proof
        let done = vec![(0, Some(id(10))), (1, None), (2, Some(id(11)))];
        let prior_done_ids = vec![(PathBuf::from(r"C:\s\u\e.txt"), PathBuf::from(r"C:\d\u\e.txt"), id(12))];
        let undo = collect_undo(&p, &done, Vec::new(), &prior_done_ids);
        let plain: Vec<(PathBuf, Option<FileId>, bool)> = undo
            .iter()
            .map(|it| (it.dst.clone(), it.proof, it.replace))
            .collect();
        assert_eq!(
            plain,
            vec![
                (PathBuf::from(r"C:\d\u\a.txt"), Some(id(10)), false),
                (PathBuf::from(r"C:\d\u\c.txt"), Some(id(11)), false),
                (PathBuf::from(r"C:\d\u\e.txt"), Some(id(12)), false),
                (PathBuf::from(r"C:\d\u\b.txt"), None, false),
                (PathBuf::from(r"C:\d\u\c.txt"), Some(id(11)), true),
            ]
        );
        assert!(undo.iter().all(|it| it.tree.is_none() && !it.is_dir));
    }
}
