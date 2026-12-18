//! A long-lived single-threaded-apartment "shell thread" with a message pump and a hidden
//! owner window. Context menus, property sheets and other modeless shell UI must live on a
//! thread that keeps pumping messages — and must never be the UI thread, so a slow shell
//! extension can't freeze rustyfiles.

use std::collections::VecDeque;
use std::sync::{Arc, OnceLock};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, MSG, PostMessageW, PostQuitMessage,
    RegisterClassW, TranslateMessage, WINDOW_EX_STYLE, WM_APP, WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows::core::w;

type JobFn = Box<dyn FnOnce(HWND) + Send>;

/// A queued shell job with how long it may take before it counts as hung (SF-028: a context menu for thousands
/// of items is one long job, not a stuck extension).
struct Job {
    f: JobFn,
    limit: Duration,
}

/// SF-013: a shell job that has run longer than this is presumed stuck inside a third-party extension. The next
/// job that is not tied to a menu session then goes to a fresh shell thread, so one hung extension can no longer
/// stop every later menu, icon and property sheet for the rest of the session.
const SHELL_JOB_LIMIT: Duration = Duration::from_secs(5);

/// SF-013: the hard ceiling on shell STA threads, including the one in use. A thread stuck in a third-party
/// extension cannot be stopped without `TerminateThread` (which corrupts the process), so it stays alive; the
/// ceiling is what keeps extension after extension from adding apartments, hidden windows and COM objects without
/// end. Recovered threads are reused, so the usual count stays at one or two.
const MAX_SHELL_THREADS: usize = 6;

/// SF-013: how many recovered, idle retired threads are kept ready for the next hang. Older ones are shut down
/// properly (their window destroyed, OLE uninitialised) instead of piling up.
const IDLE_SPARES: usize = 2;

struct ShellThread {
    id: ThreadId,
    hwnd: isize,
    queue: Mutex<VecDeque<Job>>,
    /// How many jobs are running now, when the outermost one began and how long it may take before it counts as
    /// hung. A job that is still here past its own limit is the one that hung the thread.
    running: Mutex<Running>,
}

struct Running {
    count: usize,
    started: Option<Instant>,
    limit: Duration,
}

impl ShellThread {
    fn enter(&self, limit: Duration) {
        let mut r = self.running.lock();
        if r.count == 0 {
            r.started = Some(Instant::now());
            r.limit = limit;
        }
        r.count += 1;
    }

    fn leave(&self) {
        let mut r = self.running.lock();
        r.count = r.count.saturating_sub(1);
        if r.count == 0 {
            r.started = None;
        }
    }

    fn hung(&self, now: Instant) -> bool {
        let r = self.running.lock();
        r.started.is_some_and(|start| now.saturating_duration_since(start) >= r.limit)
    }

    fn idle(&self) -> bool {
        self.running.lock().count == 0
    }

    /// When the job running on this thread began (`None`: idle) and how long that job may take by its own limit.
    fn busy(&self) -> (Option<Instant>, Duration) {
        let r = self.running.lock();
        (r.started, r.limit)
    }
}

/// The live shell threads: the one new jobs use, plus the ones left behind by a hung job. Kept together so a
/// thread that recovers from the hang can be used again and the count never grows without a bound.
#[derive(Default)]
struct ShellPool {
    current: Option<Arc<ShellThread>>,
    retired: Vec<Arc<ShellThread>>,
}

thread_local! {
    /// Set on the shell thread itself, so a [`call`] made from a job running there runs in place instead of waiting for itself.
    static ON_SHELL_THREAD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Set on the Recycle Bin's own STA thread, so [`call_recycle`] made from a job running there runs in place (SF-031-A).
    static ON_RECYCLE_THREAD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The shell pool. It is replaceable on purpose (SF-013): a job that never returns takes its thread with it, and
/// the next job gets one of its own rather than waiting behind it for ever.
static POOL: OnceLock<Mutex<ShellPool>> = OnceLock::new();
/// SF-013: menu session id → the thread that built it. `IContextMenu`, its HMENU and the thread-local session
/// table belong to that thread; a command for the session must be posted there even if the pool has moved on.
static SESSION_THREADS: OnceLock<Mutex<std::collections::HashMap<u64, ThreadId>>> = OnceLock::new();
/// The thread of [`run_drag`]: a second one of the same kind, for drags only.
static DRAG_THREAD: OnceLock<ShellThread> = OnceLock::new();
/// The thread of [`run_preview`]: a dedicated STA for `preview_host` (preview handlers and MFPlay).
static PREVIEW_THREAD: OnceLock<ShellThread> = OnceLock::new();
/// The thread of [`run_clipboard`]: copy, cut and paste only (SF-029-C, issue 2712).
static CLIPBOARD_THREAD: OnceLock<ShellThread> = OnceLock::new();
/// The threads of [`run_menu`]: context menus' own STA, where their sessions live. The last one is the one in use; the ones before
/// it got stuck in a job and were left behind (they still finish their own queue if their job ever returns).
static MENU_THREADS: Mutex<Vec<&'static ShellThread>> = Mutex::new(Vec::new());
/// The threads of [`call_recycle`]: the Recycle Bin's own STA. A long listing or deletion of a huge bin (SF-031-A) must not hold
/// the shared shell thread that menus, icons and property sheets wait on.
static RECYCLE_THREADS: Mutex<Vec<&'static ShellThread>> = Mutex::new(Vec::new());
/// How long a Recycle Bin job (listing, deleting) may keep its thread before the next one starts a fresh thread.
const RECYCLE_JOB_LIMIT: Duration = Duration::from_secs(600);
/// A menu thread busy with one job for longer than this is taken as stuck: the next menu job gets a new thread.
/// (SF-028: a job given its own longer limit through [`run_menu_for`] is judged by that limit instead.)
const MENU_STUCK_AFTER: Duration = Duration::from_secs(3);
pub(crate) const WM_RUN: u32 = WM_APP + 1;
pub(crate) const WM_STOP: u32 = WM_APP + 2;

thread_local! {
    /// Window-message hook installed while a context menu is open (IContextMenu2/3 forwarding).
    pub(crate) static MENU_HOOK: std::cell::RefCell<Option<Box<dyn Fn(u32, WPARAM, LPARAM) -> Option<LRESULT>>>> =
        const { std::cell::RefCell::new(None) };
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_RUN {
        drain(hwnd);
        return LRESULT(0);
    }
    if msg == WM_STOP {
        // SF-013: a recovered retired thread is shut down the proper way: its window goes, the loop ends and
        // OLE is uninitialised by the thread itself. Never `TerminateThread`.
        unsafe {
            let _ = DestroyWindow(hwnd);
            PostQuitMessage(0);
        }
        return LRESULT(0);
    }
    let hooked = MENU_HOOK.with(|h| h.borrow().as_ref().and_then(|f| f(msg, wp, lp)));
    if let Some(r) = hooked {
        return r;
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

fn drain(hwnd: HWND) {
    // (all STA threads share this window procedure: the window says whose queue it is. The shell pool holds the
    // live and retired threads, so a job still queued on an old thread is taken when that thread recovers.)
    let target = hwnd.0 as isize;
    if let Some(p) = POOL.get() {
        // (the lock is released before any job runs: a job may take long, and no other thread must wait for it)
        let t = {
            let p = p.lock();
            p.current
                .as_ref()
                .filter(|t| t.hwnd == target)
                .or_else(|| p.retired.iter().find(|t| t.hwnd == target))
                .cloned()
        };
        if let Some(t) = t {
            drain_one(&t, hwnd);
            return;
        }
    }
    if let Some(t) = [DRAG_THREAD.get(), PREVIEW_THREAD.get(), CLIPBOARD_THREAD.get()].into_iter().flatten().find(|t| t.hwnd == target) {
        drain_one(t, hwnd);
        return;
    }
    let menu = MENU_THREADS.lock().iter().copied().find(|t| t.hwnd == target);
    if let Some(t) = menu {
        drain_one(t, hwnd);
        return;
    }
    let recycle = RECYCLE_THREADS.lock().iter().copied().find(|t| t.hwnd == target);
    if let Some(t) = recycle {
        drain_one(t, hwnd);
    }
}

fn drain_one(t: &ShellThread, hwnd: HWND) {
    loop {
        let job = t.queue.lock().pop_front();
        match job {
            Some(j) => {
                t.enter(j.limit);
                (j.f)(hwnd);
                t.leave();
            }
            None => break,
        }
    }
}

fn start(name: &str, shell_thread: bool, recycle_thread: bool) -> ShellThread {
    let (tx, rx) = std::sync::mpsc::channel::<(isize, ThreadId)>();
    std::thread::Builder::new()
        .name(name.into())
        .spawn(move || unsafe {
            ON_SHELL_THREAD.with(|c| c.set(shell_thread));
            ON_RECYCLE_THREAD.with(|c| c.set(recycle_thread));
            let _ = OleInitialize(None);
            let id = std::thread::current().id();
            let hinst = GetModuleHandleW(None).unwrap_or_default();
            let class = w!("rustyfiles.ShellOwner");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: hinst.into(),
                lpszClassName: class,
                ..Default::default()
            };
            RegisterClassW(&wc);
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class,
                w!(""),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(hinst.into()),
                None,
            )
            .unwrap_or_default();
            let _ = tx.send((hwnd.0 as isize, id));
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            // SF-013: the thread uninitialises the apartment it made, on its own thread.
            OleUninitialize();
        })
        .expect("spawn shell thread");
    let (hwnd, id) = rx.recv().unwrap_or((0, std::thread::current().id()));
    ShellThread { id, hwnd, queue: Mutex::new(VecDeque::new()), running: Mutex::new(Running { count: 0, started: None, limit: SHELL_JOB_LIMIT }) }
}

fn session_threads() -> &'static Mutex<std::collections::HashMap<u64, ThreadId>> {
    SESSION_THREADS.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// SF-013: records that menu session `session` was built by the calling shell thread. Called by
/// `rf_win::ctxmenu` as the session is kept; a thread that is not a shell STA is not recorded (there is no
/// apartment or menu table to return to).
pub(crate) fn session_bind(session: u64) {
    if !ON_SHELL_THREAD.with(|c| c.get()) {
        return;
    }
    session_threads().lock().insert(session, std::thread::current().id());
}

/// SF-013: the session is over (invoked or released); its thread entry is dropped.
pub(crate) fn session_forget(session: u64) {
    session_threads().lock().remove(&session);
}

fn stop_thread(t: &ShellThread) {
    unsafe {
        let _ = PostMessageW(Some(HWND(t.hwnd as *mut _)), WM_STOP, WPARAM(0), LPARAM(0));
    }
}

/// Keeps the pool bounded: retired threads that have recovered and have no live menu session are shut down
/// beyond the [`IDLE_SPARES`] newest. A thread still inside a hung extension is always kept (it cannot be
/// stopped safely) but counts against [`MAX_SHELL_THREADS`].
fn prune(p: &mut ShellPool) {
    let bound: std::collections::HashSet<ThreadId> = session_threads().lock().values().copied().collect();
    let mut idle_kept = 0usize;
    let mut keep = Vec::with_capacity(p.retired.len());
    for t in p.retired.drain(..).rev() {
        let free = t.idle() && !bound.contains(&t.id);
        if free && idle_kept >= IDLE_SPARES {
            log::info!("shutting down an idle spare shell thread (SF-013)");
            stop_thread(&t);
        } else {
            if free {
                idle_kept += 1;
            }
            keep.push(t);
        }
    }
    keep.reverse();
    p.retired = keep;
}

/// Runs `f` on the shell STA thread. `f` receives the hidden owner window.
///
/// A shell thread whose current job has been running for [`SHELL_JOB_LIMIT`] is presumed hung in an extension:
/// this job goes to a new thread instead. The old thread is left alone (the job still runs to its end there if
/// the extension ever returns) and is reused once it recovers. The number of such threads is capped, so repeated
/// hangs cannot grow the process's apartments and windows without end.
pub fn run(f: impl FnOnce(HWND) + Send + 'static) {
    run_with_limit(Box::new(f), SHELL_JOB_LIMIT);
}

/// SF-028: like [`run`], but a job that is expected to take up to `limit` is not presumed hung before
/// then. A context menu for thousands of items is built by the shell in one long `QueryContextMenu`
/// call (about 2 ms per item: ~14 s for 7 000 archives), which is slow work, not a hung extension.
pub fn run_for(limit: Duration, f: impl FnOnce(HWND) + Send + 'static) {
    run_with_limit(Box::new(f), limit);
}

fn run_with_limit(job: JobFn, limit: Duration) {
    let job = Job { f: job, limit };
    let pool = POOL.get_or_init(|| Mutex::new(ShellPool::default()));
    let mut p = pool.lock();
    prune(&mut p);
    let now = Instant::now();

    // the current thread is healthy (or busy but not yet hung): use it
    if let Some(t) = p.current.as_ref().filter(|t| !t.hung(now)) {
        post(t, job);
        return;
    }

    // the current thread is hung or absent: a retired thread that recovered (or is merely busy) can take over
    if let Some(ix) = p.retired.iter().position(|t| !t.hung(now)) {
        let revived = p.retired.remove(ix);
        if let Some(old) = p.current.replace(revived.clone()) {
            p.retired.push(old);
        }
        log::info!("reusing a recovered shell thread (SF-013)");
        post(&revived, job);
        return;
    }

    if p.current.is_none() {
        let fresh = Arc::new(start("rf-shell-sta", true, false));
        p.current = Some(fresh.clone());
        post(&fresh, job);
        return;
    }

    if p.retired.len() + 1 < MAX_SHELL_THREADS {
        // the current thread is stuck: leave it as a retired one, carry what it has not reached yet to the new one
        let old = p.current.take().expect("current checked above");
        log::warn!("shell thread has run a job for over {limit:?}: starting a new one (SF-013)");
        let fresh = Arc::new(start("rf-shell-sta", true, false));
        fresh.queue.lock().extend(std::mem::take(&mut *old.queue.lock()));
        p.retired.push(old);
        p.current = Some(fresh.clone());
        post(&fresh, job);
    } else {
        // Every thread is stuck inside a third-party extension. Spawning another one would add an apartment and a
        // hidden window that could never be reclaimed; drop this job instead (its caller's own wait reports the
        // failure). This needs MAX_SHELL_THREADS distinct extensions hanging at the same time.
        log::warn!("all {MAX_SHELL_THREADS} shell threads are stuck (SF-013): dropping this shell job");
    }
}

/// SF-013: runs `f` on the shell thread that built menu session `session`, never on a newer one. `IContextMenu`
/// and the session table live on the building thread; after a hang the pool's current thread is another one, but
/// the command still belongs to the old thread.
pub fn run_session(session: u64, f: impl FnOnce(HWND) + Send + 'static) {
    let id = session_threads().lock().get(&session).copied();
    let pool = POOL.get_or_init(|| Mutex::new(ShellPool::default()));
    let target = {
        let p = pool.lock();
        id.and_then(|id| {
            p.current
                .as_ref()
                .filter(|t| t.id == id)
                .cloned()
                .or_else(|| p.retired.iter().find(|t| t.id == id).cloned())
        })
    };
    match target {
        Some(t) => post(&t, Job { f: Box::new(f), limit: SHELL_JOB_LIMIT }),
        // (SF-029-C: menu sessions live on the menu threads, which are not in the shell pool)
        None => match id.and_then(|id| MENU_THREADS.lock().iter().copied().find(|t| t.id == id)) {
            Some(t) => post(t, Job { f: Box::new(f), limit: SHELL_JOB_LIMIT }),
            None => log::warn!("menu session {session} has no live shell thread (SF-013): the command was not sent"),
        },
    }
}

/// Runs `f` on the drag thread: a thread like the shell thread (OLE, a message pump, a hidden owner window that `f` receives) that
/// does nothing but drags out of our windows.
///
/// WHY: a drag used to be one more job in the shell thread's queue, behind whatever that thread was doing: building a context menu,
/// reading a file's properties for a column (a slow handler may take seconds), a preview. While it waited the press had already
/// selected the item and nothing else happened, and when its turn came the button was often up again, so no drag began at all
/// (a Discord report, 2026-11-24: "I cannot drag an item out of the app to another app. It only gets highlighted"). A drag is a
/// gesture the hand is in the middle of: it must begin at once, whatever else the shell is asked.
pub fn run_drag(f: impl FnOnce(HWND) + Send + 'static) {
    post(DRAG_THREAD.get_or_init(|| start("rf-drag-sta", false, false)), Job { f: Box::new(f), limit: SHELL_JOB_LIMIT });
}

/// Runs `f` on the preview STA thread: a dedicated OLE STA thread with its own message pump for
/// `preview_host` (Windows preview handlers and Media Foundation playback).
///
/// WHY (issue 471): `preview_host`'s popup window is owned by the app's UI window. Sharing
/// `rf-shell-sta` meant any slow shell job (context menus, property handlers) stalled the preview
/// window's message pump while Windows synchronously sent cross-thread activation/Z-order messages
/// from the UI window to its owned popup — and conversely a slow preview handler blocked unrelated
/// shell work.
pub fn run_preview(f: impl FnOnce(HWND) + Send + 'static) {
    post(PREVIEW_THREAD.get_or_init(|| start("rf-preview-sta", false, false)), Job { f: Box::new(f), limit: SHELL_JOB_LIMIT });
}

/// Runs `f` on the clipboard thread: a thread like the shell thread (OLE, a message pump, a hidden owner window that `f` receives,
/// which owns what is put on the clipboard) for copy, cut and paste only.
///
/// WHY (SF-029-C, issue 2712): the clipboard's jobs queued on the shared shell thread, so one call into another program that never
/// returned there (a slow property handler, a hung server) left Ctrl+C, Ctrl+X and Ctrl+V doing nothing for the rest of the
/// session, with nothing in the log. Drags, previews and menus have their own threads for the same reason.
pub fn run_clipboard(f: impl FnOnce(HWND) + Send + 'static) {
    post(CLIPBOARD_THREAD.get_or_init(|| start("rf-clipboard-sta", false, false)), Job { f: Box::new(f), limit: SHELL_JOB_LIMIT });
}

/// Runs `f` on a menu thread: a thread like the shell thread that builds and runs the context menus' shell parts (their sessions,
/// "Open with", the packaged apps' commands) and nothing else.
///
/// WHY (SF-029-C, issue 2115): the menu's job queued behind every other shell call (property columns of the Details view, a slow
/// handler), so "Open with" showed "Loading..." for up to a minute. A menu's sessions are kept per thread, so everything that
/// uses a session (build, fill, invoke) goes here together; a hung handler now holds the menus only, not the rest of the shell
/// work.
///
/// A handler that never returns held the menus for the rest of the session (issue 2713: the packaged "Ask M365 Copilot"
/// command's server never answered its activation, and every later menu stood at "Loading..."; a cancel of the call did not free
/// it). So a thread busy with one job for longer than [`MENU_STUCK_AFTER`] is left behind and the next job starts a new menu
/// thread.
pub fn run_menu(f: impl FnOnce(HWND) + Send + 'static) {
    post(menu_thread(), Job { f: Box::new(f), limit: MENU_STUCK_AFTER });
}

/// SF-028: like [`run_menu`], but a job that is expected to take up to `limit` (a context menu for thousands of items is built
/// by the shell in one long `QueryContextMenu` call) is not taken for stuck before that; its thread is kept for the next menu
/// job until then.
pub fn run_menu_for(limit: Duration, f: impl FnOnce(HWND) + Send + 'static) {
    post(menu_thread(), Job { f: Box::new(f), limit });
}

/// The menu thread the next menu job goes to: the last one, unless it is stuck (busy past the running job's limit, which is at
/// least [`MENU_STUCK_AFTER`]); then a menu thread left behind earlier that recovered, or a fresh one. The count is capped like
/// the shell pool's ([`MAX_SHELL_THREADS`]): past it the newest thread is reused and the job waits, rather than growing without
/// end.
fn menu_thread() -> &'static ShellThread {
    let mut threads = MENU_THREADS.lock();
    let now = Instant::now();
    if let Some(&t) = threads.last() {
        let (started, limit) = t.busy();
        if !is_stuck(started, now, limit.max(MENU_STUCK_AFTER)) {
            return t;
        }
        log::warn!("menus: the menu thread has been busy with one job; a new one takes the menus (SF-029-C)");
        if let Some(&free) = threads.iter().find(|t| {
            let (started, limit) = t.busy();
            !is_stuck(started, now, limit.max(MENU_STUCK_AFTER))
        }) {
            return free;
        }
        if threads.len() >= MAX_SHELL_THREADS {
            log::warn!("all {MAX_SHELL_THREADS} menu threads are busy (SF-029-C): reusing the newest");
            return t;
        }
    }
    let fresh: &'static ShellThread = Box::leak(Box::new(start("rf-menu-sta", true, false)));
    threads.push(fresh);
    fresh
}

/// The Recycle Bin thread the next job goes to: the last one, unless it has been busy past its job's limit; then one left behind
/// earlier that recovered, or a fresh one, up to [`MAX_SHELL_THREADS`]. A bin listing or deletion of tens of thousands of items can
/// take minutes (SF-031-A): it runs here so the shared shell thread (menus, icons, property sheets) stays free.
fn recycle_thread() -> &'static ShellThread {
    let mut threads = RECYCLE_THREADS.lock();
    let now = Instant::now();
    if let Some(&t) = threads.last() {
        let (started, running_limit) = t.busy();
        if !is_stuck(started, now, running_limit.max(SHELL_JOB_LIMIT)) {
            return t;
        }
        log::warn!("recycle: the bin thread has been busy with one job; a new one takes over (SF-031-A)");
        if let Some(&free) = threads.iter().find(|t| {
            let (started, running_limit) = t.busy();
            !is_stuck(started, now, running_limit.max(SHELL_JOB_LIMIT))
        }) {
            return free;
        }
        if threads.len() >= MAX_SHELL_THREADS {
            log::warn!("all {MAX_SHELL_THREADS} recycle threads are busy (SF-031-A): reusing the newest");
            return t;
        }
    }
    let fresh: &'static ShellThread = Box::leak(Box::new(start("rf-recycle-sta", false, true)));
    threads.push(fresh);
    fresh
}

/// Runs `f` on the Recycle Bin's STA thread (its own hidden owner window and message pump), with `limit` as the time the job may
/// take before the next recycle job starts a fresh thread instead of queueing behind it.
pub fn run_recycle_for(limit: Duration, f: impl FnOnce(HWND) + Send + 'static) {
    post(recycle_thread(), Job { f: Box::new(f), limit });
}

/// Like [`run_recycle_for`] with the bin work's own long limit.
pub fn run_recycle(f: impl FnOnce(HWND) + Send + 'static) {
    run_recycle_for(RECYCLE_JOB_LIMIT, f);
}

/// Whether the calling thread is a Recycle Bin job thread (a job running there must run nested bin work in place instead of
/// posting it to the same thread and waiting for itself — SF-031-A).
pub fn on_recycle_thread() -> bool {
    ON_RECYCLE_THREAD.with(|c| c.get())
}

/// Runs `f` on the Recycle Bin's STA thread and waits for its answer, at most `limit`. `None` when the thread did not get to it or
/// did not finish in that time (the job still runs to its end there; its answer is dropped). A call made from inside a recycle job
/// runs in place.
pub fn call_recycle<R: Send + 'static>(limit: Duration, f: impl FnOnce() -> R + Send + 'static) -> Option<R> {
    if ON_RECYCLE_THREAD.with(|c| c.get()) {
        return Some(f());
    }
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    run_recycle_for(
        limit,
        move |_| {
            let _ = tx.send(f());
        },
    );
    rx.recv_timeout(limit).ok()
}

/// Whether a thread that began its current job at `since` (`None`: idle) is stuck by `now`.
fn is_stuck(since: Option<Instant>, now: Instant, limit: Duration) -> bool {
    since.is_some_and(|s| now.saturating_duration_since(s) > limit)
}

fn post(t: &ShellThread, job: Job) {
    t.queue.lock().push_back(job);
    unsafe {
        let _ = PostMessageW(Some(HWND(t.hwnd as *mut _)), WM_RUN, WPARAM(0), LPARAM(0));
    }
}

/// Runs `f` on the shell thread and waits for its answer, at most `limit`. `None` when the thread did not get to it or did not
/// finish in that time (the job still runs to its end there; its answer is dropped).
///
/// For shell work that must not run on worker threads. A worker that calls the shell becomes a single-threaded apartment that never
/// pumps messages (`shell::ensure_com`), and the shell does not survive several of those asking at once: in the dock's first live
/// runs, with eight workers extracting icons at the same moment, the logos of packaged apps never arrived (two to seven of them,
/// never the same ones). Windows' wait-chain view showed the asking thread waiting for an apartment on a thread the shell had made
/// itself, which was blocked, and workers waiting for each other's apartments. Sending only the packaged apps' requests here did
/// not help (the very first one still hung while the workers were busy with files' icons); sending every shell request of the dock
/// here did: 25 of 25 icons in each of four runs, and no worker apartment left in the process. The limit is there so that no shell
/// answer, whatever its cause, can hold the caller for ever.
pub fn call<R: Send + 'static>(limit: std::time::Duration, f: impl FnOnce() -> R + Send + 'static) -> Option<R> {
    if ON_SHELL_THREAD.with(|c| c.get()) {
        return Some(f());
    }
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    run_with_limit(
        Box::new(move |_| {
            let _ = tx.send(f());
        }),
        limit,
    );
    rx.recv_timeout(limit).ok()
}

#[allow(dead_code)]
fn _unused(_: WINDOW_EX_STYLE) {}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    /// These tests share one shell thread and sometimes replace it on purpose: one at a time, so the timing each
    /// one checks is its own.
    static ONE_AT_A_TIME: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

    fn pool_size() -> usize {
        let p = super::POOL.get_or_init(|| parking_lot::Mutex::new(super::ShellPool::default())).lock();
        usize::from(p.current.is_some()) + p.retired.len()
    }

    /// A job that starts, reports its thread and then holds the thread for `hold`.
    fn hang(hold: std::time::Duration, limit: std::time::Duration) -> (std::sync::mpsc::Receiver<std::thread::ThreadId>, std::sync::mpsc::Receiver<std::thread::ThreadId>) {
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        super::run_with_limit(
            Box::new(move |_| {
                let _ = started_tx.send(std::thread::current().id());
                std::thread::sleep(hold);
                let _ = done_tx.send(std::thread::current().id());
            }),
            limit,
        );
        (started_rx, done_rx)
    }

    #[test]
    fn a_clipboard_job_does_not_wait_for_the_work_of_the_shell_thread() {
        let _one = ONE_AT_A_TIME.lock();
        // SF-029-C, issue 2712: a call that hangs on the shell thread left copy, cut and paste dead
        let (release, held) = std::sync::mpsc::channel::<()>();
        super::run(move |_| {
            let _ = held.recv_timeout(Duration::from_secs(30));
        });
        let (tx, rx) = std::sync::mpsc::channel();
        super::run_clipboard(move |owner| {
            let (mut kind, mut qualifier) = Default::default();
            let apartment = unsafe { windows::Win32::System::Com::CoGetApartmentType(&mut kind, &mut qualifier) }.map(|()| kind);
            let name = std::thread::current().name().map(str::to_string);
            let _ = tx.send((!owner.0.is_null(), apartment, name));
        });
        let (owner, apartment, name) = rx.recv_timeout(Duration::from_secs(5)).expect("the clipboard's job ran while the shell thread was held");
        assert!(owner, "it has an owner window of its own");
        use windows::Win32::System::Com::{APTTYPE_MAINSTA, APTTYPE_STA};
        let apartment = apartment.ok();
        assert!(apartment == Some(APTTYPE_STA) || apartment == Some(APTTYPE_MAINSTA), "{apartment:?}");
        assert_eq!(name.as_deref(), Some("rf-clipboard-sta"));
        let _ = release.send(());
    }

    #[test]
    fn a_menu_job_that_never_returns_does_not_hold_the_next_menus() {
        let _menus = ONE_AT_A_TIME.lock();
        // SF-029-C, issue 2713: one stuck handler left every later menu at "Loading..."
        let now = std::time::Instant::now();
        assert!(!super::is_stuck(None, now, super::MENU_STUCK_AFTER), "idle");
        assert!(!super::is_stuck(Some(now), now + Duration::from_secs(1), super::MENU_STUCK_AFTER), "a slow job is not stuck yet");
        assert!(super::is_stuck(Some(now), now + Duration::from_secs(4), super::MENU_STUCK_AFTER));
        // a job that blocks the menu thread well past the limit, then a menu job: it still runs
        let (release, held) = std::sync::mpsc::channel::<()>();
        super::run_menu(move |_| {
            let _ = held.recv_timeout(Duration::from_secs(30));
        });
        std::thread::sleep(super::MENU_STUCK_AFTER + Duration::from_millis(400));
        let (tx, rx) = std::sync::mpsc::channel();
        super::run_menu(move |_| {
            let _ = tx.send(std::thread::current().id());
        });
        assert!(rx.recv_timeout(Duration::from_secs(5)).is_ok(), "the next menu job ran on a new thread");
        let _ = release.send(());
    }

    #[test]
    fn a_call_gives_its_answer_and_a_call_from_inside_a_call_does_not_wait_for_itself() {
        let _one = ONE_AT_A_TIME.lock();
        assert_eq!(super::call(Duration::from_secs(10), || 6 * 7), Some(42));
        let nested = super::call(Duration::from_secs(10), || super::call(Duration::from_secs(10), || "inner"));
        assert_eq!(nested, Some(Some("inner")));
    }

    #[test]
    fn a_drag_does_not_wait_for_the_work_of_the_shell_thread() {
        let _one = ONE_AT_A_TIME.lock();
        // the shell thread is busy for a long while (a slow property handler, a menu being built)
        super::run(|_| std::thread::sleep(Duration::from_millis(1500)));
        let (tx, rx) = std::sync::mpsc::channel();
        super::run_drag(move |owner| {
            let (mut kind, mut qualifier) = Default::default();
            let apartment = unsafe { windows::Win32::System::Com::CoGetApartmentType(&mut kind, &mut qualifier) }.map(|()| kind);
            let name = std::thread::current().name().map(str::to_string);
            let _ = tx.send((owner.0 as isize, apartment, name));
        });
        let (owner, apartment, name) = rx.recv_timeout(Duration::from_millis(700)).expect("the drag's job ran while the shell thread was busy");
        assert_ne!(owner, 0, "it has an owner window of its own");
        // (a single-threaded apartment, as OLE's drag needs. The first one made in a process is its "main" one: which thread that is
        // depends on the order the tests of a full run start in)
        let apartment = apartment.ok();
        use windows::Win32::System::Com::{APTTYPE_MAINSTA, APTTYPE_STA};
        assert!(apartment == Some(APTTYPE_STA) || apartment == Some(APTTYPE_MAINSTA), "{apartment:?}");
        assert_eq!(name.as_deref(), Some("rf-drag-sta"));
        // a second job finds the same thread, and a job of the shell thread still runs on its own
        let (tx, rx) = std::sync::mpsc::channel();
        super::run_drag(move |_| {
            let _ = tx.send(std::thread::current().name().map(str::to_string));
        });
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap().as_deref(), Some("rf-drag-sta"));
        assert_eq!(super::call(Duration::from_secs(10), || std::thread::current().name().map(str::to_string)), Some(Some("rf-shell-sta".to_string())));
    }

    /// SF-031-A: bin work runs on its own STA, so a long listing or deletion of a huge Recycle Bin does not hold the shared
    /// shell thread that menus and icons wait on; a nested call runs in place.
    #[test]
    fn recycle_jobs_have_their_own_sta_thread_apart_from_the_shell_thread() {
        let _one = ONE_AT_A_TIME.lock();
        // the shared shell thread is busy for a long while
        super::run(|_| std::thread::sleep(Duration::from_millis(1200)));
        let (tx, rx) = std::sync::mpsc::channel();
        super::run_recycle(move |owner| {
            let name = std::thread::current().name().map(str::to_string);
            let nested = super::call_recycle(Duration::from_secs(5), || 42);
            let _ = tx.send((!owner.0.is_null(), name, nested));
        });
        let (has_owner, name, nested) =
            rx.recv_timeout(Duration::from_millis(800)).expect("the recycle job ran while the shell thread was busy");
        assert!(has_owner, "it has an owner window of its own");
        assert_eq!(name.as_deref(), Some("rf-recycle-sta"));
        assert_eq!(nested, Some(42), "a call from inside a recycle job runs in place");
        assert_eq!(super::call_recycle(Duration::from_secs(5), || 7), Some(7));
    }

    #[test]
    fn a_preview_job_does_not_wait_for_the_shell_thread() {
        let _one = ONE_AT_A_TIME.lock();
        super::run(|_| std::thread::sleep(Duration::from_millis(1200)));
        let (tx, rx) = std::sync::mpsc::channel();
        super::run_preview(move |owner| {
            let (mut kind, mut qualifier) = Default::default();
            let apartment = unsafe { windows::Win32::System::Com::CoGetApartmentType(&mut kind, &mut qualifier) }.map(|()| kind);
            let name = std::thread::current().name().map(str::to_string);
            let _ = tx.send((owner.0 as isize, apartment.ok(), name));
        });
        let (owner, apartment, name) = rx.recv_timeout(Duration::from_millis(700)).expect("preview job ran while shell thread was busy");
        assert_ne!(owner, 0);
        use windows::Win32::System::Com::{APTTYPE_MAINSTA, APTTYPE_STA};
        assert!(apartment == Some(APTTYPE_STA) || apartment == Some(APTTYPE_MAINSTA), "{apartment:?}");
        assert_eq!(name.as_deref(), Some("rf-preview-sta"));
    }

    #[test]
    fn a_call_that_takes_too_long_gives_none_and_the_thread_lives_on() {
        let _one = ONE_AT_A_TIME.lock();
        let slow = super::call(Duration::from_millis(30), || std::thread::sleep(Duration::from_millis(300)));
        assert_eq!(slow, None);
        // the slow job ends; the next call is answered
        assert_eq!(super::call(Duration::from_secs(10), || 1), Some(1));
    }

    /// SF-013: a shell extension that never returns takes its thread with it. The next job gets a new thread
    /// instead of waiting behind the stuck one, so menus, icons and property sheets keep working.
    #[test]
    fn a_hung_shell_job_does_not_hold_the_next_one() {
        let _one = ONE_AT_A_TIME.lock();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        super::run_with_limit(
            Box::new(move |_| {
                let _ = started_tx.send(());
                std::thread::sleep(Duration::from_millis(1500));
            }),
            Duration::from_millis(80),
        );
        started_rx.recv_timeout(Duration::from_secs(5)).expect("the stuck job started");
        std::thread::sleep(Duration::from_millis(150));
        let (tx, rx) = std::sync::mpsc::channel();
        super::run_with_limit(
            Box::new(move |_| {
                let _ = tx.send(std::thread::current().name().map(str::to_string));
            }),
            Duration::from_millis(80),
        );
        assert_eq!(
            rx.recv_timeout(Duration::from_millis(500)).expect("a new thread answered while the old one was stuck").as_deref(),
            Some("rf-shell-sta")
        );
        // the new thread is the one later work uses
        assert_eq!(super::call(Duration::from_secs(5), || 1), Some(1));
    }

    /// SF-028: a job that is expected to take long (a context menu for thousands of items) is not presumed
    /// hung before its own limit; a job after it waits on the same thread instead of spawning another.
    #[test]
    fn a_long_expected_job_keeps_its_thread() {
        let _one = ONE_AT_A_TIME.lock();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        super::run_for(Duration::from_secs(5), move |_| {
            let _ = started_tx.send(std::thread::current().id());
            std::thread::sleep(Duration::from_millis(300));
        });
        let first = started_rx.recv_timeout(Duration::from_secs(5)).expect("the long job started");
        std::thread::sleep(Duration::from_millis(100));
        let before = pool_size();
        let (tx, rx) = std::sync::mpsc::channel();
        super::run(move |_| {
            let _ = tx.send(std::thread::current().id());
        });
        let second = rx.recv_timeout(Duration::from_secs(5)).expect("the next job ran");
        assert_eq!(second, first, "it waited on the same thread: the long job was not presumed hung");
        assert_eq!(pool_size(), before, "no extra shell thread was started");
    }

    /// SF-013: several hangs in a row still leave a working thread, and the pool does not grow by one for every
    /// hang: a thread that recovered is reused, and idle spares are shut down.
    #[test]
    fn repeated_hangs_stay_within_the_pool_and_recovered_threads_are_reused() {
        let _one = ONE_AT_A_TIME.lock();
        let before = pool_size();
        for _ in 0..3 {
            let (started, _done) = hang(Duration::from_millis(300), Duration::from_millis(50));
            started.recv_timeout(Duration::from_secs(5)).expect("the stuck job started");
            std::thread::sleep(Duration::from_millis(70));
            // a job after each hang still gets an answer
            assert_eq!(super::call(Duration::from_secs(5), || 1), Some(1));
        }
        assert!(pool_size() <= before + 3, "at most one new thread per hang");
        assert!(pool_size() <= super::MAX_SHELL_THREADS, "the pool stays under its ceiling");
        // let the last hung jobs finish, then a plain job prunes the idle spares
        std::thread::sleep(Duration::from_millis(700));
        assert_eq!(super::call(Duration::from_secs(5), || 1), Some(1));
        assert!(pool_size() <= 1 + super::IDLE_SPARES, "recovered spares beyond the kept ones are shut down");
    }

    /// SF-013: a thread that recovered from a hang becomes the current one again, so the next hang does not add
    /// another thread.
    #[test]
    fn a_recovered_thread_takes_the_next_hang() {
        let _one = ONE_AT_A_TIME.lock();
        let (started_a, done_a) = hang(Duration::from_millis(400), Duration::from_millis(50));
        started_a.recv_timeout(Duration::from_secs(5)).expect("first stuck job started");
        std::thread::sleep(Duration::from_millis(70));
        assert_eq!(super::call(Duration::from_secs(5), || 1), Some(1), "a second thread answered");
        let after_second = pool_size();
        done_a.recv_timeout(Duration::from_secs(5)).expect("the first job finished");
        std::thread::sleep(Duration::from_millis(50));
        // make the current thread hang too: the recovered one should take over without a third thread
        let (started_b, _done_b) = hang(Duration::from_millis(400), Duration::from_millis(50));
        started_b.recv_timeout(Duration::from_secs(5)).expect("the third job started");
        std::thread::sleep(Duration::from_millis(70));
        assert_eq!(super::call(Duration::from_secs(5), || 1), Some(1), "the recovered thread answered");
        assert!(pool_size() <= after_second, "a recovered thread was reused, not joined by a new one");
    }

    /// SF-013: a menu command goes back to the thread that built the session, even after the pool made another
    /// thread current. `IContextMenu` is thread-bound; posting to the new thread would lose the session.
    #[test]
    fn a_menu_command_stays_on_its_building_thread_after_a_replacement() {
        let _one = ONE_AT_A_TIME.lock();
        let (tx, rx) = std::sync::mpsc::channel();
        // (SF-028: a job carries its own limit, so the builder must be given a short one to count as hung here)
        super::run_with_limit(
            Box::new(move |_| {
                let id = std::thread::current().id();
                super::session_bind(77);
                let _ = tx.send(id);
                std::thread::sleep(Duration::from_millis(500));
            }),
            Duration::from_millis(50),
        );
        let builder = rx.recv_timeout(Duration::from_secs(5)).expect("the session job started");
        std::thread::sleep(Duration::from_millis(80));
        // the builder is past the limit now; this makes a newer thread current
        let (moved_tx, moved_rx) = std::sync::mpsc::channel();
        super::run_with_limit(
            Box::new(move |_| {
                let _ = moved_tx.send(());
            }),
            Duration::from_millis(50),
        );
        moved_rx.recv_timeout(Duration::from_secs(2)).expect("a newer thread took the job");
        let (tx, rx) = std::sync::mpsc::channel();
        super::run_session(77, move |_| {
            let _ = tx.send(std::thread::current().id());
        });
        assert_eq!(rx.recv_timeout(Duration::from_secs(3)).expect("the session command ran"), builder, "it ran on the building thread");
        super::session_forget(77);
    }
}
