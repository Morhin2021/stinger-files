//! rustyfiles' helper for the jobs that need administrator rights.
//!
//! WHY ONE HELPER BEHIND ONE SWITCH: some features need administrator rights (reading a drive's file table for fast scans, the
//! Open/Save window in elevated programs, the shortcuts shared by all users...). The user decided on one switch in Settings, off by
//! default: off, rustyfiles never asks for administrator rights; on, Windows asks once and every such feature works from then on
//! (design: notes/design/2026-12-05-yonetici-anahtari.md).
//!
//! HOW "ONCE" STAYS SAFE: "once" means a scheduled task that runs this helper with the highest rights whenever the app asks, without
//! asking again. rustyfiles itself lies in the user's own folder (`%LOCALAPPDATA%\rustyfiles`), where every program of the user can
//! write: a task that ran a file from there would let any of them become administrator by replacing that file. So
//! 1. the switch's one prompt copies this helper into Program Files, where only administrators write, and the task runs that copy only;
//! 2. the helper does named, narrow jobs only, each checked here ([`Request::parse`]), never a command line or a path of the caller's
//!    choosing outside what the job allows;
//! 3. the app talks to it through a pipe only the user (and the system) may open, and checks that the other end is the Program Files
//!    copy before it believes an answer.
//!
//! This file is the pure part (names, the task's definition, the requests), tested; `win` is the part that talks to Windows.

#[cfg(windows)]
pub mod win;

/// The helper's own version: a different one in the app than in Program Files means the copy there is old, and Windows has to be
/// asked once more to replace it. Raised only when the helper itself changes (not with every release of the app).
pub const HELPER_VERSION: u32 = 1;

/// The helper's file name, beside `rustyfiles.exe` in the app's folder and in Program Files.
pub const EXE_NAME: &str = "rustyfiles-elevated.exe";

/// The folder in Program Files that holds the copy the task runs.
pub const INSTALL_DIR_NAME: &str = "stingerfiles-helper";

/// How long the helper waits for the next request before it exits (it is started again by the next request).
pub const IDLE_EXIT_MS: u64 = 60_000;

/// Exit codes of `install` and `uninstall`, read by the app after Windows' prompt.
pub mod exit {
    pub const OK: u32 = 0;
    pub const BAD_ARGS: u32 = 2;
    pub const NOT_ELEVATED: u32 = 3;
    pub const FAILED: u32 = 4;
}

/// The scheduled task's name: one per user (another user of the machine turns the switch on for themselves).
pub fn task_name(sid: &str) -> String {
    format!("Stinger Files helper {sid}")
}

/// The pipe the helper listens on, one per user.
pub fn pipe_name(sid: &str) -> String {
    format!(r"\\.\pipe\stingerfiles-elevated-{sid}")
}

/// A user's security identifier as Windows writes it (`S-1-5-21-…`): only these characters may go into the task's definition, its
/// access rules and the pipe's name.
pub fn valid_sid(s: &str) -> bool {
    let mut parts = s.split('-');
    parts.next() == Some("S")
        && s.len() <= 184
        && s.split('-').count() >= 3
        && parts.all(|p| !p.is_empty() && p.len() <= 20 && p.bytes().all(|b| b.is_ascii_digit()))
}

fn xml_escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&apos;"),
            c => o.push(c),
        }
    }
    o
}

/// The scheduled task: runs `exe serve` as the user `sid` with the highest rights the account has, only when started (no trigger),
/// never on battery rules or idle rules, at most one at a time, for an hour at most.
pub fn task_xml(sid: &str, exe: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>Stinger Files: does the jobs that need administrator rights when the app asks for one (Settings, Advanced). Turning the switch off there removes this task.</Description>
  </RegistrationInfo>
  <Principals>
    <Principal id="Author">
      <UserId>{sid}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>false</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <IdleSettings>
      <StopOnIdleEnd>false</StopOnIdleEnd>
      <RestartOnIdle>false</RestartOnIdle>
    </IdleSettings>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>false</Hidden>
    <RunOnlyIfIdle>false</RunOnlyIfIdle>
    <ExecutionTimeLimit>PT1H</ExecutionTimeLimit>
    <Priority>7</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{exe}</Command>
      <Arguments>serve</Arguments>
    </Exec>
  </Actions>
</Task>
"#,
        sid = xml_escape(sid),
        exe = xml_escape(exe),
    )
}

/// Who may do what with the task: administrators and the system everything, the user only read and run it (not change what it runs).
pub fn task_sddl(sid: &str) -> String {
    format!("D:P(A;;FA;;;BA)(A;;FA;;;SY)(A;;GRGX;;;{sid})")
}

/// Who may open the pipe: the system and the user, nobody else; the low label lets the user's normal (medium) processes write to a
/// pipe made by an elevated one.
pub fn pipe_sddl(sid: &str) -> String {
    format!("D:P(A;;GA;;;SY)(A;;GA;;;{sid})S:(ML;;NW;;;ME)")
}

/// A job the app may ask for. One line of text each; the answer is one line too.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    /// The helper's version and whether it really has administrator rights (an account that is not an administrator gets the task
    /// all the same, with its normal rights: the app says so instead of failing later).
    Version,
}

impl Request {
    /// Reads a request line. Anything not known exactly is refused: the helper never guesses what a caller meant.
    pub fn parse(line: &str) -> Option<Request> {
        match line.trim_end_matches(['\r', '\n']) {
            "version" => Some(Request::Version),
            _ => None,
        }
    }

    pub fn line(&self) -> &'static str {
        match self {
            Request::Version => "version",
        }
    }
}

/// The answer to `version`: `"<version> elevated"` or `"<version> limited"`.
pub fn version_answer(elevated: bool) -> String {
    format!("{HELPER_VERSION} {}", if elevated { "elevated" } else { "limited" })
}

/// Reads [`version_answer`]: (version, elevated).
pub fn parse_version_answer(s: &str) -> Option<(u32, bool)> {
    let mut it = s.split_whitespace();
    let v = it.next()?.parse().ok()?;
    let e = match it.next()? {
        "elevated" => true,
        "limited" => false,
        _ => return None,
    };
    it.next().is_none().then_some((v, e))
}

/// What the helper's command line asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Copy this program into Program Files and register the task for `sid` (run through Windows' prompt).
    Install { sid: String },
    /// Remove the task of `sid` and the Program Files copy (run through Windows' prompt).
    Uninstall { sid: String },
    /// Listen for the app's requests (what the task runs).
    Serve,
}

pub fn parse_args(args: &[String]) -> Option<Command> {
    match args {
        [c] if c == "serve" => Some(Command::Serve),
        [c, flag, sid] if flag == "--user" && valid_sid(sid) => match c.as_str() {
            "install" => Some(Command::Install { sid: sid.clone() }),
            "uninstall" => Some(Command::Uninstall { sid: sid.clone() }),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SID: &str = "S-1-5-21-3623811015-3361044348-30300820-1013";

    #[test]
    fn only_a_real_sid_goes_into_the_task_and_the_pipe() {
        assert!(valid_sid(SID));
        assert!(valid_sid("S-1-5-18"));
        for bad in ["", "S-1", "S-1-5-21-x", "S-1-5-21-1)(A;;FA;;;WD", "S-1-5--1", "s-1-5-18", "S-1-5-18 ", r"S-1-5-18\..\x"] {
            assert!(!valid_sid(bad), "{bad:?}");
        }
    }

    #[test]
    fn the_task_runs_the_program_files_copy_with_serve_for_that_user_only() {
        let x = task_xml(SID, r"C:\Program Files\rustyfiles-helper\rustyfiles-elevated.exe");
        assert!(x.contains(&format!("<UserId>{SID}</UserId>")));
        assert!(x.contains("<RunLevel>HighestAvailable</RunLevel>"));
        assert!(x.contains(r"<Command>C:\Program Files\rustyfiles-helper\rustyfiles-elevated.exe</Command>"));
        assert!(x.contains("<Arguments>serve</Arguments>"));
        assert!(!x.contains("<Triggers>"), "only started by the app");
        // a path can't break out of the XML
        assert!(task_xml(SID, r#"C:\a"<b>&c"#).contains(r"C:\a&quot;&lt;b&gt;&amp;c"));
    }

    #[test]
    fn the_user_may_run_the_task_and_open_the_pipe_but_not_change_the_task() {
        let t = task_sddl(SID);
        assert!(t.starts_with("D:P"), "protected: no inherited rules");
        assert!(t.contains(&format!("(A;;GRGX;;;{SID})")));
        assert!(!t.contains(&format!("(A;;FA;;;{SID})")));
        let p = pipe_sddl(SID);
        assert!(p.contains(&format!("(A;;GA;;;{SID})")) && p.contains("(A;;GA;;;SY)"));
        assert!(!p.contains(";;;WD)") && !p.contains(";;;AU)"), "nobody else");
    }

    #[test]
    fn a_request_is_taken_only_when_known_exactly() {
        assert_eq!(Request::parse("version"), Some(Request::Version));
        assert_eq!(Request::parse("version\r\n"), Some(Request::Version));
        for bad in ["", "Version", "version x", " version", "run cmd.exe", "version\0"] {
            assert_eq!(Request::parse(bad), None, "{bad:?}");
        }
        assert_eq!(Request::parse(Request::Version.line()), Some(Request::Version));
    }

    #[test]
    fn the_version_answer_says_whether_the_rights_are_there() {
        assert_eq!(parse_version_answer(&version_answer(true)), Some((HELPER_VERSION, true)));
        assert_eq!(parse_version_answer(&version_answer(false)), Some((HELPER_VERSION, false)));
        for bad in ["", "1", "x elevated", "1 maybe", "1 elevated extra"] {
            assert_eq!(parse_version_answer(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn the_command_line_is_one_of_three_shapes() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(parse_args(&s(&["serve"])), Some(Command::Serve));
        assert_eq!(parse_args(&s(&["install", "--user", SID])), Some(Command::Install { sid: SID.into() }));
        assert_eq!(parse_args(&s(&["uninstall", "--user", SID])), Some(Command::Uninstall { sid: SID.into() }));
        for bad in [&["install"][..], &["install", "--user", "S-1-5-21-x"], &["serve", "x"], &["run", "--user", SID], &[]] {
            assert_eq!(parse_args(&s(bad)), None, "{bad:?}");
        }
    }
}
