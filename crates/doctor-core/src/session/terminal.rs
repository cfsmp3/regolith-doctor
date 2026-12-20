//! Which terminal each way of launching one ends at, per Regolith session,
//! from files alone.
//!
//! Three launch paths are modelled:
//!
//! - **Super+Enter** runs the effective `wm.program.terminal`: the value
//!   a merged resource file gives the key (the session's Xresources
//!   resolver; for sway an empty value counts as unset), otherwise the
//!   default of the last `set_from_resource` line for
//!   `$wm.program.terminal` in the configuration the session loads. Its
//!   program (the first word, quotes stripped) is resolved on the window
//!   manager scope's `PATH`: through `/etc/alternatives/x-terminal-emulator`
//!   (dpkg only) it is the alternative's target; named `xdg-terminal-exec`
//!   it is the helper's resolution; anything else is the terminal.
//! - **ilia** takes, in the window manager scope, `TERMINAL`, then a
//!   `wm.program.terminal` value a resource file supplies, then
//!   xdg-terminal-exec (on `PATH`, `--print-id` known to its version, and
//!   a defined resolution), then `x-terminal-emulator` on `PATH`, then
//!   GLib's list. `TERMINAL` and the resource value are taken only when
//!   they hold no whitespace, are not a relative path with a `/`, and name
//!   an executable regular file (on `PATH` for a bare name).
//! - **A `Terminal=true` application** opened outside ilia runs in the
//!   first of GLib's fixed list found on the session scope's `PATH`.
//!
//! The xdg-terminal-exec resolution follows the helper's rules for the
//! installed package's version ([`RuleSet`]): its lists in the
//! configuration and data directories, explicit picks, `+`/`-` signs, the
//! applicability of an entry and the fallback. The helper's cache is
//! ignored: the answer is reproducible from the files.
//!
//! A value the environment model cannot follow leaves everything that
//! depends on it unjudged ([`Outcome::Unjudged`]).

use std::collections::BTreeMap;

use super::desktop::{self, KeyFile};
use super::env::{Scope, Value};
use super::programs::{self, Resolution};
use super::{Inputs, SessionModel, SessionType, apps, dir_list, join, tidy};
use crate::finding::Session;
use crate::installed::PackageSystem;
use crate::rootfs::{FsError, RootFs};
use crate::xres::session::HomeFiles;
use crate::{dpkg, wm, xres};

/// The link the `x-terminal-emulator` alternative selects with.
pub const ALTERNATIVE: &str = "/etc/alternatives/x-terminal-emulator";
/// The alternative's group name, and the program GLib-less launchers run.
pub const ALTERNATIVE_NAME: &str = "x-terminal-emulator";
/// The helper's program and package name.
pub const HELPER: &str = "xdg-terminal-exec";
/// The resource and window manager variable naming the session's terminal.
pub const RESOURCE: &str = "wm.program.terminal";
/// The environment variable ilia reads first.
pub const TERMINAL_VAR: &str = "TERMINAL";
/// GLib's fixed terminal list, in order (`gio/gdesktopappinfo.c`).
pub const GLIB_TERMINALS: [&str; 12] = [
    HELPER,
    "kgx",
    "gnome-terminal",
    "mate-terminal",
    "xfce4-terminal",
    "tilix",
    "konsole",
    "nxterm",
    "color-xterm",
    "rxvt",
    "dtterm",
    "xterm",
];
/// Desktop ids of terminals that run only under Wayland.
pub const WAYLAND_ONLY_IDS: [&str; 3] =
    ["foot.desktop", "footclient.desktop", "foot-server.desktop"];
/// Program base names of terminals that run only under Wayland.
pub const WAYLAND_ONLY_PROGRAMS: [&str; 2] = ["foot", "footclient"];
/// The single-instance terminal's desktop id.
pub const PTYXIS_ID: &str = "org.gnome.Ptyxis.desktop";
/// Its program.
pub const PTYXIS: &str = "ptyxis";
/// The action of its entry that opens a new window.
pub const NEW_WINDOW: &str = "new-window";
/// The option of its program that opens a new window.
pub const NEW_WINDOW_OPTION: &str = "--new-window";
/// The program the snapshot rule set falls back to.
pub const XTERM: &str = "xterm";

/// A way of launching a terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LaunchPath {
    /// The Super+Enter binding.
    SuperEnter,
    /// The ilia launcher.
    Ilia,
    /// An application whose entry says `Terminal=true`, outside ilia.
    Glib,
}

impl LaunchPath {
    /// Every path, in the order findings count them.
    pub const ALL: [LaunchPath; 3] = [LaunchPath::SuperEnter, LaunchPath::Ilia, LaunchPath::Glib];

    /// The fixed words a message about the path opens with.
    pub fn words(self) -> &'static str {
        match self {
            LaunchPath::SuperEnter => "Super+Enter",
            LaunchPath::Ilia => "ilia",
            LaunchPath::Glib => "a Terminal=true application",
        }
    }

    /// The environment scope the path resolves in.
    pub fn scope(self) -> Scope {
        match self {
            LaunchPath::SuperEnter | LaunchPath::Ilia => Scope::WindowManager,
            LaunchPath::Glib => Scope::Session,
        }
    }
}

/// One evidence item: a file, its line when there is one, and a note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// The file, as a path inside the root.
    pub path: String,
    /// Its 1-based line.
    pub line: Option<u32>,
    /// What the line decides, or why it is named.
    pub note: String,
}

impl Item {
    fn new(path: &str, line: Option<u32>, note: impl Into<String>) -> Item {
        Item {
            path: path.to_owned(),
            line,
            note: note.into(),
        }
    }
}

/// The xdg-terminal-exec rule set a version selects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleSet {
    /// The 2023 snapshot (`0~…`): lists in the configuration directories
    /// only, entries in `xdg-terminals/`, no signs or actions, `xterm` as
    /// the fallback.
    Snapshot,
    /// 0.11 to 0.14.0 (and any other non-snapshot version below 0.14.1): an
    /// excluded id cannot be picked explicitly either.
    Middle,
    /// 0.14.1 and newer, and a script with no package record.
    Newest,
}

/// A version's upstream part: any epoch dropped, then what precedes the
/// last hyphen.
pub fn upstream_version(version: &str) -> &str {
    let rest = match version.split_once(':') {
        Some((epoch, rest)) if !epoch.is_empty() && epoch.bytes().all(|b| b.is_ascii_digit()) => {
            rest
        }
        _ => version,
    };
    rest.rsplit_once('-').map_or(rest, |(upstream, _)| upstream)
}

/// Whether an upstream version, read as dotted numbers (the leading digits
/// of each component, missing components counting as 0), is at least
/// `wanted`.
fn at_least(upstream: &str, wanted: &[u64]) -> bool {
    let numbers: Vec<u64> = upstream
        .split('.')
        .map(|part| {
            let digits: String = part.chars().take_while(char::is_ascii_digit).collect();
            digits.parse().unwrap_or(0)
        })
        .collect();
    let width = numbers.len().max(wanted.len());
    let at = |list: &[u64], i: usize| list.get(i).copied().unwrap_or(0);
    for i in 0..width {
        match at(&numbers, i).cmp(&at(wanted, i)) {
            std::cmp::Ordering::Greater => return true,
            std::cmp::Ordering::Less => return false,
            std::cmp::Ordering::Equal => {}
        }
    }
    true
}

impl RuleSet {
    /// The rule set of an installed package version; `None` (no package
    /// record) selects the newest.
    pub fn of(version: Option<&str>) -> RuleSet {
        let Some(version) = version else {
            return RuleSet::Newest;
        };
        let upstream = upstream_version(version);
        if upstream.starts_with("0~") {
            RuleSet::Snapshot
        } else if at_least(upstream, &[0, 14, 1]) {
            RuleSet::Newest
        } else {
            RuleSet::Middle
        }
    }
}

/// Whether the version's helper knows `--print-id` (0.13.0 and newer, or
/// no package record).
pub fn has_print_id(version: Option<&str>) -> bool {
    version.is_none_or(|v| {
        let upstream = upstream_version(v);
        !upstream.starts_with("0~") && at_least(upstream, &[0, 13, 0])
    })
}

/// A desktop entry the resolution settled on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picked {
    /// The desktop file id.
    pub id: String,
    /// The requested action, if any.
    pub action: Option<String>,
    /// The file carrying the id.
    pub file: String,
    /// The line of its `Exec` (the action group's, for an action).
    pub line: u32,
    /// The base name of that `Exec`'s first word.
    pub program: String,
}

impl Picked {
    /// `id.desktop` or `id.desktop:action`.
    pub fn label(&self) -> String {
        match &self.action {
            Some(action) => format!("{}:{action}", self.id),
            None => self.id.clone(),
        }
    }

    /// The entry as evidence: its `Exec` line, noted with its label.
    pub fn item(&self) -> Item {
        Item::new(&self.file, Some(self.line), self.label())
    }

    /// Whether this is Ptyxis's new-window action.
    pub fn is_new_window(&self) -> bool {
        self.id == PTYXIS_ID && self.action.as_deref() == Some(NEW_WINDOW)
    }

    /// Whether the entry names a terminal that runs only under Wayland.
    pub fn is_wayland_only(&self) -> bool {
        WAYLAND_ONLY_IDS.contains(&self.id.as_str())
            || WAYLAND_ONLY_PROGRAMS.contains(&self.program.as_str())
    }
}

/// A list line the resolution passed over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skipped {
    /// The list file.
    pub path: String,
    /// The line.
    pub line: u32,
    /// The line's text, trimmed (the snapshot's comment cut off).
    pub text: String,
    /// The reason word: `missing`, `hidden`, `not-terminal`, `try-exec`,
    /// `no-action`, `excluded` or `not-shown`.
    pub reason: &'static str,
}

impl Skipped {
    /// The line as evidence, noted with the reason.
    pub fn item(&self) -> Item {
        Item::new(&self.path, Some(self.line), self.reason)
    }
}

/// What a resolution ends at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Settled {
    /// An explicit pick: the list line, and the entry.
    Picked(Item, Picked),
    /// The fallback's one remaining candidate.
    Fallback(Picked),
    /// The snapshot's fallback program `xterm`, at this path.
    Xterm(String),
    /// The fallback leaves several candidates, ids in byte order.
    Undefined(Vec<Picked>),
    /// No entry applies, and no fallback exists.
    Nothing,
    /// A value it depends on is not known.
    Unjudged,
}

/// One xdg-terminal-exec resolution: where it settled, and the pick lines
/// it passed over on the way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    /// The rule set used.
    pub rules: RuleSet,
    /// Where it settled.
    pub settled: Settled,
    /// The pick lines passed over, in reading order.
    pub skipped: Vec<Skipped>,
}

impl Resolved {
    fn unjudged(rules: RuleSet) -> Resolved {
        Resolved {
            rules,
            settled: Settled::Unjudged,
            skipped: Vec::new(),
        }
    }

    /// The entry the resolution settled on, when it is one.
    pub fn entry(&self) -> Option<&Picked> {
        match &self.settled {
            Settled::Picked(_, entry) | Settled::Fallback(entry) => Some(entry),
            _ => None,
        }
    }

    /// Whether the result is a terminal (not nothing, not undefined, not
    /// unjudged).
    pub fn is_defined(&self) -> bool {
        matches!(
            self.settled,
            Settled::Picked(..) | Settled::Fallback(_) | Settled::Xterm(_)
        )
    }
}

/// How the deciding line of a terminal came about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    /// A list line picked the entry.
    List,
    /// The helper's fallback.
    Fallback,
    /// The `TERMINAL` environment line.
    Environment,
    /// A `wm.program.terminal` resource line.
    Resource,
    /// The binding's built-in `set_from_resource` default.
    Default,
    /// The `x-terminal-emulator` alternative.
    Alternative,
    /// A program of GLib's fixed list.
    GlibList,
}

/// A terminal a path ends at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Terminal {
    /// The deciding line, then what it leads to (a program of GLib's list
    /// carries only the program).
    pub evidence: Vec<Item>,
    /// Its identity: the program's base name.
    pub program: String,
    /// The desktop entry, when the path ends at one.
    pub entry: Option<Picked>,
    /// The words of the value the path ends at, for a program value or an
    /// alternative target; empty for an entry.
    pub words: Vec<String>,
    /// How the deciding line came about.
    pub cause: Cause,
}

impl Terminal {
    /// Whether the terminal runs only under Wayland.
    pub fn is_wayland_only(&self) -> bool {
        self.entry.as_ref().is_some_and(Picked::is_wayland_only)
            || WAYLAND_ONLY_PROGRAMS.contains(&self.program.as_str())
    }

    /// Whether this is Ptyxis without a new-window request.
    pub fn is_single_instance(&self) -> bool {
        if self.program != PTYXIS {
            return false;
        }
        match &self.entry {
            Some(entry) => !entry.is_new_window(),
            None => !self.words.iter().any(|w| w == NEW_WINDOW_OPTION),
        }
    }
}

/// What a launch path ends at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// A terminal.
    Terminal(Terminal),
    /// The helper's fallback leaves several candidates; the script run.
    Undefined {
        /// The helper script.
        script: String,
        /// The candidates, ids in byte order.
        candidates: Vec<Picked>,
    },
    /// Nothing opens (or what fails is another check's finding).
    Nothing,
    /// A value it depends on is not known.
    Unjudged,
}

/// One launch path of a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathResult {
    /// The path.
    pub path: LaunchPath,
    /// What it ends at.
    pub outcome: Outcome,
    /// The helper script, when the path consulted the resolution.
    pub consulted: Option<String>,
    /// The helper script, when the path ends at the helper (whatever its
    /// resolution gives).
    pub reached: Option<String>,
}

impl PathResult {
    fn new(path: LaunchPath, outcome: Outcome) -> PathResult {
        PathResult {
            path,
            outcome,
            consulted: None,
            reached: None,
        }
    }

    /// The terminal, when the path ends at one.
    pub fn terminal(&self) -> Option<&Terminal> {
        match &self.outcome {
            Outcome::Terminal(t) => Some(t),
            _ => None,
        }
    }
}

/// A `TERMINAL` value ilia passes over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ignored {
    /// The environment line, noted with the reason.
    pub item: Item,
    /// The value.
    pub value: String,
    /// The reason word: `whitespace`, `relative`, `not-on-path` or
    /// `not-executable`.
    pub reason: &'static str,
}

/// Everything the resolver works out for one session.
#[derive(Debug, Clone)]
pub struct SessionTerminals {
    /// The session.
    pub session: Session,
    /// X11 or Wayland.
    pub kind: SessionType,
    /// The three paths, in [`LaunchPath::ALL`] order.
    pub paths: Vec<PathResult>,
    /// The resolutions consulted, by scope (window manager first).
    pub resolutions: Vec<(Scope, Resolved)>,
    /// A `TERMINAL` value ilia passes over.
    pub ignored: Option<Ignored>,
    /// The window manager scope's resolution, computed whether or not a
    /// path consults it; `None` without the helper script on that `PATH`.
    pub wm_resolution: Option<Resolved>,
}

impl SessionTerminals {
    /// The result of one path.
    pub fn path(&self, path: LaunchPath) -> &PathResult {
        &self.paths[LaunchPath::ALL.iter().position(|p| *p == path).unwrap_or(0)]
    }

    /// The resolution of a scope, when a path consulted it.
    pub fn resolution(&self, scope: Scope) -> Option<&Resolved> {
        self.resolutions
            .iter()
            .find(|(s, _)| *s == scope)
            .map(|(_, r)| r)
    }
}

/// The result of ilia's validation of a value.
enum Valid {
    /// Taken: the program found.
    Yes(String),
    /// Passed over, with the reason word.
    No(&'static str),
    /// Cannot be told.
    Unknown,
}

/// ilia's validation of a `TERMINAL` or resource value.
fn validate(fs: &RootFs, value: &str, path: Option<&[String]>) -> Result<Valid, FsError> {
    if value.chars().any(char::is_whitespace) {
        return Ok(Valid::No("whitespace"));
    }
    if value.starts_with('/') {
        let full = tidy(value);
        return Ok(match programs::executable(fs, &full)? {
            Some(true) => Valid::Yes(full),
            Some(false) => Valid::No("not-executable"),
            None => Valid::Unknown,
        });
    }
    if value.contains('/') {
        return Ok(Valid::No("relative"));
    }
    Ok(match programs::resolve(fs, value, path)? {
        Resolution::Found(found) => Valid::Yes(found),
        Resolution::Missing => Valid::No("not-on-path"),
        Resolution::Unknown => Valid::Unknown,
    })
}

/// A path written with `.` and `..` resolved lexically.
fn normalize(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    format!("/{}", parts.join("/"))
}

/// A variable of one scope.
enum Var<'a> {
    /// Unset.
    Unset,
    /// Set to this text (possibly empty).
    Set(&'a str),
    /// Set by a line the model cannot follow.
    Unknown,
}

fn var<'a>(model: &'a SessionModel, scope: Scope, name: &str) -> Var<'a> {
    match model.env.scope(scope).get(name).map(|v| &v.value) {
        None => Var::Unset,
        Some(Value::Unknown) => Var::Unknown,
        Some(Value::Set(text)) => Var::Set(text),
    }
}

/// The directories one resolution reads.
struct Dirs {
    /// `XDG_CONFIG_HOME` then `XDG_CONFIG_DIRS`.
    config: Vec<String>,
    /// `XDG_DATA_HOME`.
    data_home: Vec<String>,
    /// `XDG_DATA_DIRS`.
    data: Vec<String>,
    /// The desktops of `XDG_CURRENT_DESKTOP`.
    desktops: Vec<String>,
}

impl Dirs {
    /// The directories of a scope; `None` when a variable they need is not
    /// known.
    fn of(inputs: &Inputs, model: &SessionModel, scope: Scope, rules: RuleSet) -> Option<Dirs> {
        // A list variable: its absolute entries, or the default when it is
        // unset, empty or holds none.
        let list = |name: &str, default: Vec<String>| -> Option<Vec<String>> {
            match var(model, scope, name) {
                Var::Unknown => None,
                Var::Set(text) => {
                    let dirs = dir_list(text);
                    Some(if dirs.is_empty() { default } else { dirs })
                }
                Var::Unset => Some(default),
            }
        };
        let home = |rel: &str| -> Vec<String> { inputs.in_home(rel).into_iter().collect() };
        let mut config: Vec<String> = list("XDG_CONFIG_HOME", home(".config"))?
            .into_iter()
            .take(1)
            .collect();
        let config_default = match rules {
            RuleSet::Snapshot => "/etc/xdg:/usr/etc/xdg",
            _ => "/etc/xdg",
        };
        config.extend(list("XDG_CONFIG_DIRS", dir_list(config_default))?);
        let data_home = list("XDG_DATA_HOME", home(".local/share"))?
            .into_iter()
            .take(1)
            .collect();
        let data = list("XDG_DATA_DIRS", dir_list("/usr/local/share:/usr/share"))?;
        let desktops = match var(model, scope, "XDG_CURRENT_DESKTOP") {
            Var::Unknown => return None,
            Var::Set(text) if !text.is_empty() => text
                .split(':')
                .filter(|d| !d.is_empty())
                .map(str::to_owned)
                .collect(),
            _ => model.desktops.clone(),
        };
        Some(Dirs {
            config,
            data_home,
            data,
            desktops,
        })
    }

    /// The list files, highest priority first.
    fn lists(&self, rules: RuleSet) -> Vec<String> {
        let mut names: Vec<String> = self
            .desktops
            .iter()
            .map(|d| format!("{}-xdg-terminals.list", d.to_lowercase()))
            .collect();
        names.push("xdg-terminals.list".to_owned());
        let mut out: Vec<String> = Vec::new();
        for dir in &self.config {
            out.extend(names.iter().map(|n| join(dir, n)));
        }
        if rules != RuleSet::Snapshot {
            for dir in &self.data {
                let base = join(dir, HELPER);
                out.extend(names.iter().map(|n| join(&base, n)));
            }
        }
        dedup(out)
    }

    /// The entry directories, highest priority first.
    fn entry_dirs(&self, rules: RuleSet) -> Vec<String> {
        let sub = match rules {
            RuleSet::Snapshot => "xdg-terminals",
            _ => "applications",
        };
        dedup(
            self.data_home
                .iter()
                .chain(&self.data)
                .map(|d| join(d, sub))
                .collect(),
        )
    }
}

fn dedup(list: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(list.len());
    for item in list {
        if !out.contains(&item) {
            out.push(item);
        }
    }
    out
}

/// One line of a list.
enum Line {
    /// An explicit pick.
    Pick { id: String, action: Option<String> },
    /// `+id` (true) or `-id` (false).
    Sign { id: String, plus: bool },
    /// A command-argument mode directive.
    ExecArgMode(&'static str),
}

/// Reads a list line for a rule set, ignoring unrecognized lines.
fn parse_line(raw: &str, rules: RuleSet) -> Option<(Line, String)> {
    if rules == RuleSet::Snapshot {
        let text = raw.split('#').next().unwrap_or_default().trim();
        return (!text.is_empty()).then(|| {
            (
                Line::Pick {
                    id: text.to_owned(),
                    action: None,
                },
                text.to_owned(),
            )
        });
    }
    let text = raw.trim();
    if let Some(mode) = match text {
        "/execarg_compat" => Some("true"),
        "/execarg_strict" => Some("false"),
        _ => None,
    } {
        return Some((Line::ExecArgMode(mode), text.to_owned()));
    }
    let (plus, pick) = match text.as_bytes().first()? {
        b'+' => (Some(true), &text[1..]),
        b'-' => (Some(false), &text[1..]),
        b if b.is_ascii_alphanumeric() || *b == b'_' => (None, text),
        _ => return None,
    };
    let (id, action) = pick.split_once(':').unwrap_or((pick, ""));
    if id == ".desktop"
        || !id.ends_with(".desktop")
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
        || !action
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return None;
    }
    let id = id.to_owned();
    let line = match plus {
        Some(plus) => Line::Sign { id, plus },
        None => Line::Pick {
            id,
            action: (!action.is_empty()).then(|| action.to_owned()),
        },
    };
    Some((line, text.to_owned()))
}

/// The verdict on one entry.
enum Verdict {
    /// It applies.
    Applies(Picked),
    /// It does not, for this reason.
    Skip(&'static str),
    /// It cannot be told.
    Unknown,
}

/// The entries and rules one resolution works with.
struct Lookup<'a> {
    fs: &'a RootFs,
    rules: RuleSet,
    dirs: Dirs,
    entry_dirs: Vec<String>,
    entries: BTreeMap<String, Vec<String>>,
    path: Option<Vec<String>>,
    execarg_mode: Option<&'a str>,
}

impl Lookup<'_> {
    /// Whether a program resolves on the scope's `PATH`.
    fn found(&self, name: &str) -> Result<Option<bool>, FsError> {
        Ok(
            match programs::resolve(self.fs, name, self.path.as_deref())? {
                Resolution::Found(_) => Some(true),
                Resolution::Missing => Some(false),
                Resolution::Unknown => None,
            },
        )
    }

    /// Judges the entry of `id`, with an action, as a pick or as a
    /// fallback candidate.
    fn judge(&self, id: &str, action: Option<&str>, fallback: bool) -> Result<Verdict, FsError> {
        let Some(file) = self.entries.get(id).and_then(|files| files.first()) else {
            return Ok(Verdict::Skip("missing"));
        };
        let bytes = self.fs.read(file)?.unwrap_or_default();
        let keys = KeyFile::parse(&bytes);
        if keys.boolean("Hidden") == Some(true) {
            return Ok(Verdict::Skip("hidden"));
        }
        let shown = || {
            desktop::show_in(
                keys.list("OnlyShowIn").as_deref(),
                keys.list("NotShowIn").as_deref(),
                &self.dirs.desktops,
            )
        };
        if self.rules == RuleSet::Snapshot {
            if !shown() {
                return Ok(Verdict::Skip("not-shown"));
            }
        } else {
            let terminal = keys
                .list("Categories")
                .is_some_and(|c| c.iter().any(|c| c == "TerminalEmulator"));
            if !terminal {
                return Ok(Verdict::Skip("not-terminal"));
            }
            if fallback && !shown() {
                return Ok(Verdict::Skip("not-shown"));
            }
        }
        if let Some(try_exec) = keys.string("TryExec").filter(|t| !t.is_empty()) {
            match self.found(&try_exec)? {
                Some(true) => {}
                Some(false) => return Ok(Verdict::Skip("try-exec")),
                None => return Ok(Verdict::Unknown),
            }
        }
        let listed = action.is_some_and(|a| {
            keys.list("Actions")
                .is_some_and(|list| list.iter().any(|l| l == a))
        });
        let exec = match action {
            Some(a) if listed => KeyFile::parse_group(&bytes, &format!("Desktop Action {a}"))
                .get("Exec")
                .cloned(),
            _ => keys.get("Exec").cloned(),
        };
        let Some(exec) = exec else {
            return Ok(Verdict::Skip("try-exec"));
        };
        let Some(program) = desktop::exec_program(&desktop::unescape(&exec.value)) else {
            return Ok(Verdict::Skip("try-exec"));
        };
        match self.found(&program)? {
            Some(true) => {}
            Some(false) => return Ok(Verdict::Skip("try-exec")),
            None => return Ok(Verdict::Unknown),
        }
        if action.is_some() && !listed {
            return Ok(Verdict::Skip("no-action"));
        }
        if self.rules != RuleSet::Snapshot
            && ["TerminalArgExec", "X-TerminalArgExec"]
                .iter()
                .all(|key| keys.get(key).is_none())
        {
            let Some(mode) = self.execarg_mode else {
                return Ok(Verdict::Unknown);
            };
            let compat = matches!(mode, "true" | "True" | "TRUE" | "yes" | "Yes" | "YES" | "1");
            let legacy = mode != "false"
                && ["ExecArg", "X-ExecArg"]
                    .iter()
                    .any(|key| keys.get(key).is_some());
            if !compat && !legacy {
                return Ok(Verdict::Skip("no-execarg"));
            }
        }
        Ok(Verdict::Applies(Picked {
            id: id.to_owned(),
            action: action.map(str::to_owned),
            file: file.clone(),
            line: exec.line,
            program: wm::base_name(&program).to_owned(),
        }))
    }

    /// The entry directory a file lies in, as an index.
    fn dir_of(&self, file: &str) -> usize {
        self.entry_dirs
            .iter()
            .position(|d| file.starts_with(&format!("{d}/")))
            .unwrap_or(usize::MAX)
    }
}

/// Resolves xdg-terminal-exec for one scope of a session.
pub fn resolve_helper(
    inputs: &Inputs,
    model: &SessionModel,
    scope: Scope,
    rules: RuleSet,
) -> Result<Resolved, FsError> {
    let fs = &inputs.fs;
    let Some(dirs) = Dirs::of(inputs, model, scope, rules) else {
        return Ok(Resolved::unjudged(rules));
    };
    let lists = dirs.lists(rules);
    let entry_dirs = dirs.entry_dirs(rules);
    let entries = apps::files(fs, &entry_dirs)?;
    // Every list's lines, in priority order.
    let mut lines: Vec<(String, u32, Line, String)> = Vec::new();
    for list in &lists {
        let Some(text) = fs.read_to_string(list)? else {
            continue;
        };
        for (index, raw) in text.lines().enumerate() {
            if let Some((line, shown)) = parse_line(raw, rules) {
                let number = u32::try_from(index + 1).unwrap_or(u32::MAX);
                lines.push((list.clone(), number, line, shown));
            }
        }
    }
    let directive = lines.iter().find_map(|(_, _, line, _)| match line {
        Line::ExecArgMode(mode) => Some(*mode),
        _ => None,
    });
    let execarg_mode = match var(model, scope, "XTE_EXECARG_COMPAT") {
        Var::Unset => directive.or(Some("true")),
        Var::Set("") => directive.or(Some("")),
        Var::Set(mode) => Some(mode),
        Var::Unknown => None,
    };
    let lookup = Lookup {
        fs,
        rules,
        dirs,
        entry_dirs,
        entries,
        path: model.env.path(scope),
        execarg_mode,
    };
    // The signs first, the first one seen for an id winning.
    let mut signs: BTreeMap<&str, bool> = BTreeMap::new();
    for (_, _, line, _) in &lines {
        if let Line::Sign { id, plus } = line {
            signs.entry(id.as_str()).or_insert(*plus);
        }
    }
    let excluded = |id: &str| signs.get(id) == Some(&false);
    let mut skipped = Vec::new();
    for (path, number, line, text) in &lines {
        let Line::Pick { id, action } = line else {
            continue;
        };
        let skip = |reason| Skipped {
            path: path.clone(),
            line: *number,
            text: text.clone(),
            reason,
        };
        if rules == RuleSet::Middle && excluded(id) {
            skipped.push(skip("excluded"));
            continue;
        }
        match lookup.judge(id, action.as_deref(), false)? {
            Verdict::Applies(entry) => {
                return Ok(Resolved {
                    rules,
                    settled: Settled::Picked(Item::new(path, Some(*number), text.clone()), entry),
                    skipped,
                });
            }
            Verdict::Skip(reason) => skipped.push(skip(reason)),
            Verdict::Unknown => return Ok(Resolved::unjudged(rules)),
        }
    }
    let settled = if rules == RuleSet::Snapshot {
        match programs::resolve(fs, XTERM, lookup.path.as_deref())? {
            Resolution::Found(found) => Settled::Xterm(found),
            Resolution::Missing => Settled::Nothing,
            Resolution::Unknown => Settled::Unjudged,
        }
    } else {
        let mut best: Option<(usize, Vec<Picked>)> = None;
        let mut unknown = false;
        for (id, files) in &lookup.entries {
            if excluded(id) {
                continue;
            }
            let dir = lookup.dir_of(&files[0]);
            match lookup.judge(id, None, true)? {
                Verdict::Applies(entry) => match &mut best {
                    Some((at, list)) if *at == dir => list.push(entry),
                    Some((at, _)) if *at < dir => {}
                    _ => best = Some((dir, vec![entry])),
                },
                Verdict::Skip(_) => {}
                Verdict::Unknown => unknown = true,
            }
        }
        match best {
            _ if unknown => Settled::Unjudged,
            None => Settled::Nothing,
            Some((_, mut list)) if list.len() == 1 => Settled::Fallback(list.remove(0)),
            Some((_, list)) => Settled::Undefined(list),
        }
    };
    Ok(Resolved {
        rules,
        settled,
        skipped,
    })
}

/// The `x-terminal-emulator` alternative as a path leads through it.
enum Alternative {
    /// The path does not go through the alternative's link.
    NotThrough,
    /// It does, and the alternative is broken (PKG-011's finding).
    Broken,
    /// It does, and leads to this program.
    Target(String),
}

/// The resolver's inputs for every session of one run.
pub struct Resolver<'a> {
    inputs: &'a Inputs,
    wm: wm::World,
    home: Option<HomeFiles>,
    version: Option<String>,
}

/// A value of `wm.program.terminal` and the line it comes from.
struct Source {
    value: String,
    item: Item,
    cause: Cause,
}

/// The resolutions of one session, by scope, and the scopes a launch path
/// consulted.
#[derive(Default)]
struct Cache {
    entries: Vec<(Scope, Resolved)>,
    used: Vec<Scope>,
}

impl Cache {
    /// The resolution of a scope, computed once; records it as consulted.
    fn get(
        &mut self,
        resolver: &Resolver<'_>,
        model: &SessionModel,
        scope: Scope,
    ) -> Result<Resolved, FsError> {
        if !self.used.contains(&scope) {
            self.used.push(scope);
        }
        if let Some((_, resolved)) = self.entries.iter().find(|(s, _)| *s == scope) {
            return Ok(resolved.clone());
        }
        let resolved = resolve_helper(resolver.inputs, model, scope, resolver.rules())?;
        self.entries.push((scope, resolved.clone()));
        Ok(resolved)
    }
}

impl<'a> Resolver<'a> {
    /// Reads what every session's resolution shares.
    pub fn new(inputs: &'a Inputs) -> Resolver<'a> {
        Resolver {
            inputs,
            wm: wm::World::read(&inputs.fs, inputs.home.as_deref()),
            home: inputs.home.as_deref().map(HomeFiles::new),
            version: inputs.installed.get(HELPER).cloned(),
        }
    }

    fn fs(&self) -> &RootFs {
        &self.inputs.fs
    }

    /// The helper's rule set.
    pub fn rules(&self) -> RuleSet {
        RuleSet::of(self.version.as_deref())
    }

    /// The `wm.program.terminal` value a resource file supplies.
    fn resource(&self, session: Session) -> Option<Source> {
        let resolved = xres::session::resolve(self.fs(), self.home.as_ref(), session);
        if resolved.uses_default(RESOURCE.as_bytes()) {
            return None;
        }
        let entry = resolved.lookup(RESOURCE.as_bytes())?;
        let value = String::from_utf8_lossy(&entry.definition.value).into_owned();
        Some(Source {
            item: Item::new(
                &entry.definition.path,
                Some(entry.definition.line),
                value.clone(),
            ),
            value,
            cause: Cause::Resource,
        })
    }

    /// The default of the last `set_from_resource` line for
    /// `$wm.program.terminal` the session's configuration reads.
    fn default(&self, session: Session) -> Option<Source> {
        let config = self.wm.config(self.fs(), session);
        let variable = config
            .variables
            .iter()
            .rev()
            .find(|v| v.kind == wm::VarKind::SetFromResource && v.name == RESOURCE)?;
        let value = variable.default.clone().unwrap_or_default();
        Some(Source {
            item: Item::new(
                &variable.origin.path,
                Some(variable.origin.line),
                value.clone(),
            ),
            value,
            cause: Cause::Default,
        })
    }

    /// Whether a program found at `found` leads through the alternative's
    /// link, and where the alternative leads.
    fn alternative(&self, found: &str) -> Result<Alternative, FsError> {
        if self.inputs.system != PackageSystem::Dpkg {
            return Ok(Alternative::NotThrough);
        }
        let mut current = tidy(found);
        let mut through = false;
        for _ in 0..40 {
            if current == ALTERNATIVE {
                through = true;
                break;
            }
            let Some(target) = self.fs().link_target(&current)? else {
                break;
            };
            let target = target.to_string_lossy();
            current = if target.starts_with('/') {
                normalize(&target)
            } else {
                let parent = current.rsplit_once('/').map_or("", |(p, _)| p);
                normalize(&format!("{parent}/{target}"))
            };
        }
        if !through {
            return Ok(Alternative::NotThrough);
        }
        let Some(target) = self.fs().canonical(ALTERNATIVE)? else {
            return Ok(Alternative::Broken);
        };
        // The program was found executable through the link, so the target
        // is a program; only its registration is left to judge.
        let target_text = target.to_string_lossy().into_owned();
        if let Some(admin) = dpkg::read_alternatives(self.fs(), ALTERNATIVE_NAME)? {
            if !admin.registers(self.fs(), &target)? {
                return Ok(Alternative::Broken);
            }
        }
        Ok(Alternative::Target(target_text))
    }

    /// The terminal of an alternative target.
    fn alternative_terminal(target: &str, words: Vec<String>) -> Terminal {
        let program = wm::base_name(target).to_owned();
        Terminal {
            evidence: vec![
                Item::new(ALTERNATIVE, None, target),
                Item::new(target, None, program.clone()),
            ],
            program,
            entry: None,
            words,
            cause: Cause::Alternative,
        }
    }

    /// A path that ends at the helper script `script`: the resolution of
    /// its scope as an outcome.
    fn helper_outcome(script: &str, resolved: &Resolved) -> Outcome {
        let fallback = || Item::new(script, None, "fallback");
        let terminal = |evidence: Vec<Item>, program: String, entry: Option<Picked>, cause| {
            Outcome::Terminal(Terminal {
                evidence,
                program,
                entry,
                words: Vec::new(),
                cause,
            })
        };
        match &resolved.settled {
            Settled::Picked(line, entry) => terminal(
                vec![line.clone(), entry.item()],
                entry.program.clone(),
                Some(entry.clone()),
                Cause::List,
            ),
            Settled::Fallback(entry) => terminal(
                vec![fallback(), entry.item()],
                entry.program.clone(),
                Some(entry.clone()),
                Cause::Fallback,
            ),
            Settled::Xterm(path) => terminal(
                vec![fallback(), Item::new(path, None, XTERM)],
                XTERM.to_owned(),
                None,
                Cause::Fallback,
            ),
            Settled::Undefined(candidates) => Outcome::Undefined {
                script: script.to_owned(),
                candidates: candidates.clone(),
            },
            Settled::Nothing => Outcome::Nothing,
            Settled::Unjudged => Outcome::Unjudged,
        }
    }

    /// Works out every launch path of one session.
    pub fn session(&self, model: &SessionModel) -> Result<SessionTerminals, FsError> {
        let mut cache = Cache::default();
        let session = model.spec.session;
        let resource = self.resource(session);
        let super_enter = self.super_enter(model, resource.as_ref(), &mut cache)?;
        let (ilia, ignored) = self.ilia(model, resource.as_ref(), &mut cache)?;
        let glib = self.glib(LaunchPath::Glib, model, Scope::Session, &mut cache)?;
        let resolutions: Vec<(Scope, Resolved)> = [Scope::WindowManager, Scope::Session]
            .into_iter()
            .filter(|s| cache.used.contains(s))
            .filter_map(|s| cache.entries.iter().find(|(c, _)| *c == s).cloned())
            .collect();
        // Computed for the guided fix even when no path consulted it.
        let wm_resolution = match programs::resolve(self.fs(), HELPER, model.wm_path().as_deref())?
        {
            Resolution::Found(_) => Some(cache.get(self, model, Scope::WindowManager)?),
            _ => None,
        };
        Ok(SessionTerminals {
            session,
            kind: model.spec.kind,
            paths: vec![super_enter, ilia, glib],
            resolutions,
            ignored,
            wm_resolution,
        })
    }

    /// The Super+Enter path.
    fn super_enter(
        &self,
        model: &SessionModel,
        resource: Option<&Source>,
        cache: &mut Cache,
    ) -> Result<PathResult, FsError> {
        let path = LaunchPath::SuperEnter;
        let default;
        let source = match resource {
            Some(source) => source,
            None => match self.default(model.spec.session) {
                Some(found) => {
                    default = found;
                    &default
                }
                None => return Ok(PathResult::new(path, Outcome::Nothing)),
            },
        };
        let words = wm::program_words(&source.value);
        let Some(word) = words.first() else {
            return Ok(PathResult::new(path, Outcome::Nothing));
        };
        if word.contains(['$', '`']) {
            return Ok(PathResult::new(path, Outcome::Unjudged));
        }
        let found = match programs::resolve(self.fs(), word, model.wm_path().as_deref())? {
            Resolution::Found(found) => found,
            Resolution::Missing => return Ok(PathResult::new(path, Outcome::Nothing)),
            Resolution::Unknown => return Ok(PathResult::new(path, Outcome::Unjudged)),
        };
        let base = wm::base_name(word).to_owned();
        let item = source.item.clone();
        self.program_path(path, model, found, &base, words, item, source.cause, cache)
    }

    /// Where a program found at `found` (written with the base name
    /// `base`) leads: through the alternative's link to its target, named
    /// `xdg-terminal-exec` to the helper's resolution in the path's scope,
    /// otherwise to the program itself, decided by `item`.
    #[allow(clippy::too_many_arguments)]
    fn program_path(
        &self,
        path: LaunchPath,
        model: &SessionModel,
        found: String,
        base: &str,
        words: Vec<String>,
        item: Item,
        cause: Cause,
        cache: &mut Cache,
    ) -> Result<PathResult, FsError> {
        match self.alternative(&found)? {
            Alternative::Target(target) => {
                let terminal = Self::alternative_terminal(&target, words);
                return Ok(PathResult::new(path, Outcome::Terminal(terminal)));
            }
            Alternative::Broken => return Ok(PathResult::new(path, Outcome::Nothing)),
            Alternative::NotThrough => {}
        }
        if base == HELPER {
            let resolved = cache.get(self, model, path.scope())?;
            return Ok(PathResult {
                path,
                outcome: Self::helper_outcome(&found, &resolved),
                consulted: Some(found.clone()),
                reached: Some(found),
            });
        }
        let program = wm::base_name(&found).to_owned();
        Ok(PathResult::new(
            path,
            Outcome::Terminal(Terminal {
                evidence: vec![item, Item::new(&found, None, program.clone())],
                program,
                entry: None,
                words,
                cause,
            }),
        ))
    }

    /// The ilia path, and a `TERMINAL` value it passes over.
    fn ilia(
        &self,
        model: &SessionModel,
        resource: Option<&Source>,
        cache: &mut Cache,
    ) -> Result<(PathResult, Option<Ignored>), FsError> {
        let path = LaunchPath::Ilia;
        let scope = Scope::WindowManager;
        let search = model.wm_path();
        let unjudged = |ignored| Ok((PathResult::new(path, Outcome::Unjudged), ignored));
        let mut ignored = None;
        // 1. TERMINAL.
        match var(model, scope, TERMINAL_VAR) {
            Var::Unknown => return unjudged(None),
            Var::Set(value) if !value.is_empty() => {
                let origin = model
                    .env
                    .scope(scope)
                    .get(TERMINAL_VAR)
                    .and_then(|v| v.last())
                    .cloned();
                let (file, line) = origin.map_or((String::new(), None), |o| {
                    (o.path.unwrap_or_default(), o.line)
                });
                match validate(self.fs(), value, search.as_deref())? {
                    Valid::Yes(found) => {
                        let item = Item::new(&file, line, value);
                        let base = wm::base_name(value).to_owned();
                        let words = vec![value.to_owned()];
                        let result = self.program_path(
                            path,
                            model,
                            found,
                            &base,
                            words,
                            item,
                            Cause::Environment,
                            cache,
                        )?;
                        return Ok((result, None));
                    }
                    Valid::No(reason) => {
                        ignored = Some(Ignored {
                            item: Item::new(&file, line, reason),
                            value: value.to_owned(),
                            reason,
                        });
                    }
                    Valid::Unknown => return unjudged(None),
                }
            }
            _ => {}
        }
        // 2. The resource value a file supplies.
        if let Some(source) = resource {
            match validate(self.fs(), &source.value, search.as_deref())? {
                Valid::Yes(found) => {
                    let base = wm::base_name(&source.value).to_owned();
                    let words = vec![source.value.clone()];
                    let item = source.item.clone();
                    let result = self.program_path(
                        path,
                        model,
                        found,
                        &base,
                        words,
                        item,
                        source.cause,
                        cache,
                    )?;
                    return Ok((result, ignored));
                }
                Valid::No(_) => {}
                Valid::Unknown => return unjudged(ignored),
            }
        }
        // 3. xdg-terminal-exec, when its --print-id answers with an entry.
        let mut consulted = None;
        match programs::resolve(self.fs(), HELPER, search.as_deref())? {
            Resolution::Unknown => return unjudged(ignored),
            Resolution::Found(script) if has_print_id(self.version.as_deref()) => {
                let resolved = cache.get(self, model, scope)?;
                consulted = Some(script.clone());
                match Self::helper_outcome(&script, &resolved) {
                    Outcome::Terminal(terminal) if resolved.entry().is_some() => {
                        let result = PathResult {
                            path,
                            outcome: Outcome::Terminal(terminal),
                            consulted,
                            reached: Some(script),
                        };
                        return Ok((result, ignored));
                    }
                    Outcome::Unjudged => return unjudged(ignored),
                    _ => {}
                }
            }
            _ => {}
        }
        // 4. x-terminal-emulator on PATH.
        match programs::resolve(self.fs(), ALTERNATIVE_NAME, search.as_deref())? {
            Resolution::Unknown => return unjudged(ignored),
            Resolution::Found(found) => {
                let outcome = match self.alternative(&found)? {
                    Alternative::Target(target) => {
                        Outcome::Terminal(Self::alternative_terminal(&target, Vec::new()))
                    }
                    Alternative::Broken => Outcome::Nothing,
                    Alternative::NotThrough => {
                        let program = wm::base_name(&found).to_owned();
                        Outcome::Terminal(Terminal {
                            evidence: vec![Item::new(&found, None, program.clone())],
                            program,
                            entry: None,
                            words: Vec::new(),
                            cause: Cause::GlibList,
                        })
                    }
                };
                let result = PathResult {
                    path,
                    outcome,
                    consulted,
                    reached: None,
                };
                return Ok((result, ignored));
            }
            Resolution::Missing => {}
        }
        // 5. GLib's list, in the window manager scope.
        let mut result = self.glib(path, model, scope, cache)?;
        result.consulted = consulted.or(result.consulted);
        Ok((result, ignored))
    }

    /// GLib's fixed list in a scope, for the path `path`.
    fn glib(
        &self,
        path: LaunchPath,
        model: &SessionModel,
        scope: Scope,
        cache: &mut Cache,
    ) -> Result<PathResult, FsError> {
        let search = model.env.path(scope);
        for name in GLIB_TERMINALS {
            match programs::resolve(self.fs(), name, search.as_deref())? {
                Resolution::Missing => {}
                Resolution::Unknown => return Ok(PathResult::new(path, Outcome::Unjudged)),
                Resolution::Found(found) if name == HELPER => {
                    let resolved = cache.get(self, model, scope)?;
                    return Ok(PathResult {
                        path,
                        outcome: Self::helper_outcome(&found, &resolved),
                        consulted: Some(found.clone()),
                        reached: Some(found),
                    });
                }
                Resolution::Found(found) => {
                    return Ok(PathResult::new(
                        path,
                        Outcome::Terminal(Terminal {
                            evidence: vec![Item::new(&found, None, name)],
                            program: name.to_owned(),
                            entry: None,
                            words: Vec::new(),
                            cause: Cause::GlibList,
                        }),
                    ));
                }
            }
        }
        Ok(PathResult::new(path, Outcome::Nothing))
    }
}

/// Works out every launch path of every session.
pub fn evaluate(
    inputs: &Inputs,
    models: &[SessionModel],
) -> Result<Vec<SessionTerminals>, FsError> {
    if models.is_empty() {
        return Ok(Vec::new());
    }
    let resolver = Resolver::new(inputs);
    models.iter().map(|m| resolver.session(m)).collect()
}

#[cfg(test)]
mod tests;
