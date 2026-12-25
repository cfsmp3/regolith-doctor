//! The live checks: what only the running session knows.
//!
//! Every check here draws its facts from the probes of the [`Context`]
//! (live, or replayed from a snapshot) and names the session the probes
//! belong to. Without any session data the registry skips them; a probe
//! that did not answer leaves its facts unknown, and a check whose facts
//! are unknown reports nothing. A check runs only when the session it
//! judges is installed under the root (its session file exists, see
//! [`installed_sessions`]).

mod bar;
mod comp;
mod config;
mod disp;
mod layout;
mod notif;
mod port;
mod scale;
pub(crate) mod xres;

use doctor_core::fix::Proposal;
use doctor_core::probe::Probes;
use doctor_core::registry::installed_sessions;
use doctor_core::{
    Area, Check, CheckError, CheckId, CheckInfo, Context, Evidence, Finding, FixClass, Session,
    Severity,
};

const BOTH: &[Session] = &[Session::I3, Session::Sway];
const I3: &[Session] = &[Session::I3];

macro_rules! live_checks {
    ($($(#[$doc:meta])* $name:ident = $area:ident $number:literal, $sessions:ident, $class:ident, $title:literal, $fixes:path $(, $extra:ident)*;)*) => {
        $(
            $(#[$doc])*
            #[derive(Debug, Clone, Copy, Default)]
            pub struct $name;

            impl $name {
                /// The check's id.
                pub const ID: CheckId = CheckId::new(Area::$area, $number);
                /// The fix class of the check.
                pub const FIX_CLASS: FixClass = FixClass::$class;
            }

            impl Check for $name {
                fn info(&self) -> CheckInfo {
                    CheckInfo {
                        id: Self::ID,
                        title: $title,
                        sessions: $sessions,
                        fix_class: Self::FIX_CLASS,
                    }
                }

                fn needs_session(&self) -> bool {
                    true
                }

                fn run(&self, cx: &Context) -> Result<Vec<Finding>, CheckError> {
                    Ok(self.fixes(cx)?.into_iter().map(|p| p.finding).collect())
                }

                fn fixes(&self, cx: &Context) -> Result<Vec<Proposal>, CheckError> {
                    match Live::new(cx, $sessions) {
                        Some(live) => $fixes(&live),
                        None => Ok(Vec::new()),
                    }
                }

                $(fn $extra(&self) -> bool {
                    true
                })*
            }
        )*

        /// Every live check, boxed for the registry.
        pub fn checks() -> Vec<Box<dyn Check>> {
            vec![$(Box::new($name)),*]
        }
    };
}

live_checks! {
    /// CFG-015: the running configuration is older than the files. See
    /// `docs/checks/CFG-015.md`.
    RunningConfig = Cfg 15, BOTH, Auto, "Running WM config is older than the files", config::stale, has_actions;
    /// XRES-009: the loaded resources differ from the file. See
    /// `docs/checks/XRES-009.md`.
    LoadedResources = Xres 9, BOTH, Guided, "Loaded resources differ from the files", xres::differ, has_commands;
    /// DISP-003: workspace rules name outputs that do not exist. See
    /// `docs/checks/DISP-003.md`.
    WorkspaceOutputs = Disp 3, BOTH, ReportOnly, "Workspace-to-output rules name outputs that do not exist", disp::rules;
    /// DISP-004: phantom outputs. See `docs/checks/DISP-004.md`.
    PhantomOutputs = Disp 4, BOTH, ReportOnly, "Phantom outputs", disp::phantoms;
    /// DISP-005: the X11 bar's scale depends on the monitor measured at
    /// login. See `docs/checks/DISP-005.md`.
    BarScale = Disp 5, I3, ReportOnly, "The bar's scale depends on which monitor was measured at login", scale::bar_scale;
    /// DISP-006: monitors that leave part of the screen dark, overlap, or
    /// cannot be reached. See `docs/checks/DISP-006.md`.
    MonitorLayout = Disp 6, BOTH, ReportOnly, "Monitors leave part of the screen dark, overlap, or cannot be reached", layout::layout, keeps_order;
    /// BAR-004: the tray is not shown. See `docs/checks/BAR-004.md`.
    TrayOutput = Bar 4, BOTH, Guided, "The system tray is not shown", bar::tray, has_file_fixes, keeps_order;
    /// COMP-004: the compositor is not running, or restarts in a loop.
    /// See `docs/checks/COMP-004.md`.
    CompositorUnit = Comp 4, I3, Auto, "Compositor not running or restarting in a loop", comp::unit, has_actions;
    /// PORT-002: the desktop portal does not answer. See
    /// `docs/checks/PORT-002.md`.
    PortalAnswers = Port 2, BOTH, ReportOnly, "Portal does not answer FileChooser or Settings requests", port::answers;
    /// NOTIF-002: more than one rofication daemon. See
    /// `docs/checks/NOTIF-002.md`.
    Rofications = Notif 2, BOTH, Guided, "More than one rofication-daemon", notif::daemons, has_commands;
}

/// The lines DISP-003 reports in this run, by its own rules: each
/// finding's session with the file and line it cites. Empty without
/// session data (no running session and no snapshot).
pub(crate) fn workspace_output_lines(
    cx: &Context,
) -> Result<Vec<(Session, String, u32)>, CheckError> {
    let mut lines = Vec::new();
    for finding in WorkspaceOutputs.run(cx)? {
        for session in &finding.sessions {
            for evidence in &finding.evidence {
                if let (Some(path), Some(line)) = (&evidence.path, evidence.line) {
                    lines.push((*session, path.clone(), line));
                }
            }
        }
    }
    Ok(lines)
}

/// The session a live check judges, with its probes.
pub(crate) struct Live<'a> {
    /// The run's context: the root's files and the home.
    pub cx: &'a Context,
    /// The probes.
    pub probes: &'a Probes,
    /// The window manager session the probes belong to.
    pub session: Session,
}

impl<'a> Live<'a> {
    /// The probed session, when the check judges it and it is installed
    /// under the root.
    fn new(cx: &'a Context, sessions: &[Session]) -> Option<Live<'a>> {
        let session = cx.probes.session()?;
        if !sessions.contains(&session) || !installed_sessions(&cx.fs).contains(&session) {
            return None;
        }
        Some(Live {
            cx,
            probes: &cx.probes,
            session,
        })
    }

    /// The IPC socket the session answered on; empty for a snapshot that
    /// does not record it.
    pub fn socket(&self) -> &str {
        self.probes.socket().unwrap_or_default()
    }

    /// The home directory as a string, without a trailing `/`.
    pub fn home(&self) -> Option<String> {
        let home = self.cx.home.as_deref()?.to_str()?;
        let trimmed = home.trim_end_matches('/');
        Some(if trimmed.is_empty() {
            "/".to_owned()
        } else {
            trimmed.to_owned()
        })
    }

    /// The user's Xresources file; `None` without a home.
    pub fn xresources(&self) -> Option<String> {
        doctor_core::session::settings::Layers::for_context(self.cx, self.session)
            .user_path("Xresources")
    }

    /// A finding about this session.
    pub fn finding(&self, id: CheckId, severity: Severity, message: String) -> Finding {
        Finding::new(id, severity, message).with_sessions(&[self.session])
    }
}

/// `dir/rel`, without doubling the `/`.
pub(crate) fn join(dir: &str, rel: &str) -> String {
    if dir.ends_with('/') {
        format!("{dir}{rel}")
    } else {
        format!("{dir}/{rel}")
    }
}

/// Evidence of a probe fact.
pub(crate) fn probe(name: &str, note: impl Into<String>) -> Evidence {
    Evidence {
        probe: Some(name.to_owned()),
        note: Some(note.into()),
        ..Evidence::default()
    }
}

/// Evidence at a file, and a line when known.
pub(crate) fn at(path: &str, line: Option<u32>) -> Evidence {
    let mut evidence = Evidence::file(path);
    evidence.line = line;
    evidence
}

/// A list for messages: `a, b, c`, or `none`.
pub(crate) fn list(items: &[String]) -> String {
    if items.is_empty() {
        "none".to_owned()
    } else {
        items.join(", ")
    }
}

/// The logical lines of a window manager configuration: each with the
/// number of its first physical line, a line ending in a backslash joined
/// with the next one. Blank lines and comments are left out.
pub(crate) fn config_lines(text: &str) -> Vec<(u32, String)> {
    let mut lines = Vec::new();
    let mut pending: Option<(u32, String)> = None;
    for (index, raw) in text.lines().enumerate() {
        let number = u32::try_from(index + 1).unwrap_or(u32::MAX);
        let (start, mut joined) = pending.take().unwrap_or((number, String::new()));
        match raw.strip_suffix('\\') {
            Some(head) => {
                joined.push_str(head);
                pending = Some((start, joined));
            }
            None => {
                joined.push_str(raw);
                let trimmed = joined.trim();
                if !trimmed.is_empty() && !trimmed.starts_with('#') {
                    lines.push((start, trimmed.to_owned()));
                }
            }
        }
    }
    if let Some((start, joined)) = pending {
        let trimmed = joined.trim();
        if !trimmed.is_empty() && !trimmed.starts_with('#') {
            lines.push((start, trimmed.to_owned()));
        }
    }
    lines
}

/// The words of a configuration line: split at blanks, a word in double
/// or single quotes kept whole without its quotes.
pub(crate) fn words(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut chars = line.chars().peekable();
    loop {
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        let Some(&first) = chars.peek() else {
            break;
        };
        let mut word = String::new();
        if first == '"' || first == '\'' {
            chars.next();
            while let Some(c) = chars.next() {
                if c == first {
                    break;
                }
                if c == '\\' && first == '"' {
                    if let Some(next) = chars.next() {
                        word.push(next);
                    }
                    continue;
                }
                word.push(c);
            }
        } else {
            while let Some(c) = chars.next_if(|c| !c.is_whitespace()) {
                word.push(c);
            }
        }
        words.push(word);
    }
    words
}

/// Whether a glob pattern matches a name: `*` any run of characters, `?`
/// one character, `[…]` one of a set (`!` or `^` first negates it, `a-z`
/// is a range). A leading `.` of the name is never matched by a pattern
/// character other than a literal `.`.
pub(crate) fn glob_match(pattern: &str, name: &str) -> bool {
    if name.starts_with('.') && !pattern.starts_with('.') {
        return false;
    }
    let pattern: Vec<char> = pattern.chars().collect();
    let name: Vec<char> = name.chars().collect();
    matches_at(&pattern, &name)
}

fn matches_at(pattern: &[char], name: &[char]) -> bool {
    match pattern.first() {
        None => name.is_empty(),
        Some('*') => (0..=name.len()).any(|skip| matches_at(&pattern[1..], &name[skip..])),
        Some('?') => !name.is_empty() && matches_at(&pattern[1..], &name[1..]),
        Some('[') => match (class(&pattern[1..]), name.first()) {
            (Some((matches, rest)), Some(&c)) => {
                matches(c) && matches_at(&pattern[1 + rest..], &name[1..])
            }
            // An unclosed bracket is a literal character.
            (None, Some('[')) => matches_at(&pattern[1..], &name[1..]),
            _ => false,
        },
        Some(&literal) => name.first() == Some(&literal) && matches_at(&pattern[1..], &name[1..]),
    }
}

/// A bracket expression after its `[`: what it matches and how many
/// pattern characters it takes, its closing `]` included.
fn class(pattern: &[char]) -> Option<(impl Fn(char) -> bool + '_, usize)> {
    let negated = matches!(pattern.first(), Some('!' | '^'));
    let start = usize::from(negated);
    // A `]` right after the opening (and its negation) is a member.
    let close = pattern
        .iter()
        .enumerate()
        .skip(start + 1)
        .find(|(_, c)| **c == ']')
        .map(|(i, _)| i)?;
    let members = &pattern[start..close];
    let matches = move |c: char| {
        let mut found = false;
        let mut i = 0;
        while i < members.len() {
            if i + 2 < members.len() && members[i + 1] == '-' {
                found |= members[i] <= c && c <= members[i + 2];
                i += 3;
            } else {
                found |= members[i] == c;
                i += 1;
            }
        }
        found != negated
    };
    Some((matches, close + 1))
}

/// Whether a word holds glob characters.
fn is_glob(word: &str) -> bool {
    word.contains(['*', '?', '['])
}

/// The files an `include` word names, in byte order: `~` and `$HOME` at
/// its start become the home directory; a relative word is taken from
/// `dir`, the directory of the configuration that includes it; `*`, `?`
/// and `[…]` match names (never a dotfile); a word that names a directory
/// stands for every file in it. Paths are as written, not resolved;
/// files that do not exist are left out.
pub(crate) fn expand_include(
    cx: &Context,
    word: &str,
    dir: &str,
    home: Option<&str>,
) -> Result<Vec<String>, CheckError> {
    let rest = if word == "~" || word == "$HOME" {
        Some("")
    } else {
        word.strip_prefix("~/")
            .or_else(|| word.strip_prefix("$HOME/"))
            .map(|rest| rest.trim_start_matches('/'))
    };
    let path = match rest {
        Some(rest) => match home {
            Some(home) if rest.is_empty() => home.to_owned(),
            Some(home) => join(home, rest),
            None => return Ok(Vec::new()),
        },
        None if word.starts_with('/') => word.to_owned(),
        None => join(dir, word),
    };
    let mut candidates = vec![String::from("/")];
    for part in path.split('/').filter(|p| !p.is_empty() && *p != ".") {
        let mut next = Vec::new();
        for base in &candidates {
            if part == ".." {
                let parent = base.rsplit_once('/').map_or("/", |(p, _)| p);
                next.push(if parent.is_empty() { "/" } else { parent }.to_owned());
            } else if is_glob(part) {
                for name in cx.fs.read_dir(base)? {
                    if glob_match(part, &name) {
                        next.push(join(base, &name));
                    }
                }
            } else {
                next.push(join(base, part));
            }
        }
        candidates = next;
    }
    let globbed = is_glob(&path);
    let mut files = Vec::new();
    for candidate in candidates {
        match cx.fs.kind(&candidate)? {
            doctor_core::FileKind::File => files.push(candidate),
            doctor_core::FileKind::Dir if !globbed => {
                for name in cx.fs.read_dir(&candidate)? {
                    let file = join(&candidate, &name);
                    if cx.fs.kind(&file)? == doctor_core::FileKind::File {
                        files.push(file);
                    }
                }
            }
            _ => {}
        }
    }
    Ok(files)
}

/// The directory of a path (`/` for a file at the top).
pub(crate) fn parent(path: &str) -> &str {
    match path.rsplit_once('/') {
        Some(("", _)) | None => "/",
        Some((dir, _)) => dir,
    }
}

#[cfg(test)]
mod tests;
