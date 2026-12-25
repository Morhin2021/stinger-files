//! A small Fluent dialog (title, message, optional text box, buttons) drawn by the app, so
//! questions look like the rest of rustyfiles instead of a Win32 message box. One at a time;
//! the workspace of its window paints it on top.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::theme::{self, Palette};

/// Button handler: gets the text box value (if any). `Err(message)` keeps the dialog open and
/// shows the message under the text box (invalid input).
pub type OnButton = Rc<dyn Fn(Option<String>, &mut Window, &mut App) -> Result<(), String>>;

pub struct Button {
    pub label: SharedString,
    pub kind: Kind,
    pub run: OnButton,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Primary,
    Normal,
    Danger,
}

impl Button {
    pub fn new(label: impl Into<SharedString>, kind: Kind, run: impl Fn(Option<String>, &mut Window, &mut App) -> Result<(), String> + 'static) -> Self {
        Self { label: label.into(), kind, run: Rc::new(run) }
    }
    /// A button that just closes.
    pub fn cancel() -> Self {
        Self::new(crate::t!("İptal"), Kind::Normal, |_, _, _| Ok(()))
    }
}

/// A labelled row of mutually exclusive options (segmented control). The caller keeps the
/// `selected` cell and reads it in its button handler.
pub struct Choice {
    pub label: SharedString,
    pub options: Vec<SharedString>,
    pub selected: Rc<std::cell::Cell<usize>>,
}

// Archive controls keep their own values when hidden; only the active mode is submitted.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ArchiveMode {
    Single,
    Volumes,
    Count,
    Limits,
}

impl ArchiveMode {
    const ALL: [Self; 4] = [Self::Single, Self::Volumes, Self::Count, Self::Limits];

    fn supports(self, fmt: Option<rf_archive::Format>) -> bool {
        match self {
            Self::Volumes => fmt.is_some(),
            Self::Limits => fmt == Some(rf_archive::Format::Zip),
            _ => true,
        }
    }

    pub fn active(index: usize, fmt: Option<rf_archive::Format>) -> Self {
        Self::ALL.get(index).copied().filter(|m| m.supports(fmt)).unwrap_or(Self::Single)
    }
}

pub struct ArchiveChoices {
    pub formats: Vec<Option<rf_archive::Format>>,
    pub format: Choice,
    pub compression: Choice,
    pub password: Choice,
    pub dictionary: Choice,
    pub mode: Choice,
    pub volumes: Choice,
    pub unit: Choice,
}

enum Rows {
    Plain(Vec<Choice>),
    Archive(Box<ArchiveChoices>),
}

impl ArchiveChoices {
    fn select(&self, cell: &Rc<Cell<usize>>, index: usize) {
        let old_mode = self.mode();
        cell.set(index);
        let mode = self.mode();
        self.mode.selected.set(mode as usize);
        if mode != old_mode {
            self.volumes.selected.set(usize::from(mode == ArchiveMode::Volumes));
        }
    }

    fn format(&self) -> Option<rf_archive::Format> {
        self.formats[self.format.selected.get()]
    }

    fn mode(&self) -> ArchiveMode {
        ArchiveMode::active(self.mode.selected.get(), self.format())
    }

    fn rows(&self) -> Vec<&Choice> {
        use rf_archive::Format;
        let fmt = self.format();
        let mut rows = vec![&self.format];
        if fmt != Some(Format::Tar) {
            rows.push(&self.compression);
        }
        if fmt.is_none_or(|f| f.encrypts()) {
            rows.push(&self.password);
        }
        if fmt == Some(Format::SevenZ) {
            rows.push(&self.dictionary);
        }
        rows.push(&self.mode);
        // Legacy count mode could also split each independent archive into volumes.
        if fmt.is_some() && matches!(self.mode(), ArchiveMode::Volumes | ArchiveMode::Count) {
            rows.push(&self.volumes);
        }
        rows
    }
}

/// A row with a check box (a torrent's files to download): its text, a quieter note at its right (a size) and whether it is ticked.
pub struct Check {
    pub label: SharedString,
    pub note: SharedString,
    pub on: Rc<std::cell::Cell<bool>>,
}

/// A "Browse…" button beside the dialog's text box (SF-028: the extract dialog's destination folder). `pick`
/// starts the platform's picker off the UI thread and returns the receiver its answer arrives on.
pub struct Browse {
    pub label: SharedString,
    pub pick: Rc<dyn Fn(&mut Window, &mut App) -> futures::channel::oneshot::Receiver<Option<String>>>,
}

impl Clone for Browse {
    fn clone(&self) -> Self {
        Self { label: self.label.clone(), pick: self.pick.clone() }
    }
}

/// A whole-number row with an editable text box and − / + buttons (SF-015: how many independent archives one
/// "Create archive" writes). The caller creates the [`InputState`] and reads it in its button handler; `min` and
/// `max` bound the buttons, and the caller validates the typed text (a value out of range is an error, not a silent
/// change). `presets` are quick values drawn as small chips (the old 1–10 choices).
pub struct Number {
    pub label: SharedString,
    pub input: Entity<InputState>,
    pub min: usize,
    pub max: usize,
    pub presets: Vec<usize>,
}

pub struct DialogView {
    /// SF-040: the dialog's own id, so a callback or Escape from a superseded dialog cannot close a newer one.
    id: u64,
    archive_scroll: Option<ScrollHandle>,
    title: SharedString,
    message: Option<SharedString>,
    error: Option<SharedString>,
    input: Option<Entity<InputState>>,
    /// The text box hides what is typed (a password): it has an eye button that shows it, and while shown it can be copied (issue
    /// 204: "A button to see what is being typed when extracting or creating a password protected compressed file").
    masked: bool,
    /// A "Browse…" button beside the text box (SF-028).
    browse: Option<Browse>,
    choices: Rows,
    checks: Vec<Check>,
    numbers: Vec<Number>,
    buttons: Vec<Button>,
    focus: FocusHandle,
    /// The button the keyboard is on: it carries a ring, Enter and Space press it, Tab, Shift+Tab and the arrows move it. It starts on the
    /// main button (`main_button`); in a dialog with a text box it starts nowhere, and Tab leaves the box for the buttons.
    keyed: Option<usize>,
    /// The default button (the one Enter presses) and where it was drawn last: Windows' "Snap To" puts the pointer on it (issue 148).
    snap_ix: Option<usize>,
    snap_at: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// The layout around a big symbol (see [`Rich`]); `None`: the plain one.
    rich: Option<Rich>,
    /// The window the dialog belongs to, when it is a window of its own on HyperGlass (see [`show_windowed`]); `None`: it is drawn
    /// inside that window. The buttons' work runs in the owner either way.
    owner: Option<AnyWindowHandle>,
    glass: Option<crate::glass_watch::PopupGlass>,
    _glass_watch: Option<Task<()>>,
    _subs: Vec<Subscription>,
}

/// A dialog laid out around a big symbol, as Windows' own "File In Use" is: the symbol on the left; on the right the title, the item
/// it is about (its icon, its name, the folder it is in), the message and a list (the programs that hold it).
pub struct Rich {
    pub symbol: IconName,
    /// The item: its icon, its name, and where it is.
    pub item: (IconName, SharedString, Option<SharedString>),
    /// The list's heading and its rows (an icon, a text, a small text at the end).
    pub list: Option<(SharedString, Vec<(IconName, SharedString, SharedString)>)>,
}

/// The dialog on show: its id, the window it belongs to, the dialog, the focus to give back, and its own window when it has one.
/// SF-031-C: the id lets a caller that queues prompts see whether its dialog is still the one on show.
type HostEntry = (u64, AnyWindowHandle, Entity<DialogView>, Option<FocusHandle>, Option<AnyWindowHandle>);
struct Host(Option<HostEntry>);
impl Global for Host {}

static NEXT_HOST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn next_host_id() -> u64 {
    NEXT_HOST.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// SF-031-C: a dialog that was a window of its own and is replaced by another dialog must not stay
/// on screen as a ghost: its buttons could no longer close it, and on HyperGlass it would sit over
/// the owner. Closes that window and refreshes an owner that lost or hid the replaced dialog.
fn close_replaced(previous: Option<HostEntry>, owner: AnyWindowHandle, cx: &mut App) {
    let Some((_, old_owner, _, _, popup)) = previous else { return };
    if let Some(popup) = popup {
        let _ = popup.update(cx, |_, w, _| w.remove_window());
    }
    if old_owner != owner {
        // (focus belongs to the new dialog; the old owner only needs to stop showing the old one)
        let _ = old_owner.update(cx, |_, w, _| w.refresh());
    }
}

/// SF-031-C: the id of the dialog on show, `None` when there is none.
pub fn current_id(cx: &App) -> Option<u64> {
    cx.try_global::<Host>()?.0.as_ref().map(|h| h.0)
}

/// SF-031-C: takes away the dialog with id `id` (and its window), unless another dialog replaced it.
pub fn close_id(id: u64, cx: &mut App) -> bool {
    let Some(Some((hid, owner, _, _, popup))) = cx.try_global::<Host>().map(|h| h.0.clone()) else { return false };
    if hid != id {
        return false;
    }
    let had_popup = popup.is_some();
    let target = popup.unwrap_or(owner);
    if target.update(cx, |_, window, cx| close(id, window, cx)).is_err() && current_id(cx) == Some(id) {
        // the window is already gone: drop the dialog so whatever waited on its buttons hears "no"
        cx.set_global(Host(None));
        if had_popup {
            // SF-031-C: the owner may still paint the veil for the popup that is now gone
            let _ = owner.update(cx, |_, w, _| w.refresh());
        }
    }
    current_id(cx) != Some(id)
}

/// SF-031-C: the window holding the dialog closed (its own or the one it was drawn in): forget the
/// dialog so waiting workers do not wait forever.
pub fn window_closed(id: WindowId, cx: &mut App) {
    let Some(Some((_, owner, _, _, popup))) = cx.try_global::<Host>().map(|h| h.0.clone()) else { return };
    let owner_gone = owner.window_id() == id;
    let popup_gone = popup.is_some_and(|p| p.window_id() == id);
    if !owner_gone && !popup_gone {
        return;
    }
    cx.set_global(Host(None));
    if owner_gone && let Some(p) = popup {
        let _ = p.update(cx, |_, w, _| w.remove_window());
    }
    if popup_gone && !owner_gone {
        let _ = owner.update(cx, |_, w, _| w.refresh());
    }
}

/// Shows a dialog. `input = Some(initial)` adds a text box (Enter = first Primary button).
pub fn show(
    title: impl Into<SharedString>,
    message: Option<String>,
    input: Option<(String, String)>,
    buttons: Vec<Button>,
    window: &mut Window,
    cx: &mut App,
) {
    show_with(title, message, input, Vec::new(), buttons, window, cx)
}

/// `show` plus option rows under the text box.
pub fn show_with(
    title: impl Into<SharedString>,
    message: Option<String>,
    input: Option<(String, String)>,
    choices: Vec<Choice>,
    buttons: Vec<Button>,
    window: &mut Window,
    cx: &mut App,
) {
    show_inner(title, message, input, false, Rows::Plain(choices), Vec::new(), None, Vec::new(), buttons, None, window, cx);
}

/// `show_with` plus check boxes and an optional "Browse…" button beside the text box (SF-028: extracting archives).
#[allow(clippy::too_many_arguments)]
pub fn show_extract(
    title: impl Into<SharedString>,
    message: Option<String>,
    input: Option<(String, String)>,
    browse: Option<Browse>,
    choices: Vec<Choice>,
    checks: Vec<Check>,
    buttons: Vec<Button>,
    window: &mut Window,
    cx: &mut App,
) {
    show_inner(title, message, input, false, Rows::Plain(choices), checks, browse, Vec::new(), buttons, None, window, cx);
}

/// `show_with` plus whole-number rows (an editable value with − / + buttons and quick chips). The caller owns the
/// [`InputState`] of each number and reads it in its button handler.
#[allow(clippy::too_many_arguments)]
pub fn show_archive(
    title: impl Into<SharedString>,
    message: Option<String>,
    input: Option<(String, String)>,
    choices: ArchiveChoices,
    numbers: [Number; 3],
    buttons: Vec<Button>,
    window: &mut Window,
    cx: &mut App,
) {
    show_inner(title, message, input, false, Rows::Archive(Box::new(choices)), Vec::new(), None, numbers.into(), buttons, None, window, cx);
}

/// A plain notice with one button.
pub fn notice(title: impl Into<SharedString>, message: String, window: &mut Window, cx: &mut App) {
    show(title, Some(message), None, vec![Button::new(crate::t!("Tamam"), Kind::Primary, |_, _, _| Ok(()))], window, cx)
}

/// A yes/no question. The receiver gets `true` for "Evet" and `false` for "Hayır"; Escape, or a dialog put away some other way,
/// drops the sender with the dialog, which a waiting side reads as "no" too (`rx.await.unwrap_or(false)`).
///
/// For questions that were Windows message boxes shown from the shell thread: those belonged to that thread's hidden window, so
/// Windows opened them BEHIND the program's own window and without the focus (issue 30: the question about a changed file
/// extension had to be found with Alt+Tab), and they looked like nothing else in the program.
pub fn ask(title: impl Into<SharedString>, message: String, window: &mut Window, cx: &mut App) -> futures::channel::oneshot::Receiver<bool> {
    let (tx, rx) = futures::channel::oneshot::channel::<bool>();
    let tx = Rc::new(std::cell::Cell::new(Some(tx)));
    let answer = |yes: bool| {
        let tx = tx.clone();
        move |_: Option<String>, _: &mut Window, _: &mut App| {
            if let Some(tx) = tx.take() {
                let _ = tx.send(yes);
            }
            Ok(())
        }
    };
    let buttons = vec![Button::new(crate::t!("Evet"), Kind::Primary, answer(true)), Button::new(crate::t!("Hayır"), Kind::Normal, answer(false))];
    show(title, Some(message), None, buttons, window, cx);
    rx
}

/// A question with buttons of its own: the receiver gets the index of the button pressed. Escape, or a dialog put away some other
/// way, drops the sender (the waiting side reads it as the last button, Cancel by custom).
/// Laid out around a big symbol when `rich` is given ([`Rich`]).
pub fn pick_rich(
    title: impl Into<SharedString>,
    message: String,
    rich: Option<Rich>,
    labels: Vec<(SharedString, Kind)>,
    window: &mut Window,
    cx: &mut App,
) -> futures::channel::oneshot::Receiver<usize> {
    let (tx, rx) = futures::channel::oneshot::channel::<usize>();
    let tx = Rc::new(std::cell::Cell::new(Some(tx)));
    let buttons = labels
        .into_iter()
        .enumerate()
        .map(|(ix, (label, kind))| {
            let tx = tx.clone();
            Button::new(label, kind, move |_: Option<String>, _: &mut Window, _: &mut App| {
                if let Some(tx) = tx.take() {
                    let _ = tx.send(ix);
                }
                Ok(())
            })
        })
        .collect();
    show_inner(title, Some(message), None, false, Rows::Plain(Vec::new()), Vec::new(), None, Vec::new(), buttons, rich, window, cx);
    rx
}

/// A dialog whose text box hides what is typed (passwords). Returns the dialog's id (SF-031-C).
pub fn show_secret(title: impl Into<SharedString>, message: Option<String>, placeholder: String, buttons: Vec<Button>, window: &mut Window, cx: &mut App) -> u64 {
    show_inner(title, message, Some((String::new(), placeholder)), true, Rows::Plain(Vec::new()), Vec::new(), None, Vec::new(), buttons, None, window, cx)
}

#[allow(clippy::too_many_arguments)]
fn show_inner(
    title: impl Into<SharedString>,
    message: Option<String>,
    input: Option<(String, String)>,
    masked: bool,
    choices: Rows,
    checks: Vec<Check>,
    browse: Option<Browse>,
    numbers: Vec<Number>,
    buttons: Vec<Button>,
    rich: Option<Rich>,
    window: &mut Window,
    cx: &mut App,
) -> u64 {
    let restore = window.focused(cx);
    let parts = Parts { title: title.into(), message, input, masked, choices, checks, browse, numbers, buttons, rich };
    // on HyperGlass the dialog is a window of its own on the same glass: a dialog drawn inside the window can
    // only be a plain card over it
    let owner_hwnd = crate::look::window::hwnd_of(window);
    // SF-031-C: the dialog being replaced (if any), so its own window is taken down with it
    let previous = cx.try_global::<Host>().and_then(|h| h.0.clone());
    // Archive height changes as rows appear. Keep it in the owner's viewport, even
    // on glass, instead of resizing a separate popup past the work area.
    if matches!(parts.choices, Rows::Plain(_)) && crate::settings::glass_available() && crate::glass::shown(owner_hwnd) {
        return show_windowed(parts, restore, owner_hwnd, previous, window, cx);
    }
    let id = next_host_id();
    let view = make_view(parts, None, id, window, cx);
    snap_pointer(&view, window, cx);
    focus_view(&view, window, cx);
    cx.set_global(Host(Some((id, window.window_handle(), view, restore, None))));
    window.refresh();
    close_replaced(previous, window.window_handle(), cx);
    id
}

/// What a dialog is made of (see [`show_inner`]).
struct Parts {
    title: SharedString,
    message: Option<String>,
    input: Option<(String, String)>,
    masked: bool,
    choices: Rows,
    checks: Vec<Check>,
    browse: Option<Browse>,
    numbers: Vec<Number>,
    buttons: Vec<Button>,
    rich: Option<Rich>,
}

/// The dialog as a window of its own over `window` (its owner: it stays above it and minimizes with it), centred on it, on
/// HyperGlass, as tall as its content. The owner shows a dim veil that takes the clicks meanwhile (`current`).
fn show_windowed(parts: Parts, restore: Option<FocusHandle>, owner_hwnd: isize, previous: Option<HostEntry>, window: &mut Window, cx: &mut App) -> u64 {
    let owner = window.window_handle();
    let width = if parts.rich.is_some() { RICH_W } else { PLAIN_W };
    let height = 220.;
    let ob = window.bounds();
    let origin = point(ob.origin.x + (ob.size.width - px(width)) / 2., ob.origin.y + (ob.size.height - px(height)) / 2.);
    let dark = Palette::for_window(window).dark;
    let opts = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(origin, size(px(width), px(height))))),
        display_id: window.display(cx).map(|d| d.id()),
        titlebar: None,
        focus: true,
        show: true,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        window_background: theme::popup_material(true),
        ..Default::default()
    };
    let id = next_host_id();
    let made: Rc<std::cell::RefCell<Option<Entity<DialogView>>>> = Rc::default();
    let got = made.clone();
    let opened = cx.open_window(opts, move |w, cx| {
        let hwnd = crate::look::window::hwnd_of(w);
        rf_win::window::set_dark_mode(hwnd, dark);
        rf_win::window::set_owner(hwnd, owner_hwnd);
        crate::glass::keep_out_of_capture(hwnd);
        let view = make_view(parts, Some(owner), id, w, cx);
        view.update(cx, |v, cx| {
            v.glass = Some(crate::glass_watch::PopupGlass::start_panel(hwnd, dark));
            v._glass_watch = Some(crate::glass_watch::watch(cx, |t: &mut DialogView| t.glass.as_mut()));
        });
        snap_pointer(&view, w, cx);
        focus_view(&view, w, cx);
        rf_win::window::bring_to_front(hwnd);
        *got.borrow_mut() = Some(view.clone());
        view
    });
    let view = made.borrow_mut().take();
    match (opened, view) {
        (Ok(handle), Some(view)) => {
            cx.set_global(Host(Some((id, owner, view, restore, Some(handle.into())))));
            window.refresh();
            close_replaced(previous, owner, cx);
            id
        }
        (r, _) => {
            if let Err(e) = r {
                log::warn!("dialog window: {e:#}");
            }
            0
        }
    }
}

/// Windows' "Snap To" (Mouse settings: "Automatically move pointer to the default button in a dialog box", issue 148): its own
/// dialogs put the pointer on their default button, so ours do too, once the dialog has come in (its animation is 160 ms).
fn snap_pointer(view: &Entity<DialogView>, window: &mut Window, cx: &mut App) {
    if rf_win::sysparams::snap_to_default_button() {
        let at = view.read(cx).snap_at.clone();
        window
            .spawn(cx, async move |cx| {
                cx.background_executor().timer(std::time::Duration::from_millis(220)).await;
                let _ = cx.update(|window, _| {
                    let (Some(b), Some(hwnd)) = (at.get(), window_hwnd(window)) else { return };
                    let k = window.scale_factor();
                    let c = b.center();
                    rf_win::sysparams::put_pointer_in(hwnd, (f32::from(c.x) * k).round() as i32, (f32::from(c.y) * k).round() as i32);
                });
            })
            .detach();
    }
}

fn focus_view(view: &Entity<DialogView>, window: &mut Window, cx: &mut App) {
    let (input, first_number, focus) = {
        let v = view.read(cx);
        (v.input.clone(), v.numbers.first().map(|n| n.input.clone()), v.focus.clone())
    };
    if let Some(i) = input {
        i.update(cx, |s, cx| s.focus(window, cx));
    } else if let Some(i) = first_number {
        i.update(cx, |s, cx| s.focus(window, cx));
    } else {
        window.focus(&focus, cx);
    }
}

/// The dialog's width: the plain one, and the one around a big symbol.
const PLAIN_W: f32 = 440.;
const RICH_W: f32 = 520.;

// GPUI reports logical pixels. Reserve space for the fixed footer and the entrance animation.
fn archive_bounds(width: f32, height: f32) -> (f32, f32) {
    ((width - 24.).clamp(1., 560.), (height - 24. - 68.).max(1.))
}

#[cfg(test)]
mod archive_tests {
    use super::{ArchiveChoices, ArchiveMode, Cell, Choice, Rc, archive_bounds};
    use rf_archive::Format::*;

    #[test]
    fn archive_footer_stays_inside_small_and_scaled_viewports() {
        for scale in [1., 1.25, 1.5, 1.75, 2.] {
            for (w, h) in [(800., 480.), (1280., 720.), (1920., 1080.)] {
                let (card, body) = archive_bounds(w / scale, h / scale);
                assert!(card >= 300. && card <= 560. && card * scale <= w);
                assert!(body > 0. && (body + 68. + 10.) * scale <= h);
            }
        }
    }

    #[test]
    fn archive_modes_and_formats_only_show_applicable_fields() {
        let row = || Choice { label: "".into(), options: Vec::new(), selected: Rc::new(Cell::new(0)) };
        let a = ArchiveChoices {
            formats: vec![Some(Zip), Some(SevenZ), Some(Tar), Some(TarZst), Some(TarGz), None],
            format: row(), compression: row(), password: row(), dictionary: row(),
            mode: row(), volumes: row(), unit: row(),
        };
        for (index, fmt) in a.formats.iter().copied().enumerate() {
            a.select(&a.format.selected, index);
            for mode in ArchiveMode::ALL {
                a.select(&a.mode.selected, mode as usize);
                let shown = |c: &Choice| a.rows().iter().any(|r| std::ptr::eq(*r, c));
                assert_eq!(shown(&a.dictionary), fmt == Some(SevenZ));
                assert_eq!(shown(&a.compression), fmt != Some(Tar));
                assert_eq!(shown(&a.password), matches!(fmt, Some(Zip | SevenZ) | None));
                assert_eq!(shown(&a.volumes), fmt.is_some() && matches!(mode, ArchiveMode::Count | ArchiveMode::Volumes));
                assert_eq!(a.mode() == ArchiveMode::Limits, fmt == Some(Zip) && mode == ArchiveMode::Limits);
                if a.mode() == ArchiveMode::Volumes {
                    assert_ne!(a.volumes.selected.get(), 0);
                }
            }
        }
        a.select(&a.format.selected, 0);
        a.select(&a.mode.selected, ArchiveMode::Limits as usize);
        a.select(&a.format.selected, 1);
        assert_eq!(a.mode(), ArchiveMode::Single);
        a.select(&a.format.selected, 0);
        assert_eq!(a.mode(), ArchiveMode::Single);
    }
}

fn make_view(parts: Parts, owner: Option<AnyWindowHandle>, id: u64, window: &mut Window, cx: &mut App) -> Entity<DialogView> {
    let Parts { title, message, input, masked, choices, checks, browse, numbers, buttons, rich } = parts;
    cx.new(|cx| {
        let input = input.map(|(initial, placeholder)| {
            cx.new(|cx| {
                let mut s = InputState::new(window, cx).placeholder(placeholder).masked(masked);
                s.set_value(initial, window, cx);
                s
            })
        });
        let mut subs: Vec<Subscription> = Vec::new();
        if let Some(i) = &input {
            subs.push(cx.subscribe_in(i, window, |this: &mut DialogView, _, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    this.press_primary(window, cx);
                } else if let InputEvent::Change = ev {
                    if this.error.take().is_some() {
                        cx.notify();
                    }
                }
            }));
        }
        // (a whole-number row's Enter asks the dialog's main button too, and typing clears an old error)
        for n in &numbers {
            subs.push(cx.subscribe_in(&n.input, window, |this: &mut DialogView, _, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    this.press_primary(window, cx);
                } else if let InputEvent::Change = ev {
                    if this.error.take().is_some() {
                        cx.notify();
                    }
                }
            }));
        }
        let main = main_button(&buttons.iter().map(|b| b.kind).collect::<Vec<_>>());
        let keyed = if input.is_some() || !numbers.is_empty() { None } else { main.or(Some(0)) };
        let snap_ix = main.or(if buttons.is_empty() { None } else { Some(0) });
        DialogView {
            id,
            archive_scroll: matches!(choices, Rows::Archive(_)).then(ScrollHandle::new),
            title: title.into(),
            message: message.map(Into::into),
            error: None,
            input,
            masked,
            browse,
            choices,
            checks,
            numbers,
            buttons,
            focus: cx.focus_handle(),
            keyed,
            snap_ix,
            snap_at: Rc::new(Cell::new(None)),
            rich,
            owner,
            glass: None,
            _glass_watch: None,
            _subs: subs,
        }
    })
}

fn window_hwnd(window: &Window) -> Option<isize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => Some(h.hwnd.get()),
        _ => None,
    }
}

/// What `window` paints over itself for the dialog on show: the dialog, or, when the dialog is a window of its own, a dim veil
/// that takes the clicks (a click on it brings the dialog forward).
pub fn current(window: &Window, cx: &App) -> Option<AnyElement> {
    let (_, handle, view, _, popup) = cx.try_global::<Host>()?.0.as_ref()?;
    if *handle != window.window_handle() {
        return None;
    }
    Some(match popup {
        None => view.clone().into_any_element(),
        Some(popup) => {
            let popup = *popup;
            div()
                .id("dialog-veil")
                .absolute()
                .inset_0()
                .bg(hsla(0., 0., 0., 0.25))
                .occlude()
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    cx.stop_propagation();
                    let _ = popup.update(cx, |_, w, _| w.activate_window());
                })
                .into_any_element()
        }
    })
}

/// SF-040: a dialog may close only itself, and only from its own window while it is still the host entry.
fn close_allowed(host_id: u64, dialog_id: u64, owner_here: bool, popup_here: bool, has_popup: bool) -> bool {
    let own_window = if has_popup { popup_here } else { owner_here };
    host_id == dialog_id && own_window
}

pub fn close(dialog_id: u64, window: &mut Window, cx: &mut App) {
    let here = window.window_handle();
    let Some(Some((host_id, owner, _, restore, popup))) = cx.try_global::<Host>().map(|h| h.0.clone()) else { return };
    // SF-031-C/SF-040: a dialog whose id or window is no longer the one on show (it was replaced
    // meanwhile) must not take the current dialog away or leave its own window behind
    if !close_allowed(host_id, dialog_id, owner == here, popup == Some(here), popup.is_some()) {
        return;
    }
    cx.set_global(Host(None));
    if let Some(popup) = popup {
        if popup == here {
            window.remove_window();
        } else {
            let _ = popup.update(cx, |_, w, _| w.remove_window());
        }
    }
    let give_back = move |w: &mut Window, cx: &mut App| {
        if let Some(f) = &restore {
            w.focus(f, cx);
        }
        w.refresh();
    };
    if owner == here {
        give_back(window, cx);
    } else {
        let _ = owner.update(cx, |_, w, cx| {
            w.activate_window();
            give_back(w, cx)
        });
    }
}

impl DialogView {
    fn value(&self, cx: &App) -> Option<String> {
        self.input.as_ref().map(|i| i.read(cx).value().to_string())
    }

    fn press(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(b) = self.buttons.get(ix) else { return };
        let (run, value) = (b.run.clone(), self.value(cx));
        // (the button's work belongs to the window the dialog was asked from, also when the dialog is a window of its own)
        let r = match self.owner {
            Some(owner) => owner.update(cx, |_, w, cx| run(value, w, cx)).unwrap_or(Ok(())),
            None => run(value, window, cx),
        };
        match r {
            Ok(()) => close(self.id, window, cx),
            Err(e) => {
                self.error = Some(e.into());
                if let Some(scroll) = &self.archive_scroll {
                    scroll.set_offset(point(px(0.), px(0.)));
                }
                cx.notify();
            }
        }
    }

    /// Moves the keyboard to the next (`step` 1) or the previous (-1) button, round. From the text box it goes to the first or the
    /// last button, and the box gives up the keyboard.
    fn step(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        let n = self.buttons.len();
        if n == 0 {
            return;
        }
        self.keyed = Some(next_button(self.keyed, step, n));
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Enter: the dialog's main button, which is the `Primary` one or, in a question whose answer destroys something, the `Danger`
    /// one. WHY (issue 42: "When using Shift + Delete ... pressing Enter does not confirm the action"): Enter looked for `Primary`
    /// only, and the permanent delete's "Delete" is `Danger`, so Enter did nothing there. Explorer's own question takes Enter too.
    fn press_primary(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = main_button(&self.buttons.iter().map(|b| b.kind).collect::<Vec<_>>()) {
            self.press(ix, window, cx);
        }
    }

    /// Puts `value` into a whole-number row, clamped to its bounds (SF-015).
    fn set_number(&mut self, ni: usize, value: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(n) = self.numbers.get(ni) else { return };
        let (input, min, max) = (n.input.clone(), n.min, n.max);
        let v = value.clamp(min, max);
        input.update(cx, |s, cx| s.set_value(v.to_string(), window, cx));
        cx.notify();
    }

    /// SF-028: the "Browse…" button: asks for a folder (off the UI thread, through the platform picker) and puts
    /// the answer into the text box, clearing an old error.
    fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(browse), Some(input)) = (self.browse.clone(), self.input.clone()) else { return };
        let rx = (browse.pick)(window, cx);
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Some(text)) = rx.await else { return };
            let _ = this.update_in(cx, |view, window, cx| {
                input.update(cx, |state, cx| state.set_value(text, window, cx));
                view.error = None;
                cx.notify();
            });
        })
        .detach();
    }

    /// The − / + buttons of a whole-number row: one step from what is typed (a bad text counts as the minimum).
    fn step_number(&mut self, ni: usize, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(n) = self.numbers.get(ni) else { return };
        let (cur, min, max) = (n.input.read(cx).value().trim().parse::<isize>().unwrap_or(n.min as isize), n.min as isize, n.max as isize);
        let next = (cur + delta).clamp(min, max) as usize;
        self.set_number(ni, next, window, cx);
    }
}

impl DialogView {
    /// The check boxes, in a list that scrolls past ten rows.
    fn check_list(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let mut list = v_flex().id("dlg-checks").max_h(px(300.)).overflow_y_scroll().rounded(theme::RADIUS_SM).border_1().border_color(p.border).bg(p.content_bg);
        for (i, c) in self.checks.iter().enumerate() {
            let on = c.on.get();
            let cell = c.on.clone();
            let mark = div()
                .size(px(16.))
                .flex_shrink_0()
                .rounded(px(4.))
                .border_1()
                .border_color(if on { p.accent } else { p.border })
                .when(on, |d| d.bg(p.accent).flex().items_center().justify_center().child(gpui_kit::component::Icon::new(gpui_kit::assets::IconName::Check).size(px(12.)).text_color(p.accent_text)));
            list = list.child(
                h_flex()
                    .id(("dlg-check", i))
                    .h(px(30.))
                    .px_2()
                    .gap_2()
                    .items_center()
                    .flex_shrink_0()
                    .cursor_pointer()
                    .hover(|s| s.bg(p.hover))
                    .child(mark)
                    .child(div().flex_1().min_w_0().truncate().text_sm().child(c.label.clone()))
                    .child(div().flex_shrink_0().text_xs().text_color(p.text_secondary).child(c.note.clone()))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cell.set(!cell.get());
                        cx.notify();
                    })),
            );
        }
        list.into_any_element()
    }
}

impl Render for DialogView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::for_window(window);
        let windowed = self.owner.is_some();
        let mut buttons = h_flex().gap_2().justify_end();
        for (ix, b) in self.buttons.iter().enumerate() {
            let (bg, fg) = match b.kind {
                Kind::Primary => (p.accent, p.accent_text),
                Kind::Danger => (p.danger, p.accent_text),
                Kind::Normal => (p.hover, p.text),
            };
            let keyed = self.keyed == Some(ix);
            // (the default button's place, for "Snap To")
            let probe = (self.snap_ix == Some(ix)).then(|| {
                let at = self.snap_at.clone();
                canvas(move |b, _, _| at.set(Some(b)), |_, _, _, _| {}).absolute().size_full()
            });
            buttons = buttons.child(
                div()
                    .id(("dlg-btn", ix))
                    .relative()
                    .children(probe)
                    // the keyboard's button: a ring in the text's colour around it, outside its own fill
                    .when(keyed, |d| d.border_2().border_color(p.text))
                    .min_w(px(96.))
                    .h(px(32.))
                    .px_4()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(theme::RADIUS_SM)
                    .text_sm()
                    .bg(bg)
                    .text_color(fg)
                    .when(b.kind == Kind::Normal && !keyed, |d| d.border_1().border_color(p.border))
                    .hover(|s| s.opacity(0.9))
                    .active(|s| s.opacity(0.8))
                    .child(b.label.clone())
                    .on_click(cx.listener(move |this, _, window, cx| this.press(ix, window, cx))),
            );
        }
        let viewport = window.viewport_size();
        let (width, body_max) = archive_bounds(viewport.width.into(), viewport.height.into());
        let archive = match &self.choices {
            Rows::Archive(a) => Some(a.as_ref()),
            Rows::Plain(_) => None,
        };
        let compact = archive.is_some();
        let rows = match &self.choices {
            Rows::Plain(rows) => rows.iter().collect(),
            Rows::Archive(a) => a.rows(),
        };
        let mut choice_rows = Vec::new();
        let mut unit = None;
        for (ci, c) in rows.into_iter().chain(archive.map(|a| &a.unit)).enumerate() {
            let is_mode = archive.is_some_and(|a| std::ptr::eq(c, &a.mode));
            let is_unit = archive.is_some_and(|a| std::ptr::eq(c, &a.unit));
            let mut seg = h_flex().p(px(2.)).gap(px(2.)).rounded(theme::RADIUS_SM).bg(p.content_bg).border_1().border_color(p.border)
                .when(compact, |d| d.flex_wrap().min_w_0());
            let cur = c.selected.get();
            for (oi, o) in c.options.iter().enumerate() {
                if let Some(a) = archive {
                    if is_mode && !ArchiveMode::ALL[oi].supports(a.format()) {
                        continue;
                    }
                    if std::ptr::eq(c, &a.volumes) && oi == 0 && a.mode() == ArchiveMode::Volumes {
                        continue;
                    }
                }
                let on = oi == cur;
                let cell = c.selected.clone();
                seg = seg.child(
                    div()
                        .id(SharedString::from(format!("dlg-ch-{ci}-{oi}")))
                        .when(!compact, |d| d.flex_1().h(px(28.)))
                        .when(compact, |d| d.flex_grow(1.).px_2().min_h(px(28.)))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(4.))
                        .text_sm()
                        .when(on && !compact, |d| d.bg(p.card_bg).shadow_sm().font_weight(FontWeight::MEDIUM))
                        .when(on && compact, |d| d.bg(p.accent).text_color(p.accent_text).font_weight(FontWeight::MEDIUM))
                        .when(!on, |d| d.text_color(p.text_secondary).hover(|s| s.bg(p.hover)))
                        .child(o.clone())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Rows::Archive(a) = &this.choices {
                                a.select(&cell, oi);
                                this.error = None;
                            } else {
                                cell.set(oi);
                            }
                            cx.notify();
                        })),
                );
            }
            if is_unit {
                let tip = c.label.clone();
                unit = Some(seg.id("archive-unit").tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(w, cx)));
                continue;
            }
            let inline = compact && width >= 510. && !is_mode;
            choice_rows.push(
                v_flex()
                    .gap_1()
                    .when(compact, |d| d.flex_none())
                    .when(inline, |d| d.flex_row().items_center())
                    .when(is_mode, |d| d.border_t_1().border_color(p.divider).pt_2())
                    .child(div().text_xs().text_color(p.text_secondary).when(inline, |d| d.w(px(114.)).flex_none()).child(c.label.clone()))
                    .child(seg.when(inline, |d| d.flex_1())),
            );
        }
        // SF-015: whole-number rows — an editable box, − / +, and the quick values as chips.
        let mut number_rows = Vec::new();
        for (ni, n) in self.numbers.iter().enumerate() {
            if !matches!((archive.map(ArchiveChoices::mode), ni), (Some(ArchiveMode::Count), 0) | (Some(ArchiveMode::Limits), 1 | 2)) {
                continue;
            }
            let step = |delta: isize, text: &'static str| {
                div()
                    .id(SharedString::from(format!("dlg-num-step-{ni}-{delta}")))
                    .size(px(30.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(theme::RADIUS_SM)
                    .bg(p.content_bg)
                    .border_1()
                    .border_color(p.border)
                    .text_sm()
                    .cursor_pointer()
                    .hover(|s| s.bg(p.hover))
                    .child(text)
                    .on_click(cx.listener(move |this, _, window, cx| this.step_number(ni, delta, window, cx)))
            };
            let mut chips = h_flex().flex_wrap().gap_1();
            for &v in &n.presets {
                chips = chips.child(
                    div()
                        .id(SharedString::from(format!("dlg-num-chip-{ni}-{v}")))
                        .px_2()
                        .h(px(24.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(4.))
                        .text_xs()
                        .bg(p.content_bg)
                        .border_1()
                        .border_color(p.border)
                        .cursor_pointer()
                        .hover(|s| s.bg(p.hover))
                        .child(v.to_string())
                        .on_click(cx.listener(move |this, _, window, cx| this.set_number(ni, v, window, cx))),
                );
            }
            number_rows.push(
                v_flex()
                    .flex_none()
                    .gap_1()
                    .child(div().text_xs().text_color(p.text_secondary).child(n.label.clone()))
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap_1()
                            .items_center()
                            .child(
                                div()
                                    .w(px(96.))
                                    .h(px(32.))
                                    .px_2()
                                    .flex()
                                    .items_center()
                                    .rounded(theme::RADIUS_SM)
                                    .bg(p.content_bg)
                                    .border_1()
                                    .border_color(p.border)
                                    .child(crate::text_menu::input(&n.input).appearance(false)),
                            )
                            .children(if ni == 2 { unit.take() } else { None })
                            .child(step(-1, "−"))
                            .child(step(1, "+"))
                            .child(div().flex_1())
                            .child(chips),
                    ),
            );
        }
        div()
            .id("dialog-layer")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .when(!windowed, |d| d.bg(hsla(0., 0., 0., 0.35)))
            .when(windowed, |d| d.items_start())
            .track_focus(&self.focus)
            .key_context(crate::actions::DIALOG_CTX)
            .on_action(cx.listener(|this, _: &crate::actions::DialogNext, window, cx| this.step(1, window, cx)))
            .on_action(cx.listener(|this, _: &crate::actions::DialogPrev, window, cx| this.step(-1, window, cx)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                // (a text or number box keeps its own keys while it has the keyboard)
                let in_box = this.input.as_ref().is_some_and(|i| i.read(cx).focus_handle(cx).is_focused(window))
                    || this.numbers.iter().any(|n| n.input.read(cx).focus_handle(cx).is_focused(window));
                match ev.keystroke.key.as_str() {
                    "escape" => {
                        close(this.id, window, cx);
                        cx.stop_propagation();
                    }
                    "left" | "up" if !in_box => {
                        this.step(-1, window, cx);
                        cx.stop_propagation();
                    }
                    "right" | "down" if !in_box => {
                        this.step(1, window, cx);
                        cx.stop_propagation();
                    }
                    // (not a HELD Enter: the press that asked the question, still down, must not answer it)
                    "enter" | "space" if !in_box && !ev.is_held => {
                        match this.keyed {
                            Some(ix) => this.press(ix, window, cx),
                            None if ev.keystroke.key == "enter" => this.press_primary(window, cx),
                            None => {}
                        }
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }))
            .child(
                v_flex()
                    .relative()
                    .w(px(if compact { width } else if self.rich.is_some() { RICH_W } else { PLAIN_W }))
                    .when(!windowed, |d| d.rounded(theme::RADIUS).bg(p.card_bg).border_1().border_color(p.border).shadow_lg())
                    // a window of its own: the glass is its surface, with the popups' wash over it, and it is as tall as this card
                    .when(windowed, |d| {
                        let fill = self.glass.as_ref().map(|g| crate::glass_watch::panel_fill(p.dark, g.fallback())).unwrap_or(p.card_bg);
                        d.bg(fill).child(canvas(fit_window, |_, _, _, _| {}).absolute().size_full())
                    })
                    .overflow_hidden()
                    .text_color(p.text)
                    .children(self.rich.as_ref().map(|r| rich_body(&self.title, self.message.clone(), r, &p)))
                    .when(self.rich.is_none(), |d| {
                        let body = v_flex()
                            .when(!compact, |d| d.p_6().gap_3())
                            .when(compact, |d| d.p_4().gap_2().flex_none().w_full())
                            .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(self.title.clone()))
                            .children(self.message.clone().map(|m| div().text_sm().text_color(p.text_secondary).child(m)))
                            .children(self.input.as_ref().map(|i| {
                                // a password that is not shown cannot be copied or cut out (issue 204: with the eye button it could be,
                                // dots and all); shown, it can
                                let hidden = |i: &Entity<InputState>, cx: &App| i.read(cx).presentation().is_masked();
                                let (ic, ix) = (i.clone(), i.clone());
                                let box_ = div()
                                    .when(self.masked, |d| {
                                        d.capture_action(move |_: &gpui_kit::component::input::Copy, _, cx| {
                                            if hidden(&ic, cx) {
                                                cx.stop_propagation();
                                            }
                                        })
                                        .capture_action(move |_: &gpui_kit::component::input::Cut, _, cx| {
                                            if hidden(&ix, cx) {
                                                cx.stop_propagation();
                                            }
                                        })
                                    })
                                    .h(px(34.))
                                    .px_2()
                                    .flex()
                                    .items_center()
                                    .rounded(theme::RADIUS_SM)
                                    .bg(p.content_bg)
                                    .border_1()
                                    .border_color(if self.error.is_some() { p.danger } else { p.accent })
                                    .child(crate::text_menu::input(i).appearance(false).when(self.masked, |d| d.mask_toggle()));
                                // SF-028: a "Browse…" button beside the text box (the extract dialog's destination folder)
                                if let Some(b) = &self.browse {
                                    h_flex()
                                        .gap_2()
                                        .items_center()
                                        .child(div().flex_1().min_w_0().child(box_))
                                        .child(
                                            div()
                                                .id("dlg-browse")
                                                .h(px(34.))
                                                .px_3()
                                                .flex()
                                                .flex_none()
                                                .items_center()
                                                .justify_center()
                                                .rounded(theme::RADIUS_SM)
                                                .bg(p.hover)
                                                .border_1()
                                                .border_color(p.border)
                                                .text_sm()
                                                .cursor_pointer()
                                                .hover(|s| s.opacity(0.9))
                                                .child(b.label.clone())
                                                .on_click(cx.listener(|this, _, window, cx| this.browse(window, cx))),
                                        )
                                        .into_any_element()
                                } else {
                                    box_.into_any_element()
                                }
                            }))
                            .children(self.error.clone().map(|e| div().text_xs().text_color(p.danger).child(e)))
                            .children(choice_rows)
                            .when(archive.is_some_and(|a| a.mode() == ArchiveMode::Limits), |d|
                                d.child(div().text_xs().text_color(p.text_secondary).child(crate::t!("0 = sınırsız"))))
                            .children(number_rows)
                            .when(!self.checks.is_empty(), |d| d.child(self.check_list(&p, cx)));
                        if let Some(scroll) = &self.archive_scroll {
                            use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode};
                            d.child(div().relative()
                                .child(div().id("archive-scroll").max_h(px(body_max)).overflow_y_scroll().track_scroll(scroll).child(body))
                                .child(Scrollbar::vertical(scroll).id("archive-bar").mode(ScrollbarMode::Always)))
                        } else {
                            d.child(body)
                        }
                    })
                    .child(div().px_6().py_4().flex_none().bg(p.hover).border_t_1().border_color(p.divider).child(buttons))
                    .with_animation("dialog-in", Animation::new(std::time::Duration::from_millis(160)).with_easing(ease_out_quint()), move |el, t| {
                        if windowed { el.opacity(t) } else { el.opacity(t).mt(px(10. * (1. - t))) }
                    }),
            )
    }
}

/// The colour of the big symbol: Windows' warning amber.
const LOCK_AMBER: Hsla = Hsla { h: 38. / 360., s: 0.95, l: 0.52, a: 1. };

/// A dialog in a window of its own: the window is made as tall as the dialog, keeping its middle where it was. After this paint
/// (moving a window delivers its new size at once, which must not happen inside the paint).
fn fit_window(card: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
    let hwnd = crate::look::window::hwnd_of(window);
    let k = window.scale_factor();
    let want = (f32::from(card.size.height) * k).round() as i32;
    let Some((r, _)) = rf_win::window::rect(hwnd) else { return };
    let have = r[3] - r[1];
    if want > 0 && (want - have).abs() > 1 {
        let top = r[1] + (have - want) / 2;
        cx.defer(move |_| rf_win::window::place_quietly(hwnd, [r[0], top, r[2], top + want]));
    }
}

/// The top of a [`Rich`] dialog: the big symbol in a tinted square on the left; the title, the item, the message and the list on
/// the right.
fn rich_body(title: &SharedString, message: Option<SharedString>, r: &Rich, p: &Palette) -> impl IntoElement {
    let (icon, name, place) = r.item.clone();
    h_flex()
        .p_6()
        .gap_5()
        .items_start()
        .child(
            div()
                .size(px(64.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(16.))
                .bg(Hsla { a: 0.14, ..LOCK_AMBER })
                .child(Icon::new(r.symbol).size(px(34.)).text_color(LOCK_AMBER)),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_3()
                .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(title.clone()))
                .child(
                    h_flex()
                        .gap_3()
                        .items_center()
                        .px_3()
                        .py_2()
                        .rounded(theme::RADIUS_SM)
                        .bg(p.hover)
                        .child(Icon::new(icon).size(px(28.)).flex_shrink_0().text_color(p.accent))
                        .child(
                            v_flex()
                                .min_w_0()
                                .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).text_ellipsis().overflow_hidden().whitespace_nowrap().child(name))
                                .children(place.map(|pl| div().text_xs().text_color(p.text_secondary).text_ellipsis().overflow_hidden().whitespace_nowrap().child(pl))),
                        ),
                )
                .children(message.map(|m| div().text_sm().text_color(p.text_secondary).child(m)))
                .children(r.list.clone().map(|(heading, rows)| {
                    v_flex()
                        .gap_1()
                        .child(div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(p.text_secondary).child(heading))
                        .children(rows.into_iter().map(|(ic, text, end)| {
                            h_flex()
                                .gap_2()
                                .items_center()
                                .py_1()
                                .child(Icon::new(ic).size(px(16.)).flex_shrink_0().text_color(p.text_secondary))
                                .child(div().flex_1().min_w_0().text_sm().text_ellipsis().overflow_hidden().whitespace_nowrap().child(text))
                                .child(div().flex_shrink_0().text_xs().text_color(p.text_tertiary).child(end))
                        }))
                })),
        )
}

/// The button after `from` going `step` (round); from none: the first going forward, the last going back.
fn next_button(from: Option<usize>, step: isize, n: usize) -> usize {
    match from {
        None if step >= 0 => 0,
        None => n - 1,
        Some(i) => (i as isize + step).rem_euclid(n as isize) as usize,
    }
}

/// Which button Enter presses: the first `Primary`, else the first `Danger`, else none.
fn main_button(kinds: &[Kind]) -> Option<usize> {
    kinds.iter().position(|k| *k == Kind::Primary).or_else(|| kinds.iter().position(|k| *k == Kind::Danger))
}

#[cfg(test)]
mod main_button_tests {
    use super::{Kind, close_allowed, main_button};

    #[test]
    fn the_keyboard_goes_round_the_buttons() {
        use super::next_button;
        assert_eq!((next_button(Some(0), 1, 2), next_button(Some(1), 1, 2)), (1, 0));
        assert_eq!((next_button(Some(0), -1, 2), next_button(None, 1, 3), next_button(None, -1, 3)), (1, 0, 2));
    }

    #[test]
    fn enter_presses_the_primary_button_else_the_danger_one() {
        assert_eq!(main_button(&[Kind::Normal, Kind::Primary]), Some(1));
        assert_eq!(main_button(&[Kind::Danger, Kind::Normal]), Some(0), "a permanent delete: Enter confirms it (issue 42)");
        assert_eq!(main_button(&[Kind::Danger, Kind::Primary]), Some(1), "a primary button wins over a danger one");
        assert_eq!(main_button(&[Kind::Normal]), None);
    }

    #[test]
    fn only_the_dialog_on_show_in_its_own_window_may_close_it() {
        assert!(close_allowed(7, 7, true, false, false), "inline dialog closes itself");
        assert!(close_allowed(7, 7, false, true, true), "popup dialog closes itself");
        assert!(!close_allowed(7, 8, true, false, false), "an old inline dialog must not close its replacement");
        assert!(!close_allowed(7, 8, false, true, true), "an old popup must not close its replacement");
        assert!(!close_allowed(7, 7, false, false, false), "another window cannot close it");
        assert!(!close_allowed(7, 7, true, false, true), "the owner window cannot close its popup dialog");
    }
}
