//! Stinger Files: the fork's own identity and its **notification-only** upstream update checker.
//!
//! WHY (see CUSTOMIZATIONS.md and UPSTREAM.md): the fork must never be replaced by the upstream project's
//! installer. Velopack's updater is switched off for this build (see `installer`), and this module only
//! *reports* that a newer release of the upstream project exists. It downloads nothing, installs nothing and
//! changes no file; the user opens the release page or asks the merge to be done by hand.
//!
//! Resource use: at most one unauthenticated GitHub API request per configured interval, off the UI thread.

use std::sync::Mutex;
use std::time::Duration;

/// The name this fork shows in the interface.
pub const NAME: &str = "Stinger Files";
/// The upstream project this fork follows.
pub const UPSTREAM_REPO: &str = "https://github.com/gelenmedya/rustyfiles";
/// The upstream release this fork is based on (the tag the fork was last rebased to). It is updated by hand on
/// every upstream merge; the checker only reports releases newer than this.
pub const UPSTREAM_BASE: &str = "1.1.3";
/// How often the check runs unless the user chose otherwise (hours; 0 = never). One request per run.
pub const DEFAULT_CHECK_HOURS: u32 = 24;

/// The checker's state, shown on the About page.
#[derive(Clone, Debug, PartialEq)]
pub enum State {
    /// Nothing has been looked at yet in this run.
    Idle,
    Checking,
    /// The newest upstream release is not newer than the fork's base.
    UpToDate,
    /// A newer upstream release exists: its version and notes (raw Markdown from GitHub).
    Available { latest: String, notes: String },
    /// The check could not be made (offline, GitHub did not answer, …).
    Failed(String),
}

static STATE: Mutex<State> = Mutex::new(State::Idle);
/// When the last check finished (or was started): the card can say how fresh it is.
static LAST: Mutex<Option<std::time::Instant>> = Mutex::new(None);

pub fn state() -> State {
    STATE.lock().unwrap_or_else(|p| p.into_inner()).clone()
}

fn set(s: State) {
    *STATE.lock().unwrap_or_else(|p| p.into_inner()) = s;
    *LAST.lock().unwrap_or_else(|p| p.into_inner()) = Some(std::time::Instant::now());
}

/// A check is running (the card redraws while this is true).
pub fn busy() -> bool {
    matches!(state(), State::Checking)
}

/// How long ago the last check ran.
pub fn since_last() -> Option<std::time::Instant> {
    *LAST.lock().unwrap_or_else(|p| p.into_inner())
}

/// The release page of a version ("1.2.3" → .../releases/tag/v1.2.3).
pub fn release_url(version: &str) -> String {
    format!("{UPSTREAM_REPO}/releases/tag/v{}", version.trim_start_matches('v'))
}

/// "1.2.3" / "v1.2.3" as numbers; a pre-release counts as its version ("1.2.3-beta.1" → 1.2.3). Pure.
pub fn version_parts(s: &str) -> Option<(u64, u64, u64)> {
    let core = s.trim().trim_start_matches('v').split(['-', '+']).next()?;
    let mut it = core.split('.').map(|x| x.parse::<u64>().ok());
    Some((it.next()??, it.next()??, it.next()??))
}

/// Whether `a` is a newer version than `b`. Pure.
pub fn is_newer(a: &str, b: &str) -> bool {
    matches!((version_parts(a), version_parts(b)), (Some(a), Some(b)) if a > b)
}

/// (tag, notes, pre-release) from GitHub's releases JSON, in the API's order (newest first). Pure.
pub fn releases_from_json(text: &str) -> Vec<(String, String, bool)> {
    serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default()
        .into_iter()
        .filter(|r| !r["draft"].as_bool().unwrap_or(false))
        .filter_map(|r| Some((r["tag_name"].as_str()?.to_string(), r["body"].as_str().unwrap_or("").to_string(), r["prerelease"].as_bool().unwrap_or(false))))
        .collect()
}

/// The newest stable release newer than `baseline`: (version without the "v", notes). Skips pre-releases. Pure.
pub fn newest_stable(releases: &[(String, String, bool)], baseline: &str) -> Option<(String, String)> {
    releases
        .iter()
        .filter(|(_, _, pre)| !pre)
        .filter(|(tag, _, _)| is_newer(tag, baseline))
        .max_by(|a, b| version_parts(&a.0).cmp(&version_parts(&b.0)))
        .map(|(tag, body, _)| (tag.trim_start_matches('v').to_string(), body.clone()))
}

/// Reads the upstream releases from GitHub (one request, blocking: call off the UI thread).
fn fetch_releases() -> Option<String> {
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(15))).http_status_as_error(false).build().into();
    let api = format!("{}/releases?per_page=10", UPSTREAM_REPO.replace("https://github.com/", "https://api.github.com/repos/"));
    agent
        .get(&api)
        .header("User-Agent", format!("{NAME}/{}", env!("CARGO_PKG_VERSION")))
        .header("Accept", "application/vnd.github+json")
        .call()
        .ok()
        .filter(|r| r.status() == 200)
        .and_then(|mut r| r.body_mut().read_to_string().ok())
}

/// Looks for a newer upstream release. `skip` is a version the user asked to ignore (not reported again until a
/// newer one arrives). Never downloads or installs anything. Blocking: call off the UI thread.
pub fn check_blocking(skip: Option<String>) {
    set(State::Checking);
    let Some(text) = fetch_releases() else {
        set(State::Failed("GitHub did not answer".into()));
        return;
    };
    match newest_stable(&releases_from_json(&text), UPSTREAM_BASE) {
        Some((latest, notes)) if skip.as_deref() != Some(latest.as_str()) => set(State::Available { latest, notes }),
        _ => set(State::UpToDate),
    }
}

/// Redraws the windows a few times a second while a check runs (the About card's sweep).
pub async fn redraw_while_busy(cx: &mut gpui_kit::AsyncApp) {
    cx.background_executor().timer(Duration::from_millis(50)).await;
    while busy() {
        cx.update(|cx| cx.refresh_windows());
        cx.background_executor().timer(Duration::from_millis(150)).await;
    }
    cx.update(|cx| cx.refresh_windows());
}

/// The background checks: soon after start, then every configured interval. Calls `changed` on the UI thread
/// after each. A test copy (`RUSTYFILES_CONFIG_DIR`), the dock and the like do not check.
pub fn spawn_checks(cx: &mut gpui_kit::App, changed: impl Fn(&mut gpui_kit::App) + 'static) {
    if std::env::var_os("RUSTYFILES_CONFIG_DIR").is_some() {
        return;
    }
    cx.spawn(async move |cx| {
        let mut wait = Duration::from_secs(30);
        loop {
            cx.background_executor().timer(wait).await;
            wait = Duration::from_secs(2 * 3600);
            let (hours, skip) = cx.update(|cx| {
                let s = cx.global::<crate::settings::Settings>();
                (s.upstream_check_hours, s.skip_upstream_version.clone())
            });
            if hours == 0 {
                // switched off: look again in an hour, so turning it on does not need a restart
                wait = Duration::from_secs(3600);
                continue;
            }
            wait = Duration::from_secs(u64::from(hours).max(1) * 3600);
            let skip = (!skip.is_empty()).then_some(skip);
            let run = cx.background_executor().spawn(async move { check_blocking(skip) });
            redraw_while_busy(cx).await;
            run.await;
            cx.update(|cx| changed(cx));
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::{is_newer, newest_stable, releases_from_json, version_parts};

    #[test]
    fn versions_are_numbers_not_text() {
        assert_eq!(version_parts("v1.1.3"), Some((1, 1, 3)));
        assert_eq!(version_parts("1.10.0-beta.2"), Some((1, 10, 0)));
        assert_eq!(version_parts("1.1"), None);
        assert!(version_parts("1.10.0") > version_parts("1.9.12"));
        assert!(is_newer("1.1.4", "1.1.3"));
        assert!(!is_newer("1.1.3", "1.1.3"));
        assert!(!is_newer("garbage", "1.1.3"));
    }

    #[test]
    fn only_a_newer_stable_release_is_reported() {
        let json = r#"[
            {"tag_name":"v1.2.0-beta.1","body":"beta","draft":false,"prerelease":true},
            {"tag_name":"v1.1.4","body":"a fix","draft":false,"prerelease":false},
            {"tag_name":"v1.1.3","body":"ours","draft":false,"prerelease":false},
            {"tag_name":"v1.1.5","body":"draft","draft":true,"prerelease":false}
        ]"#;
        let rel = releases_from_json(json);
        assert_eq!(newest_stable(&rel, "1.1.3"), Some(("1.1.4".to_string(), "a fix".to_string())));
        assert_eq!(newest_stable(&rel, "1.1.4"), None, "the base is the newest stable: up to date");
        assert_eq!(newest_stable(&rel, "1.1.9"), None);
        assert_eq!(newest_stable(&[], "1.1.3"), None);
    }
}
