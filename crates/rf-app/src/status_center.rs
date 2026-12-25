//! Status Center: in-app progress for copy/move/delete with cancel (Files' "StatusCenter").
//! Work runs on its own thread; progress is throttled before it reaches the UI.

use crate::t;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use futures::StreamExt;
use futures::channel::mpsc;
use gpui_kit::assets::IconName as L;
use gpui_kit::component::{Icon, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rf_core::transfer::{self as xfer, OpStats, Outcome, Pace, Stage};
use rf_win::fileops::{self, ByteProgress, Tracker, Transfer};

use crate::theme::{self, Palette};

#[derive(Clone, PartialEq)]
pub enum OpPhase {
    Running,
    Done,
    Cancelled,
    Failed(String),
}

/// A button's label and what it does.
pub type ResultAction = (String, std::rc::Rc<dyn Fn(&mut App)>);

pub struct OpState {
    id: u64,
    title: String,
    total: u32,
    done: u32,
    current: Option<String>,
    phase: OpPhase,
    cancel: Arc<AtomicBool>,
    file_engine: bool,
    /// Our copy engine waits while set (the shell engine ignores it).
    paused: Arc<AtomicBool>,
    started: Instant,
    /// A button on the finished operation (the folder organizer's "Geri al"), see [`set_result`].
    action: Option<ResultAction>,
    /// The button is there while the operation runs too ("İzle" on a video being downloaded), see [`set_live_action`].
    live: bool,
    /// When it ended (for how long its card stays).
    ended: Option<Instant>,
    /// Speed, time left and the pace chart, fed from the progress reports.
    stats: OpStats,
    /// Bytes done and in all, when the engine counts them (shared with the worker's tracker).
    bytes: Arc<ByteProgress>,
    /// What the status bar's strip says while it runs ("12 öğe kopyalanıyor: Belgeler"); the title when `None`.
    words: Option<String>,
    /// The names of the items it works on, for its card's tooltip when there are several (issue 296: "aaaa + 6 more" told
    /// which seven files only of the first). At most [`NAMES_SHOWN`] of them are kept: a 256,000-item job kept its whole
    /// selection here for a tooltip that shows twenty (SF-008).
    names: Vec<String>,
    /// How many names the job really has (see [`Self::names`]).
    names_total: usize,
    /// The user sent its card / strip away (a failure stays up until then).
    dismissed: bool,
    /// Its card is folded to a one-line pill.
    collapsed: bool,
    /// Names that already exist, waiting for an answer.
    question: Option<Question>,
    /// A folder the finished card offers to open.
    open_dest: Option<std::path::PathBuf>,
    /// What the undo stack's top must hold for this operation to be undone from its card: a path it made.
    undo_mark: Option<Arc<std::sync::Mutex<Option<std::path::PathBuf>>>>,
}

/// A question from the copy engine, kept here so every window's strip or card can ask it, not
/// only the dialog in the window the copy began in. Whoever answers first takes the reply.
#[derive(Clone)]
pub struct Question {
    count: usize,
    /// What the dialog lists, kept for "Seç…" on the strip or a card (the dialog is not opened until then).
    list: Vec<rf_win::fastcopy::Conflict>,
    reply: std::rc::Rc<std::cell::RefCell<Option<crate::conflict_dialog::Reply>>>,
}

impl Question {
    /// Still waiting (the dialog may have answered it already).
    fn pending(&self) -> bool {
        self.reply.borrow().is_some()
    }
}

/// SF-031-C: one archive batch waiting for a password. The app has a single prompt, so requests
/// are queued and shown one at a time; a dropped reply sender means the prompt was cancelled.
struct PasswordRequest {
    op_id: u64,
    path: std::path::PathBuf,
    wrong: bool,
    reply: std::sync::mpsc::Sender<String>,
}

/// SF-031-C: the password prompt on show (or hidden behind another dialog that replaced it).
struct PasswordActive {
    op_id: u64,
    path: std::path::PathBuf,
    wrong: bool,
    token: u64,
    /// Another dialog replaced ours; show ours again when that one closes.
    overwritten: bool,
    reply: std::rc::Rc<std::cell::RefCell<Option<std::sync::mpsc::Sender<String>>>>,
}

impl OpState {
    fn new(id: u64, title: String, cancel: Arc<AtomicBool>, paused: Arc<AtomicBool>, bytes: Arc<ByteProgress>) -> Self {
        Self {
            id,
            title,
            total: 0,
            done: 0,
            current: None,
            phase: OpPhase::Running,
            cancel,
            file_engine: false,
            paused,
            started: Instant::now(),
            action: None,
            live: false,
            ended: None,
            stats: OpStats::default(),
            bytes,
            words: None,
            names: Vec::new(),
            names_total: 0,
            dismissed: false,
            collapsed: false,
            question: None,
            open_dest: None,
            undo_mark: None,
        }
    }

    fn secs(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }
}

pub struct Ops {
    ops: Vec<OpState>,
    next: u64,
    pub open: bool,
    /// A failure the user has not looked at yet (the button turns red until opened).
    unseen_failure: bool,
    /// The window whose button opened the flyout (it is anchored there).
    owner: Option<AnyWindowHandle>,
    /// The Acrylic popup could not be opened: draw the flyout inside the window instead.
    in_window: bool,
    /// When the popup closed itself (focus left it): a click on the button right after must
    /// not reopen it.
    auto_closed: Option<Instant>,
    /// Since when something has been running without a break (None = nothing runs).
    busy_since: Option<Instant>,
    /// The button's attention pulse: when it began, and which one it is (an animation restarts only under a new id).
    pulse: Option<(Instant, u64)>,
    pulse_count: u64,
    /// When the last of the running operations ended after a run long enough to be noticed (the ring closes and fades from here).
    all_done: Option<Instant>,
    /// Which pulse that was (the ring's fade is an animation under this id).
    done_epoch: u64,
    /// A once-a-second wake-up task is running (see [`keep_ticking`]).
    ticking: bool,
    /// SF-031-C: password prompts of archive batches, one dialog at a time (a batch worker waits on
    /// `password_active.reply` or on its request in `password_queue`; a dropped reply means cancel).
    password_queue: std::collections::VecDeque<PasswordRequest>,
    password_active: Option<PasswordActive>,
    /// The watcher task that reconciles queued prompts is running (see [`ensure_password_watch`]).
    password_watch: bool,
}

/// What [`Ops::glance`] says.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Glance {
    /// The newest running operation: its title and how far it is in percent (`None` before the first progress report).
    pub running: Option<(String, Option<u32>)>,
    /// The newest failed operation: its id (the same one is not news twice) and the reason.
    pub failed: Option<(u64, String)>,
}

fn glance_of(ops: &[OpState]) -> Glance {
    let running = ops.iter().rev().find(|o| o.phase == OpPhase::Running).map(|o| (o.title.clone(), (o.total > 0).then(|| (u64::from(o.done) * 100 / u64::from(o.total)).min(100) as u32)));
    let failed = ops.iter().rev().find_map(|o| match &o.phase {
        OpPhase::Failed(why) => Some((o.id, why.clone())),
        _ => None,
    });
    Glance { running, failed }
}

/// Finished operations kept in the list (Files keeps them until "Clear").
const HISTORY: usize = 30;

pub struct OpsGlobal(pub Entity<Ops>);
impl Global for OpsGlobal {}

enum Ev {
    Progress(u32, u32, Option<String>),
    /// The copy thread asks about names that already exist and waits for the reply.
    Ask(Vec<rf_win::fastcopy::Conflict>, crate::conflict_dialog::Reply),
    /// The work thread found items another program holds and waits for the "in use" window's answer (try again or not).
    InUse(Vec<std::path::PathBuf>, rf_win::fileops::Held, std::sync::mpsc::Sender<bool>),
    /// SF-031-C: an archive batch asks for a protected archive's password and waits; a dropped reply
    /// sender (dialog cancelled / closed) means cancel. The flag says a remembered password was wrong.
    Password(std::path::PathBuf, bool, std::sync::mpsc::Sender<String>),
    Done(Result<bool, String>),
}

#[derive(Default)]
struct PendingEvents {
    events: Vec<Ev>,
    finished: bool,
}

#[derive(Clone)]
struct EventSender {
    pending: std::sync::Weak<parking_lot::Mutex<PendingEvents>>,
    wake: mpsc::UnboundedSender<()>,
}

impl EventSender {
    fn new(pending: &Arc<parking_lot::Mutex<PendingEvents>>) -> (Self, mpsc::UnboundedReceiver<()>) {
        let (wake, rx) = mpsc::unbounded();
        // Closing the window must drop unanswered reply senders even while workers wait.
        (Self { pending: Arc::downgrade(pending), wake }, rx)
    }

    fn send(&self, event: Ev) -> Result<(), ()> {
        let queue = self.pending.upgrade().ok_or(())?;
        let mut pending = queue.lock();
        if pending.finished || self.wake.is_closed() {
            return Err(());
        }
        // SF-022-C: a stalled window needs one update, not every file name.
        // Questions and completion stay in order and separate progress runs.
        if let Some(Ev::Progress(total, done, name)) = pending.events.last_mut()
            && let Ev::Progress(t, d, cur) = event
        {
            if t > 0 {
                *total = t;
                *done = d;
            }
            if cur.is_some() {
                *name = cur;
            }
            return Ok(());
        }
        pending.finished = matches!(event, Ev::Done(_));
        pending.events.push(event);
        if pending.events.len() == 1 && self.wake.unbounded_send(()).is_err() {
            pending.events.clear();
            return Err(());
        }
        Ok(())
    }
}

impl Ops {
    pub fn new(_: &mut Context<Self>) -> Self {
        Self::blank()
    }

    fn blank() -> Self {
        Self { ops: Vec::new(), next: 1, open: false, unseen_failure: false, owner: None, in_window: false, auto_closed: None, busy_since: None, pulse: None, pulse_count: 0, all_done: None, done_epoch: 0, ticking: false, password_queue: std::collections::VecDeque::new(), password_active: None, password_watch: false }
    }

    pub fn toggle(&mut self, owner: AnyWindowHandle, cx: &mut Context<Self>) {
        if !self.open && self.auto_closed.is_some_and(|t| t.elapsed() < Duration::from_millis(350)) {
            // this click is what closed it (the popup lost focus to the button)
            self.auto_closed = None;
            return;
        }
        self.owner = Some(owner);
        self.open = !self.open;
        if self.open {
            self.drop_old(cx);
            self.unseen_failure = false;
            // the failures are in front of the user now: their strip / card is done
            for o in &mut self.ops {
                if matches!(o.phase, OpPhase::Failed(_)) {
                    o.dismissed = true;
                }
            }
        }
        cx.notify();
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        if self.close_panel() {
            cx.notify();
        }
    }

    fn close_panel(&mut self) -> bool {
        std::mem::take(&mut self.open)
    }

    fn stop_ids(&self, action: FileOpExit) -> Vec<u64> {
        self.ops.iter().filter(|o| o.file_engine && o.phase == OpPhase::Running
            && (action == FileOpExit::Explicit || o.question.as_ref().is_some_and(Question::pending)
                || (action == FileOpExit::Drain && o.paused.load(Ordering::Relaxed)))).map(|o| o.id).collect()
    }

    /// Takes away the finished operations that ended longer ago than Settings › Advanced › "Clear finished operations" allows
    /// (discussion 700: a rustyfiles that stays open for days kept every card).
    fn drop_old(&mut self, cx: &mut Context<Self>) {
        let hours = cx.global::<crate::settings::Settings>().status_clear_hours;
        if hours > 0 {
            let keep_for = Duration::from_secs(u64::from(hours) * 3600);
            self.ops.retain(|o| o.phase == OpPhase::Running || o.ended.is_none_or(|t| t.elapsed() < keep_for));
        }
    }

    fn clear_finished(&mut self, cx: &mut Context<Self>) {
        self.ops.retain(|o| o.phase == OpPhase::Running);
        self.unseen_failure = false;
        cx.notify();
    }

    /// Title, outcome and duration of an operation (for the "finished" notification).
    pub fn summary(&self, id: u64) -> Option<(String, OpPhase, Duration)> {
        self.ops.iter().find(|o| o.id == id).map(|o| (o.title.clone(), o.phase.clone(), o.started.elapsed()))
    }

    pub fn running(&self) -> usize {
        self.ops.iter().filter(|o| o.phase == OpPhase::Running).count()
    }

    /// For a window that has no Status Center button of its own (the desktop): the newest running operation and the newest failure.
    pub fn glance(&self) -> Glance {
        glance_of(&self.ops)
    }

    /// What the taskbar buttons show: the running operations' progress, yellow when all are
    /// paused, red while a failure is unseen.
    fn taskbar(&self) -> rf_win::taskbar_progress::State {
        use rf_win::taskbar_progress::State;
        let run: Vec<&OpState> = self.ops.iter().filter(|o| o.phase == OpPhase::Running).collect();
        let Some(v) = self.overall() else { return State::None };
        if run.iter().all(|o| o.total == 0) {
            State::Busy
        } else if self.unseen_failure {
            State::Error(v)
        } else if run.iter().all(|o| o.paused.load(Ordering::Relaxed)) {
            State::Paused(v)
        } else {
            State::Normal(v)
        }
    }

    fn overall(&self) -> Option<f32> {
        let run: Vec<&OpState> = self.ops.iter().filter(|o| o.phase == OpPhase::Running).collect();
        if run.is_empty() {
            return None;
        }
        let f: f32 = run.iter().map(|o| if o.total > 0 { o.done as f32 / o.total as f32 } else { 0.0 }).sum();
        Some(f / run.len() as f32)
    }

    /// An operation was added: the attention pulse, and a new run begins when nothing ran before.
    /// True when the caller must start the once-a-second wake-up (none runs yet).
    fn began(&mut self) -> bool {
        self.busy_since.get_or_insert_with(Instant::now);
        self.all_done = None;
        self.pulse_now();
        !std::mem::replace(&mut self.ticking, true)
    }

    /// Something runs that is not waiting: its speed and time left change by the clock, not only
    /// by progress reports (a disk that stops answering sends none).
    fn wants_tick(&self) -> bool {
        self.ops.iter().any(|o| o.phase == OpPhase::Running && !o.paused.load(Ordering::Relaxed))
    }

    /// An operation ended. When it was the last one of a run long enough to be noticed, the ring
    /// closes and fades and the button pulses once; a run that was over before anyone could see
    /// it leaves nothing behind.
    fn ended_one(&mut self) {
        if self.running() > 0 {
            return;
        }
        let long = self.busy_since.take().is_some_and(|t| t.elapsed() >= Duration::from_millis(xfer::CARD_APPEAR_MS));
        if long {
            self.all_done = Some(Instant::now());
            self.pulse_now();
            self.done_epoch = self.pulse_count;
        }
    }

    fn pulse_now(&mut self) {
        self.pulse_count += 1;
        self.pulse = Some((Instant::now(), self.pulse_count));
    }

    /// What the button's ring and pulse need: (something runs, the overall progress when any
    /// total is known, how long since the last run ended, the pulse's id and age in ms).
    fn ring_state(&self) -> RingState {
        let running = self.running() > 0;
        let known = self.ops.iter().any(|o| o.phase == OpPhase::Running && o.total > 0);
        RingState {
            running,
            fraction: if known { self.overall() } else { None },
            since_end_ms: if running { None } else { self.all_done.map(|t| t.elapsed().as_millis() as u64) },
            end_epoch: self.done_epoch,
            pulse: self.pulse.map(|(t, n)| (n, t.elapsed().as_millis() as u64)).filter(|&(_, ms)| ms < xfer::PULSE_MS),
        }
    }

    /// The operations as the strip and the cards see them, oldest first: the running ones, the
    /// ones that ended lately and the failures nobody has looked at.
    pub(crate) fn views(&self) -> Vec<OpView> {
        self.ops
            .iter()
            .filter(|o| match &o.phase {
                OpPhase::Running => true,
                OpPhase::Failed(_) => !o.dismissed,
                _ => o.ended.is_some_and(|e| e.elapsed() < Duration::from_secs(10)),
            })
            .map(OpState::view)
            .collect()
    }

    // The state changes below take no window or context so they can be tested; the methods after
    // them are the thin callers the buttons use.

    fn pause_toggled(&mut self, id: u64) {
        if let Some(op) = self.ops.iter_mut().find(|o| o.id == id) {
            if op.phase != OpPhase::Running || op.cancel.load(Ordering::Relaxed) { return; }
            let now_paused = !op.paused.load(Ordering::Relaxed);
            op.paused.store(now_paused, Ordering::Relaxed);
            if now_paused {
                op.stats.pause();
            } else {
                let t = op.secs();
                op.stats.resume(t);
            }
        }
    }

    /// Stops operation `id`. Gives back the reply of the question it was waiting on, if any
    /// (answered "cancel" here), so the dialog showing it can be taken away.
    fn cancelled(&mut self, id: u64) -> Option<std::rc::Rc<std::cell::RefCell<Option<crate::conflict_dialog::Reply>>>> {
        let op = self.ops.iter_mut().find(|o| o.id == id)?;
        if op.phase != OpPhase::Running { return None; }
        op.cancel.store(true, Ordering::Relaxed);
        op.paused.store(false, Ordering::Relaxed);
        let q = op.question.take()?;
        let reply = q.reply.borrow_mut().take()?;
        let _ = reply.send(None);
        Some(q.reply)
    }

    fn dismissed(&mut self, id: u64) {
        if let Some(op) = self.ops.iter_mut().find(|o| o.id == id) {
            op.dismissed = true;
        }
        if !self.ops.iter().any(|o| matches!(o.phase, OpPhase::Failed(_)) && !o.dismissed) {
            self.unseen_failure = false;
        }
    }

    fn collapsed_toggled(&mut self, id: u64) {
        if let Some(op) = self.ops.iter_mut().find(|o| o.id == id) {
            op.collapsed = !op.collapsed;
        }
    }

    /// Answers operation `id`'s question for every name. Gives back the reply it took (the
    /// dialog showing it is taken away), or `None` when there was nothing to answer: no such
    /// operation, no question, or somebody answered first.
    fn answered(&mut self, id: u64, r: rf_win::fastcopy::Resolve) -> Option<std::rc::Rc<std::cell::RefCell<Option<crate::conflict_dialog::Reply>>>> {
        let q = self.ops.iter_mut().find(|o| o.id == id)?.question.take()?;
        let reply = q.reply.borrow_mut().take()?;
        let _ = reply.send(Some(vec![r; q.count]));
        Some(q.reply)
    }

    pub(crate) fn toggle_pause(&mut self, id: u64, cx: &mut Context<Self>) {
        self.pause_toggled(id);
        cx.notify();
    }

    /// SF-031-C: a password prompt owned by operation `id` takes its reply away (the worker reads
    /// that as cancel) and forgets requests of the same operation still queued. Returns the dialog's
    /// id when it is on show, so the caller can close it.
    fn cancelled_password(&mut self, id: u64) -> Option<u64> {
        self.password_queue.retain(|r| r.op_id != id);
        let a = self.password_active.as_ref()?;
        if a.op_id != id {
            return None;
        }
        let _ = a.reply.borrow_mut().take();
        Some(a.token)
    }

    pub(crate) fn cancel_op(&mut self, id: u64, cx: &mut Context<Self>) {
        // Freeing millions of path buffers on the event loop would delay the first stopping frame.
        if let Some(q) = self.ops.iter_mut().find(|o| o.id == id).and_then(|op| op.question.as_mut()) {
            if q.list.len() > 1024 {
                let list = std::mem::take(&mut q.list);
                cx.background_spawn(async move { drop(list) }).detach();
            }
        }
        let password = self.cancelled_password(id);
        if let Some(reply) = self.cancelled(id) {
            // (not now: the click that got us here may be in the window holding the dialog)
            cx.defer(move |cx| crate::conflict_dialog::dismiss_if(&reply, cx));
        }
        if password.is_some() {
            cx.defer(move |cx| {
                if let Some(token) = password {
                    crate::prompt::close_id(token, cx);
                }
                pump_password_prompts(cx);
            });
        }
        cx.notify();
    }

    /// Sends a card / strip away (a failure stays until this).
    pub(crate) fn dismiss(&mut self, id: u64, cx: &mut Context<Self>) {
        self.dismissed(id);
        cx.notify();
    }

    pub(crate) fn toggle_collapsed(&mut self, id: u64, cx: &mut Context<Self>) {
        self.collapsed_toggled(id);
        cx.notify();
    }

    /// The same answer for every name the copy asked about, from the strip or a card.
    pub(crate) fn answer(&mut self, id: u64, r: rf_win::fastcopy::Resolve, cx: &mut Context<Self>) {
        if let Some(reply) = self.answered(id, r) {
            // the dialog (if "Seç…" opened one) is answered by this: take it away
            cx.defer(move |cx| crate::conflict_dialog::dismiss_if(&reply, cx));
        }
        cx.notify();
    }

    /// "Seç…" on the strip or a card: the per-name dialog, in the window the click was in.
    pub(crate) fn choose_each(&mut self, id: u64, window: AnyWindowHandle, cx: &mut Context<Self>) {
        let Some(q) = self.ops.iter_mut().find(|o| o.id == id).and_then(|o| o.question.as_mut()) else { return };
        if !q.pending() || q.list.is_empty() { return; }
        let (list, reply) = (std::mem::take(&mut q.list), q.reply.clone());
        // (not now: the click is inside that window's update)
        cx.defer(move |cx| crate::conflict_dialog::show_shared(list, reply, Some(window), cx));
    }

    /// Opens the Status Center from a strip or card in `owner`.
    pub(crate) fn show_center(&mut self, owner: AnyWindowHandle, cx: &mut Context<Self>) {
        if !self.open {
            self.toggle(owner, cx);
        }
    }
}

/// What the Status Center button's ring and pulse are drawn from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct RingState {
    pub running: bool,
    pub fraction: Option<f32>,
    pub since_end_ms: Option<u64>,
    /// The id of the run that ended (its fade is an animation under it).
    pub end_epoch: u64,
    /// The pulse's id and how many milliseconds old it is.
    pub pulse: Option<(u64, u64)>,
}

/// An operation as the views draw it: copied out of [`Ops`] so they hold nothing of it.
pub(crate) struct OpView {
    pub id: u64,
    /// The strip's sentence ("12 öğe kopyalanıyor: Belgeler"), the title when there is no better one.
    pub words: String,
    pub title: String,
    pub current: Option<String>,
    pub phase: OpPhase,
    /// `None` while the total is unknown.
    pub frac: Option<f32>,
    /// Bytes done and in all, when the engine counts them.
    pub bytes: Option<(u64, u64)>,
    pub pace: Pace,
    /// The last minute's speed, 0 ..= 1 a bar.
    pub bars: Vec<f32>,
    pub paused: bool,
    pub stopping: bool,
    /// Names waiting for an answer: how many.
    pub question: Option<usize>,
    pub stage: Stage,
    pub collapsed: bool,
    pub open_dest: Option<std::path::PathBuf>,
    pub can_undo: bool,
    pub action: Option<ResultAction>,
    pub brief: xfer::Brief,
}

impl OpState {
    fn view(&self) -> OpView {
        let running = self.phase == OpPhase::Running;
        let stopping = running && self.cancel.load(Ordering::Relaxed);
        let paused = running && self.paused.load(Ordering::Relaxed);
        let b = self.bytes.get();
        let outcome = match &self.phase {
            OpPhase::Running => None,
            OpPhase::Done => Some(Outcome::Done),
            OpPhase::Cancelled => Some(Outcome::Cancelled),
            OpPhase::Failed(_) => Some(Outcome::Failed),
        };
        let ran_ms = self.ended.unwrap_or_else(Instant::now).duration_since(self.started).as_millis() as u64;
        let since_end_ms = self.ended.map_or(0, |e| e.elapsed().as_millis() as u64);
        let question = self.question.as_ref().filter(|q| q.pending()).map(|q| q.count);
        let stage = xfer::card_stage(&xfer::CardIn { outcome, ran_ms, since_end_ms, asking: question.is_some(), dismissed: self.dismissed });
        let pace = if running && !paused && !stopping { self.stats.pace(self.secs(), (self.done, self.total), b) } else { Pace::default() };
        let can_undo = self.undo_mark.as_ref().and_then(|m| m.lock().ok().and_then(|g| g.clone())).is_some_and(|p| crate::undo::last_made(&p));
        OpView {
            id: self.id,
            words: if stopping { t!("Durduruluyor…").into() } else { self.words.clone().unwrap_or_else(|| self.title.clone()) },
            title: self.title.clone(),
            current: self.current.clone(),
            phase: self.phase.clone(),
            frac: (self.total > 0).then(|| (self.done as f32 / self.total as f32).clamp(0.0, 1.0)),
            bytes: (b.1 > 0).then_some(b),
            pace,
            bars: if stage == Stage::Running { self.stats.bars(self.secs()) } else { Vec::new() },
            paused,
            stopping,
            question,
            stage,
            collapsed: self.collapsed,
            open_dest: self.open_dest.clone(),
            can_undo,
            action: self.action.clone(),
            brief: xfer::Brief { running, noticed: ran_ms >= xfer::CARD_APPEAR_MS, asking: question.is_some(), failed: matches!(self.phase, OpPhase::Failed(_)), dismissed: self.dismissed },
        }
    }
}

/// Wakes the windows `ms` from now (a card appears or goes by the clock, not by an event).
fn notify_in(cx: &mut App, ops: &Entity<Ops>, ms: u64) {
    let ops = ops.clone();
    cx.spawn(async move |cx| {
        cx.background_executor().timer(Duration::from_millis(ms)).await;
        ops.update(cx, |_, cx| cx.notify());
    })
    .detach();
}

/// How often the windows are woken while something runs.
const TICK_MS: u64 = 1000;

/// While something runs, wakes the windows once a second. The speed and the time left are worked
/// out from the clock each time a window draws, and a window draws on progress reports: when a
/// disk or a share stops answering no report comes, and without this the last "45 MB/sn · ~12 sn"
/// would stay on screen. Stops by itself once nothing runs (nothing wakes anything when idle).
fn keep_ticking(cx: &mut App, ops: &Entity<Ops>) {
    let ops = ops.clone();
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(Duration::from_millis(TICK_MS)).await;
            let go = ops.update(cx, |o, cx| {
                if o.running() == 0 {
                    o.ticking = false;
                    return false;
                }
                if o.wants_tick() {
                    cx.notify();
                }
                true
            });
            if !go {
                break;
            }
        }
    })
    .detach();
}

/// SF-031-C: how often queued password prompts check whether their dialog is still on show.
const PASSWORD_POLL_MS: u64 = 100;

/// SF-031-C: shows queued password prompts one at a time (the app has a single prompt) and keeps a
/// watcher alive while one is shown or queued. Returns true while anything is still pending.
fn pump_password_prompts(cx: &mut App) -> bool {
    let more = reconcile_password_prompts(cx);
    ensure_password_watch(cx);
    more
}

/// Keeps one watcher task per pending prompt: detects Escape, a closed window, or a dialog from
/// elsewhere that replaced ours, without any time-out of the waiting worker.
fn ensure_password_watch(cx: &mut App) {
    let Some(entity) = cx.try_global::<OpsGlobal>().map(|g| g.0.clone()) else { return };
    let spawn = entity.update(cx, |ops, _| {
        let needed = ops.password_active.is_some() || !ops.password_queue.is_empty();
        if needed && !ops.password_watch {
            ops.password_watch = true;
            true
        } else {
            false
        }
    });
    if !spawn {
        return;
    }
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(Duration::from_millis(PASSWORD_POLL_MS)).await;
            let more = cx.update(reconcile_password_prompts);
            if more {
                continue;
            }
            let still = entity.update(cx, |ops, _| {
                if ops.password_active.is_some() || !ops.password_queue.is_empty() {
                    true
                } else {
                    ops.password_watch = false;
                    false
                }
            });
            if !still {
                break;
            }
        }
    })
    .detach();
}

/// Shows the next prompt or reconciles the one on show. Returns true when a prompt is active or queued.
fn reconcile_password_prompts(cx: &mut App) -> bool {
    let Some(entity) = cx.try_global::<OpsGlobal>().map(|g| g.0.clone()) else { return false };
    loop {
        let current = crate::prompt::current_id(cx);
        let active_token = entity.read(cx).password_active.as_ref().map(|a| a.token);
        if let Some(token) = active_token {
            if current == Some(token) {
                return true;
            }
            if current.is_some() {
                // another dialog from elsewhere replaced ours: show ours again when that one closes
                entity.update(cx, |ops, _| {
                    if let Some(a) = ops.password_active.as_mut().filter(|a| a.token == token) {
                        a.overwritten = true;
                    }
                });
                return true;
            }
            // our dialog went away without our button (Escape, its window closed)
            let overwritten = entity.read(cx).password_active.as_ref().is_some_and(|a| a.overwritten);
            if overwritten {
                let again = entity.update(cx, |ops, _| {
                    let alive = |ops: &Ops, a: &PasswordActive| {
                        ops.ops.iter().any(|o| o.id == a.op_id && o.phase == OpPhase::Running && !o.cancel.load(Ordering::Relaxed))
                    };
                    let Some(a) = ops.password_active.take() else { return None };
                    if !alive(ops, &a) || a.reply.borrow().is_none() {
                        return None;
                    }
                    Some(a)
                });
                let Some(a) = again else { continue };
                if show_active_password(cx, &entity, a) {
                    return true;
                }
                continue;
            }
            entity.update(cx, |ops, _| {
                if let Some(a) = ops.password_active.take() {
                    let _ = a.reply.borrow_mut().take(); // dropped reply: the worker reads cancel
                }
            });
            continue;
        }
        if current.is_some() {
            // somebody else's dialog is open: keep our requests queued until it closes
            return !entity.read(cx).password_queue.is_empty();
        }
        let req = entity.update(cx, |ops, _| {
            while let Some(r) = ops.password_queue.pop_front() {
                let alive = ops.ops.iter().any(|o| o.id == r.op_id && o.phase == OpPhase::Running && !o.cancel.load(Ordering::Relaxed));
                if alive {
                    return Some(r);
                }
            }
            None
        });
        let Some(req) = req else { return false };
        let main = crate::workspace::main_windows(cx);
        let front = cx.active_window().filter(|a| main.iter().any(|m| m.window_id() == a.window_id())).or_else(|| main.first().copied());
        let Some(w) = front else {
            // SF-031-C: no main window at this instant (windows are opening or closing): keep the
            // request queued and let the watcher try again, instead of cancelling the batch (F1)
            entity.update(cx, move |ops, _| ops.password_queue.push_front(req));
            return true;
        };
        let reply = std::rc::Rc::new(std::cell::RefCell::new(Some(req.reply)));
        let Some(token) = show_password_dialog(cx, &entity, w, req.op_id, &req.path, req.wrong, reply.clone()) else {
            // SF-033: a dialog that could not be shown (window update/open failure) is not a user
            // cancel: keep the request queued so the watcher retries, as when no main window exists
            let sender = reply.borrow_mut().take();
            entity.update(cx, move |ops, _| {
                if let Some(reply) = sender {
                    ops.password_queue.push_front(PasswordRequest { op_id: req.op_id, path: req.path, wrong: req.wrong, reply });
                }
            });
            return true;
        };
        entity.update(cx, |ops, _| {
            ops.password_active = Some(PasswordActive { op_id: req.op_id, path: req.path, wrong: req.wrong, token, overwritten: false, reply });
        });
        return true;
    }
}

/// Puts the active prompt back on show after another dialog had replaced it.
fn show_active_password(cx: &mut App, entity: &Entity<Ops>, mut a: PasswordActive) -> bool {
    let main = crate::workspace::main_windows(cx);
    let front = cx.active_window().filter(|x| main.iter().any(|m| m.window_id() == x.window_id())).or_else(|| main.first().copied());
    let Some(w) = front else {
        // SF-031-C: no main window at this instant; keep the prompt active so the watcher retries (F1)
        entity.update(cx, move |ops, _| ops.password_active = Some(a));
        return true;
    };
    let Some(token) = show_password_dialog(cx, entity, w, a.op_id, &a.path, a.wrong, a.reply.clone()) else {
        // SF-033: failing to re-show is not a cancel; keep the prompt active for the watcher to retry
        entity.update(cx, move |ops, _| ops.password_active = Some(a));
        return true;
    };
    a.token = token;
    a.overwritten = false;
    entity.update(cx, |ops, _| {
        ops.password_active = Some(a);
    });
    true
}

/// SF-031-C: whether a password dialog's button may answer: the dialog is still the one on show,
/// its request is the active one of a running, not cancelled operation, and has not been answered.
fn password_reply_allowed(current: Option<u64>, token: u64, active: bool, running: bool, reply_open: bool) -> bool {
    token != 0 && current == Some(token) && active && running && reply_open
}

/// The password dialog of an archive batch. Closing it drops the reply, which the worker reads as cancel.
fn show_password_dialog(
    cx: &mut App,
    entity: &Entity<Ops>,
    window: AnyWindowHandle,
    op_id: u64,
    path: &Path,
    wrong: bool,
    reply: std::rc::Rc<std::cell::RefCell<Option<std::sync::mpsc::Sender<String>>>>,
) -> Option<u64> {
    use crate::prompt::{Button, Kind};
    let archive = path.to_path_buf();
    // SF-031-C: the dialog's id, filled once it is on show; a button pressed on a superseded dialog
    // (same op and reply, older dialog) is ignored instead of answering for the current one (F1)
    let dialog_token: std::rc::Rc<std::cell::Cell<u64>> = std::rc::Rc::new(std::cell::Cell::new(0));
    let ok_entity = entity.clone();
    let ok_reply = reply.clone();
    let ok_path = archive.clone();
    let ok_token = dialog_token.clone();
    let ok = Button::new(t!("Tamam"), Kind::Primary, move |text, _, cx| {
        let Some(pw) = text else { return Err(t!("Parola boş olamaz").to_string()) };
        if pw.is_empty() {
            return Err(t!("Parola boş olamaz").to_string());
        }
        // SF-031-C: a late OK after the operation was cancelled must not cache the password (F2)
        let send = ok_entity.update(cx, |ops, cx| {
            let current = crate::prompt::current_id(cx);
            let token = ok_token.get();
            let active = ops.password_active.as_ref().is_some_and(|a| a.op_id == op_id && std::rc::Rc::ptr_eq(&a.reply, &ok_reply));
            let running = ops.ops.iter().any(|o| o.id == op_id && o.phase == OpPhase::Running && !o.cancel.load(Ordering::Relaxed));
            let open = ok_reply.borrow().is_some();
            let allowed = password_reply_allowed(current, token, active, running, open);
            if allowed {
                ops.password_active = None;
            } else if token != 0 && current == Some(token) {
                // this dialog is the one on show but its request can no longer be answered (cancelled
                // meanwhile): drop the reply so the worker stops instead of waiting (F2)
                let _ = ok_reply.borrow_mut().take();
            }
            allowed
        });
        if send {
            crate::archive_view::set_password(&ok_path, Some(pw.clone()));
            if let Some(tx) = ok_reply.borrow_mut().take() {
                let _ = tx.send(pw);
            }
        }
        cx.defer(|cx| {
            pump_password_prompts(cx);
        });
        Ok(())
    });
    let cancel_entity = entity.clone();
    let cancel_reply = reply.clone();
    let cancel_token = dialog_token.clone();
    let cancel = Button::new(t!("İptal"), Kind::Normal, move |_, _, cx| {
        // SF-031-C: only the dialog on show may cancel its own request; a superseded dialog's Cancel
        // must not drop the reply the current dialog is waiting on (F1)
        let mine = cancel_token.get() != 0 && crate::prompt::current_id(cx) == Some(cancel_token.get());
        if mine {
            cancel_entity.update(cx, |ops, _| {
                if ops.password_active.as_ref().is_some_and(|a| a.op_id == op_id && std::rc::Rc::ptr_eq(&a.reply, &cancel_reply)) {
                    ops.password_active = None;
                }
            });
            let _ = cancel_reply.borrow_mut().take(); // dropped reply: the worker stops
            cx.defer(|cx| {
                pump_password_prompts(cx);
            });
        }
        Ok(())
    });
    let msg = if wrong { t!("Parola yanlış. Tekrar deneyin.") } else { t!("Bu arşiv parola ile korunuyor.") };
    let name = rf_core::history::display_name(&archive);
    let title = format!("{} — {name}", t!("Parola"));
    let shown = window
        .update(cx, |_, window, cx| {
            crate::prompt::show_secret(title, Some(msg.to_string()), t!("Parola").to_string(), vec![ok, cancel], window, cx)
        })
        .ok()?;
    dialog_token.set(shown);
    (shown != 0).then_some(shown)
}

/// Starts a tracked operation. `work` runs on a new thread with COM initialized.
pub fn start(
    cx: &mut App,
    title: String,
    work: impl FnOnce(Arc<Tracker>) -> anyhow::Result<bool> + Send + 'static,
) {
    start_with(cx, title, work, None)
}

/// Called on the UI thread when the operation ends; `true` = it succeeded.
pub type OnDone = Box<dyn FnOnce(bool, &mut App)>;

/// Like [`start`], with a callback when the work is over (e.g. refresh a view after `git pull`).
pub fn start_with(
    cx: &mut App,
    title: String,
    work: impl FnOnce(Arc<Tracker>) -> anyhow::Result<bool> + Send + 'static,
    on_done: Option<OnDone>,
) {
    start_with_id(cx, title, work, on_done);
}

// A paused worker cannot drain once the last window and the tray are both gone.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileOpExit { Background, Drain, Explicit }

pub(crate) fn settle_file_ops(cx: &mut App, action: FileOpExit) {
    let Some(entity) = cx.try_global::<OpsGlobal>().map(|g| g.0.clone()) else { return };
    entity.update(cx, |ops, cx| {
        ops.close(cx);
        for id in ops.stop_ids(action) { ops.cancel_op(id, cx); }
    });
}

fn start_file_op(cx: &mut App, title: String, work: impl FnOnce(Arc<Tracker>) -> anyhow::Result<bool> + Send + 'static, on_done: Option<OnDone>) -> u64 {
    if crate::background::quitting() { return 0; }
    let id = start_with_id(cx, title, work, on_done);
    if let Some(entity) = cx.try_global::<OpsGlobal>().map(|g| g.0.clone()) {
        entity.update(cx, |ops, _| {
            if let Some(op) = ops.ops.iter_mut().find(|o| o.id == id) { op.file_engine = true; }
        });
    }
    id
}

/// [`start_with`] giving the operation's id (0 when there is no Status Center), for
/// [`set_result`].
pub fn start_with_id(
    cx: &mut App,
    title: String,
    work: impl FnOnce(Arc<Tracker>) -> anyhow::Result<bool> + Send + 'static,
    on_done: Option<OnDone>,
) -> u64 {
    let Some(entity) = cx.try_global::<OpsGlobal>().map(|g| g.0.clone()) else { return 0 };
    let cancel = Arc::new(AtomicBool::new(false));
    let paused = Arc::new(AtomicBool::new(false));
    let bytes = Arc::new(ByteProgress::default());
    // questions about the operation go to the window it was started from
    let origin = cx.active_window();
    let pending = Arc::default();
    let (tx, mut rx) = EventSender::new(&pending);
    let (id, tick) = entity.update(cx, |ops, cx| {
        let id = ops.next;
        ops.next += 1;
        ops.drop_old(cx);
        ops.ops.push(OpState::new(id, title, cancel.clone(), paused.clone(), bytes.clone()));
        let tick = ops.began();
        // ring pictures an earlier colour left behind are given back to the toolkit now and then (see `transfer_view::release_retired`)
        crate::transfer_view::release_retired(cx);
        cx.notify();
        (id, tick)
    });
    if tick {
        keep_ticking(cx, &entity);
    }
    // the card is due once the operation has run a moment, the attention pulse is over a moment after it began
    notify_in(cx, &entity, xfer::CARD_APPEAR_MS + 50);
    notify_in(cx, &entity, xfer::PULSE_MS + 50);

    let ptx = tx.clone();
    let asking_cancel = cancel.clone();
    let last = std::sync::Mutex::new(Instant::now() - Duration::from_secs(1));
    let mut tracker = Tracker::new(
        Box::new(move |t, d, cur| {
            // Shell pre-item callbacks can arrive faster than the UI can draw.
            let mut l = last.lock().unwrap();
            if l.elapsed() >= Duration::from_millis(50) || (t > 0 && d >= t) {
                *l = Instant::now();
                let _ = ptx.send(Ev::Progress(t, d, cur));
            }
        }),
        cancel,
    );
    tracker.paused = paused;
    tracker.bytes = bytes;
    let atx = tx.clone();
    tracker.ask = Some(Box::new(move |list| {
        let (rtx, rrx) = std::sync::mpsc::channel();
        let owned = list.iter().take_while(|_| !asking_cancel.load(Ordering::Relaxed)).cloned().collect();
        if asking_cancel.load(Ordering::Relaxed) { return None; }
        atx.send(Ev::Ask(owned, rtx)).ok()?;
        // no reply (the dialog went away) or the operation cancelled meanwhile = cancel
        loop {
            match rrx.recv_timeout(Duration::from_millis(200)) {
                Ok(answer) => return answer,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) if !asking_cancel.load(Ordering::Relaxed) => {}
                Err(_) => return None,
            }
        }
    }));
    let pw_tx = tx.clone();
    let pw_cancel = tracker.cancel.clone();
    tracker.ask_password = Some(Box::new(move |archive: &std::path::Path, wrong: bool| {
        if pw_cancel.load(Ordering::Relaxed) {
            return None;
        }
        let (rtx, rrx) = std::sync::mpsc::channel::<String>();
        if pw_tx.send(Ev::Password(archive.to_path_buf(), wrong, rtx)).is_err() {
            return None;
        }
        // no reply (prompt cancelled/closed) or the operation cancelled meanwhile = cancel (SF-031-C)
        loop {
            match rrx.recv_timeout(Duration::from_millis(200)) {
                Ok(pw) => return Some(pw),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) if !pw_cancel.load(Ordering::Relaxed) => {}
                Err(_) => return None,
            }
        }
    }));
    let htx = tx.clone();
    let held_cancel = tracker.cancel.clone();
    tracker.in_use = Some(Box::new(move |items, held| {
        let (rtx, rrx) = std::sync::mpsc::channel();
        if htx.send(Ev::InUse(items.to_vec(), held, rtx)).is_err() {
            return false;
        }
        // no reply (the window went away) or the operation cancelled meanwhile = do not try again
        loop {
            match rrx.recv_timeout(Duration::from_millis(200)) {
                Ok(again) => return again,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) if !held_cancel.load(Ordering::Relaxed) => {}
                Err(_) => return false,
            }
        }
    }));
    let tracker = Arc::new(tracker);
    std::thread::Builder::new()
        .name("rf-op".into())
        .spawn(move || {
            rf_win::shell::ensure_com();
            // (a failure the shell's absence causes gets a sentence that says so: shellless.rs)
            let r = work(tracker).map_err(|e| crate::shellless::op_failure_text(&e));
            let _ = tx.send(Ev::Done(r));
        })
        .ok();

    cx.spawn(async move |cx| {
        let mut ended = false;
        let mut ok = false;
        while let Some(()) = rx.next().await {
            let evs = std::mem::take(&mut pending.lock().events);
            let mut finished = false;
            let mut asks = Vec::new();
            let mut dialog = false;
            let mut helds = Vec::new();
            let mut passwords = Vec::new();
            let mut pw_done: Option<u64> = None;
            let _ = entity.update(cx, |ops, cx| {
                if let Some(op) = ops.ops.iter_mut().find(|o| o.id == id) {
                    for e in evs {
                        match e {
                            Ev::Ask(list, reply) => {
                                let has_window = crate::workspace::any_main_window(cx);
                                if op.cancel.load(Ordering::Relaxed) || (op.file_engine && !has_window) {
                                    let _ = reply.send(None);
                                    cx.background_spawn(async move { drop(list) }).detach();
                                    continue;
                                }
                                dialog = crate::transfer_view::question_in_dialog(cx.global::<crate::settings::Settings>().transfer_progress, has_window);
                                op.current = Some(t!("Hedefte aynı adlı öğeler var").to_string());
                                // shared with the dialog: the strip or card of any window can answer too, the first answer wins
                                let reply = std::rc::Rc::new(std::cell::RefCell::new(Some(reply)));
                                let count = list.len();
                                let (inline, modal) = if dialog { (Vec::new(), list) } else { (list, Vec::new()) };
                                op.question = Some(Question { count, list: inline, reply: reply.clone() });
                                asks.push((modal, reply));
                            }
                            Ev::InUse(items, held, reply) => {
                                if op.cancel.load(Ordering::Relaxed) { let _ = reply.send(false); continue; }
                                op.current = Some(t!("Kullanımda").to_string());
                                helds.push((items, held, reply));
                            }
                            Ev::Password(path, wrong, reply) => {
                                if op.cancel.load(Ordering::Relaxed) {
                                    drop(reply);
                                    continue;
                                }
                                op.current = Some(format!("{} — {}", t!("Parola"), rf_core::history::display_name(&path)));
                                passwords.push((path, wrong, reply));
                            }
                            Ev::Progress(t, d, cur) => {
                                if t > 0 {
                                    op.total = t;
                                    op.done = d;
                                    op.stats.update(op.started.elapsed().as_secs_f64(), (d, t), op.bytes.get());
                                }
                                if cur.is_some() {
                                    op.current = cur;
                                }
                            }
                            Ev::Done(r) => {
                                finished = true;
                                op.ended = Some(Instant::now());
                                op.question = None;
                                ok = matches!(r, Ok(true));
                                op.phase = match r {
                                    Ok(true) => OpPhase::Done,
                                    Ok(false) => OpPhase::Cancelled,
                                    Err(e) => OpPhase::Failed(e),
                                };
                                op.done = op.total;
                            }
                        }
                    }
                }
                if finished {
                    // SF-031-C: an operation that ended owns no password prompt anymore; close its
                    // dialog and drop its queued requests (their worker is done or dying).
                    ops.password_queue.retain(|r| r.op_id != id);
                    match ops.password_active.take() {
                        Some(a) if a.op_id == id => {
                            let _ = a.reply.borrow_mut().take();
                            pw_done = Some(a.token);
                        }
                        other => ops.password_active = other,
                    }
                    ops.ended_one();
                    crate::transfer_view::release_retired(cx);
                    if ops.ops.iter().any(|o| o.id == id && matches!(o.phase, OpPhase::Failed(_))) && !ops.open {
                        ops.unseen_failure = true;
                    }
                    // a failure that ends while the Status Center is open is in front of the user already: no strip or card for it
                    if ops.open
                        && let Some(op) = ops.ops.iter_mut().find(|o| o.id == id && matches!(o.phase, OpPhase::Failed(_)))
                    {
                        op.dismissed = true;
                    }
                    // keep a bounded history of finished operations (oldest finished go first)
                    while ops.ops.len() > HISTORY {
                        let Some(ix) = ops.ops.iter().position(|o| o.phase != OpPhase::Running) else { break };
                        ops.ops.remove(ix);
                    }
                }
                cx.notify();
            });
            for (items, held, reply) in helds {
                let Some(w) = cx.update(|cx| origin.or_else(|| cx.active_window()).or_else(|| cx.windows().first().copied())) else {
                    let _ = reply.send(false);
                    continue;
                };
                let why = match held {
                    rf_win::fileops::Held::Delete => t!("Başka bir programda açık olduğu için silinemiyor."),
                    rf_win::fileops::Held::Move => t!("Başka bir programda açık olduğu için taşınamıyor."),
                };
                cx.spawn(async move |cx| {
                    let again = crate::ops::settle_in_use(items, why, w, cx).await;
                    let _ = reply.send(again);
                })
                .detach();
            }
            for (list, reply) in asks {
                cx.update(|cx| {
                    if dialog {
                        crate::conflict_dialog::show_shared(list, reply, origin, cx);
                    } else if let Some(w) = origin.or_else(|| cx.active_window()).or_else(|| cx.windows().first().copied()) {
                        // the question is on the strip or the card (every window's); the app comes forward as the dialog would have brought it
                        let _ = w.update(cx, |_, window, _| window.activate_window());
                    }
                });
            }
            if !passwords.is_empty() {
                // SF-031-C: the app has one prompt; queue the request and let the pump show it
                // when no other password prompt is on show (F1).
                entity.update(cx, move |ops, _| {
                    for (path, wrong, reply) in passwords {
                        ops.password_queue.push_back(PasswordRequest { op_id: id, path, reply, wrong });
                    }
                });
                cx.update(|cx| {
                    pump_password_prompts(cx);
                });
            }
            if let Some(token) = pw_done {
                cx.update(|cx| {
                    crate::prompt::close_id(token, cx);
                    pump_password_prompts(cx);
                });
            }
            if finished {
                ended = true;
                // the result card goes away by itself, and the ring and the pulse after the last one: wake the windows up then
                cx.update(|cx| {
                    notify_in(cx, &entity, xfer::CARD_CANCELLED_MS + 100);
                    notify_in(cx, &entity, xfer::CARD_DONE_MS + 100);
                    notify_in(cx, &entity, xfer::RING_FADE_MS + 100);
                });
                break;
            }
        }
        if !ended {
            // worker died without reporting (panic / spawn failure): don't spin forever
            let mut pw_done: Option<u64> = None;
            let _ = entity.update(cx, |ops, cx| {
                if let Some(op) = ops.ops.iter_mut().find(|o| o.id == id) {
                    op.phase = OpPhase::Failed(t!("İşlem beklenmedik şekilde sonlandı").into());
                    op.ended = Some(Instant::now());
                    op.question = None;
                }
                // SF-031-C: release a prompt the dead worker was waiting on
                ops.password_queue.retain(|r| r.op_id != id);
                match ops.password_active.take() {
                    Some(a) if a.op_id == id => {
                        let _ = a.reply.borrow_mut().take();
                        pw_done = Some(a.token);
                    }
                    other => ops.password_active = other,
                }
                ops.ended_one();
                ops.unseen_failure |= !ops.open;
                cx.notify();
            });
            if let Some(token) = pw_done {
                let _ = cx.update(|cx| {
                    crate::prompt::close_id(token, cx);
                    pump_password_prompts(cx)
                });
            }
        }
        let _ = cx.update(|cx| crate::background::op_finished(&entity, id, cx));
        if let Some(done) = on_done {
            let _ = cx.update(|cx| done(ok, cx));
        }
    })
    .detach();
    id
}

/// Gives a finished operation its final words and, optionally, one button (the folder
/// organizer: "12 dosya düzenlendi" and "Geri al"). `title: None` keeps the title.
pub fn set_result(cx: &mut App, id: u64, title: Option<String>, action: Option<ResultAction>) {
    let Some(entity) = cx.try_global::<OpsGlobal>().map(|g| g.0.clone()) else { return };
    entity.update(cx, |ops, cx| {
        if let Some(op) = ops.ops.iter_mut().find(|o| o.id == id) {
            if let Some(t) = title {
                op.title = t;
            }
            op.action = action;
        }
        cx.notify();
    });
}

/// A button on a running operation that stays when it ends ("İzle": play a video while it downloads).
pub fn set_live_action(cx: &mut App, id: u64, action: ResultAction) {
    let Some(entity) = cx.try_global::<OpsGlobal>().map(|g| g.0.clone()) else { return };
    entity.update(cx, |ops, cx| {
        if let Some(op) = ops.ops.iter_mut().find(|o| o.id == id) {
            op.action = Some(action);
            op.live = true;
        }
        cx.notify();
    });
}

/// Takes a finished operation off the list (an automatic run that found nothing to do should
/// not leave a row behind).
pub fn remove(cx: &mut App, id: u64) {
    let Some(entity) = cx.try_global::<OpsGlobal>().map(|g| g.0.clone()) else { return };
    entity.update(cx, |ops, cx| {
        ops.ops.retain(|o| o.id != id || o.phase == OpPhase::Running);
        cx.notify();
    });
}

fn short(p: &Path) -> String {
    rf_core::history::display_name(p)
}

/// Copy/move with progress in the Status Center.
pub fn transfer(cx: &mut App, kind: Transfer, sources: Vec<std::path::PathBuf>, dest: std::path::PathBuf) {
    transfer_ex(cx, kind, sources, dest, true)
}

/// Like [`transfer`], then `after` on the UI thread with the items that arrived at the top of
/// `dest` (new copies, merged folders), e.g. to select them.
pub fn transfer_then(cx: &mut App, kind: Transfer, sources: Vec<std::path::PathBuf>, dest: std::path::PathBuf, after: impl FnOnce(Vec<std::path::PathBuf>, &mut App) + 'static) {
    transfer_inner(cx, kind, sources, dest, true, Some(Box::new(after)));
}

/// Pastes the clipboard's VIRTUAL files into `dest`: files that exist only in the program that copied them, which hands their bytes
/// over while they are written (`rf_win::vfiles`, which says what is written and what never is). A tracked operation like a copy:
/// its progress is in bytes when the source told the sizes and in files when it did not, and it can be cancelled. Then `after` on
/// the UI thread with the top-level items that arrived. Not into an archive.
///
/// Names already in the folder are asked about first, as Explorer asks (issue 673: files copied in a Remote Desktop window were
/// pasted as "test (2).txt" where Explorer offers to replace them): replace, skip, keep both, or cancel the paste.
pub fn paste_virtual(cx: &mut App, dest: std::path::PathBuf, after: impl FnOnce(Vec<std::path::PathBuf>, &mut App) + 'static) {
    if crate::archive_view::split(&dest).is_some() {
        return;
    }
    let (tx, rx) = futures::channel::oneshot::channel();
    let look_in = dest.clone();
    // (OLE wants a thread of its own, as the paste itself has)
    let _ = std::thread::Builder::new().name("rf-vfiles-clash".into()).spawn(move || {
        let _ = tx.send(rf_win::vfiles::clipboard_clashes(&look_in).unwrap_or_default());
    });
    cx.spawn(async move |cx| {
        let clashes = rx.await.unwrap_or_default();
        let choice = if clashes.is_empty() {
            Some(rf_win::vfiles::Clash::KeepBoth)
        } else {
            let asked = cx.update(|cx| {
                let window = cx.active_window()?;
                window
                    .update(cx, |_, window, cx| {
                        let message = if clashes.len() == 1 {
                            format!("{}: {}", t!("Bu ad hedefte zaten var"), clashes[0])
                        } else {
                            format!("{} {}", clashes.len(), t!("öğe hedefte zaten var"))
                        };
                        let labels = vec![
                            (t!("Değiştir").into(), crate::prompt::Kind::Primary),
                            (t!("Atla").into(), crate::prompt::Kind::Normal),
                            (t!("İkisini de tut").into(), crate::prompt::Kind::Normal),
                            (t!("İptal").into(), crate::prompt::Kind::Normal),
                        ];
                        crate::prompt::pick_rich(t!("Yapıştır"), message, None, labels, window, cx)
                    })
                    .ok()
            });
            match asked {
                Some(rx) => match rx.await {
                    Ok(0) => Some(rf_win::vfiles::Clash::Replace),
                    Ok(1) => Some(rf_win::vfiles::Clash::Skip),
                    Ok(2) => Some(rf_win::vfiles::Clash::KeepBoth),
                    _ => None,
                },
                // (no window to ask in: nothing is written over)
                None => Some(rf_win::vfiles::Clash::KeepBoth),
            }
        };
        if let Some(clash) = choice {
            cx.update(|cx| paste_virtual_as(cx, dest, clash, after));
        }
    })
    .detach();
}

fn paste_virtual_as(cx: &mut App, dest: std::path::PathBuf, clash: rf_win::vfiles::Clash, after: impl FnOnce(Vec<std::path::PathBuf>, &mut App) + 'static) {
    let title = format!("{}: {}", t!("Yapıştırılıyor"), short(&dest));
    let unread = t!("Kaynaktan okunamadı").to_string();
    let arrived = Arc::new(std::sync::Mutex::new(Vec::new()));
    let out = arrived.clone();
    start_with(
        cx,
        title,
        move |t| {
            let got = rf_win::vfiles::paste_clipboard_with(
                &dest,
                clash,
                &mut |p| {
                    let current = p.current.map(str::to_string);
                    if p.bytes.1 > 0 {
                        t.bytes.set(p.bytes.0, p.bytes.1);
                        (t.on_progress)(1000, (u128::from(p.bytes.0.min(p.bytes.1)) * 1000 / u128::from(p.bytes.1)) as u32, current);
                    } else {
                        (t.on_progress)(p.files.1.max(1) as u32, p.files.0 as u32, current);
                    }
                },
                &t.cancel,
            )?;
            *out.lock().unwrap() = got.arrived;
            if got.failed > 0 {
                anyhow::bail!("{unread} ({}): {}", got.failed, got.first_error.unwrap_or_default());
            }
            Ok(!got.cancelled)
        },
        Some(Box::new(move |_, cx| {
            let list = std::mem::take(&mut *arrived.lock().unwrap());
            after(list, cx)
        })),
    );
}

/// `record = false` for undo/redo replays (they must not land on the undo stack again).
/// The folders copies and moves are writing into right now, with when each began (see [`still_arriving`]) and the names of the
/// items they bring (see [`arriving_names_in`]).
#[allow(clippy::type_complexity)]
static ARRIVING: std::sync::Mutex<Vec<(u64, std::path::PathBuf, std::time::SystemTime, Vec<String>)>> = std::sync::Mutex::new(Vec::new());
static ARRIVING_NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Holds a destination in [`ARRIVING`] for as long as its transfer runs.
struct Arriving(u64);
/// How many names an arrival keeps for marking rows: a huge transfer would otherwise copy its whole
/// selection into every redraw of the destination list (SF-008: memory and CPU at 256,000 items).
const ARRIVING_NAMES_MAX: usize = 1024;
impl Arriving {
    /// Holds `dest` for a transfer of `sources`: the items named as they are arrive in `dest`.
    fn bringing(dest: &std::path::Path, sources: &[std::path::PathBuf]) -> Self {
        let id = ARRIVING_NEXT.fetch_add(1, Ordering::Relaxed);
        let names = sources.iter().take(ARRIVING_NAMES_MAX).filter_map(|s| s.file_name().map(|n| n.to_string_lossy().into_owned())).collect();
        ARRIVING.lock().unwrap().push((id, dest.to_path_buf(), std::time::SystemTime::now(), names));
        Arriving(id)
    }
}
impl Drop for Arriving {
    fn drop(&mut self) {
        ARRIVING.lock().unwrap().retain(|(id, _, _, _)| *id != self.0);
    }
}

/// The names of the items copies and moves are writing into `dir` right now (a folder copied in is listed while its files still
/// arrive): the list marks them (Discord, 2026-12-01: "mark a folder that's still being copied into"). Empty, without a lock held
/// long, when nothing is being written there.
pub fn arriving_names_in(dir: &std::path::Path) -> Vec<String> {
    ARRIVING.lock().unwrap().iter().filter(|(_, d, _, _)| d.as_path() == dir).flat_map(|(_, _, _, n)| n.iter().cloned()).collect()
}

/// Whether `item` is still being written by a copy or move that runs now: it sits directly in that transfer's destination and was
/// made after the transfer began. Renaming it then would leave the transfer writing under the old name, which it makes again
/// (issue 297: "x - Copy" came back with the files going on into it).
pub fn still_arriving(item: &std::path::Path) -> bool {
    let Some(parent) = item.parent() else { return false };
    let jobs: Vec<std::time::SystemTime> = ARRIVING.lock().unwrap().iter().filter(|(_, d, _, _)| d.as_path() == parent).map(|(_, _, t, _)| *t).collect();
    if jobs.is_empty() {
        return false;
    }
    // (a second of slack: the file system keeps the creation time coarser than the clock)
    let made = std::fs::metadata(item).and_then(|m| m.created()).ok();
    made.is_some_and(|m| jobs.iter().any(|t| m + std::time::Duration::from_secs(1) >= *t))
}

pub fn transfer_ex(cx: &mut App, kind: Transfer, sources: Vec<std::path::PathBuf>, dest: std::path::PathBuf, record: bool) {
    transfer_inner(cx, kind, sources, dest, record, None);
}

// SF-024-D / #1632: a merging move removes emptied source folders. Replay is
// grouped by those original parents. Only replay may recreate a missing local
// parent, not an ordinary paste to a folder that vanished in the meantime.
fn prepare_move_replay(dest: &Path) -> std::io::Result<()> {
    if !dest.is_absolute() || is_shell_name(dest) || rf_win::localized::is_network(dest) {
        return Ok(());
    }
    std::fs::create_dir_all(dest)
}

#[allow(clippy::type_complexity)]
fn transfer_inner(
    cx: &mut App,
    kind: Transfer,
    sources: Vec<std::path::PathBuf>,
    dest: std::path::PathBuf,
    record: bool,
    after: Option<Box<dyn FnOnce(Vec<std::path::PathBuf>, &mut App)>>,
) {
    // into a folder inside an archive: add to the archive (copy semantics; RAR/ISO refuse)
    if let Some((archive, inner)) = crate::archive_view::split(&dest) {
        crate::archive_view::add_into(cx, archive, inner, sources);
        return;
    }
    // onto an FTP server: the server's own upload, folders with all they hold (Windows' FTP folder cannot be reached through its
    // engine, issue 223); a move deletes the local items once they are all up
    if rf_win::ftp::is_ftp(&dest) {
        let url = dest.to_string_lossy().replace('\\', "/");
        let title = format!("{}: {} → {}", t!("Kopyalanıyor"), named(&sources), short(&dest));
        let (reread, noted) = reread_after();
        let on_done: OnDone = Box::new(move |_, cx: &mut App| {
            if let Some(f) = after {
                f(Vec::new(), cx);
            }
            reread(cx);
        });
        start_file_op(
            cx,
            title,
            move |t| {
                noted.note(kind, &sources, &dest);
                for s in &sources {
                    if t.cancel.load(Ordering::Relaxed) { return Ok(false); }
                    rf_win::ftp::upload_tree(s, &url)?;
                }
                if t.cancel.load(Ordering::Relaxed) { return Ok(false); }
                if kind == Transfer::Move {
                    return fileops::delete_tracked(&sources, false, t);
                }
                Ok(true)
            },
            Some(on_done),
        );
        return;
    }
    let verb = match kind {
        Transfer::Copy => t!("Kopyalanıyor"),
        Transfer::Move => t!("Taşınıyor"),
    };
    let title = format!("{verb}: {} → {}", named(&sources), short(&dest));
    let s = cx.global::<crate::settings::Settings>();
    let (fast, verify, limit) = (s.fast_file_ops, s.copy_verify.engine(), u64::from(s.copy_speed_limit) << 20);
    rf_win::fastcopy::DROP_WSL_ZONE.store(s.wsl_drop_zone, std::sync::atomic::Ordering::Relaxed);
    rf_win::fastcopy::set_disk_overrides(s.copy_disk_kinds.iter().map(|(drive, kind)| (drive.clone(), *kind)).collect());
    let arrived = Arc::new(std::sync::Mutex::new(Vec::<std::path::PathBuf>::new()));
    let landed = arrived.clone();
    let top = dest.clone();
    let (reread, noted) = reread_after();
    let on_done: OnDone = Box::new(move |_, cx: &mut App| {
        if let Some(f) = after {
            f(std::mem::take(&mut *arrived.lock().unwrap()), cx);
        }
        reread(cx);
        // (the lists drop their "still arriving" marks: see `arriving_names_in`)
        cx.refresh_windows();
    });
    // the strip's sentence, what the finished card opens, and the mark that tells its "Geri al" which undo record is its own
    let words = match kind {
        Transfer::Copy => t!("{items} kopyalanıyor: {dest}"),
        Transfer::Move => t!("{items} taşınıyor: {dest}"),
    }
    .replace("{items}", &named(&sources))
    .replace("{dest}", &short(&dest));
    let open_dest = dest.clone();
    let mark = Arc::new(std::sync::Mutex::new(None::<std::path::PathBuf>));
    let marker = mark.clone();
    let listed = card_names(&sources);
    let id = start_file_op(cx, title, move |t| {
        // (the name index waits while this runs: SF-008)
        let _busy = rf_win::activity::begin();
        let _arriving = Arriving::bringing(&dest, &sources);
        noted.note(kind, &sources, &dest);
        t.set_verify(verify);
        t.limit.store(limit, Ordering::Relaxed);
        if !record && kind == Transfer::Move && !sources.is_empty() && !t.cancel.load(Ordering::Relaxed) {
            // SF-029-A (issue 3283): refuse a folder into itself before `prepare_move_replay` makes a destination that does
            // not exist yet (both engines refuse too; this keeps "nothing was made" true for the Shell engine's Move as well).
            // Copy and recorded moves need no check here: an engine's first step is the same refusal, before anything is written.
            rf_win::fileops::refuse_into_own_folder(&sources, &dest)?;
            prepare_move_replay(&dest)?;
        }
        // our engine (conflicts asked in one list); Windows' engine when it is turned off
        // (a phone's folder or an FTP server on either side: only Windows' engine reaches them)
        let r = if fast && !is_shell_name(&dest) && !sources.iter().any(|s| is_shell_name(s)) {
            rf_win::fastcopy::transfer(kind, &sources, &dest, t.clone())
        } else {
            fileops::transfer_tracked(kind, &sources, &dest, t.clone())
        };
        let items = t.take_finished_results();
        // what now sits directly in the destination: the new item, or the folder a merge went into
        let mut tops: Vec<std::path::PathBuf> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for it in &items {
            if let Some(first) = it.dst.strip_prefix(&top).ok().and_then(|rel| rel.components().next()) {
                let p = top.join(first);
                if seen.insert(p.clone()) {
                    tops.push(p);
                }
            }
        }
        // what came onto this PC from elsewhere (another drive, a phone, a share) is noted for Home's recent list (issue 421)
        if comes_from_elsewhere(&sources, &top) {
            crate::places::note_arrivals(&tops);
        }
        *landed.lock().unwrap() = tops;
        if record && !items.is_empty() {
            *marker.lock().unwrap() = items.first().map(|it| it.dst.clone());
            crate::undo::push(crate::undo::UndoOp::Transferred { kind, items });
        }
        r
    }, Some(on_done));
    set_extras(cx, id, Some(words), Some(open_dest), record.then_some(mark));
    set_card_names(cx, id, listed);
}

/// What an operation's worker found the operation may change, for the panes to be read again when it is over (see [`reread_after`]).
struct Noted(Arc<std::sync::Mutex<rf_core::touched::Touched>>);
impl Noted {
    /// Called on the worker, before it begins (it asks the system what kind of drives these are, which the UI thread must not wait for).
    fn note(&self, kind: Transfer, sources: &[std::path::PathBuf], dest: &Path) {
        *self.0.lock().unwrap() = rf_core::touched::Touched::by_transfer(kind == Transfer::Move, sources, dest, mapped_drives(), rf_win::localized::is_network);
    }

    /// [`Self::note`] for a deletion.
    fn note_delete(&self, paths: &[std::path::PathBuf]) {
        *self.0.lock().unwrap() = rf_core::touched::Touched::by_delete(paths, mapped_drives(), rf_win::localized::is_network);
    }
}

fn mapped_drives() -> rf_core::touched::Mapped {
    rf_core::touched::Mapped::new(rf_win::drives::mapped_drives())
}

/// A WSL distribution's folder and many network drives send no change notices: after Cut and Paste the moved files stayed in the pane
/// they were cut from (and in any other tab or window showing that folder), and so did deleted ones (Discord, 2026-11-23: "After
/// deleting files from a WSL drive, they remain visible"). Gives what reads those panes again once the operation is over, however it ended (a cancelled move has moved some of its files), and what the worker tells the folders to.
fn reread_after() -> (impl FnOnce(&mut App) + 'static, Noted) {
    let touched = Arc::new(std::sync::Mutex::new(rf_core::touched::Touched::default()));
    let noted = Noted(touched.clone());
    let reread = move |cx: &mut App| {
        let touched = std::mem::take(&mut *touched.lock().unwrap());
        crate::workspace::reread_touched(&touched, cx);
    };
    (reread, noted)
}

/// Whether a copy or a move brings things from another drive, a phone or a share onto `dest` (not just from one folder of the same
/// drive to another). Pure.
fn comes_from_elsewhere(sources: &[std::path::PathBuf], dest: &std::path::Path) -> bool {
    let root = |p: &std::path::Path| p.components().next().map(|c| c.as_os_str().to_string_lossy().to_lowercase());
    sources.iter().any(|s| is_shell_name(s) || root(s) != root(dest))
}

/// Words for the strip, a folder for the finished card to open, and the mark that tells the
/// card's "Geri al" which undo record is this operation's own (see `undo::last_made`).
pub fn set_extras(cx: &mut App, id: u64, words: Option<String>, open_dest: Option<std::path::PathBuf>, undo_mark: Option<Arc<std::sync::Mutex<Option<std::path::PathBuf>>>>) {
    let Some(entity) = cx.try_global::<OpsGlobal>().map(|g| g.0.clone()) else { return };
    entity.update(cx, |ops, cx| {
        if let Some(op) = ops.ops.iter_mut().find(|o| o.id == id) {
            op.words = words;
            op.open_dest = open_dest;
            op.undo_mark = undo_mark;
        }
        cx.notify();
    });
}

/// Gives operation `id` the names of the items it works on (its card's tooltip lists them when there are several).
pub fn set_names(cx: &mut App, id: u64, paths: &[std::path::PathBuf]) {
    set_card_names(cx, id, card_names(paths));
}

// Keep only the tooltip's prefix while moving the whole selection to the worker.
fn card_names(paths: &[std::path::PathBuf]) -> (usize, Vec<String>) {
    let names = paths.iter().take(NAMES_SHOWN).map(|p| rf_core::history::display_name(p)).collect();
    (paths.len(), names)
}

fn set_card_names(cx: &mut App, id: u64, (total, names): (usize, Vec<String>)) {
    if total < 2 {
        return;
    }
    let Some(entity) = cx.try_global::<OpsGlobal>().map(|g| g.0.clone()) else { return };
    entity.update(cx, |ops, _| {
        if let Some(op) = ops.ops.iter_mut().find(|o| o.id == id) {
            op.names_total = total;
            op.names = names;
        }
    });
}

/// The tooltip of a card's title: the title, and under it the items' names one a line (at most [`NAMES_SHOWN`], then how many
/// more). Pure.
fn title_tooltip(title: &str, names: &[String], total: usize) -> String {
    if total < 2 {
        return title.to_string();
    }
    let mut out = String::from(title);
    for n in names.iter().take(NAMES_SHOWN) {
        out.push('\n');
        out.push_str("• ");
        out.push_str(n);
    }
    if total > names.len() {
        out.push('\n');
        out.push_str(&t!("ve {n} öğe daha").replace("{n}", &(total - names.len()).to_string()));
    }
    out
}

/// How many names a card's tooltip lists.
const NAMES_SHOWN: usize = 20;

/// A copy or move cut off by a crash or a shutdown: asked about once the main window is up
/// (Resume / Discard / Later), one job at a time.
pub fn offer_resume(cx: &mut App) {
    let found = cx.background_spawn(async {
        // let the window settle first; the scan itself is a directory listing
        std::thread::sleep(std::time::Duration::from_millis(700));
        rf_win::fastcopy::interrupted()
    });
    cx.spawn(async move |cx| {
        let list = found.await;
        let Some(job) = list.into_iter().next() else { return };
        cx.update(|cx| {
            let Some(w) = cx.active_window().or_else(|| cx.windows().first().copied()) else { return };
            let _ = w.update(cx, |_, window, cx| ask_resume(job, window, cx));
        });
    })
    .detach();
}

fn ask_resume(job: rf_win::fastcopy::Interrupted, window: &mut gpui_kit::Window, cx: &mut App) {
    use crate::prompt::{Button, Kind};
    let title = match job.kind {
        Transfer::Copy => t!("Yarıda kalan bir kopyalama var"),
        Transfer::Move => t!("Yarıda kalan bir taşıma var"),
    };
    let what = format!("{} → {}", named(&job.sources), short(&job.dest));
    let mut msg = format!(
        "{what}\n{} / {} {}\n\n{}",
        job.done.min(job.files),
        job.files,
        t!("dosya tamamlandı"),
        t!("Kaldığı yerden devam edilsin mi? Tamamlanan dosyalar kaynaklarıyla yeniden karşılaştırılır, yarım kalanlar baştan kopyalanır.")
    );
    if !job.undo {
        msg.push_str("\n\n");
        msg.push_str(t!("This job was saved by an older version: Undo will not be available after resuming."));
    }
    let (j1, j2) = (job.clone(), job.clone());
    crate::prompt::show(
        title,
        Some(msg),
        None,
        vec![
            Button::new(t!("Devam et"), Kind::Primary, move |_, _, cx| {
                resume_job(cx, j1.clone());
                offer_resume(cx);
                Ok(())
            }),
            Button::new(t!("Vazgeç"), Kind::Normal, move |_, _, cx| {
                // what was copied stays where it is
                rf_win::fastcopy::discard(&j2.journal);
                offer_resume(cx);
                Ok(())
            }),
            Button::new(t!("Sonra"), Kind::Normal, |_, _, _| Ok(())),
        ],
        window,
        cx,
    );
}

/// Carries a cut-off job on in the Status Center, with its original plan. Its completed files
/// (before the crash and in this resume) become one undo record for the whole operation when the
/// journal carries undo coverage (SF-027-C).
pub fn resume_job(cx: &mut App, job: rf_win::fastcopy::Interrupted) {
    let verb = match job.kind {
        Transfer::Copy => t!("Kopyalanıyor"),
        Transfer::Move => t!("Taşınıyor"),
    };
    let title = format!("{verb}: {} → {}", named(&job.sources), short(&job.dest));
    let limit = u64::from(cx.global::<crate::settings::Settings>().copy_speed_limit) << 20;
    let (reread, noted) = reread_after();
    let open_dest = job.dest.clone();
    let words = match job.kind {
        Transfer::Copy => t!("{items} kopyalanıyor: {dest}"),
        Transfer::Move => t!("{items} taşınıyor: {dest}"),
    }
    .replace("{items}", &named(&job.sources))
    .replace("{dest}", &short(&job.dest));
    let mark = Arc::new(std::sync::Mutex::new(None::<std::path::PathBuf>));
    let marker = mark.clone();
    let undo_supported = job.undo;
    let outcome: Arc<std::sync::Mutex<Option<rf_win::fastcopy::UndoLimit>>> = Arc::new(std::sync::Mutex::new(None));
    let outcome_done = outcome.clone();
    let id_cell = Arc::new(std::sync::Mutex::new(0u64));
    let id_done = id_cell.clone();
    let title_done = title.clone();
    let on_done: OnDone = Box::new(move |_, cx: &mut App| {
        reread(cx);
        let limited = *outcome_done.lock().unwrap();
        if let Some(reason) = limited {
            let id = *id_done.lock().unwrap();
            if id != 0 {
                let note = match reason {
                    rf_win::fastcopy::UndoLimit::LegacyJournal => t!("Undo is unavailable: this job was resumed from an older journal."),
                    rf_win::fastcopy::UndoLimit::SourceMissing => t!("Undo is partial: a source disappeared before it could be confirmed."),
                    rf_win::fastcopy::UndoLimit::UnverifiedDestination => {
                        t!("Undo is partial: a destination could not be confirmed as ours and was left untouched.")
                    }
                };
                crate::status_center::set_result(cx, id, Some(format!("{title_done} — {note}")), None);
            }
        }
    });
    let id = start_file_op(cx, title, move |t| {
        let _busy = rf_win::activity::begin();
        noted.note(job.kind, &job.sources, &job.dest);
        t.limit.store(limit, Ordering::Relaxed);
        let r = rf_win::fastcopy::resume(&job.journal, t.clone());
        let limited = *t.undo_limited.lock().unwrap();
        *outcome.lock().unwrap() = limited;
        let mut items = t.take_finished_results();
        if matches!(limited, Some(rf_win::fastcopy::UndoLimit::LegacyJournal)) {
            items.clear();
        }
        if !items.is_empty() {
            *marker.lock().unwrap() = items.first().map(|it| it.dst.clone());
            crate::undo::push(crate::undo::UndoOp::Transferred { kind: job.kind, items });
        }
        r
    }, Some(on_done));
    *id_cell.lock().unwrap() = id;
    set_extras(cx, id, Some(words), Some(open_dest), undo_supported.then_some(mark));
}

pub fn archive_progress_pub(t: &Tracker) -> impl FnMut(rf_archive::Progress) + '_ {
    archive_progress(t)
}

// Archive workers also poll between skipped chunks, which emit no progress
// (#1951). Cancel must release a paused worker without requiring Resume.
pub(crate) fn archive_cancelled(t: &Tracker) -> bool {
    while t.paused.load(Ordering::Relaxed) && !t.cancel.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(50));
    }
    t.cancel.load(Ordering::Relaxed)
}

/// Archive progress (bytes) → tracker units (permille, fits u32).
fn archive_progress(t: &Tracker) -> impl FnMut(rf_archive::Progress) + '_ {
    move |p: rf_archive::Progress| {
        if archive_cancelled(t) {
            return;
        }
        let total = p.total_bytes.max(1);
        let done = (p.done_bytes.min(total) * 1000 / total) as u32;
        // the bytes too, for a speed in MB/s
        t.bytes.set(p.done_bytes, p.total_bytes);
        (t.on_progress)(1000, done, Some(p.current))
    }
}

/// Where an archive from the file list is extracted.
#[derive(Debug, Clone, PartialEq)]
pub enum ExtractTo {
    /// Its own folder, as is.
    Here,
    /// A new folder named after it, next to it.
    Named,
    /// Its own folder when everything in it is under one folder (or it is a single file),
    /// otherwise a new folder named after it.
    Smart,
    /// This folder, as is.
    Into(std::path::PathBuf),
    /// "Smart", inside this folder (several archives extracted to a chosen folder).
    SmartInto(std::path::PathBuf),
    /// SF-028: a new folder named after the archive inside this folder ("each archive in its own folder").
    NamedInto(std::path::PathBuf),
}

/// Extracts `archives` (SF-031-C: one operation for the whole selection, one archive after another).
/// A protected archive asks for its password just before it is extracted; cancelling the prompt or
/// the operation stops the archives that have not started yet.
pub fn extract_to(cx: &mut App, archives: Vec<std::path::PathBuf>, to: ExtractTo) {
    extract_to_with(cx, archives, to, None)
}

/// [`extract_to`] with an explicit "open the folder afterwards" choice (SF-028: the extract dialog's
/// check box); `None` keeps the setting.
pub fn extract_to_with(cx: &mut App, archives: Vec<std::path::PathBuf>, to: ExtractTo, open_after: Option<bool>) {
    if archives.is_empty() {
        return;
    }
    let title = extract_title(&archives, &to);
    // the folder to open afterwards (at most one, never one per archive: SF-031-C)
    let made: Arc<parking_lot::Mutex<Option<std::path::PathBuf>>> = Arc::new(parking_lot::Mutex::new(None));
    let any_ok = Arc::new(AtomicBool::new(false));
    let (work_archives, work_to) = (archives, to);
    let (made2, any_ok2) = (made.clone(), any_ok.clone());
    let work = move |t: Arc<Tracker>| extract_batch(&work_archives, &work_to, &t, &made2, &any_ok2);
    let done: OnDone = Box::new(move |_ok, cx| {
        let dir = made.lock().take();
        let open = open_after.unwrap_or_else(|| cx.global::<crate::settings::Settings>().open_after_extract);
        if any_ok.load(Ordering::Relaxed) && open && let Some(dir) = dir && dir.is_dir() {
            crate::workspace::route_ipc(dir.to_string_lossy().into_owned(), cx);
        }
    });
    start_with(cx, title, work, Some(done));
}

/// The status card's title for an extraction (one archive or a selection).
fn extract_title(archives: &[std::path::PathBuf], to: &ExtractTo) -> String {
    let explicit = match to {
        ExtractTo::Into(d) | ExtractTo::SmartInto(d) | ExtractTo::NamedInto(d) => Some(d),
        _ => None,
    };
    let what = if archives.len() == 1 { short(&archives[0]) } else { named(archives) };
    match explicit {
        Some(d) => format!("{} {what} → {}", t!("Çıkarılıyor:"), short(d)),
        None => format!("{} {what}", t!("Çıkarılıyor:")),
    }
}

/// Where one archive of a batch goes, and the folder that then holds its result (when it is a new
/// one). Same rules as the one-archive extraction always had (SF-028).
fn extract_destination(archive: &Path, to: &ExtractTo, opts: &rf_archive::Options) -> (std::path::PathBuf, Option<std::path::PathBuf>) {
    let parent = archive.parent().map(|p| p.to_path_buf()).unwrap_or_default();
    let smart = |into: &Path| match rf_archive::list_with(archive, opts) {
        Ok(entries) => {
            let (d, r) = rf_archive::smart_dest(archive, into, &entries);
            let r = (r != parent).then_some(r);
            (d, r)
        }
        // (a wrong password and the like: the extraction below reports it)
        Err(_) => {
            let d = rf_archive::named_dir(archive, into);
            (d.clone(), Some(d))
        }
    };
    match to {
        ExtractTo::Here => (parent.clone(), None),
        ExtractTo::Named => {
            let d = rf_archive::smart_extract_dir(archive);
            (d.clone(), Some(d))
        }
        ExtractTo::Into(d) => (d.clone(), Some(d.clone())),
        ExtractTo::Smart => smart(&parent),
        ExtractTo::SmartInto(d) => smart(d),
        ExtractTo::NamedInto(d) => {
            let target = rf_archive::named_dir(archive, d);
            (target.clone(), Some(target))
        }
    }
}

/// The folder to open after a batch: only one (a batch of thousands must not open a window per
/// archive). One archive keeps its own result folder; several open the chosen folder, or the folder
/// holding them for Named/Smart; "here" opens nothing as before.
fn batch_open_target(archives: &[std::path::PathBuf], to: &ExtractTo, single: Option<std::path::PathBuf>) -> Option<std::path::PathBuf> {
    if archives.len() == 1 {
        return single;
    }
    match to {
        ExtractTo::Into(d) | ExtractTo::SmartInto(d) | ExtractTo::NamedInto(d) => Some(d.clone()),
        ExtractTo::Named | ExtractTo::Smart => archives.first().and_then(|a| a.parent()).map(|p| if p.as_os_str().is_empty() { std::path::PathBuf::from(".") } else { p.to_path_buf() }),
        ExtractTo::Here => None,
    }
}

/// Ends a batch consistently: records partial success, fills the one folder to open only when the
/// batch was not cancelled (SF-031-C), and builds the failure report naming the first few archives.
#[allow(clippy::too_many_arguments)]
fn finish_batch(
    archives: &[std::path::PathBuf],
    to: &ExtractTo,
    any_success: bool,
    cancelled: bool,
    single_dir: Option<std::path::PathBuf>,
    failures: &[String],
    made: &Arc<parking_lot::Mutex<Option<std::path::PathBuf>>>,
    any_ok: &Arc<AtomicBool>,
) -> anyhow::Result<bool> {
    any_ok.store(any_success, Ordering::Relaxed);
    let single = if archives.len() == 1 { single_dir } else { None };
    *made.lock() = if any_success && !cancelled { batch_open_target(archives, to, single) } else { None };
    if cancelled {
        return Ok(false);
    }
    if failures.is_empty() {
        return Ok(true);
    }
    let shown: Vec<&str> = failures.iter().take(3).map(String::as_str).collect();
    let more = failures.len().saturating_sub(shown.len());
    let detail = if more > 0 { format!("{} (+{more})", shown.join("; ")) } else { shown.join("; ") };
    let text = t!("Çıkarılamayan arşivler ({f}): {detail}")
        .replace("{f}", &failures.len().to_string())
        .replace("{detail}", &detail);
    Err(anyhow::anyhow!(text))
}

/// Extracts `archives` one after another for one Status Center operation (SF-031-C). One worker
/// thread runs the loop; each archive keeps its own destination rules, overwrite protection, size
/// limits and Zip Slip guards inside `rf_archive::extract_with`. A corrupt or failing archive is
/// recorded and the next one still runs; cancel (or cancelling a password prompt) stops the rest.
/// Returns `Ok(true)` when every archive was extracted, `Ok(false)` when cancelled, `Err` when some
/// failed (naming the first few, with the count).
fn extract_batch(
    archives: &[std::path::PathBuf],
    to: &ExtractTo,
    t: &Tracker,
    made: &Arc<parking_lot::Mutex<Option<std::path::PathBuf>>>,
    any_ok: &Arc<AtomicBool>,
) -> anyhow::Result<bool> {
    let n = archives.len();
    let mut failures: Vec<String> = Vec::new();
    let (mut done_base, mut total_base) = (0u64, 0u64);
    let mut any_success = false;
    let mut single_dir = None;
    for (i, archive) in archives.iter().enumerate() {
        if archive_cancelled(t) {
            return finish_batch(archives, to, any_success, true, single_dir, &failures, made, any_ok);
        }
        let mut opts = crate::archive_view::options(archive);
        let mut wrong_cached = false;
        // SF-031-C: a remembered password that no longer opens the archive is forgotten and asked
        // again in this operation, as browsing an archive does (F3).
        if opts.password.is_some() && rf_archive::needs_password(archive).unwrap_or(false) {
            if let Err(e) = rf_archive::check_password(archive, &opts) {
                if crate::archive_view::password_problem(&e).is_some() {
                    crate::archive_view::set_password(archive, None);
                    opts.password = None;
                    wrong_cached = true;
                }
            }
        }
        if opts.password.is_none() && (wrong_cached || rf_archive::needs_password(archive).unwrap_or(false)) {
            // asked lazily, just before this archive is extracted (probing thousands up front delayed
            // the whole selection and left the batch waiting without a card: SF-031-C)
            let Some(pw) = t.ask_password.as_ref().and_then(|ask| ask(archive, wrong_cached)) else {
                return finish_batch(archives, to, any_success, true, single_dir, &failures, made, any_ok);
            };
            crate::archive_view::set_password(archive, Some(pw.clone()));
            opts.password = Some(pw);
        }
        let (dest, result) = extract_destination(archive, to, &opts);
        let (base_done, base_total, mut cur_total) = (done_base, total_base, 0u64);
        let mut prog = |p: rf_archive::Progress| {
            if archive_cancelled(t) {
                return;
            }
            let total = p.total_bytes.max(1);
            if cur_total == 0 {
                cur_total = p.total_bytes;
            }
            let frac = (p.done_bytes.min(total) * 1000 / total) as u64;
            let done = ((i as u64 * 1000 + frac) / n as u64) as u32;
            t.bytes.set(base_done + p.done_bytes, base_total + p.total_bytes);
            let current = if n > 1 { format!("{} · {}", short(archive), p.current) } else { p.current };
            (t.on_progress)(1000, done, Some(current));
        };
        let res = rf_archive::extract_with(archive, &dest, &opts, &mut prog, &|| archive_cancelled(t));
        drop(prog);
        match res {
            Ok(_) => {
                any_success = true;
                done_base = base_done + cur_total;
                total_base = base_total + cur_total;
                single_dir = result;
            }
            Err(e) if e.downcast_ref::<rf_archive::Cancelled>().is_some() => {
                return finish_batch(archives, to, any_success, true, single_dir, &failures, made, any_ok);
            }
            Err(e) => {
                if crate::archive_view::password_problem(&e) == Some(true) {
                    // forget it: the next attempt asks again
                    crate::archive_view::set_password(archive, None);
                }
                let msg = crate::shellless::op_failure_text(&e);
                failures.push(format!("{}: {}", short(archive), short_name(&msg, 160)));
                // SF-031-C: keep the batch's byte totals monotonic after a failed archive (F6).
                done_base = base_done + cur_total;
                total_base = base_total + cur_total;
            }
        }
    }
    finish_batch(archives, to, any_success, false, single_dir, &failures, made, any_ok)
}

/// Creates `archives` independent archives with options: a password, a 7z dictionary size, parts of a given size.
///
/// Stinger Files change (see CUSTOMIZATIONS.md, "independent archives"): the selection is divided evenly across the
/// archives; an uneven remainder goes into the last one. `archives == 1` is the plain upstream behaviour.
pub fn compress_opts_split(cx: &mut App, sources: Vec<std::path::PathBuf>, dest: std::path::PathBuf, format: rf_archive::Format, level: u32, opts: rf_archive::CompressOptions, archives: usize) {
    let archives = archives.max(1).min(sources.len().max(1));
    let title = archive_title(&sources, &dest, archives);
    start(cx, title, move |t| {
        let cancel = t.cancel.clone();
        let mut prog = archive_progress(&t);
        match compress_many(&sources, &dest, format, level, &opts, archives, &mut prog, &|| cancel.load(Ordering::Relaxed)) {
            Ok(()) => Ok(true),
            Err(e) if e.downcast_ref::<rf_archive::Cancelled>().is_some() => Ok(false),
            Err(e) => Err(e),
        }
    });
}

/// Creates independent ZIP archives under limits (SF-025): each one holds at most `limits.max_files`
/// files and takes at most `limits.max_bytes` bytes once finished (headers, central directory and
/// encryption included). Unlike [`compress_opts_split`] the selection is not divided by count: the
/// walk fills one archive after another, and each one opens on its own.
pub fn compress_zip_limited(cx: &mut App, sources: Vec<std::path::PathBuf>, dest: std::path::PathBuf, level: u32, opts: rf_archive::CompressOptions, limits: rf_archive::SplitLimits) {
    let title = format!("{} {} → {}", t!("Sıkıştırılıyor:"), named(&sources), short(&dest));
    start(cx, title, move |t| {
        let mut prog = archive_progress(&t);
        match rf_archive::compress_zip_parts(&sources, &dest, level, &opts, limits, &mut prog, &|| archive_cancelled(&t)) {
            Ok(_) => Ok(true),
            Err(e) if e.downcast_ref::<rf_archive::Cancelled>().is_some() => Ok(false),
            Err(e) => Err(e),
        }
    });
}

/// RAR through WinRAR's Rar.exe (`level` 0…9).
pub fn compress_rar(cx: &mut App, sources: Vec<std::path::PathBuf>, dest: std::path::PathBuf, level: u32, password: Option<String>) {
    compress_rar_split(cx, sources, dest, level, password, 1)
}

/// RAR through WinRAR's Rar.exe: `archives` independent archives, divided as [`compress_opts_split`] does.
pub fn compress_rar_split(cx: &mut App, sources: Vec<std::path::PathBuf>, dest: std::path::PathBuf, level: u32, password: Option<String>, archives: usize) {
    let archives = archives.max(1).min(sources.len().max(1));
    let title = archive_title(&sources, &dest, archives);
    start(cx, title, move |t| {
        let cancel = t.cancel.clone();
        let mut prog = archive_progress(&t);
        let ranges = archive_ranges(sources.len(), archives);
        for (i, &(start, end)) in ranges.iter().enumerate() {
            if cancel.load(Ordering::Relaxed) {
                return Ok(false);
            }
            let part = archive_part_path(&dest, "rar", i, ranges.len());
            match rf_archive::compress_rar(&sources[start..end], &part, level, password.as_deref(), &mut prog, &|| cancel.load(Ordering::Relaxed)) {
                Ok(_) => {}
                Err(e) if e.downcast_ref::<rf_archive::Cancelled>().is_some() => return Ok(false),
                Err(e) => return Err(e),
            }
        }
        Ok(true)
    });
}

/// The status card's title for an archive run; " ×N" when there is more than one archive.
fn archive_title(sources: &[std::path::PathBuf], dest: &Path, archives: usize) -> String {
    if archives > 1 {
        format!("{} {} → {} ×{archives}", t!("Sıkıştırılıyor:"), named(sources), short(dest))
    } else {
        format!("{} {} → {}", t!("Sıkıştırılıyor:"), named(sources), short(dest))
    }
}

/// How the selection is cut into independent archives: equal first parts, the remainder in the last. Pure.
///
/// SF-015: an empty selection is no archive at all (a part with `start == end` would be an empty archive), and a
/// request for more archives than items is clamped to one item per archive. The caller's loop is sequential, so a
/// huge number never starts a huge number of compressors at once.
fn archive_ranges(total: usize, archives: usize) -> Vec<(usize, usize)> {
    if total == 0 {
        return Vec::new();
    }
    let count = archives.max(1).min(total);
    if count <= 1 {
        return vec![(0, total)];
    }
    let base = total / count;
    (0..count)
        .map(|i| {
            let start = i * base;
            let end = if i + 1 == count { total } else { start + base };
            (start, end)
        })
        .filter(|(start, end)| start < end)
        .collect()
}

/// `dest` for part `index` of `count`: `name-1.zip`, `name-2.zip`, …; the plain name when there is one archive.
fn archive_part_path(dest: &Path, extension: &str, index: usize, count: usize) -> std::path::PathBuf {
    if count <= 1 {
        return dest.to_path_buf();
    }
    let file = dest.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let suffix = format!(".{extension}");
    let stem = file.strip_suffix(&suffix).unwrap_or(&file);
    dest.parent().unwrap_or_else(|| Path::new("")).join(format!("{stem}-{}.{extension}", index + 1))
}

/// Writes the selection as `archives` independent archives through the normal archive core. No sources are deleted.
fn compress_many(
    sources: &[std::path::PathBuf],
    dest: &Path,
    format: rf_archive::Format,
    level: u32,
    opts: &rf_archive::CompressOptions,
    archives: usize,
    progress: &mut dyn FnMut(rf_archive::Progress),
    cancelled: &dyn Fn() -> bool,
) -> anyhow::Result<()> {
    let ranges = archive_ranges(sources.len(), archives);
    for (i, &(start, end)) in ranges.iter().enumerate() {
        if cancelled() {
            return Err(rf_archive::Cancelled.into());
        }
        let part = archive_part_path(dest, format.extension(), i, ranges.len());
        rf_archive::compress_with(&sources[start..end], &part, format, level, opts, &mut *progress, cancelled)?;
    }
    Ok(())
}

pub fn compress(cx: &mut App, sources: Vec<std::path::PathBuf>, dest: std::path::PathBuf, format: rf_archive::Format) {
    compress_level(cx, sources, dest, format, 5)
}

/// `level`: 0 store … 9 smallest.
pub fn compress_level(cx: &mut App, sources: Vec<std::path::PathBuf>, dest: std::path::PathBuf, format: rf_archive::Format, level: u32) {
    let title = format!("{} {} → {}", t!("Sıkıştırılıyor:"), named(&sources), short(&dest));
    start(cx, title, move |t| {
        let cancel = t.cancel.clone();
        let mut prog = archive_progress(&t);
        match rf_archive::compress(&sources, &dest, format, level, &mut prog, &|| cancel.load(Ordering::Relaxed)) {
            Ok(_) => Ok(true),
            Err(e) if e.downcast_ref::<rf_archive::Cancelled>().is_some() => Ok(false),
            Err(e) => Err(e),
        }
    });
}

/// Pictures written in another format next to their originals (the converter). Nothing is replaced: a name that is taken gets a
/// number. The files run a few at a time; one that cannot be read is named when the work ends, and the others are still made.
pub fn convert_pictures(cx: &mut App, sources: Vec<std::path::PathBuf>, format: rf_convert::PictureFormat, options: rf_convert::PictureOptions) {
    let title = format!("{} {} → {}", t!("Dönüştürülüyor:"), named(&sources), format.label());
    start(cx, title, move |t| {
        let progress = |done: u32, total: u32, name: &str| (t.on_progress)(total, done, Some(name.to_string()));
        let outcomes = rf_win::convert::pictures(&sources, format, &options, &t.cancel, &progress);
        let failed: Vec<(String, String)> = outcomes
            .iter()
            .filter_map(|o| o.result.as_ref().err().map(|e| (rf_core::history::display_name(&o.source), format!("{e:#}"))))
            .collect();
        for (name, why) in &failed {
            log::warn!("convert to {}: {name}: {why}", format.label());
        }
        match failed.first() {
            Some((name, why)) => anyhow::bail!(
                "{}",
                t!("{n} dosya dönüştürülemedi. İlki: {name}: {why}").replace("{n}", &failed.len().to_string()).replace("{name}", name).replace("{why}", why)
            ),
            // (stopped before every file was begun: cancelled, not done)
            None => Ok(outcomes.len() == sources.len()),
        }
    });
}

/// A place only Windows' own engine reaches: an item of a shell folder (a phone's, `::{...}`) or of an FTP server.
fn is_shell_name(p: &std::path::Path) -> bool {
    p.to_string_lossy().starts_with("::") || rf_win::ftp::is_ftp(p)
}

/// Items of a shell folder (a phone's) deleted for good by Windows' engine (the device has no recycle bin), then `after`.
pub fn delete_in_shell(cx: &mut App, paths: Vec<std::path::PathBuf>, after: impl FnOnce(&mut App) + 'static) {
    let title = format!("{} {}", t!("Kalıcı olarak siliniyor:"), named(&paths));
    start_file_op(cx, title, move |t| {
        let _busy = rf_win::activity::begin();
        fileops::delete_tracked(&paths, true, t)
    }, Some(Box::new(move |_, cx| after(cx))));
}

pub fn delete(cx: &mut App, paths: Vec<std::path::PathBuf>, permanent: bool) {
    delete_ex(cx, paths, permanent, true)
}

/// What an operation works on, by name: the one item's name, or the first item's name and how many more ("photo1.jpg + 4 more").
/// The cards said "1 item" or "5 items", which did not tell one running operation from another, nor what had just been deleted
/// (issue 296). A long name is cut in its middle, so that its beginning and its extension stay.
fn named(paths: &[std::path::PathBuf]) -> String {
    let Some(first) = paths.first() else { return crate::i18n::items(0) };
    let name = short_name(&rf_core::history::display_name(first), 44);
    match paths.len() - 1 {
        0 => name,
        more => t!("{name} ve {n} öğe daha").replace("{name}", &name).replace("{n}", &more.to_string()),
    }
}

/// `name` in at most `most` characters: its beginning, an ellipsis, its end.
fn short_name(name: &str, most: usize) -> String {
    let chars: Vec<char> = name.chars().collect();
    if chars.len() <= most {
        return name.to_string();
    }
    let tail = most / 3;
    let head = most - tail - 1;
    chars[..head].iter().chain(std::iter::once(&'…')).chain(chars[chars.len() - tail..].iter()).collect()
}

pub fn delete_ex(cx: &mut App, paths: Vec<std::path::PathBuf>, permanent: bool, record: bool) {
    let history = if record && !permanent { DeleteRecord::New } else { DeleteRecord::Skip };
    delete_recorded(cx, paths, permanent, history);
}

pub(crate) enum DeleteRecord {
    Skip,
    New,
    Replay(crate::undo::PendingReplay<'static>),
}

pub(crate) fn delete_recorded(
    cx: &mut App,
    paths: Vec<std::path::PathBuf>,
    permanent: bool,
    mut history: DeleteRecord,
) {
    // a pinned folder that is deleted leaves the sidebar (its question was answered before this)
    for p in &paths {
        crate::places::pins_follow(cx, p, None);
    }
    let title = if permanent {
        format!("{} {}", t!("Kalıcı olarak siliniyor:"), named(&paths))
    } else {
        format!("{} {}", t!("Geri dönüşüm kutusuna taşınıyor:"), named(&paths))
    };
    let fast = cx.global::<crate::settings::Settings>().fast_file_ops;
    let fast_bin = cx.global::<crate::settings::Settings>().fast_recycle;
    let mark = Arc::new(std::sync::Mutex::new(None::<std::path::PathBuf>));
    let marker = mark.clone();
    let listed = card_names(&paths);
    let (reread, noted) = reread_after();
    let on_done: OnDone = Box::new(move |_, cx: &mut App| {
        reread(cx);
        if !permanent {
            crate::workspace::reload_bins(cx);
        }
    });
    let record = !matches!(history, DeleteRecord::Skip) && !permanent;
    let id = start_file_op(cx, title, move |t| {
        // (the name index waits while this runs: SF-008)
        let _busy = rf_win::activity::begin();
        noted.note_delete(&paths);
        // the preview pane lets go of a file it shows from these first (issue 1134, see `release_paths`)
        rf_win::preview_host::release_paths(&paths, std::time::Duration::from_secs(2));
        if let DeleteRecord::Replay(work) = &mut history {
            if t.cancel.load(Ordering::Relaxed) {
                return Ok(false);
            }
            drop(work.begin());
        }
        // permanent: our parallel delete (the shell takes what it can't); recycle bin: the shell
        let r = if permanent && fast {
            rf_win::fastdelete::delete_permanent(&paths, t.clone(), rf_win::fastdelete::threads_for(&paths))
        } else if !permanent && fast_bin {
            // the Recycle Bin by renaming where that is sure (rf_win::fastrecycle: 20,000 files in a moment instead of ~47 s); the
            // rest, and every case it is not sure of, through Windows' engine as before
            let rest = rf_win::fastrecycle::recycle(&paths, &t);
            if t.cancel.load(Ordering::Relaxed) { Ok(false) } else if rest.is_empty() { Ok(true) } else { fileops::delete_tracked(&rest, false, t.clone()) }
        } else {
            fileops::delete_tracked(&paths, permanent, t.clone())
        };
        if record {
            let items = t.take_finished_results();
            if items.is_empty() {
                return r;
            }
            let pairs: Vec<(std::path::PathBuf, std::path::PathBuf)> = items.into_iter().map(|it| (it.src, it.dst)).collect();
            *marker.lock().unwrap() = pairs.first().map(|(_, bin)| bin.clone());
            let op = crate::undo::UndoOp::Recycled { pairs };
            match history {
                DeleteRecord::New => crate::undo::push(op),
                DeleteRecord::Replay(work) => work.recycled(op),
                DeleteRecord::Skip => unreachable!(),
            }
        }
        r
    }, Some(on_done));
    if record {
        set_extras(cx, id, None, None, Some(mark));
    }
    set_card_names(cx, id, listed);
}

/// Title-bar button (top right, like Files): idle icon, a progress bar under it while work
/// runs, red when a failure has not been looked at. Click toggles the flyout.
/// Puts the operations' progress on every main window's taskbar button (when it changed by a
/// tenth of a percent or more).
pub fn sync_taskbar(ops: &Entity<Ops>, cx: &mut App) {
    use rf_win::taskbar_progress::State;
    thread_local! {
        static LAST: std::cell::Cell<(State, usize)> = const { std::cell::Cell::new((State::None, 0)) };
    }
    let state = match ops.read(cx).taskbar() {
        State::Normal(v) => State::Normal((v * 1000.0).round() / 1000.0),
        State::Paused(v) => State::Paused((v * 1000.0).round() / 1000.0),
        State::Error(v) => State::Error((v * 1000.0).round() / 1000.0),
        s => s,
    };
    let windows = crate::workspace::main_windows(cx);
    // (a window opened meanwhile gets the state too)
    if LAST.with(|l| l.get()) == (state, windows.len()) {
        return;
    }
    LAST.with(|l| l.set((state, windows.len())));
    for w in windows {
        let _ = w.update(cx, |_, window, _| {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            if let Ok(RawWindowHandle::Win32(h)) = HasWindowHandle::window_handle(window).map(|h| h.as_raw()) {
                rf_win::taskbar_progress::set(h.hwnd.get(), state);
            }
        });
    }
}

pub fn render_button(ops: &Entity<Ops>, p: &Palette, cx: &App) -> AnyElement {
    let o = ops.read(cx);
    let running = o.running();
    let ring = o.ring_state();
    let (open, unseen) = (o.open, o.unseen_failure);
    let ops = ops.clone();
    let color = if unseen { p.danger } else if running > 0 { p.accent } else { p.text };
    // the ring around the icon: the overall progress, a turning arc before the first report, the failed look in red
    let animate = crate::settings::animations();
    let ring_color = if unseen { p.danger } else { p.accent };
    div()
        .id("status-center")
        // no tooltip while the flyout is open: it would sit on top of the flyout
        .when(!open, |d| d.tooltip(|w, cx| gpui_kit::component::tooltip::Tooltip::new(t!("Durum Merkezi")).build(w, cx)))
        .relative()
        .size(px(32.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(theme::RADIUS_SM)
        .text_color(color)
        .when(open, |d| d.bg(p.pressed))
        .when(!open, |d| d.hover(|s| s.bg(p.hover)))
        .active(|s| s.bg(p.pressed))
        .children(crate::transfer_view::ring_layer(&ring, ring_color, p.text, animate))
        .children(crate::transfer_view::pulse_layer(&ring, p.accent, animate))
        .child(Icon::new(if unseen { L::CircleAlert } else { L::ListChecks }).size(px(16.)))
        .when(running == 0 && matches!(crate::installer::state(), crate::installer::State::Ready(_)), |d| {
            let dot = div().absolute().top(px(5.)).right(px(5.)).size(px(7.)).rounded_full().bg(p.accent);
            // a few seconds of pulse when it becomes ready (an endless one would keep drawing frames)
            let fresh = crate::installer::ready_since().is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(8));
            if fresh {
                let ring = p.accent;
                d.child(dot).child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(theme::RADIUS_SM)
                        .border_2()
                        .border_color(ring)
                        .with_animation(
                            "sc-pulse",
                            Animation::new(std::time::Duration::from_millis(1300)).repeat().with_easing(pulsating_between(0.0, 0.9)),
                            |el, t| el.opacity(t),
                        ),
                )
            } else {
                d.child(dot)
            }
        })
        .when(running > 1, |d| {
            d.child(
                div()
                    .absolute()
                    .top(px(2.))
                    .right(px(2.))
                    .min_w(px(14.))
                    .h(px(14.))
                    .px(px(3.))
                    .rounded_full()
                    .bg(p.accent)
                    .text_color(p.accent_text)
                    .text_size(px(9.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(running.to_string()),
            )
        })
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, window, cx| {
            let owner = window.window_handle();
            ops.update(cx, |o, cx| o.toggle(owner, cx))
        })
        .into_any_element()
}

/// The Status Center flyout under the title-bar button, with a click-away layer behind it.
pub fn render_flyout(ops: &Entity<Ops>, p: &Palette, top: Pixels, cx: &App) -> Option<AnyElement> {
    let o = ops.read(cx);
    if !o.open || !o.in_window {
        return None;
    }
    let any_finished = o.ops.iter().any(|x| x.phase != OpPhase::Running);
    let mut list = v_flex().gap_1();
    // newest first
    for op in o.ops.iter().rev() {
        list = list.child(render_op(ops, op, p));
    }
    let (close_e, clear_e) = (ops.clone(), ops.clone());
    let update = update_row(p);
    let body: AnyElement = if o.ops.is_empty() && update.is_some() {
        div().into_any_element()
    } else if o.ops.is_empty() {
        div()
            .py_6()
            .flex()
            .justify_center()
            .text_sm()
            .text_color(p.text_secondary)
            .child(t!("Devam eden dosya işlemleri yok"))
            .into_any_element()
    } else {
        div().id("sc-list").max_h(px(460.)).overflow_y_scroll().child(list).into_any_element()
    };
    Some(
        div()
            .absolute()
            .inset_0()
            // click-away layer
            .child(
                div()
                    .id("sc-away")
                    .absolute()
                    .inset_0()
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| close_e.update(cx, |o, cx| o.close(cx)))
                    .on_mouse_down(MouseButton::Right, {
                        let e = ops.clone();
                        move |_, _, cx| e.update(cx, |o, cx| o.close(cx))
                    }),
            )
            .child(
                v_flex()
                    .id("sc-flyout")
                    .absolute()
                    .top(top)
                    .right(px(8.))
                    .w(px(400.))
                    .p_1()
                    .rounded(theme::RADIUS)
                    .bg(p.card_bg)
                    .border_1()
                    .border_color(p.border)
                    .shadow_lg()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        h_flex()
                            .px_3()
                            .pt_2()
                            .pb_2()
                            .items_center()
                            .child(div().flex_1().text_sm().font_weight(FontWeight::SEMIBOLD).child(t!("Durum Merkezi")))
                            .child(
                                div()
                                    .id("sc-clear")
                                    .px_2()
                                    .py_1()
                                    .rounded(theme::RADIUS_SM)
                                    .text_xs()
                                    .border_1()
                                    .border_color(p.border)
                                    .when(!any_finished, |d| d.text_color(p.text_tertiary))
                                    .when(any_finished, |d| {
                                        d.hover(|s| s.bg(p.hover))
                                            .active(|s| s.bg(p.pressed))
                                            .on_click(move |_, _, cx| clear_e.update(cx, |o, cx| o.clear_finished(cx)))
                                    })
                                    .child(t!("Tamamlananları temizle")),
                            )
                            .child(panel_close(ops, p, o.running() > 0)),
                    )
                    .children(update)
                    .child(body),
            )
            .into_any_element(),
    )
}

fn panel_close(ops: &Entity<Ops>, p: &Palette, busy: bool) -> impl IntoElement {
    let ops = ops.clone();
    div().id("sc-close").p_1().rounded(theme::RADIUS_SM).hover(|s| s.bg(p.hover))
        .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(if busy { t!("Arka planda sürdür") } else { t!("Kapat") }).build(w, cx))
        .child(Icon::new(L::X).size(px(14.)))
        .on_click(move |_, _, cx| ops.update(cx, |o, cx| o.close(cx)))
}

fn render_op(ops: &Entity<Ops>, op: &OpState, p: &Palette) -> AnyElement {
    let frac = if op.total > 0 { op.done as f32 / op.total as f32 } else { 0.0 };
    let is_paused = op.paused.load(Ordering::Relaxed);
    let running = op.phase == OpPhase::Running;
    let stopping = running && op.cancel.load(Ordering::Relaxed);
    let (ops_e, op_id) = (ops.clone(), op.id);
    let (status, color, icon) = match &op.phase {
        OpPhase::Running if stopping => (t!("Durduruluyor…").to_string(), p.text_secondary, L::LoaderCircle),
        OpPhase::Running if is_paused => (t!("Duraklatıldı").to_string(), p.text_secondary, L::Pause),
        OpPhase::Running => {
            let elapsed = op.started.elapsed().as_secs_f32();
            // speed and time left from the moving average of the last few seconds
            let pace = op.stats.pace(op.secs(), (op.done, op.total), op.bytes.get());
            let text = if op.total == 0 {
                format!("{} {}", elapsed as u64, t!("sn"))
            } else {
                let mut text = crate::i18n::pct(frac * 100.0);
                if let Some(v) = pace.speed.filter(|v| *v >= 1.0) {
                    text = format!("{text} · {}", crate::transfer_view::speed_text(v));
                }
                match pace.eta_secs {
                    Some(r) => format!("{text} · {}", time_left(r as f32)),
                    None => format!("{text} · {} {}", elapsed as u64, t!("sn")),
                }
            };
            (text, p.text_secondary, L::LoaderCircle)
        }
        OpPhase::Done => (t!("Tamamlandı").to_string(), p.accent, L::CircleCheck),
        OpPhase::Cancelled => (t!("İptal edildi").to_string(), p.text_secondary, L::CircleSlash),
        OpPhase::Failed(e) => (format!("{} {}", t!("Hata:"), crate::i18n::td(e)), p.danger, L::CircleAlert),
    };
    let icon_color = match &op.phase {
        OpPhase::Running => p.accent,
        OpPhase::Done => gpui_kit::rgb(0x30D158).into(),
        _ => color,
    };
    h_flex()
        .id(("op", op.id as usize))
        .group("op")
        .gap_3()
        .px_3()
        .py_2()
        .items_start()
        .rounded(theme::RADIUS_SM)
        .hover(|s| s.bg(p.hover))
        .child(div().pt(px(2.)).child(Icon::new(icon).size(px(16.)).text_color(icon_color)))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                // two lines and the whole text under the pointer: one line cut "Moving: a.txt + 1 more → Ne…" before the folder it
                // goes to, and nothing showed the rest (issue 296)
                .child({
                    let whole = title_tooltip(&op.title, &op.names, op.names_total);
                    div()
                        .id(("op-title", op.id as usize))
                        .text_sm()
                        .line_clamp(2)
                        .text_ellipsis()
                        .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(whole.clone()).build(w, cx))
                        .child(op.title.clone())
                })
                .when_some(running.then(|| crate::downloads_view::card_bar(op.id, &p)).flatten(), |d, bar| d.child(bar))
                .when(running && crate::downloads_view::card_bar(op.id, &p).is_none(), |d| {
                    d.child(
                        div()
                            .h(px(3.))
                            .w_full()
                            .rounded_full()
                            .bg(p.pressed)
                            // unknown total (git, network): a short accent segment
                            .child(div().h_full().rounded_full().bg(p.accent).w(relative(if op.total == 0 { 0.15 } else { frac.max(0.02) }))),
                    )
                })
                .child(
                    h_flex()
                        .gap_2()
                        .text_xs()
                        .text_color(p.text_secondary)
                        .child(div().flex_shrink_0().text_color(color).child(status))
                        .children(op.current.clone().filter(|_| running).map(|c| {
                            div().flex_1().min_w_0().overflow_hidden().text_ellipsis().whitespace_nowrap().child(c)
                        }))
                        .children(op.action.as_ref().filter(|_| !running || op.live).map(|(label, run)| {
                            let run = run.clone();
                            div()
                                .id(("op-act", op.id as usize))
                                .flex_shrink_0()
                                .h(px(24.))
                                .flex()
                                .items_center()
                                .px_2()
                                .rounded(theme::RADIUS_SM)
                                .text_color(p.accent)
                                .cursor_pointer()
                                .hover(|s| s.bg(p.pressed))
                                .tab_index(0)
                                .child(label.clone())
                                .on_click(move |_, _, cx| run(cx))
                        })),
                ),
        )
        .when(running && !stopping, |d| {
            d.child(
                div()
                    .id(("op-pause", op.id as usize))
                    .size(px(24.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(theme::RADIUS_SM)
                    .text_color(p.text_secondary)
                    .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(if is_paused { t!("Devam et") } else { t!("Duraklat") }).build(w, cx))
                    .hover(|s| s.bg(p.pressed))
                    .child(Icon::new(if is_paused { L::Play } else { L::Pause }).size(px(12.)))
                    .on_click({
                        let ops_e = ops.clone();
                        move |_, _, cx| ops_e.update(cx, |o, cx| o.toggle_pause(op_id, cx))
                    }),
            )
        })
        .child(
            div()
                .id(("op-x", op.id as usize))
                .size(px(24.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(theme::RADIUS_SM)
                .text_color(p.text_secondary)
                .tooltip(move |w, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(if running { t!("İptal") } else { t!("Kapat") }).build(w, cx)
                })
                .hover(|s| s.bg(p.pressed))
                .child(Icon::new(if stopping { L::LoaderCircle } else if running { L::CircleSlash } else { L::X }).size(px(12.)))
                .on_click(move |_, _, cx| {
                    if running {
                        ops_e.update(cx, |o, cx| o.cancel_op(op_id, cx));
                    } else {
                        ops_e.update(cx, |o, cx| {
                            o.ops.retain(|x| x.id != op_id);
                            cx.notify();
                        })
                    }
                }),
        )
        .into_any_element()
}

/// "~45 sn", "~3 dk", "~1 sa 5 dk" (rounded; it is an estimate).
pub(crate) fn fmt_duration(secs: f32) -> String {
    fmt_duration_with(secs, (crate::t!("sn"), crate::t!("dk"), crate::t!("sa")))
}

/// "~3 dk kaldı": the time a job still needs. One text with the time inside it, so each language puts its word where it belongs
/// ("Noch ~3 Min"). WHY (issue 314): the word alone, "left" in English, came back from the translations as the left SIDE
/// ("3 min Gauche"), in some thirty languages.
pub(crate) fn time_left(secs: f32) -> String {
    crate::t!("{t} kaldı").replace("{t}", &fmt_duration(secs))
}

/// Unit labels are parameters so the formatting is testable without the global language.
fn fmt_duration_with(secs: f32, (sec, min, hour): (&str, &str, &str)) -> String {
    let s = secs.max(1.0).round() as u64;
    if s < 60 {
        return format!("~{s} {sec}");
    }
    // round to whole minutes first, then roll over (3590 s is "~1 sa", never "~60 dk")
    let total_min = (s + 30) / 60;
    if total_min < 60 {
        format!("~{total_min} {min}")
    } else {
        format!("~{} {hour} {} {min}", total_min / 60, total_min % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::{Arc, AtomicBool, Ordering, Tracker};

    #[test]
    fn archive_pause_holds_progress_until_resume_or_cancel() {
        use super::{Duration, archive_progress};
        for cancel in [true, false] {
            let (tx, rx) = std::sync::mpsc::channel();
            let tracker = Tracker::new(Box::new(move |_, _, _| { let _ = tx.send(()); }), Arc::new(AtomicBool::new(false)));
            tracker.paused.store(true, Ordering::Relaxed);
            let flag = if cancel { tracker.cancel.clone() } else { tracker.paused.clone() };
            let (ready, started) = std::sync::mpsc::channel();
            let worker = std::thread::spawn(move || {
                ready.send(()).unwrap();
                archive_progress(&tracker)(rf_archive::Progress { done_bytes: 1, total_bytes: 2, current: "entry".into() });
            });
            started.recv_timeout(Duration::from_secs(3)).unwrap();
            let held = rx.recv_timeout(Duration::from_millis(120));
            flag.store(cancel, Ordering::Relaxed);
            assert_eq!(held, Err(std::sync::mpsc::RecvTimeoutError::Timeout));
            let result = rx.recv_timeout(Duration::from_secs(3));
            if cancel {
                assert_eq!(result, Err(std::sync::mpsc::RecvTimeoutError::Disconnected));
            } else {
                result.unwrap();
            }
            worker.join().unwrap();
        }
    }

    fn sf031c_tmp(tag: &str) -> std::path::PathBuf {
        let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let d = std::env::temp_dir().join(format!("sf031c-{tag}-{}-{nonce}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn sf031c_zip(base: &std::path::Path, name: &str, files: &[(&str, &str)], password: Option<&str>) -> std::path::PathBuf {
        let src = base.join(format!("{name}-src"));
        std::fs::create_dir_all(&src).unwrap();
        let mut sources = Vec::new();
        for (n, body) in files {
            let p = src.join(n);
            if let Some(parent) = p.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(&p, body).unwrap();
            sources.push(p);
        }
        let out = base.join(format!("{name}.zip"));
        let opts = rf_archive::CompressOptions { password: password.map(str::to_string), ..Default::default() };
        rf_archive::compress_with(&sources, &out, rf_archive::Format::Zip, 1, &opts, &mut |_| {}, &|| false).unwrap();
        out
    }

    fn sf031c_tracker(cancel: Arc<AtomicBool>) -> Tracker {
        Tracker::new(Box::new(|_, _, _| {}), cancel)
    }

    #[test]
    fn extract_batch_continues_past_a_corrupt_archive_and_reports_it() {
        use super::{ExtractTo, extract_batch};
        use std::fs;
        let base = sf031c_tmp("corrupt");
        let a = sf031c_zip(&base, "first", &[("a.txt", "alpha")], None);
        let b = sf031c_zip(&base, "last", &[("b.txt", "beta")], None);
        let bad = base.join("broken.zip");
        fs::write(&bad, b"not a zip").unwrap();
        let out = base.join("out");
        let tracker = sf031c_tracker(Arc::new(AtomicBool::new(false)));
        let made = Arc::new(parking_lot::Mutex::new(None::<std::path::PathBuf>));
        let any_ok = Arc::new(AtomicBool::new(false));
        let res = extract_batch(&[a, bad, b], &ExtractTo::NamedInto(out.clone()), &tracker, &made, &any_ok);
        let err = res.unwrap_err().to_string();
        assert!(err.contains("broken"), "{err}");
        assert!(any_ok.load(Ordering::Relaxed));
        assert_eq!(fs::read_to_string(out.join("first").join("a.txt")).unwrap(), "alpha");
        assert_eq!(fs::read_to_string(out.join("last").join("b.txt")).unwrap(), "beta");
        // extract_with makes the destination folder before it opens the archive: the corrupt one may leave an empty folder, no files
        assert!(fs::read_dir(out.join("broken")).map_or(true, |mut d| d.next().is_none()), "broken archive must not leave files");
        assert_eq!(*made.lock(), Some(out));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn extract_batch_asks_lazily_and_stops_the_rest_when_cancelled() {
        use super::{ExtractTo, extract_batch};
        use std::fs;
        let base = sf031c_tmp("password");
        let first = sf031c_zip(&base, "first", &[("a.txt", "alpha")], None);
        let locked = sf031c_zip(&base, "locked", &[("s.txt", "secret")], Some("pw"));
        let last = sf031c_zip(&base, "last", &[("b.txt", "beta")], None);
        assert!(rf_archive::needs_password(&locked).unwrap());
        let out = base.join("out");
        let tracker = sf031c_tracker(Arc::new(AtomicBool::new(false)));
        let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let asked2 = asked.clone();
        let mut tracker2 = tracker;
        tracker2.ask_password = Some(Box::new(move |_, _| {
            asked2.fetch_add(1, Ordering::Relaxed);
            None // the user cancelled the password prompt
        }));
        let made = Arc::new(parking_lot::Mutex::new(None::<std::path::PathBuf>));
        let any_ok = Arc::new(AtomicBool::new(false));
        let res = extract_batch(&[first.clone(), locked.clone(), last.clone()], &ExtractTo::NamedInto(out.clone()), &tracker2, &made, &any_ok);
        assert_eq!(res.unwrap(), false);
        assert_eq!(asked.load(Ordering::Relaxed), 1);
        assert!(out.join("first").join("a.txt").is_file(), "archives before the cancelled prompt stay extracted");
        assert!(!out.join("locked").exists());
        assert!(!out.join("last").exists(), "archives after the cancelled prompt are not started");
        // SF-031-C (F5): partial success is recorded, but a cancelled batch opens no folder
        assert!(any_ok.load(Ordering::Relaxed));
        assert!(made.lock().is_none());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn extract_batch_extracts_a_protected_archive_with_the_entered_password() {
        use super::{ExtractTo, extract_batch};
        use std::fs;
        let base = sf031c_tmp("password-ok");
        let locked = sf031c_zip(&base, "locked", &[("s.txt", "secret")], Some("pw"));
        let out = base.join("out");
        let mut tracker = sf031c_tracker(Arc::new(AtomicBool::new(false)));
        tracker.ask_password = Some(Box::new(|_, _| Some("pw".to_string())));
        let made = Arc::new(parking_lot::Mutex::new(None::<std::path::PathBuf>));
        let any_ok = Arc::new(AtomicBool::new(false));
        let res = extract_batch(&[locked.clone()], &ExtractTo::NamedInto(out.clone()), &tracker, &made, &any_ok);
        assert_eq!(res.unwrap(), true);
        assert_eq!(fs::read_to_string(out.join("locked").join("s.txt")).unwrap(), "secret");
        crate::archive_view::set_password(&locked, None);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn extract_batch_reasks_after_a_wrong_remembered_password() {
        use super::{ExtractTo, extract_batch};
        use std::fs;
        let base = sf031c_tmp("password-wrong-cached");
        let locked = sf031c_zip(&base, "locked", &[("s.txt", "secret")], Some("pw"));
        crate::archive_view::set_password(&locked, Some("stale-wrong".to_string()));
        let out = base.join("out");
        let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let saw_wrong = Arc::new(AtomicBool::new(false));
        let (asked2, saw2) = (asked.clone(), saw_wrong.clone());
        let mut tracker = sf031c_tracker(Arc::new(AtomicBool::new(false)));
        tracker.ask_password = Some(Box::new(move |_, wrong| {
            asked2.fetch_add(1, Ordering::Relaxed);
            if wrong {
                saw2.store(true, Ordering::Relaxed);
            }
            Some("pw".to_string())
        }));
        let made = Arc::new(parking_lot::Mutex::new(None::<std::path::PathBuf>));
        let any_ok = Arc::new(AtomicBool::new(false));
        let res = extract_batch(&[locked.clone()], &ExtractTo::NamedInto(out.clone()), &tracker, &made, &any_ok);
        assert_eq!(res.unwrap(), true);
        assert_eq!(asked.load(Ordering::Relaxed), 1, "a wrong remembered password is asked again");
        assert!(saw_wrong.load(Ordering::Relaxed), "the prompt knows the old password was wrong");
        assert_eq!(fs::read_to_string(out.join("locked").join("s.txt")).unwrap(), "secret");
        crate::archive_view::set_password(&locked, None);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn extract_batch_cancel_before_start_writes_nothing() {
        use super::{ExtractTo, extract_batch};
        let base = sf031c_tmp("cancel");
        let a = sf031c_zip(&base, "one", &[("a.txt", "alpha")], None);
        let out = base.join("out");
        let cancel = Arc::new(AtomicBool::new(true));
        let tracker = sf031c_tracker(cancel);
        let made = Arc::new(parking_lot::Mutex::new(None::<std::path::PathBuf>));
        let any_ok = Arc::new(AtomicBool::new(false));
        let res = extract_batch(&[a], &ExtractTo::NamedInto(out.clone()), &tracker, &made, &any_ok);
        assert_eq!(res.unwrap(), false);
        assert!(!any_ok.load(Ordering::Relaxed));
        assert!(!out.exists());
        assert!(made.lock().is_none());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_batch_opens_at_most_one_folder() {
        use super::{ExtractTo, batch_open_target};
        use std::path::PathBuf;
        let two = vec![PathBuf::from(r"C:\dir\a.zip"), PathBuf::from(r"C:\dir\b.zip")];
        assert_eq!(batch_open_target(&two, &ExtractTo::Named, Some(PathBuf::from("x"))), Some(PathBuf::from(r"C:\dir")));
        assert_eq!(batch_open_target(&two, &ExtractTo::Here, Some(PathBuf::from("x"))), None);
        assert_eq!(batch_open_target(&two, &ExtractTo::NamedInto(PathBuf::from(r"D:\out")), None), Some(PathBuf::from(r"D:\out")));
        assert_eq!(batch_open_target(&two[..1], &ExtractTo::Named, Some(PathBuf::from(r"C:\dir\a"))), Some(PathBuf::from(r"C:\dir\a")));
    }

    /// SF-031-C (F1/F2): a password dialog's answer counts only for the dialog on show, the active
    /// request of a running operation, while the reply is still open.
    #[test]
    fn a_password_answer_needs_the_dialog_on_show_and_a_running_request() {
        use super::password_reply_allowed;
        assert!(password_reply_allowed(Some(7), 7, true, true, true));
        assert!(!password_reply_allowed(Some(8), 7, true, true, true), "superseded dialog");
        assert!(!password_reply_allowed(None, 7, true, true, true), "dialog already closed");
        assert!(!password_reply_allowed(Some(7), 7, false, true, true), "not the active request");
        assert!(!password_reply_allowed(Some(7), 7, true, false, true), "operation cancelled");
        assert!(!password_reply_allowed(Some(7), 7, true, true, false), "already answered");
        assert!(!password_reply_allowed(Some(0), 0, true, true, true), "no dialog id");
    }

    /// SF-031-C manual measurement: one batch of `SF031C_MASS` tiny archives (default 1000) extracted
    /// one after another; prints the elapsed time and peak working set/private bytes. Not in the normal run.
    #[test]
    #[ignore = "manual SF-031-C mass extraction measurement (set SF031C_MASS, default 1000)"]
    fn extract_thousands_of_archives_in_one_batch() {
        use super::{ExtractTo, extract_batch};
        use std::fs;
        let n: usize = std::env::var("SF031C_MASS").ok().and_then(|v| v.parse().ok()).unwrap_or(1000);
        let base = sf031c_tmp("mass");
        let src = base.join("payload.txt");
        fs::write(&src, b"sf031c payload").unwrap();
        let opts = rf_archive::CompressOptions::default();
        let mut zips = Vec::with_capacity(n);
        for i in 0..n {
            let out = base.join(format!("a{i:05}.zip"));
            rf_archive::compress_with(std::slice::from_ref(&src), &out, rf_archive::Format::Zip, 1, &opts, &mut |_| {}, &|| false).unwrap();
            zips.push(out);
        }
        let out_dir = base.join("out");
        let tracker = sf031c_tracker(Arc::new(AtomicBool::new(false)));
        let made = Arc::new(parking_lot::Mutex::new(None::<std::path::PathBuf>));
        let any_ok = Arc::new(AtomicBool::new(false));
        let (ws_before, private_before, _) = rf_win::bench::process_memory(std::process::id()).unwrap();
        let peak = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (peak2, stop2) = (peak.clone(), stop.clone());
        let sampler = std::thread::spawn(move || {
            while !stop2.load(Ordering::Relaxed) {
                if let Some((ws, private, _)) = rf_win::bench::process_memory(std::process::id()) {
                    peak2.fetch_max(ws.max(private), Ordering::Relaxed);
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        let t0 = std::time::Instant::now();
        let res = extract_batch(&zips, &ExtractTo::NamedInto(out_dir.clone()), &tracker, &made, &any_ok);
        let elapsed = t0.elapsed();
        stop.store(true, Ordering::Relaxed);
        let _ = sampler.join();
        let (ws_after, private_after, _) = rf_win::bench::process_memory(std::process::id()).unwrap();
        assert_eq!(res.unwrap(), true);
        assert_eq!(fs::read_to_string(out_dir.join("a00000").join("payload.txt")).unwrap(), "sf031c payload");
        assert_eq!(fs::read_to_string(out_dir.join(format!("a{:05}", n - 1)).join("payload.txt")).unwrap(), "sf031c payload");
        assert_eq!(*made.lock(), Some(out_dir.clone()));
        println!(
            "SF031C_MASS n={n} elapsed_ms={} ws_before={ws_before} ws_after={ws_after} private_before={private_before} private_after={private_after} peak={}",
            elapsed.as_millis(),
            peak.load(Ordering::Relaxed)
        );
        let _ = fs::remove_dir_all(&base);
    }

    // Run each mode alone in a fresh test process so allocator reuse cannot hide the backlog.
    #[test]
    #[ignore = "manual SF-022-C private commit measurement"]
    fn stalled_window_private_commit() {
        use super::{Ev, EventSender, mpsc};
        let mode = std::env::var("SF022_QUEUE").expect("set SF022_QUEUE to old or new");
        let private = || rf_win::bench::process_memory(std::process::id()).unwrap().1;
        let event = |i| Ev::Progress(700_000, i, Some(format!("sample-file-{i:06}.txt")));
        let before = private();
        let after = match mode.as_str() {
            "old" => {
                let (tx, mut rx) = mpsc::unbounded();
                for i in 0..700_000 {
                    tx.unbounded_send(event(i)).unwrap();
                }
                let after = private();
                assert_eq!(std::iter::from_fn(|| rx.try_recv().ok()).count(), 700_000);
                after
            }
            "new" => {
                let pending = Arc::default();
                let (tx, mut rx) = EventSender::new(&pending);
                for i in 0..700_000 {
                    tx.send(event(i)).unwrap();
                }
                let after = private();
                rx.try_recv().unwrap();
                assert!(matches!(&pending.lock().events[..], [Ev::Progress(_, 699_999, _)]));
                after
            }
            _ => panic!("expected old or new"),
        };
        println!("SF022_QUEUE={mode} private before={before} after={after} delta={}", i128::from(after) - i128::from(before));
    }

    #[test]
    fn stalled_window_gets_one_progress_event_and_one_wake() {
        use super::{Ev, EventSender};
        let pending = Arc::default();
        let (tx, mut rx) = EventSender::new(&pending);
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| {
                    for i in 0..25_000 {
                        tx.send(Ev::Progress(100_000, i, Some(i.to_string()))).unwrap();
                    }
                });
            }
        });
        tx.send(Ev::Progress(0, 0, Some("last".into()))).unwrap();
        tx.send(Ev::Progress(100_000, 100_000, None)).unwrap();
        rx.try_recv().unwrap();
        // A producer can run after wake delivery but before the UI takes the batch.
        tx.send(Ev::Progress(0, 0, None)).unwrap();
        assert!(rx.try_recv().is_err());
        let events = std::mem::take(&mut pending.lock().events);
        assert!(matches!(&events[..], [Ev::Progress(100_000, 100_000, Some(name))] if name == "last"));
        tx.send(Ev::Done(Ok(true))).unwrap();
        rx.try_recv().unwrap();
        assert!(tx.send(Ev::Progress(1, 0, None)).is_err());
        assert!(matches!(&pending.lock().events[..], [Ev::Done(Ok(true))]));
    }

    #[test]
    fn progress_preserves_questions_and_releases_waiters_on_close() {
        use super::{Ev, EventSender};
        let pending = Arc::default();
        let (tx, mut rx) = EventSender::new(&pending);
        let (ask, answer) = std::sync::mpsc::channel();
        let (held, retry) = std::sync::mpsc::channel();
        tx.send(Ev::Progress(3, 1, None)).unwrap();
        tx.send(Ev::Ask(vec![], ask)).unwrap();
        tx.send(Ev::Progress(3, 2, None)).unwrap();
        tx.send(Ev::Progress(0, 0, Some("line".into()))).unwrap();
        tx.send(Ev::InUse(vec![], rf_win::fileops::Held::Delete, held)).unwrap();
        rx.try_recv().unwrap();
        let events = std::mem::take(&mut pending.lock().events);
        let [Ev::Progress(3, 1, None), Ev::Ask(_, a), Ev::Progress(3, 2, Some(line)), Ev::InUse(_, _, h)] = &events[..] else {
            panic!("question order changed");
        };
        assert_eq!(line, "line");
        a.send(None).unwrap();
        h.send(true).unwrap();
        assert!(answer.try_recv().unwrap().is_none());
        assert!(retry.try_recv().unwrap());
        let (held, retry) = std::sync::mpsc::channel();
        tx.send(Ev::InUse(vec![], rf_win::fileops::Held::Move, held)).unwrap();
        drop(rx);
        drop(pending);
        assert_eq!(retry.try_recv(), Err(std::sync::mpsc::TryRecvError::Disconnected));
    }

    #[test]
    fn card_names_keep_the_count_but_only_copy_the_visible_prefix() {
        let paths: Vec<_> = (0..1000).map(|i| std::path::PathBuf::from(format!("sample-{i}"))).collect();
        let (total, names) = super::card_names(&paths);
        assert_eq!(total, paths.len());
        assert_eq!(names.len(), super::NAMES_SHOWN);
        assert_eq!(names[0], "sample-0");
        assert_eq!(names.last().unwrap(), &format!("sample-{}", super::NAMES_SHOWN - 1));
        assert_eq!(super::card_names(&[]), (0, Vec::new()));
    }

    #[test]
    fn replay_restores_a_parent_removed_by_a_merging_move() {
        use super::{Transfer, prepare_move_replay};
        use std::fs;
        let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let base = std::env::temp_dir().join(format!("sf024-replay-{}-{nonce}", std::process::id()));
        fs::create_dir(&base).unwrap();
        let src = base.join("source").join("資料");
        let target = base.join("target");
        let merged = target.join("資料");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&merged).unwrap();
        fs::write(src.join("item"), b"move me").unwrap();
        fs::write(merged.join("existing"), b"keep me").unwrap();
        let tracker = || Arc::new(Tracker::new(Box::new(|_, _, _| {}), Arc::new(AtomicBool::new(false))));
        let forward = tracker();
        assert!(rf_win::fastcopy::transfer(Transfer::Move, std::slice::from_ref(&src), &target, forward.clone()).unwrap());
        assert!(!src.exists());
        let items = forward.results.lock().unwrap().clone();
        assert_eq!(items.len(), 1);
        let (original, moved) = (&items[0].src, &items[0].dst);
        assert_eq!(original, &src.join("item"));
        assert_eq!(moved, &merged.join("item"));
        let parent = original.parent().unwrap();
        prepare_move_replay(parent).unwrap();
        assert!(rf_win::fastcopy::transfer(Transfer::Move, std::slice::from_ref(moved), parent, tracker()).unwrap());
        assert_eq!(fs::read(src.join("item")).unwrap(), b"move me");
        assert_eq!(fs::read(merged.join("existing")).unwrap(), b"keep me");
        assert!(!moved.exists());
        assert!(prepare_move_replay(&src.join("item/child")).is_err());
        fs::remove_dir_all(base).unwrap();
    }

    /// Issue 296: several items' card lists their names under the pointer, not only the first and a count.
    #[test]
    fn a_cards_tooltip_names_every_item() {
        let names: Vec<String> = (1..=3).map(|i| format!("f{i}.txt")).collect();
        let tip = super::title_tooltip("Siliniyor: f1.txt ve 2 öğe daha", &names, 3);
        assert_eq!(tip.lines().count(), 4);
        assert!(tip.contains("• f3.txt"));
        assert_eq!(super::title_tooltip("bir", &names[..1], 1), "bir", "one item: the title alone");
        let many: Vec<String> = (0..25).map(|i| i.to_string()).collect();
        assert_eq!(super::title_tooltip("t", &many[..super::NAMES_SHOWN], 25).lines().count(), 1 + super::NAMES_SHOWN + 1);
    }

    use super::{Glance, OpPhase, OpState, Ops, Question, fmt_duration_with, glance_of};
    use rf_core::transfer::{self as xfer, Stage};
    use rf_win::fastcopy::Resolve;
    use std::time::{Duration, Instant};

    #[test]
    fn an_operation_is_named_by_its_item_and_a_long_name_keeps_both_ends() {
        use std::path::PathBuf;
        assert_eq!(super::named(&[PathBuf::from("C:/x/archive.zip")]), "archive.zip");
        let five: Vec<PathBuf> = (1..=5).map(|i| PathBuf::from(format!("C:/x/photo{i}.jpg"))).collect();
        let said = super::named(&five);
        assert!(said.starts_with("photo1.jpg") && said.contains('4'), "{said}");
        let long = super::short_name("a-very-long-name-that-goes-on-and-on-and-on-for-ever-and-a-day.tar.gz", 44);
        assert_eq!(long.chars().count(), 44);
        assert!(long.starts_with("a-very-long-name") && long.ends_with(".tar.gz") && long.contains('…'), "{long}");
        assert_eq!(super::short_name("kısa.txt", 44), "kısa.txt");
    }

    /// Stinger Files: how a selection is divided into independent archives.
    #[test]
    fn independent_archives_divide_the_selection_evenly() {
        assert_eq!(super::archive_ranges(82_000, 4), vec![(0, 20_500), (20_500, 41_000), (41_000, 61_500), (61_500, 82_000)]);
        assert_eq!(super::archive_ranges(82_001, 4).last(), Some(&(61_500, 82_001)), "the remainder is in the last archive");
        assert_eq!(super::archive_ranges(2, 10), vec![(0, 1), (1, 2)], "never more archives than items");
        assert_eq!(super::archive_ranges(0, 4), Vec::<(usize, usize)>::new(), "nothing selected: no archive, not an empty one");
    }

    /// SF-015: arbitrary counts (1, 4, 10, 15, 25, 100) never make an empty part, keep the equal split, and put the
    /// remainder in the last archive.
    #[test]
    fn arbitrary_counts_never_make_an_empty_archive() {
        for total in [1usize, 2, 4, 10, 15, 25, 100] {
            for count in [1usize, 4, 10, 15, 25, 100] {
                let ranges = super::archive_ranges(total, count);
                let expected = count.min(total);
                assert_eq!(ranges.len(), expected, "total {total}, count {count}");
                assert!(ranges.iter().all(|(s, e)| s < e), "no empty part: total {total}, count {count}: {ranges:?}");
                assert_eq!(ranges.first().map(|r| r.0), Some(0));
                assert_eq!(ranges.last().map(|r| r.1), Some(total));
                for w in ranges.windows(2) {
                    assert_eq!(w[0].1, w[1].0, "contiguous: total {total}, count {count}");
                }
                if expected > 1 {
                    let base = total / expected;
                    for (s, e) in &ranges[..expected - 1] {
                        assert_eq!(e - s, base, "equal first parts: total {total}, count {count}");
                    }
                    let (s, e) = ranges[expected - 1];
                    assert!(e - s >= base, "the remainder is in the last: total {total}, count {count}");
                }
            }
        }
    }

    /// Stinger Files: four independent archives are real ZIP files, each with its share; the last has the remainder.
    #[test]
    fn four_independent_archives_are_written_as_zip_files() {
        let dir = std::env::temp_dir().join(format!(
            "rf-archive-split-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut sources = Vec::new();
        for i in 0..10 {
            let file = dir.join(format!("item-{i}.txt"));
            std::fs::write(&file, format!("item {i}")).unwrap();
            sources.push(file);
        }
        let dest = dir.join("result.zip");
        let opts = rf_archive::CompressOptions::default();
        let mut progress = |_: rf_archive::Progress| {};
        super::compress_many(&sources, &dest, rf_archive::Format::Zip, 0, &opts, 4, &mut progress, &|| false).unwrap();
        let counts: Vec<usize> = (1..=4).map(|i| rf_archive::list(&dir.join(format!("result-{i}.zip"))).unwrap().len()).collect();
        assert_eq!(counts, vec![2, 2, 2, 4], "ten items in four archives: three pairs and the last four");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// SF-015: the requested counts are written as that many real ZIP files, each non-empty, and every item lands in
    /// exactly one of them.
    #[test]
    fn one_four_ten_fifteen_twentyfive_and_a_hundred_independent_archives_are_written() {
        let dir = std::env::temp_dir().join(format!(
            "rf-archive-counts-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let opts = rf_archive::CompressOptions::default();
        for count in [1usize, 4, 10, 15, 25, 100] {
            let sub = dir.join(format!("n{count}"));
            std::fs::create_dir_all(&sub).unwrap();
            let total = count.max(4);
            let sources: Vec<std::path::PathBuf> = (0..total)
                .map(|i| {
                    let f = sub.join(format!("i{i}.txt"));
                    std::fs::write(&f, format!("item {i}")).unwrap();
                    f
                })
                .collect();
            let dest = sub.join("result.zip");
            let mut progress = |_: rf_archive::Progress| {};
            super::compress_many(&sources, &dest, rf_archive::Format::Zip, 0, &opts, count, &mut progress, &|| false).unwrap();
            let made = count.min(total);
            let counts: Vec<usize> = (1..=made)
                .map(|i| {
                    let p = if made <= 1 { dest.clone() } else { sub.join(format!("result-{i}.zip")) };
                    rf_archive::list(&p).unwrap().len()
                })
                .collect();
            assert_eq!(counts.iter().sum::<usize>(), total, "every item lands in one archive (count {count})");
            assert!(counts.iter().all(|&n| n > 0), "no empty archive (count {count}): {counts:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// SF-015: the same split through WinRAR's Rar.exe. Ignored: needs a real WinRAR. Each part
    /// must list and extract its share, and the union must be every selected item once.
    #[test]
    #[ignore = "needs WinRAR's Rar.exe"]
    fn independent_rar_archives_are_valid_and_hold_every_item() {
        if rf_archive::rar_exe().is_none() {
            return;
        }
        let dir = std::env::temp_dir().join(format!(
            "rf-rar-split-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let sources: Vec<std::path::PathBuf> = (0..7)
            .map(|i| {
                let f = dir.join(format!("item-{i}.txt"));
                std::fs::write(&f, format!("rar item {i}")).unwrap();
                f
            })
            .collect();
        let dest = dir.join("result.rar");
        let ranges = super::archive_ranges(sources.len(), 3);
        let mut seen: Vec<String> = Vec::new();
        for (i, &(start, end)) in ranges.iter().enumerate() {
            let part = super::archive_part_path(&dest, "rar", i, ranges.len());
            let mut progress = |_: rf_archive::Progress| {};
            rf_archive::compress_rar(&sources[start..end], &part, 1, None, &mut progress, &|| false).unwrap();
            let entries = rf_archive::list(&part).unwrap();
            assert_eq!(entries.iter().filter(|e| !e.is_dir).count(), end - start, "part {i} holds its share");
            seen.extend(entries.into_iter().filter(|e| !e.is_dir).map(|e| e.path));
            let out = dir.join(format!("out-{i}"));
            rf_archive::extract(&part, &out, &mut |_| {}, &|| false).unwrap();
            for item in &sources[start..end] {
                let name = item.file_name().unwrap().to_string_lossy();
                let extracted = out.join(name.as_ref());
                assert_eq!(std::fs::read(&extracted).unwrap(), std::fs::read(item).unwrap(), "part {i}, {name}");
            }
        }
        seen.sort();
        seen.dedup();
        assert_eq!(seen.len(), sources.len(), "every selected item is in exactly one RAR");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_item_a_running_copy_makes_is_still_arriving_and_older_ones_are_not() {
        let dir = std::env::temp_dir().join(format!("rf-arriving-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let old = dir.join("old.txt");
        std::fs::write(&old, b"x").unwrap();
        std::thread::sleep(Duration::from_millis(1500));
        let job = super::Arriving::bringing(&dir, &[]);
        let new = dir.join("x - Copy");
        std::fs::create_dir(&new).unwrap();
        assert!(super::still_arriving(&new), "made by the running copy");
        assert!(!super::still_arriving(&old), "there before the copy began");
        assert!(!super::still_arriving(&std::env::temp_dir().join("elsewhere")), "not in the destination");
        drop(job);
        assert!(!super::still_arriving(&new), "the copy is over");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn op(id: u64, title: &str, phase: OpPhase, done: u32, total: u32) -> OpState {
        OpState { total, done, phase, ..OpState::new(id, title.into(), Default::default(), Default::default(), Default::default()) }
    }

    #[test]
    fn a_window_without_a_status_button_sees_the_running_operation_and_the_failure() {
        assert_eq!(glance_of(&[]), Glance::default());
        let ops = [
            op(1, "old", OpPhase::Failed("access denied".into()), 3, 3),
            op(2, "copy", OpPhase::Done, 5, 5),
            op(3, "move", OpPhase::Running, 1, 4),
            op(4, "later", OpPhase::Running, 0, 0),
        ];
        let g = glance_of(&ops);
        assert_eq!(g.running, Some(("later".into(), None)), "the newest running one; no percentage before the first report");
        assert_eq!(g.failed, Some((1, "access denied".into())));
        let g = glance_of(&ops[..3]);
        assert_eq!(g.running, Some(("move".into(), Some(25))));
        // the newest failure wins, and a finished operation is not "running"
        let ops = [op(1, "a", OpPhase::Failed("x".into()), 0, 1), op(2, "b", OpPhase::Failed("y".into()), 0, 1), op(3, "c", OpPhase::Cancelled, 0, 1)];
        assert_eq!(glance_of(&ops), Glance { running: None, failed: Some((2, "y".into())) });
        // done past total does not exceed 100
        assert_eq!(glance_of(&[op(1, "z", OpPhase::Running, 9, 4)]).running, Some(("z".into(), Some(100))));
    }

    #[test]
    fn durations() {
        let u = ("sn", "dk", "sa");
        assert_eq!(fmt_duration_with(0.2, u), "~1 sn");
        assert_eq!(fmt_duration_with(45.0, u), "~45 sn");
        assert_eq!(fmt_duration_with(150.0, u), "~3 dk");
        assert_eq!(fmt_duration_with(3580.0, u), "~1 sa 0 dk");
        assert_eq!(fmt_duration_with(3900.0, u), "~1 sa 5 dk");
    }

    fn ago(ms: u64) -> Instant {
        Instant::now().checked_sub(Duration::from_millis(ms)).expect("the clock is far enough from its start")
    }

    #[test]
    fn a_run_that_was_over_before_anyone_could_see_it_leaves_no_ring_and_no_pulse_at_the_end() {
        let mut o = Ops::blank();
        o.began();
        assert!(o.ring_state().pulse.is_some(), "a start pulses at once");
        o.ops.push(op(1, "a", OpPhase::Done, 1, 1));
        o.ended_one();
        assert_eq!(o.all_done, None);
        assert_eq!(o.ring_state().since_end_ms, None);
        assert_eq!(o.busy_since, None, "the run is over");
    }

    #[test]
    fn a_long_run_closes_its_ring_and_pulses_once_more_when_the_last_operation_ends() {
        let mut o = Ops::blank();
        o.began();
        let first = o.pulse_count;
        o.busy_since = Some(ago(3000));
        o.ops.push(op(1, "a", OpPhase::Running, 1, 2));
        o.began();
        assert_eq!(o.busy_since.map(|t| t.elapsed() >= Duration::from_millis(2900)), Some(true), "a second operation does not restart the run");
        assert!(o.pulse_count > first, "each start pulses");
        // one of the two ends: the other still runs
        o.ops.push(op(2, "b", OpPhase::Running, 0, 0));
        o.ops[0].phase = OpPhase::Done;
        o.ended_one();
        assert_eq!(o.all_done, None);
        assert!(o.ring_state().running);
        // the last one ends
        o.ops[1].phase = OpPhase::Done;
        let before = o.pulse_count;
        o.ended_one();
        assert!(o.all_done.is_some() && o.pulse_count == before + 1 && o.done_epoch == o.pulse_count);
        let r = o.ring_state();
        assert!(!r.running && r.since_end_ms.is_some() && r.end_epoch == o.done_epoch);
        // a new run takes the fade away
        o.began();
        assert_eq!(o.all_done, None);
    }

    #[test]
    fn the_ring_has_no_amount_until_a_total_is_known() {
        let mut o = Ops::blank();
        assert_eq!(o.ring_state().fraction, None);
        o.ops.push(op(1, "git", OpPhase::Running, 0, 0));
        let r = o.ring_state();
        assert!(r.running && r.fraction.is_none(), "an unknown total turns the short arc");
        o.ops.push(op(2, "copy", OpPhase::Running, 1, 4));
        // the overall progress is the mean of the running ones (the unknown counts as nothing done)
        assert_eq!(o.ring_state().fraction, Some(0.125));
    }

    #[test]
    fn the_strip_and_cards_see_what_runs_what_just_ended_and_failures_nobody_looked_at() {
        let mut o = Ops::blank();
        let mut old = op(1, "old", OpPhase::Done, 1, 1);
        old.ended = Some(ago(11_000));
        let mut recent = op(2, "recent", OpPhase::Done, 1, 1);
        recent.ended = Some(ago(500));
        let failed = op(3, "failed", OpPhase::Failed("x".into()), 0, 1);
        let mut seen = op(4, "seen", OpPhase::Failed("y".into()), 0, 1);
        seen.dismissed = true;
        let running = op(5, "running", OpPhase::Running, 1, 3);
        o.ops = vec![old, recent, failed, seen, running];
        let ids: Vec<u64> = o.views().iter().map(|v| v.id).collect();
        assert_eq!(ids, [2, 3, 5]);
        // the real thing the button calls
        o.dismissed(3);
        assert_eq!(o.views().iter().map(|v| v.id).collect::<Vec<_>>(), [2, 5]);
    }

    type Replies = std::sync::mpsc::Receiver<Option<Vec<Resolve>>>;

    /// An operation waiting on a question about `count` names, and where its answer will arrive.
    fn asking(id: u64, count: usize) -> (OpState, Replies) {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut o = op(id, "asking", OpPhase::Running, 0, 1);
        o.question = Some(Question { count, list: Vec::new(), reply: std::rc::Rc::new(std::cell::RefCell::new(Some(tx))) });
        (o, rx)
    }

    #[test]
    fn an_answer_goes_to_the_operation_that_asked_and_the_first_answer_wins() {
        let mut o = Ops::blank();
        let ((a, rx_a), (b, rx_b)) = (asking(1, 2), asking(2, 3));
        o.ops = vec![a, b];
        // the second operation is answered: only its channel hears, with one answer per name
        assert!(o.answered(2, Resolve::Replace).is_some());
        assert_eq!(rx_b.try_recv().unwrap(), Some(vec![Resolve::Replace; 3]));
        assert!(rx_a.try_recv().is_err(), "the first operation's question is still open");
        assert!(o.ops[0].question.is_some() && o.ops[1].question.is_none());
        // a second answer for it finds nothing to answer
        assert!(o.answered(2, Resolve::Skip).is_none());
        assert!(rx_b.try_recv().is_err());
        // the dialog answered the first one before the strip: the strip's answer is not sent
        let taken = o.ops[0].question.as_ref().unwrap().reply.borrow_mut().take();
        taken.unwrap().send(Some(vec![Resolve::KeepBoth; 2])).unwrap();
        assert!(o.answered(1, Resolve::Skip).is_none());
        assert_eq!(rx_a.try_recv().unwrap(), Some(vec![Resolve::KeepBoth; 2]));
        assert!(rx_a.try_recv().is_err());
        // an operation that is not there
        assert!(o.answered(99, Resolve::Skip).is_none());
    }

    #[test]
    fn cancelling_stops_that_operation_and_answers_its_question_cancel() {
        let mut o = Ops::blank();
        let ((a, rx_a), (b, rx_b)) = (asking(1, 2), asking(2, 2));
        o.ops = vec![a, b, op(3, "plain", OpPhase::Running, 1, 4)];
        assert!(o.cancelled(1).is_some());
        assert!(o.ops[0].cancel.load(Ordering::Relaxed));
        assert_eq!(rx_a.try_recv().unwrap(), None, "a cancelled copy is told to stop");
        // the others were not touched
        assert!(!o.ops[1].cancel.load(Ordering::Relaxed) && o.ops[1].question.is_some());
        assert!(rx_b.try_recv().is_err());
        // one without a question is only flagged
        assert!(o.cancelled(3).is_none());
        assert!(o.ops[2].cancel.load(Ordering::Relaxed));
        assert!(o.cancelled(99).is_none());
    }

    #[test]
    fn sf027_close_background_cancel_and_exit_are_distinct() {
        use super::FileOpExit;
        let mut o = Ops::blank();
        o.ops = vec![op(1, "move", OpPhase::Running, 0, 5_548_215), op(2, "other", OpPhase::Running, 0, 1)];
        o.ops[0].file_engine = true;
        let stop = o.ops[0].cancel.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let bound = Instant::now();
            while !stop.load(Ordering::Relaxed) && bound.elapsed() < std::time::Duration::from_secs(5) {
                std::thread::yield_now();
            }
            let _ = tx.send(stop.load(Ordering::Relaxed));
        });
        o.open = true;
        assert!(o.close_panel());
        assert!(!o.close_panel());
        o.collapsed_toggled(1);
        assert!(o.stop_ids(FileOpExit::Background).is_empty() && o.ops[0].collapsed);
        assert!(o.stop_ids(FileOpExit::Drain).is_empty());
        assert_eq!(o.stop_ids(FileOpExit::Explicit), vec![1]);
        assert!(!o.ops[0].cancel.load(Ordering::Relaxed));
        o.pause_toggled(1);
        assert!(o.stop_ids(FileOpExit::Background).is_empty());
        assert_eq!(o.stop_ids(FileOpExit::Drain), vec![1]);
        assert_eq!(o.stop_ids(FileOpExit::Explicit), vec![1]);
        let start = Instant::now();
        o.cancelled(1);
        o.cancelled(1);
        o.pause_toggled(1);
        let v = o.ops[0].view();
        let elapsed = start.elapsed();
        assert!(rx.recv_timeout(std::time::Duration::from_secs(1)).unwrap());
        let observed = start.elapsed();
        worker.join().unwrap();
        eprintln!("stop request to view model: {elapsed:?}; observer: {observed:?}");
        assert!(elapsed < std::time::Duration::from_millis(100));
        assert!(observed < std::time::Duration::from_secs(1));
        assert!(v.stopping && !v.paused);
        assert_eq!(o.running(), 2, "a request is not worker completion");
        assert!(!o.ops[1].cancel.load(Ordering::Relaxed));
        o.ops[0].phase = OpPhase::Cancelled;
        assert!(!o.ops[0].view().stopping);
        assert!(o.stop_ids(FileOpExit::Explicit).is_empty());
    }

    #[test]
    fn pausing_flips_the_operation_and_hides_its_pace() {
        let mut o = Ops::blank();
        let mut running = op(1, "copy", OpPhase::Running, 0, 1000);
        let mut t = 0.0;
        while t < 4.0 {
            t += 0.1;
            running.stats.update(t, (0, 1000), ((t * 1_000_000.0) as u64, 8_000_000));
        }
        o.ops = vec![running, op(2, "other", OpPhase::Running, 0, 10)];
        assert!(!o.ops[0].paused.load(Ordering::Relaxed));
        o.pause_toggled(1);
        assert!(o.ops[0].paused.load(Ordering::Relaxed));
        assert!(!o.ops[1].paused.load(Ordering::Relaxed), "only the one asked about");
        let pace = o.ops[0].stats.pace(t, (0, 1000), ((t * 1_000_000.0) as u64, 8_000_000));
        assert_eq!(pace.speed, None, "no speed while it waits");
        o.pause_toggled(1);
        assert!(!o.ops[0].paused.load(Ordering::Relaxed));
        o.pause_toggled(99);
    }

    #[test]
    fn a_failure_stays_unseen_until_the_last_one_is_sent_away() {
        let mut o = Ops::blank();
        o.ops = vec![op(1, "a", OpPhase::Failed("x".into()), 0, 1), op(2, "b", OpPhase::Failed("y".into()), 0, 1)];
        o.unseen_failure = true;
        o.dismissed(1);
        assert!(o.ops[0].dismissed && !o.ops[1].dismissed);
        assert!(o.unseen_failure, "another failure is still waiting");
        o.dismissed(2);
        assert!(!o.unseen_failure);
        o.collapsed_toggled(1);
        assert!(o.ops[0].collapsed && !o.ops[1].collapsed);
        o.collapsed_toggled(1);
        assert!(!o.ops[0].collapsed);
    }

    #[test]
    fn the_wake_up_runs_once_per_run_and_only_for_work_that_is_not_waiting() {
        let mut o = Ops::blank();
        assert!(!o.wants_tick(), "nothing runs");
        assert!(o.began(), "the first operation starts the wake-up");
        assert!(!o.began(), "a second one does not start another");
        o.ops = vec![op(1, "a", OpPhase::Running, 0, 1)];
        assert!(o.wants_tick());
        o.ops[0].paused.store(true, Ordering::Relaxed);
        assert!(!o.wants_tick(), "a paused operation changes nothing by the clock");
        o.ops[0].paused.store(false, Ordering::Relaxed);
        o.ops[0].phase = OpPhase::Done;
        assert!(!o.wants_tick());
    }

    #[test]
    fn a_card_waits_for_the_operation_to_have_run_a_moment_and_a_question_does_not() {
        let mut slow = op(1, "slow", OpPhase::Running, 1, 4);
        slow.started = ago(2000);
        assert_eq!(slow.view().stage, Stage::Running);
        let fresh = op(2, "fresh", OpPhase::Running, 1, 4);
        assert_eq!(fresh.view().stage, Stage::Hidden);
        // a question
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut asking = op(3, "asking", OpPhase::Running, 0, 1);
        asking.question = Some(Question { count: 3, list: Vec::new(), reply: std::rc::Rc::new(std::cell::RefCell::new(Some(tx))) });
        let v = asking.view();
        assert_eq!((v.stage, v.question), (Stage::Asking, Some(3)));
        assert!(v.brief.asking);
        // answered elsewhere (the dialog took the reply): the question is gone
        if let Some(q) = &asking.question {
            q.reply.borrow_mut().take();
        }
        let v = asking.view();
        assert_eq!(v.question, None);
        assert!(!v.brief.asking);
    }

    #[test]
    fn a_finished_operations_card_lives_by_how_long_ago_it_ended() {
        let mut done = op(1, "done", OpPhase::Done, 1, 1);
        done.started = ago(10_000);
        done.ended = Some(ago(1000));
        assert_eq!(done.view().stage, Stage::Result(xfer::Outcome::Done));
        done.ended = Some(ago(5000));
        assert_eq!(done.view().stage, Stage::Hidden);
        // a failure stays however long ago it was, until it is sent away
        let mut bad = op(2, "bad", OpPhase::Failed("disk full".into()), 0, 1);
        bad.started = ago(3_600_000);
        bad.ended = Some(ago(3_000_000));
        assert_eq!(bad.view().stage, Stage::Result(xfer::Outcome::Failed));
        bad.dismissed = true;
        assert_eq!(bad.view().stage, Stage::Hidden);
    }
}

// ---------- Acrylic popup (Windows 11 flyout material) ----------

const FLYOUT_W: f32 = 400.;

struct ScPopup(Option<AnyWindowHandle>);
impl Global for ScPopup {}

/// Keeps the popup window in step with `Ops::open` (call from an observer of the ops entity).
pub fn sync_popup(ops: &Entity<Ops>, cx: &mut App) {
    let (open, owner, in_window) = {
        let o = ops.read(cx);
        (o.open, o.owner, o.in_window)
    };
    let cur = cx.try_global::<ScPopup>().and_then(|g| g.0);
    match (open, cur) {
        (true, None) if !in_window => {
            let Some(owner) = owner else { return };
            // the app window keeps its active look (Mica, caption) while the flyout has focus
            gpui_windows::KEEP_ACTIVE_LOOK.store(true, std::sync::atomic::Ordering::Relaxed);
            let opened = if std::env::var_os("RF_INWINDOW_MENU").is_some() { None } else { open_popup(ops, owner, cx) };
            match opened {
                Some(h) => cx.set_global(ScPopup(Some(h))),
                None => ops.update(cx, |o, cx| {
                    gpui_windows::KEEP_ACTIVE_LOOK.store(false, std::sync::atomic::Ordering::Relaxed);
                    o.in_window = true;
                    cx.notify();
                }),
            }
        }
        (false, Some(h)) => {
            gpui_windows::KEEP_ACTIVE_LOOK.store(false, std::sync::atomic::Ordering::Relaxed);
            cx.set_global(ScPopup(None));
            let _ = h.update(cx, |_, w, _| w.remove_window());
        }
        (false, None) if in_window => ops.update(cx, |o, _| o.in_window = false),
        _ => {}
    }
}

fn open_popup(ops: &Entity<Ops>, owner: AnyWindowHandle, cx: &mut App) -> Option<AnyWindowHandle> {
    // anchored under the title-bar button: right edge 8 px in from the window's
    let explorer_style = cx.global::<crate::settings::Settings>().windows_file_explorer_theme;
    let (origin, width, dark, display, owner_hwnd) = owner
        .update(cx, |_, w, cx| (w.bounds().origin, w.viewport_size().width, Palette::for_window(w).dark, crate::theme::popup_display(w, cx), crate::look::window::hwnd_of(w)))
        .ok()?;
    // the popup menus' material when it is not Automatic, as the menus have it (issue 380); an opaque one draws the card
    let material = cx.global::<crate::settings::Settings>().menu_material;
    // on HyperGlass the panel is on the same glass as the menus (it was Acrylic there)
    let (liquid, bg) = material.resolve(crate::glass::liquid(owner_hwnd), explorer_style, crate::settings::materials_available(), crate::settings::glass_available());
    let explorer_style = bg == WindowBackgroundAppearance::Opaque;
    let backdrop = if bg == WindowBackgroundAppearance::Blurred { crate::theme::window_material(bg) } else { bg };
    let top = theme::titlebar_h() + px(theme::address_row_h(false) - 4.);
    let x = origin.x + width - px(8. + FLYOUT_W);
    let bounds = Bounds::new(point(x, origin.y + top), size(px(FLYOUT_W), px(120.)));
    let opts = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        display_id: display,
        titlebar: None,
        focus: true,
        show: true,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        window_background: backdrop,
        ..Default::default()
    };
    let ops = ops.clone();
    let r = cx.open_window(opts, move |w, cx| {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        if let Ok(h) = w.window_handle() {
            if let RawWindowHandle::Win32(h) = h.as_raw() {
                rf_win::window::set_dark_mode(h.hwnd.get(), dark);
                crate::glass::keep_out_of_capture(h.hwnd.get());
            }
        }
        cx.new(|cx| ScView::new(ops, explorer_style, liquid, dark, w, cx))
    });
    match r {
        Ok(h) => Some(h.into()),
        Err(e) => {
            log::warn!("status center popup: {e:#}");
            None
        }
    }
}

/// The Status Center in its own Acrylic window; sizes itself to its content.
struct ScView {
    ops: Entity<Ops>,
    explorer_style: bool,
    focus: FocusHandle,
    /// The glass behind it on HyperGlass (`None`: Acrylic, or the plain card).
    glass: Option<crate::glass_watch::PopupGlass>,
    _glass_watch: Option<Task<()>>,
    _subs: Vec<Subscription>,
}

impl ScView {
    fn new(ops: Entity<Ops>, explorer_style: bool, liquid: bool, dark: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let close = ops.clone();
        window.on_window_should_close(cx, move |_, cx| {
            // Let sync_popup remove it and clear the stored handle, just like Escape.
            close.update(cx, |o, cx| o.close(cx));
            false
        });
        let subs = vec![
            cx.observe(&ops, |_, _, cx| cx.notify()),
            // clicking anywhere else closes it, like a Windows 11 flyout
            cx.observe_window_activation(window, |this: &mut Self, window, cx| {
                if window.is_window_active() {
                    return;
                }
                let ops = this.ops.clone();
                cx.defer(move |cx| {
                    ops.update(cx, |o, cx| {
                        if o.open {
                            o.open = false;
                            o.auto_closed = Some(Instant::now());
                            cx.notify();
                        }
                    })
                });
            }),
        ];
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let glass = liquid.then(|| crate::glass_watch::PopupGlass::start_panel(crate::look::window::hwnd_of(window), dark));
        let glass_watch = glass.is_some().then(|| crate::glass_watch::watch(cx, |this: &mut Self| this.glass.as_mut()));
        Self { ops, explorer_style, focus, glass, _glass_watch: glass_watch, _subs: subs }
    }
}

impl Render for ScView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::for_window(window);
        let ops = self.ops.clone();
        let panel = panel(&ops, &p, cx);
        let vh = window.viewport_size().height;
        v_flex()
            .size_full()
            // (the Acrylic window is the surface; a Windows without it gets the plain fill)
            .when(self.explorer_style, |d| d.rounded(theme::RADIUS).bg(p.card_bg).border_1().border_color(p.border).shadow_lg())
            .when(!self.explorer_style, |d| {
                let fill = match &self.glass {
                    Some(g) => Some(crate::glass_watch::panel_fill(p.dark, g.fallback())),
                    None => crate::theme::popup_fill(&p),
                };
                d.when_some(fill, |d, f| d.bg(f))
            })
            .track_focus(&self.focus)
            // (a window of its own, opened without the main window's root: the font chosen in Settings is set here, issue 913)
            .font_family(gpui_kit::component::theme::Theme::global(cx).font_family.clone())
            .text_color(p.text)
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                if ev.keystroke.key == "escape" {
                    this.ops.update(cx, |o, cx| o.close(cx));
                }
            }))
            .child(
                div()
                    .relative()
                    .w_full()
                    .child(panel)
                    // measure the content; the window follows its height
                    .child(
                        canvas(
                            move |b, window, _| {
                                let h = b.size.height.ceil();
                                if (f32::from(h) - f32::from(vh)).abs() > 1. {
                                    window.on_next_frame(move |w, _| w.resize(size(px(FLYOUT_W), h)));
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    ),
            )
    }
}

/// Header + list for the popup.
fn panel(ops: &Entity<Ops>, p: &Palette, cx: &App) -> Div {
    let o = ops.read(cx);
    let any_finished = o.ops.iter().any(|x| x.phase != OpPhase::Running);
    let mut list = v_flex().gap_1();
    for op in o.ops.iter().rev() {
        list = list.child(render_op(ops, op, p));
    }
    let clear_e = ops.clone();
    let update = update_row(p);
    let body: AnyElement = if o.ops.is_empty() && update.is_some() {
        div().into_any_element()
    } else if o.ops.is_empty() {
        div().py_6().flex().justify_center().text_sm().text_color(p.text_secondary).child(t!("Devam eden dosya işlemleri yok")).into_any_element()
    } else {
        div().id("sc-list").max_h(px(460.)).overflow_y_scroll().child(list).into_any_element()
    };
    v_flex()
        .w_full()
        .p_1()
        .child(
            h_flex()
                .px_3()
                .pt_2()
                .pb_2()
                .items_center()
                .child(div().flex_1().text_sm().font_weight(FontWeight::SEMIBOLD).child(t!("Durum Merkezi")))
                .child(
                    div()
                        .id("sc-clear")
                        .px_2()
                        .py_1()
                        .rounded(theme::RADIUS_SM)
                        .text_xs()
                        .border_1()
                        .border_color(p.border)
                        .when(!any_finished, |d| d.text_color(p.text_tertiary))
                        .when(any_finished, |d| {
                            d.hover(|s| s.bg(p.hover)).active(|s| s.bg(p.pressed)).on_click(move |_, _, cx| clear_e.update(cx, |o, cx| o.clear_finished(cx)))
                        })
                        .child(t!("Tamamlananları temizle")),
                )
                .child(panel_close(ops, p, o.running() > 0)),
        )
        .children(update)
        .child(body)
}

/// The app's own update, pinned at the top of the Status Center while it downloads and once it
/// is ready (`None` otherwise).
fn update_row(p: &Palette) -> Option<AnyElement> {
    use crate::installer::State;
    let (title, detail, pct, ready) = match crate::installer::state() {
        State::Downloading(v, pct) => (t!("rustyfiles {v} indiriliyor").replace("{v}", &v), crate::i18n::pct(pct as f32), Some(pct), false),
        State::Ready(v) => (t!("rustyfiles {v} hazır").replace("{v}", &v), t!("Yeniden başlatınca kurulur").to_string(), None, true),
        _ => return None,
    };
    Some(
        v_flex()
            .mx_1()
            .mb_1()
            .px_3()
            .py_2p5()
            .gap_2()
            .rounded(theme::RADIUS_SM)
            .bg(p.selection)
            .border_1()
            .border_color(p.accent)
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(Icon::new(if ready { L::RefreshCw } else { L::Download }).size(px(16.)).text_color(p.accent))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(title))
                            .child(div().text_xs().text_color(p.text_secondary).child(detail)),
                    )
                    .when(ready, |d| {
                        d.child(
                            div()
                                .id("sc-update-restart")
                                .px_3()
                                .py_1()
                                .rounded(theme::RADIUS_SM)
                                .bg(p.accent)
                                .text_color(p.accent_text)
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .cursor_pointer()
                                .hover(|s| s.opacity(0.9))
                                .child(t!("Yeniden başlat"))
                                .on_click(|_, _, _| {
                                    std::thread::spawn(crate::installer::restart_to_update);
                                }),
                        )
                    }),
            )
            .children(pct.map(|pct| {
                div().h(px(3.)).w_full().rounded_full().bg(p.pressed).child(div().h_full().rounded_full().bg(p.accent).w(relative((pct as f32 / 100.).clamp(0.02, 1.0))))
            }))
            .into_any_element(),
    )
}

/// The version whose "update ready" toast was closed (it doesn't come back for that version).
static TOAST_CLOSED: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// A small card at the bottom of the window once an update is downloaded: the version, Restart
/// and Later. Slides in once; "Later" (or restarting) hides it for that version.
pub fn update_toast(p: &Palette, picker: bool) -> Option<AnyElement> {
    let crate::installer::State::Ready(v) = crate::installer::state() else { return None };
    // file dialogs of other apps don't get it
    if picker || TOAST_CLOSED.lock().unwrap().as_deref() == Some(v.as_str()) {
        return None;
    }
    let ver = v.clone();
    // an important fix (see `installer::IMPORTANT_MARK`): said so, in the danger colour, with a warning sign
    let important = crate::installer::is_important(&v);
    let (edge, sign) = if important { (p.danger, L::TriangleAlert) } else { (p.accent, L::RefreshCw) };
    let (title, line) = if important {
        (t!("Önemli güncelleme: rustyfiles {v}").replace("{v}", &v), t!("Önemli düzeltmeler içeriyor. Şimdi yeniden başlatın.").to_string())
    } else {
        (t!("rustyfiles {v} hazır").replace("{v}", &v), t!("Yeniden başlatınca kurulur").to_string())
    };
    Some(
        div()
            .absolute()
            .bottom(px(44.))
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .child(
                h_flex()
                    .id("update-toast")
                    .gap_3()
                    .pl_4()
                    .pr_2()
                    .py_2()
                    .items_center()
                    .rounded(theme::RADIUS)
                    .bg(p.card_bg)
                    .border_1()
                    .border_color(edge)
                    .when(important, |d| d.border_2())
                    .shadow_lg()
                    // the pointer on the card is not on the row under it: no hover, no hover details from the list behind (user, 2026-12-04)
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(Icon::new(sign).size(px(16.)).text_color(edge))
                    .child(
                        v_flex()
                            .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(title))
                            .child(div().text_xs().text_color(p.text_secondary).child(line)),
                    )
                    .child(
                        div()
                            .id("update-toast-restart")
                            .ml_2()
                            .px_3()
                            .py_1p5()
                            .rounded(theme::RADIUS_SM)
                            .bg(p.accent)
                            .text_color(p.accent_text)
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .cursor_pointer()
                            .hover(|s| s.opacity(0.9))
                            .child(t!("Yeniden başlat"))
                            .on_click(|_, _, _| {
                                std::thread::spawn(crate::installer::restart_to_update);
                            }),
                    )
                    .child(
                        div()
                            .id("update-toast-later")
                            .px_3()
                            .py_1p5()
                            .rounded(theme::RADIUS_SM)
                            .text_sm()
                            .text_color(p.text_secondary)
                            .cursor_pointer()
                            .hover(|s| s.bg(p.hover))
                            .child(t!("Sonra"))
                            .on_click(move |_, window, _| {
                                *TOAST_CLOSED.lock().unwrap() = Some(ver.clone());
                                window.refresh();
                            }),
                    )
                    .with_animation(("update-toast-in", v.len()), Animation::new(std::time::Duration::from_millis(260)).with_easing(ease_out_quint()), |el, t| {
                        el.opacity(t).mb(px(-12. * (1. - t)))
                    }),
            )
            .into_any_element(),
    )
}
