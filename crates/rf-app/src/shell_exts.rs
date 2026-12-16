//! SF-006: the user's arrangement of Windows' shell extensions in our context menus.
//!
//! The shell answers with its own list, in its own order, for every folder. This module applies the
//! user's choices on top of it without touching anything else in the menu: an extension can be
//! hidden, pinned above the rest, grouped into a submenu of its own, or moved with the up/down
//! buttons (the position in the preference list is the order). Keys are stable across languages:
//! the shell's verb when it has one, else a normalized label.
//!
//! SF-019: the pinned extensions' rows are drawn before the shell answers, so the menu opens at its
//! expected height. Only a fresh shell answer can supply commands.

use std::collections::HashMap;
use std::sync::Mutex;

use gpui_kit::*;
use rf_win::ctxmenu::{ShellIcon, ShellItem};

use crate::settings::{Settings, ShellExtPref};

/// SF-019: what one pinned extension's row is drawn from — and nothing that belongs to one COM
/// session. [`rf_win::ctxmenu::invoke`] reads an `id` as an offset into the session that handed it
/// out, so a cached `id` clicked in a new session would run somebody else's command: the real rows
/// always come from the shell's own answer, this is only what the row looks like until then.
#[derive(Clone)]
pub struct PinnedMeta {
    pub label: String,
    pub icon: Option<ShellIcon>,
}

/// SF-025-C: what kind of thing a menu is for, as far as the pinned rows go: the folder's background, or an
/// item by its extension. Two files of one type get the same pinned extensions, so the preview is keyed by
/// this rather than by the exact selection: a menu of a type already seen opens at its final height.
pub fn kind_of(background: bool, items: &[std::path::PathBuf]) -> String {
    if background {
        return "<background>".into();
    }
    match items {
        [one] => one.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_else(|| "<none>".into()),
        _ => "<several>".into(),
    }
}

// SF-025-C: one preview per kind (the last few kinds only), so that a menu of a type already opened draws its
// pinned rows at once, whichever file of that type it is for and whichever window opened it. Small: a label and
// a 32px icon per row.
const MAX_KINDS: usize = 8;
const MAX_BYTES: usize = 512 * 1024;

static PINNED_META: Mutex<Vec<(u64, Vec<PinnedMeta>, usize)>> = Mutex::new(Vec::new());

/// The cache key of a kind under the current preferences. Cheap: a kind is a short string, and the preferences
/// are small (they are bounded here anyway).
pub fn pinned_signature(kind: &str, prefs: &[ShellExtPref]) -> Option<u64> {
    use std::hash::{Hash, Hasher};
    if prefs.len() > 1024 {
        return None;
    }
    let mut budget = 256 * 1024usize;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    budget = budget.checked_sub(kind.len())?;
    kind.hash(&mut h);
    for p in prefs {
        budget = budget.checked_sub(p.key.len())?.checked_sub(p.label.len())?.checked_sub(p.group.len())?;
        (&p.key, &p.label, p.hidden, p.pinned, &p.group).hash(&mut h);
    }
    Some(h.finish())
}

// Only after pinned_and_rest: grouped verbs have no key of their own. Never cache a partial layout. Bound
// retained label + BGRA bytes separately from row count. An empty answer is kept: it says the kind is known to
// have no pinned rows, which lets the menu open without a placeholder to replace.
pub fn store_pinned_meta(items: &[ShellItem], sig: u64) {
    let mut cache = PINNED_META.lock().unwrap_or_else(|e| e.into_inner());
    cache.retain(|(saved, _, _)| *saved != sig);
    let mut budget = MAX_BYTES;
    let meta = (items.len() <= 32).then(|| {
        items.iter().map(|it| {
            budget = budget.checked_sub(it.label.len())?.checked_sub(it.icon.as_ref().map_or(0, |i| i.bgra.len()))?;
            Some(PinnedMeta { label: it.label.clone(), icon: it.icon.clone() })
        }).collect::<Option<Vec<_>>>()
    }).flatten();
    let Some(rows) = meta else { return };
    let used = MAX_BYTES - budget;
    cache.push((sig, rows, used));
    while cache.len() > MAX_KINDS || cache.iter().map(|e| e.2).sum::<usize>() > MAX_BYTES && cache.len() > 1 {
        cache.remove(0);
    }
}

/// The rows to draw for this kind before the shell answers: `Some` (possibly empty) when the kind is known,
/// `None` when this menu must wait for the shell's first answer.
pub fn pinned_meta(sig: u64) -> Option<Vec<PinnedMeta>> {
    let cache = PINNED_META.lock().unwrap_or_else(|e| e.into_inner());
    cache.iter().find(|(saved, _, _)| *saved == sig).map(|(_, rows, _)| rows.clone())
}

/// The key an extension keeps in the settings: its lowercase verb, or `label:<normalized label>` for the extensions
/// the shell gives no verb (a verb is language-independent; a label is not, and is only the fallback).
#[cfg(test)]
pub fn key_of(it: &ShellItem) -> String {
    key_of_named(it, &[])
}

/// Like [`key_of`], with the selection's `names` ([`variable_names`]) taken out of a label, so a command that names
/// the file it works on ("Compress to "Song.zip"") is the same command whatever the file is.
pub fn key_of_named(it: &ShellItem, names: &[String]) -> String {
    let verb = it.verb.trim();
    if !verb.is_empty() {
        return verb.to_lowercase();
    }
    format!("label:{}", command_key(&it.label, names).0)
}

/// The names programs may write into their commands for these items: each one's file name and name without
/// extension, and the folder's name (for several items), the longest first. (SF-029-C, upstream 603c32d0.)
pub fn variable_names(items: &[std::path::PathBuf], dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = items
        .iter()
        .flat_map(|p| [p.file_name(), p.file_stem()])
        .chain([dir.file_name()])
        .flatten()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| n.chars().count() >= 2)
        .collect();
    names.sort_by_key(|n| std::cmp::Reverse(n.len()));
    names.dedup();
    names
}

/// A command's name with the items' `names` it carries taken out ("Compress to "Song.zip"" → "Compress to "….zip""),
/// also where the program cut one short with an ellipsis ("Extract to strata-engine-0.1.58-win..." → "Extract to …").
/// Returns (the key, compared like [`normalize`]; the name as listed).
pub fn command_key(title: &str, names: &[String]) -> (String, String) {
    const MARK: char = '\u{1}';
    let mut t = title.replace('&', "");
    for n in names {
        if t.contains(n.as_str()) {
            t = t.replace(n.as_str(), &MARK.to_string());
            continue;
        }
        // a start of the name, of 6 characters or more, cut short with an ellipsis
        let cuts: Vec<usize> = n.char_indices().map(|(i, _)| i).filter(|&i| n[..i].chars().count() >= 6).collect();
        for &end in cuts.iter().rev() {
            let start = &n[..end];
            if let Some(found) = ["...", "…"].iter().map(|e| format!("{start}{e}")).find(|cut| t.contains(cut.as_str())) {
                t = t.replace(&found, &MARK.to_string());
                break;
            }
        }
    }
    let shown = t.replace(MARK, "…");
    (normalize(&shown), shown)
}

fn normalize(label: &str) -> String {
    let mut out = String::with_capacity(label.len());
    let mut space = false;
    for c in label.chars() {
        if c == '&' {
            continue; // the accelerator marker
        }
        if c.is_whitespace() {
            space = true;
            continue;
        }
        if space && !out.is_empty() {
            out.push(' ');
        }
        space = false;
        out.extend(c.to_lowercase());
    }
    out
}

fn is_an_entry(it: &ShellItem) -> bool {
    !it.separator && !it.label.trim().is_empty()
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Tool {
    TextUtils,
    Sublime,
    WinRarMenu,
}

fn tool(label: &str, verb: &str) -> Option<Tool> {
    [verb, label].into_iter().find_map(|s| match normalize(s).trim_end_matches(['.', '…']) {
        "text utils pack" | "textutilspack" => Some(Tool::TextUtils),
        "winrar" => Some(Tool::WinRarMenu),
        "open with sublime text" | "open with sublime" | "sublime text" | "sublimetext" |
        "открыть в sublime text" | "открыть с помощью sublime text" => Some(Tool::Sublime),
        _ => None,
    })
}

// Use only the commands Windows returned for this selection. The persisted defaults
// change position, never invocation, and never undo a later manual unpin or hide.
fn pin_tools(prefs: &mut Vec<ShellExtPref>, items: &[ShellItem], names: &[String], text: &mut bool, sublime: &mut bool, winrar_menu: &mut bool) -> bool {
    let mut changed = false;
    // WinRAR can also supply one native submenu with an empty verb instead of
    // the individual commands handled by SF-014. Keep its original children.
    for (kind, done) in [(Tool::TextUtils, text), (Tool::Sublime, sublime), (Tool::WinRarMenu, winrar_menu)] {
        if *done {
            continue;
        }
        let Some(it) = items.iter().find(|it| is_an_entry(it) && tool(&it.label, &it.verb) == Some(kind)) else { continue };
        let key = key_of_named(it, names);
        let Some(pref) = prefs.iter_mut().find(|p| p.key == key) else { continue };
        pref.pinned = true;
        pref.group.clear();
        *done = true;
        changed = true;
    }
    if changed {
        let index = |kind| prefs.iter().position(|p| p.pinned && tool(&p.label, &p.key) == Some(kind));
        if let (Some(t), Some(s)) = (index(Tool::TextUtils), index(Tool::Sublime)) {
            let row = prefs.remove(s);
            prefs.insert(if s < t { t } else { t + 1 }, row);
        }
    }
    changed
}

pub fn same_tool(left: &str, right: &str) -> bool {
    tool(left, "").is_some_and(|kind| tool(right, "") == Some(kind))
}

pub fn unique_tools(items: &mut Vec<ShellItem>) {
    let mut seen = std::collections::HashSet::new();
    items.retain(|it| tool(&it.label, &it.verb).is_none_or(|t| seen.insert(t)));
}

/// SF-014: the WinRAR rows that belong together under one pinned submenu: add to an archive and the three
/// ways of extracting. WinRAR's verbs are the same in every language (`WinRAR.AddOptions`,
/// `WinRAR.ExtractHere`…); its email, convert, test and profile rows stay in "Show more options", where
/// eight entries at the top would bury the commands a right click is usually for.
const WINRAR_PINNED: &[&str] = &["winrar.addoptions", "winrar.extracthere", "winrar.extractfolder", "winrar.extractoptions"];

/// SF-014: the name of the one submenu those rows are grouped into (and pinned as a whole, see `apply`).
const WINRAR_GROUP: &str = "WinRAR";

/// SF-014: brings WinRAR's rows to the menu itself, once, the first time a menu shows them, as one
/// "WinRAR" submenu rather than four separate entries. `done` is the persisted marker, so a user who
/// unpins them afterwards is not overruled on the next right click.
pub fn pin_winrar_once(prefs: &mut Vec<ShellExtPref>, items: &[ShellItem], names: &[String], done: &mut bool) -> bool {
    if crate::archive_view::winrar().is_none() {
        return false;
    }
    pin_winrar_entries(prefs, items, names, done)
}

/// The decision of [`pin_winrar_once`] without the "is WinRAR installed" question, so the test does not
/// depend on the machine's software.
fn pin_winrar_entries(prefs: &mut Vec<ShellExtPref>, items: &[ShellItem], names: &[String], done: &mut bool) -> bool {
    if *done {
        return false;
    }
    let mut touched = false;
    for it in items.iter().filter(|it| is_an_entry(it)) {
        if !WINRAR_PINNED.contains(&it.verb.to_ascii_lowercase().as_str()) {
            continue;
        }
        touched = true;
        let key = key_of_named(it, names);
        match prefs.iter_mut().find(|p| p.key == key) {
            Some(p) => {
                p.pinned = true;
                p.group = WINRAR_GROUP.into();
            }
            None => prefs.push(ShellExtPref {
                key,
                label: it.label.trim().to_string(),
                pinned: true,
                group: WINRAR_GROUP.into(),
                ..ShellExtPref::default()
            }),
        }
    }
    if touched {
        *done = true;
    }
    touched
}

/// Adds the extensions in `items` that the list does not know yet (at its end, in the shell's order)
/// and refreshes the labels of the known ones. Returns whether anything changed, so the caller only
/// writes the settings file when a menu brought something new.
pub fn remember(prefs: &mut Vec<ShellExtPref>, items: &[ShellItem], names: &[String]) -> bool {
    let mut changed = false;
    for it in items.iter().filter(|it| is_an_entry(it)) {
        let key = key_of_named(it, names);
        match prefs.iter_mut().find(|p| p.key == key) {
            Some(p) => {
                let label = it.label.trim();
                if p.label != label {
                    p.label = label.to_string();
                    changed = true;
                }
            }
            None => {
                prefs.push(ShellExtPref { key, label: it.label.trim().to_string(), ..ShellExtPref::default() });
                changed = true;
            }
        }
    }
    changed
}

/// The shell's list as the user arranged it. Items the preferences do not know stay where the shell
/// put them (at the end of their section), and separators keep the shell's sections. A pinned item
/// goes above everything, before a separator; grouping is ignored for it.
pub fn apply(items: Vec<ShellItem>, prefs: &[ShellExtPref], names: &[String]) -> Vec<ShellItem> {
    if prefs.is_empty() {
        return items;
    }
    let by_key: HashMap<&str, &ShellExtPref> = prefs.iter().map(|p| (p.key.as_str(), p)).collect();
    let rank: HashMap<&str, usize> = prefs.iter().enumerate().map(|(i, p)| (p.key.as_str(), i)).collect();

    // the shell's sections, without the hidden extensions
    let mut sections: Vec<Vec<ShellItem>> = vec![Vec::new()];
    for it in items {
        if it.separator {
            sections.push(Vec::new());
            continue;
        }
        if is_an_entry(&it) && by_key.get(key_of_named(&it, names).as_str()).is_some_and(|p| p.hidden) {
            continue;
        }
        sections.last_mut().expect("a section is always open").push(it);
    }

    // the user's order inside each section (unknown extensions keep the shell's, after the known)
    for section in &mut sections {
        let mut keyed: Vec<(usize, ShellItem)> = std::mem::take(section)
            .into_iter()
            .map(|it| {
                let r = if is_an_entry(&it) { rank.get(key_of_named(&it, names).as_str()).copied().unwrap_or(usize::MAX) } else { usize::MAX };
                (r, it)
            })
            .collect();
        keyed.sort_by_key(|(r, _)| *r);
        section.extend(keyed.into_iter().map(|(_, it)| it));
    }

    // the pinned ones come out of their sections and go to the top
    let mut pinned = Vec::new();
    for section in &mut sections {
        let mut i = 0;
        while i < section.len() {
            let pin = is_an_entry(&section[i]) && by_key.get(key_of_named(&section[i], names).as_str()).is_some_and(|p| p.pinned);
            if pin {
                pinned.push(section.remove(i));
            } else {
                i += 1;
            }
        }
    }
    pinned.sort_by_key(|it| rank.get(key_of_named(it, names).as_str()).copied().unwrap_or(usize::MAX));

    // SF-014: pinned rows that share a group become one pinned submenu ("WinRAR" and its commands), so
    // related commands take a single row at the top instead of one row each.
    if pinned.iter().any(|it| group_of(it, &by_key, names).is_some_and(|g| !g.is_empty())) {
        pinned = grouped(pinned, &by_key, names);
    }

    // a group becomes one submenu where its first member was
    for section in &mut sections {
        if section.iter().any(|it| group_of(it, &by_key, names).is_some_and(|g| !g.is_empty())) {
            *section = grouped(std::mem::take(section), &by_key, names);
        }
    }

    let mut out = Vec::new();
    if !pinned.is_empty() {
        out.extend(pinned);
        if sections.iter().any(|s| !s.is_empty()) {
            out.push(separator());
        }
    }
    for section in sections {
        if section.is_empty() {
            continue;
        }
        if out.last().is_some_and(|it| !it.separator) {
            out.push(separator());
        }
        out.extend(section);
    }
    out
}



/// Splits an arranged list (the output of [`apply`]) into the rows the user pinned and the rest.
/// The pinned ones are shown at the context menu's own top level, not under "Show more options";
/// each keeps its children, so a pinned extension with a submenu keeps that submenu, and its icon
/// comes along in the same `ShellItem`.
pub fn pinned_and_rest(items: Vec<ShellItem>, prefs: &[ShellExtPref], names: &[String]) -> (Vec<ShellItem>, Vec<ShellItem>) {
    if !prefs.iter().any(|p| p.pinned) {
        return (Vec::new(), items);
    }
    let pinned: std::collections::HashSet<&str> = prefs.iter().filter(|p| p.pinned).map(|p| p.key.as_str()).collect();
    // SF-014: a pinned group (one submenu holding several pinned rows, such as WinRAR) is itself pinned:
    // its own row has no verb and none of the members' keys.
    let is_pinned = |it: &ShellItem| {
        is_an_entry(it)
            && (pinned.contains(key_of_named(it, names).as_str())
                || (!it.children.is_empty() && it.children.iter().all(|c| is_an_entry(c) && pinned.contains(key_of_named(c, names).as_str()))))
    };
    items.into_iter().partition(is_pinned)
}

fn group_of<'a>(it: &ShellItem, by_key: &'a HashMap<&str, &'a ShellExtPref>, names: &[String]) -> Option<&'a str> {
    if !is_an_entry(it) {
        return None;
    }
    by_key.get(key_of_named(it, names).as_str()).map(|p| p.group.as_str()).filter(|g| !g.is_empty())
}

fn grouped(items: Vec<ShellItem>, by_key: &HashMap<&str, &ShellExtPref>, names: &[String]) -> Vec<ShellItem> {
    let mut slots: Vec<Option<ShellItem>> = items.into_iter().map(Some).collect();
    let mut out = Vec::with_capacity(slots.len());
    for i in 0..slots.len() {
        let Some(group) = slots[i].as_ref().and_then(|it| group_of(it, by_key, names)).map(str::to_string) else {
            if let Some(it) = slots[i].take() {
                out.push(it);
            }
            continue;
        };
        let mut members = Vec::new();
        for slot in &mut slots[i..] {
            if slot.as_ref().is_some_and(|it| group_of(it, by_key, names) == Some(group.as_str())) {
                if let Some(it) = slot.take() {
                    members.push(it);
                }
            }
        }
        let icon = members.first().and_then(|m| m.icon.clone());
        out.push(ShellItem {
            id: 0,
            label: group.into(),
            hint: None,
            mnemonic: None,
            verb: String::new(),
            icon,
            enabled: true,
            separator: false,
            children: members,
            deferred: None,
        });
    }
    out
}

fn separator() -> ShellItem {
    ShellItem { id: 0, label: String::new(), hint: None, mnemonic: None, verb: String::new(), icon: None, enabled: true, separator: true, children: Vec::new(), deferred: None }
}

/// Notes the extensions a menu is about to show. New keys join the settings after the user's own
/// arrangement, and the file is written once the menu work settles (a menu that adds nothing writes
/// nothing). Called from menu building, so it neither refreshes windows nor saves on the spot.
pub fn note_in_app(cx: &mut App, items: &[ShellItem], names: &[String]) {
    use std::sync::atomic::{AtomicU64, Ordering};
    let mut prefs = cx.global::<Settings>().menu.shell_exts.clone();
    let mut winrar_pinned = cx.global::<Settings>().menu.winrar_pinned;
    let mut text = cx.global::<Settings>().menu.text_utils_pinned;
    let mut sublime = cx.global::<Settings>().menu.sublime_pinned;
    let mut winrar_menu = cx.global::<Settings>().menu.winrar_menu_pinned;
    let remembered = remember(&mut prefs, items, names);
    let tools = pin_tools(&mut prefs, items, names, &mut text, &mut sublime, &mut winrar_menu);
    // SF-014: WinRAR's add/extract rows join the menu's own level without a trip through the settings.
    let pinned = pin_winrar_once(&mut prefs, items, names, &mut winrar_pinned);
    if !remembered && !pinned && !tools {
        return;
    }
    cx.update_global::<Settings, _>(|s, _| {
        s.menu.shell_exts = prefs;
        s.menu.winrar_pinned = winrar_pinned;
        s.menu.text_utils_pinned = text;
        s.menu.sublime_pinned = sublime;
        s.menu.winrar_menu_pinned = winrar_menu;
    });
    static SERIAL: AtomicU64 = AtomicU64::new(0);
    let mine = SERIAL.fetch_add(1, Ordering::Relaxed) + 1;
    cx.spawn(async move |cx| {
        cx.background_executor().timer(std::time::Duration::from_millis(600)).await;
        if SERIAL.load(Ordering::Relaxed) == mine {
            cx.update(|cx| {
                let snapshot = cx.global::<Settings>().clone();
                std::thread::spawn(move || snapshot.save());
            });
        }
    })
    .detach();
}

/// The preferences of a menu, ready for [`apply`] after the menu's extensions were noted.
pub fn current(cx: &mut App, items: &[ShellItem], names: &[String]) -> Vec<ShellExtPref> {
    note_in_app(cx, items, names);
    cx.global::<Settings>().menu.shell_exts.clone()
}

#[cfg(test)]
mod tests {
    use super::{apply, key_of, remember, separator};
    use crate::settings::ShellExtPref;
    use rf_win::ctxmenu::ShellItem;

    fn item(label: &str, verb: &str) -> ShellItem {
        ShellItem { id: 0, label: label.into(), hint: None, mnemonic: None, verb: verb.into(), icon: None, enabled: true, separator: false, children: Vec::new(), deferred: None }
    }

    fn prefs(keys: &[(&str, bool, bool, &str)]) -> Vec<ShellExtPref> {
        keys.iter()
            .map(|(k, hidden, pinned, group)| ShellExtPref { key: (*k).into(), label: (*k).into(), hidden: *hidden, pinned: *pinned, group: (*group).into() })
            .collect()
    }

    fn labels(items: &[ShellItem]) -> Vec<String> {
        items.iter().map(|i| if i.separator { "---".to_string() } else { i.label.clone() }).collect()
    }

    #[test]
    fn archive_tools_keep_session_ids_order_and_user_choices() {
        let mut p = prefs(&[("sublimetext", false, false, ""), ("other", false, true, "")]);
        let mut sub = item("Open with Sublime Text", "SublimeText");
        sub.id = 42;
        let mut text = item("Text Utils Pack", "");
        text.deferred = Some(3);
        let items = vec![sub, item("Other", "other"), text, item("Open with Sublime", ""), item("Unrelated", "free")];
        let (mut t, mut s, mut w) = (false, false, false);
        remember(&mut p, &items, &[]);
        assert!(super::pin_tools(&mut p, &items, &[], &mut t, &mut s, &mut w));
        let mut arranged = apply(items.clone(), &p, &[]);
        super::unique_tools(&mut arranged);
        let (pins, rest) = super::pinned_and_rest(arranged, &p, &[]);
        assert_eq!(labels(&pins), ["Other", "Text Utils Pack", "Open with Sublime Text"]);
        assert_eq!((pins[1].deferred, pins[2].id), (Some(3), 42));
        assert_eq!(labels(&rest), ["---", "Unrelated"]);
        p.iter_mut().find(|r| r.key == "sublimetext").unwrap().pinned = false;
        assert!(!super::pin_tools(&mut p, &items, &[], &mut t, &mut s, &mut w));
        assert!(!p.iter().find(|r| r.key == "sublimetext").unwrap().pinned);
    }

    #[test]
    fn native_winrar_keeps_children_and_hidden_tools_stay_hidden() {
        let mut native = item("WinRAR", "");
        native.children.push(item("Extract", "WinRAR.ExtractHere"));
        let items = vec![native, item("Text Utils Pack", "textutilspack")];
        let mut p = prefs(&[("textutilspack", true, false, "")]);
        remember(&mut p, &items, &[]);
        let (mut text, mut sublime, mut winrar) = (false, false, false);
        assert!(super::pin_tools(&mut p, &items, &[], &mut text, &mut sublime, &mut winrar));
        assert!(winrar && !sublime);
        let (pinned, rest) = super::pinned_and_rest(apply(items, &p, &[]), &p, &[]);
        assert!(rest.is_empty());
        assert_eq!(labels(&pinned), ["WinRAR"]);
        assert_eq!(labels(&pinned[0].children), ["Extract"]);
        assert!(super::same_tool("Open with Sublime Text", "Sublime Text"));
        assert!(!super::same_tool("WinRAR", "WinRAR help"));
    }

    #[test]
    #[ignore = "queries installed Windows shell extensions on synthetic items without invoking commands"]
    fn archive_tools_live_shell() {
        use rf_win::ctxmenu::{self, ShellTarget};
        let root = std::env::temp_dir().join(format!("sf025-shell-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let file = root.join("sample.txt");
        let zip = root.join("sample.zip");
        std::fs::write(&file, b"synthetic").unwrap();
        rf_archive::compress(std::slice::from_ref(&file), &zip, rf_archive::Format::Zip, 1, &mut |_| {}, &|| false).unwrap();
        for path in [file, zip, root.clone()] {
            let mut p = Vec::new();
            let (mut t, mut s, mut w, mut native) = (false, false, false, false);
            let mut previous = None;
            for _ in 0..3 {
                let (tx, rx) = std::sync::mpsc::channel();
                let target = ShellTarget::Items(vec![path.clone()]);
                rf_win::sta::run(move |owner| {
                    let result = ctxmenu::build_deferring(owner, &target).map(|(session, rows)| {
                        ctxmenu::release(session);
                        rows
                    });
                    let _ = tx.send(result);
                });
                let items = rx.recv_timeout(std::time::Duration::from_secs(8)).unwrap().unwrap();
                remember(&mut p, &items, &[]);
                super::pin_tools(&mut p, &items, &[], &mut t, &mut s, &mut native);
                super::pin_winrar_once(&mut p, &items, &[], &mut w);
                let mut arranged = apply(items, &p, &[]);
                super::unique_tools(&mut arranged);
                let (pins, rest) = super::pinned_and_rest(arranged, &p, &[]);
                let names = labels(&pins);
                eprintln!("{:?} top={names:?}", path.extension());
                for it in &rest {
                    assert!(super::tool(&it.label, &it.verb).is_none(), "still in More: {}", it.label);
                }
                let sig = super::pinned_signature(&super::kind_of(false, std::slice::from_ref(&path)), &p).unwrap();
                super::store_pinned_meta(&pins, sig);
                let preview: Vec<_> = super::pinned_meta(sig).unwrap_or_default().into_iter().map(|row| row.label).collect();
                assert_eq!(preview, names);
                if let Some(last) = previous {
                    assert_eq!(names, last);
                }
                previous = Some(names);
            }
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn preview_is_bounded_and_never_carries_a_shell_command() {
        use super::{PinnedMeta, kind_of, pinned_meta, pinned_signature, store_pinned_meta};
        let mut p = prefs(&[("a", false, true, "")]);
        let dir = std::path::Path::new(r"C:\資料");
        // SF-025-C: keyed by the kind of item, not by the file: another .txt opens at the same height.
        let txt = kind_of(false, &[dir.join("a.txt")]);
        let sig = pinned_signature(&txt, &p).unwrap();
        assert_eq!(Some(sig), pinned_signature(&kind_of(false, &[dir.join("b.txt")]), &p));
        assert_ne!(Some(sig), pinned_signature(&kind_of(false, &[dir.join("a.zip")]), &p));
        assert_ne!(Some(sig), pinned_signature(&kind_of(true, &[]), &p));
        assert_ne!(Some(sig), pinned_signature(&kind_of(false, &[dir.join("a"), dir.join("b.txt")]), &p));
        p[0].group = "Tools".into();
        assert_ne!(Some(sig), pinned_signature(&txt, &p));
        p[0].group.clear();
        let mut row = item("A", "a");
        row.id = 42;
        row.deferred = Some(3);
        store_pinned_meta(&[row.clone()], sig);
        let PinnedMeta { label, icon } = pinned_meta(sig).unwrap().pop().unwrap();
        assert_eq!(label, "A");
        assert!(icon.is_none());
        assert!(pinned_meta(sig.wrapping_add(1)).is_none());
        store_pinned_meta(&vec![row.clone(); 33], sig);
        assert!(pinned_meta(sig).is_none());
        row.icon = Some(rf_win::ctxmenu::ShellIcon { width: 512, height: 512, bgra: vec![0; 1024 * 1024], monochrome: false });
        store_pinned_meta(&[row], sig);
        assert!(pinned_meta(sig).is_none());
        store_pinned_meta(&[item("B", "b")], sig);
        assert_eq!(pinned_meta(sig).unwrap()[0].label, "B");
        // an empty answer is knowledge too: the kind has no pinned row, so the menu needs no placeholder
        store_pinned_meta(&[], sig);
        assert!(pinned_meta(sig).is_some_and(|rows| rows.is_empty()));
        // a second kind keeps the first; past the bound the oldest goes
        let other = pinned_signature(&kind_of(false, &[dir.join("a.zip")]), &p).unwrap();
        store_pinned_meta(&[item("Z", "z")], other);
        assert_eq!(pinned_meta(other).unwrap()[0].label, "Z");
        assert!(pinned_meta(sig).is_some());
        for n in 0..super::MAX_KINDS {
            store_pinned_meta(&[item("N", "n")], pinned_signature(&format!(".sf025c{n}"), &p).unwrap());
        }
        assert!(pinned_meta(other).is_none(), "the oldest kinds make room for the new ones");
    }

    #[test]
    fn a_verb_is_the_key_in_every_language_and_a_label_is_normalized() {
        assert_eq!(key_of(&item("Sıkıştır", "Compress")), "compress");
        assert_eq!(key_of(&item("RAR ile &aç", "")), "label:rar ile aç");
        assert_eq!(key_of(&item("  Aç   &&  Sonra  ", "")), "label:aç sonra");
    }

    #[test]
    fn new_extensions_join_the_end_and_labels_are_refreshed() {
        let mut p = prefs(&[("7zip", false, false, "")]);
        assert!(remember(&mut p, &[item("7-Zip", "7zip"), item("Defender", "scan")], &[]));
        assert_eq!(p.iter().map(|e| e.key.as_str()).collect::<Vec<_>>(), ["7zip", "scan"]);
        assert!(!remember(&mut p, &[item("7-Zip", "7zip")], &[]), "the same label is not a change");
        assert!(remember(&mut p, &[item("7-Zip 25", "7zip")], &[]));
        assert_eq!(p[0].label, "7-Zip 25");
        assert!(!remember(&mut p, &[item("7-Zip 25", "7zip")], &[]));
    }

    /// SF-014: WinRAR's add/extract rows are pinned once and grouped into one submenu; its other rows stay in
    /// "Show more options".
    #[test]
    fn winrar_add_and_extract_rows_are_pinned_once_into_one_group() {
        let items = vec![
            item("Extract Here", "WinRAR.ExtractHere"),
            item("Add to archive...", "WinRAR.AddOptions"),
            item("Extract to folder", "WinRAR.ExtractFolder"),
            item("Extract files...", "WinRAR.ExtractOptions"),
            item("Test", "WinRAR.Test"),
            item("7-Zip", "7zip"),
        ];
        let mut p = prefs(&[("winrar.extracthere", false, false, ""), ("7zip", false, false, "")]);
        let mut done = false;
        assert!(super::pin_winrar_entries(&mut p, &items, &[], &mut done));
        assert!(done, "the marker says it was done");
        for key in ["winrar.extracthere", "winrar.addoptions", "winrar.extractfolder", "winrar.extractoptions"] {
            let e = p.iter().find(|e| e.key == key).unwrap_or_else(|| panic!("{key} is known"));
            assert!(e.pinned, "{key} is pinned");
            assert_eq!(e.group, "WinRAR", "{key} is in the WinRAR group");
        }
        assert!(!p.iter().find(|e| e.key == "winrar.test").is_some_and(|e| e.pinned), "the other WinRAR rows stay in Show more options");
        assert!(!p.iter().find(|e| e.key == "7zip").is_some_and(|e| e.pinned));
        assert_eq!(p.iter().filter(|e| e.key == "winrar.extracthere").count(), 1, "no duplicate row");
        // the user unpins one afterwards: the marker stops the next menu from pinning it again
        p.iter_mut().find(|e| e.key == "winrar.addoptions").unwrap().pinned = false;
        assert!(!super::pin_winrar_entries(&mut p, &items, &[], &mut done));
        assert!(!p.iter().find(|e| e.key == "winrar.addoptions").unwrap().pinned);
    }

    /// SF-014: the four pinned WinRAR rows reach the menu as one "WinRAR" row with their commands under it,
    /// carrying the icon the shell gave the first row, and it is that row that is pinned at the top.
    #[test]
    fn winrar_rows_form_one_pinned_submenu_with_the_shells_icon() {
        // BGRA rows of a 1x1 icon: any non-empty bitmap will do
        let icon = rf_win::ctxmenu::ShellIcon { width: 1, height: 1, bgra: vec![1, 2, 3, 255], monochrome: false };
        let mut rows = vec![
            item("Extract Here", "WinRAR.ExtractHere"),
            item("Add to archive...", "WinRAR.AddOptions"),
            item("Extract to folder", "WinRAR.ExtractFolder"),
            item("Extract files...", "WinRAR.ExtractOptions"),
        ];
        rows[0].icon = Some(icon.clone());
        rows[1].icon = Some(icon.clone());
        let background = vec![item("Paste", "paste")];
        let mut items = rows;
        items.extend(background);
        let mut p = Vec::new();
        let mut done = false;
        assert!(super::pin_winrar_entries(&mut p, &items, &[], &mut done));
        let arranged = apply(items, &p, &[]);
        let (pinned, rest) = super::pinned_and_rest(arranged, &p, &[]);
        assert_eq!(labels(&pinned), ["WinRAR"], "one row, not four");
        assert_eq!(labels(&pinned[0].children), ["Extract Here", "Add to archive...", "Extract to folder", "Extract files..."]);
        assert!(pinned[0].icon.is_some(), "the submenu keeps the shell's icon");
        assert_eq!(labels(&rest), ["---", "Paste"], "the other commands are not duplicated");
    }

    /// SF-014: a machine with WinRAR's shell integration off shows no WinRAR rows, and the marker stays
    /// false, so the first menu that does show them can still pin them.
    #[test]
    fn no_winrar_rows_leave_the_marker_alone() {
        let mut p = Vec::new();
        let mut done = false;
        assert!(!super::pin_winrar_entries(&mut p, &[item("7-Zip", "7zip")], &[], &mut done));
        assert!(!done);
        assert!(p.is_empty());
    }

    #[test]
    fn hiding_takes_an_extension_out_and_pinning_puts_it_first_after_a_separator() {        let items = vec![item("A", "a"), item("B", "b"), item("C", "c")];
        let p = prefs(&[("a", false, false, ""), ("b", true, false, ""), ("c", false, true, "")]);
        assert_eq!(labels(&apply(items, &p, &[])), ["C", "---", "A"]);
    }

    #[test]
    fn a_pinned_extension_leaves_the_more_list_whole_with_its_submenu() {
        let mut a = item("A", "a");
        a.children = vec![item("A1", "a1"), item("A2", "a2")];
        let items = vec![a, item("B", "b"), separator(), item("C", "c")];
        let p = prefs(&[("a", false, true, ""), ("b", false, false, ""), ("c", false, false, "")]);
        let (pinned, rest) = super::pinned_and_rest(apply(items, &p, &[]), &p, &[]);
        assert_eq!(labels(&pinned), ["A"]);
        assert_eq!(labels(&pinned[0].children), ["A1", "A2"], "the submenu stays with its row");
        assert_eq!(labels(&rest), ["---", "B", "---", "C"], "the rest keeps the shell's sections");
    }

    #[test]
    fn with_nothing_pinned_every_row_stays_in_the_more_list() {
        let items = vec![item("A", "a"), item("B", "b")];
        let p = prefs(&[("a", false, false, ""), ("b", true, false, "")]);
        let (pinned, rest) = super::pinned_and_rest(apply(items, &p, &[]), &p, &[]);
        assert!(pinned.is_empty());
        assert_eq!(labels(&rest), ["A"]);
    }

    #[test]
    fn the_position_in_the_list_is_the_order_and_unknown_items_stay_at_the_end() {
        let items = vec![item("A", "a"), item("B", "b"), item("New", "new")];
        let p = prefs(&[("b", false, false, ""), ("a", false, false, "")]);
        assert_eq!(labels(&apply(items, &p, &[])), ["B", "A", "New"]);
    }

    #[test]
    fn a_group_becomes_one_submenu_where_its_first_member_was() {
        let items = vec![item("A", "a"), item("B", "b"), item("C", "c"), item("D", "d")];
        let p = prefs(&[("a", false, false, ""), ("b", false, false, "Tools"), ("c", false, false, ""), ("d", false, false, "Tools")]);
        let out = apply(items, &p, &[]);
        assert_eq!(labels(&out), ["A", "Tools", "C"]);
        assert_eq!(labels(&out[1].children), ["B", "D"]);
    }

    #[test]
    fn the_shells_sections_are_kept_when_nothing_is_customized() {
        let mut items = vec![item("A", "a"), item("B", "b")];
        items.push(separator());
        items.push(item("C", "c"));
        let p = prefs(&[("a", false, false, ""), ("b", false, false, ""), ("c", false, false, "")]);
        assert_eq!(labels(&apply(items, &p, &[])), ["A", "B", "---", "C"]);
    }

    #[test]
    #[ignore = "a measurement, not a check: cargo test -p rf-app --release --lib shell_exts:: -- --ignored --nocapture"]
    fn the_arrangement_costs_microseconds_per_menu() {
        // a menu with 60 shell extensions: note + apply are what every right click runs
        let items: Vec<ShellItem> = (0..60).map(|i| item(&format!("Extension {i}"), &format!("verb{i}"))).collect();
        let mut full = Vec::new();
        remember(&mut full, &items, &[]);
        for e in &mut full {
            e.group = if e.key.ends_with('0') { "Tools".into() } else { String::new() };
        }
        full[0].pinned = true;
        full[1].hidden = true;
        let t = std::time::Instant::now();
        for _ in 0..10_000 {
            std::hint::black_box(apply(items.clone(), &full, &[]));
        }
        let per = t.elapsed().as_secs_f64() * 1e6 / 10_000.0;
        println!("apply, 60 extensions arranged: {per:.2} us/menu");
        assert!(per < 500.0, "the arrangement must stay far below a frame ({per:.2} us)");
    }

    #[test]
    fn an_empty_preference_list_leaves_the_shells_menu_alone() {
        let items = vec![item("A", "a"), item("B", "b")];
        assert_eq!(labels(&apply(items, &[], &[])), ["A", "B"]);
    }

    #[test]
    fn everything_hidden_leaves_nothing() {
        let items = vec![item("A", "a"), item("B", "b")];
        assert!(apply(items, &prefs(&[("a", true, false, ""), ("b", true, false, "")]), &[]).is_empty());
    }

    #[test]
    fn a_command_is_the_same_whatever_file_it_names() {
        use super::{command_key, variable_names};
        use std::path::{Path, PathBuf};
        let song = variable_names(&[PathBuf::from(r"E:\Music\03. Dragon Valley.flac")], Path::new(r"E:\Music"));
        let other = variable_names(&[PathBuf::from(r"C:\x\notes.txt")], Path::new(r"C:\x"));
        assert_eq!(command_key("Comprimir a \"03. Dragon Valley.zip\"", &song), command_key("Comprimir a \"notes.zip\"", &other));
        assert_eq!(command_key("Comprimir a \"03. Dragon Valley.zip\"", &song).1, "Comprimir a \"….zip\"");
        // .zip and .7z stay two commands
        assert_ne!(command_key("Comprimir a \"notes.zip\"", &other).0, command_key("Comprimir a \"notes.7z\"", &other).0);
        // a name the program cut short
        let long = variable_names(&[PathBuf::from(r"E:\strata-engine-0.1.58-windows-x86_64.tar.gz")], Path::new(r"E:\"));
        assert_eq!(command_key("Extraer en strata-engine-0.1.58-win...\\", &long).1, "Extraer en …\\");
        // a command without the item's name is left as it is
        assert_eq!(command_key("&Hashes", &song), ("hashes".to_string(), "Hashes".to_string()));
    }

    #[test]
    fn a_hidden_command_stays_hidden_whatever_file_it_names() {
        use super::key_of_named;
        let song = crate::shell_exts::variable_names(&[std::path::PathBuf::from(r"E:\Music\Song.flac")], std::path::Path::new(r"E:\Music"));
        let other = crate::shell_exts::variable_names(&[std::path::PathBuf::from(r"C:\x\notes.txt")], std::path::Path::new(r"C:\x"));
        let first = item("Compress to \"Song.zip\"", "");
        let second = item("Compress to \"notes.zip\"", "");
        let p = prefs(&[(key_of_named(&first, &song).as_str(), true, false, "")]);
        let out = apply(vec![second, item("Other", "other")], &p, &other);
        assert_eq!(labels(&out), ["Other"], "the same command hidden for another file");
    }

    #[test]
    fn an_older_settings_file_without_the_key_still_loads_and_the_arrangement_survives_a_write() {
        // the arrangement lives in the `menu` table of the fork's settings file, whose folder is `%APPDATA%\rustyfiles`
        // (or `RUSTYFILES_CONFIG_DIR` for a test copy) - never a path of the official app
        let path = crate::settings::path().expect("a settings path");
        assert!(path.ends_with("settings.toml"));
        // (the test runner may be handed `RUSTYFILES_CONFIG_DIR`; the name is the fork's, never the official app's)
        if std::env::var_os("RUSTYFILES_CONFIG_DIR").is_none() {
            assert_eq!(path.parent().and_then(|d| d.file_name()).and_then(|n| n.to_str()), Some("stingerfiles"));
        }
        let old: crate::settings::MenuPrefs = toml::from_str("shell_submenu = false").unwrap();
        assert!(old.shell_exts.is_empty(), "a file written before SF-006 has no extensions");
        assert!(!old.shell_submenu);
        let mut menu = old.clone();
        remember(&mut menu.shell_exts, &[item("7-Zip", "7zip")], &[]);
        menu.shell_exts[0].pinned = true;
        menu.shell_exts[0].group = "Tools".into();
        let text = toml::to_string(&menu).unwrap();
        let back: crate::settings::MenuPrefs = toml::from_str(&text).unwrap();
        assert_eq!(back.shell_exts, menu.shell_exts);
    }
}
