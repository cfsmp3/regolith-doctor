//! Workspace names that show the programs on them: CFG-025 (targets a
//! rename strands), CFG-026 (a label key one session never displays),
//! CFG-027 (app names requested but never shown) and CFG-028 (a second
//! program that renames workspaces).
//!
//! Both sessions ship the opt-in in the partial they load as
//! `40_next-workspace` (i3) or `40_childe` (sway): with the resource
//! `wm.workspace.app_names` set to `yes` it starts `childe
//! --workspace-names` once per login, and the daemon appends one label per
//! program to every workspace's name.
//!
//! Two markers decide, never versions. The partial marker is a line holding
//! both `set_from_resource` and `wm.workspace.app_names` in a partial of
//! that name, which file loads following the partial selection CFG-002
//! uses. The childe marker is the 15 bytes `workspace-names` in the childe
//! program that would start: the path a start line names when it is
//! absolute, otherwise `/usr/bin/childe`; an absent or unreadable file has
//! no marker, and an absent file never starts a daemon or draws a finding.
//!
//! The value is read per session through the resource resolver: blanks
//! trimmed at both ends, then one enclosing pair of matching quotes (double
//! or single) dropped. It is on when it is exactly `yes`; off when unset,
//! empty, or `no`, `false`, `off` or `0` in any letter case; anything else
//! is neither.
//!
//! The daemon is active in a session through the option (the value on, the
//! loaded partial with the partial marker, `/usr/bin/childe` with the childe
//! marker and, in i3, `/usr/bin/xrdb` on the root) or through the user's own
//! start of `childe -w` or `childe --workspace-names` (an exec line of the
//! loaded configuration, an autostart entry that starts in the session, or
//! an enabled user unit, as AUTO-002 reads them) whose childe has the
//! marker.
//!
//! Every finding's evidence starts with its kind, then the fact that decided
//! it, then what starts the daemon: the value's definition where the option
//! asks for it, otherwise every start line of `childe -w` or `childe
//! --workspace-names` in the session.

use std::collections::{BTreeMap, BTreeSet};

use doctor_core::fix::Proposal;
use doctor_core::session::apps::{self, Verdict};
use doctor_core::session::autostart;
use doctor_core::wm::{self, Config, Model, Role, Wm};
use doctor_core::xres::session::{Resolved, resolve};
use doctor_core::{Context, Evidence, FileKind, Finding, FixClass, RootFs, Session, Severity};

use super::workspaces::{self, Form, Reach};
use super::{
    AppNamesUnshown, Facts, LabelIdentity, SecondRenamer, StrandedTargets, line_evidence,
    session_name,
};
use crate::session::World as SessionWorld;
use crate::session::duplicate_autostart::home_units;

/// The resource that turns workspace app names on.
pub(crate) const OPTION: &str = "wm.workspace.app_names";

/// The start of every label resource, `wm.workspace.icon.<key>`.
pub(crate) const ICON_PREFIX: &str = "wm.workspace.icon.";

/// The childe a bare program name starts.
pub(crate) const CHILDE: &str = "/usr/bin/childe";

/// The bytes a childe that takes `--workspace-names` holds.
pub(crate) const CHILDE_MARKER: &[u8] = b"workspace-names";

/// The program that loads the resources into the i3 session.
const XRDB: &str = "/usr/bin/xrdb";

/// Programs that rename workspaces on their own, by base name.
pub(crate) const RENAMERS: [&str; 6] = [
    "i3-workspace-names-daemon",
    "i3wsr",
    "workstyle",
    "sworkstyle",
    "autoname-workspaces.py",
    "i3-renameworkspaces.pl",
];

/// Interpreters a renamer script may be started with.
const INTERPRETERS: [&str; 5] = ["python", "python3", "perl", "sh", "bash"];

/// How the value of [`OPTION`] reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Value {
    /// Exactly `yes`.
    On,
    /// Unset, empty, or `no`, `false`, `off`, `0` in any case.
    Off,
    /// Anything else.
    Neither,
}

/// Reads a value of [`OPTION`]: `None` is unset.
pub(crate) fn read_value(value: Option<&str>) -> Value {
    let Some(value) = value else {
        return Value::Off;
    };
    let trimmed = value.trim_matches([' ', '\t']);
    let inner = match trimmed.as_bytes() {
        [open @ (b'"' | b'\''), .., close] if open == close => &trimmed[1..trimmed.len() - 1],
        _ => trimmed,
    };
    if inner == "yes" {
        Value::On
    } else if inner.is_empty()
        || ["no", "false", "off", "0"]
            .iter()
            .any(|word| inner.eq_ignore_ascii_case(word))
    {
        Value::Off
    } else {
        Value::Neither
    }
}

fn holds(bytes: &[u8], needle: &[u8]) -> bool {
    bytes.windows(needle.len()).any(|window| window == needle)
}

/// Whether a partial's bytes hold the partial marker: one line with both
/// `set_from_resource` and [`OPTION`].
pub(crate) fn has_partial_marker(bytes: &[u8]) -> bool {
    bytes
        .split(|&b| b == b'\n')
        .any(|line| holds(line, b"set_from_resource") && holds(line, OPTION.as_bytes()))
}

/// What a childe program file says about the option.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Childe {
    /// No file at the path.
    Missing,
    /// The file holds [`CHILDE_MARKER`].
    Marked,
    /// The file lacks the marker or cannot be read.
    Unmarked,
}

/// Inspects the childe program at `path`.
pub(crate) fn inspect_childe(fs: &RootFs, path: &str) -> Childe {
    if fs.kind(path).ok() != Some(FileKind::File) {
        return Childe::Missing;
    }
    match fs.read(path) {
        Ok(Some(bytes)) if holds(&bytes, CHILDE_MARKER) => Childe::Marked,
        _ => Childe::Unmarked,
    }
}

/// The name a session loads the opt-in's partial under.
pub(crate) fn partial_name(session: Session) -> &'static str {
    match session {
        Session::Sway => "40_childe",
        _ => "40_next-workspace",
    }
}

/// The partials of the opt-in's name in one session, each with whether it
/// carries the partial marker.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Partials {
    /// The partials the session loads under the name.
    pub loaded: Vec<(String, bool)>,
    /// The shipped partials of the name, loaded or not.
    pub shipped: Vec<(String, bool)>,
    /// The user partial the partial helper puts in force in place of the
    /// shipped ones (a switch-off counts, and carries no marker).
    pub user: Option<(String, bool)>,
}

impl Partials {
    /// The partials of `config`'s session, following its partial
    /// selection: with the helper a user partial (or switch-off) of the
    /// name replaces the shipped ones; without it every file the includes
    /// reach loads.
    pub(crate) fn of(fs: &RootFs, config: &Config) -> Partials {
        let name = partial_name(config.session);
        let read = |path: &str| {
            fs.read(path)
                .ok()
                .flatten()
                .is_some_and(|bytes| has_partial_marker(&bytes))
        };
        let replacement = config.model == Some(Model::Replacement);
        let mut partials = Partials::default();
        for file in config
            .files
            .iter()
            .filter(|f| f.name() == name && matches!(f.kind, Role::Shipped | Role::User))
        {
            let marked = has_partial_marker(&file.bytes);
            if file.kind == Role::Shipped {
                partials.shipped.push((file.path.clone(), marked));
            } else if replacement && !file.replaces.is_empty() {
                partials.user = Some((file.path.clone(), marked));
                for path in &file.replaces {
                    partials.shipped.push((path.clone(), read(path)));
                }
            }
            partials.loaded.push((file.path.clone(), marked));
        }
        if replacement {
            for off in config
                .switch_offs
                .iter()
                .filter(|off| wm::base_name(&off.path) == name)
            {
                partials.user = Some((off.path.clone(), false));
                partials.loaded.push((off.path.clone(), false));
                for path in &off.replaces {
                    partials.shipped.push((path.clone(), read(path)));
                }
            }
        }
        partials
    }

    /// Whether a partial the session loads carries the marker.
    pub(crate) fn loaded_marked(&self) -> bool {
        self.loaded.iter().any(|(_, marked)| *marked)
    }

    /// Whether a shipped partial of the name carries the marker.
    pub(crate) fn shipped_marked(&self) -> bool {
        self.shipped.iter().any(|(_, marked)| *marked)
    }

    /// The partial the session loads under the name: the user's when one
    /// loads, otherwise the first; the shipped session folder's path when
    /// nothing loads.
    fn loaded_path(&self, session: Session) -> String {
        let user = self
            .loaded
            .iter()
            .find(|(path, _)| self.shipped.iter().all(|(shipped, _)| shipped != path));
        user.or(self.loaded.first()).map_or_else(
            || {
                format!(
                    "/usr/share/regolith/{}/config.d/{}",
                    Wm::of(session).name(),
                    partial_name(session)
                )
            },
            |(path, _)| path.clone(),
        )
    }
}

/// One way the session starts a program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Launch {
    /// The words from the program on.
    pub words: Vec<String>,
    /// The file that starts it.
    pub path: String,
    /// The line, when known.
    pub line: Option<u32>,
    /// The mechanism, for people.
    pub mechanism: &'static str,
}

impl Launch {
    /// The start line as evidence.
    fn evidence(&self) -> Evidence {
        let mut evidence = Evidence::file(self.path.clone());
        evidence.line = self.line;
        evidence.with_note(format!(
            "{} starts `{}`",
            self.mechanism,
            self.words.join(" ")
        ))
    }

    /// The childe this launch starts with `-w` or `--workspace-names`, as
    /// the path to inspect.
    pub(crate) fn childe(&self) -> Option<String> {
        let (program, args) = self.words.split_first()?;
        if wm::base_name(program) != "childe"
            || !args.iter().any(|a| a == "-w" || a == "--workspace-names")
        {
            return None;
        }
        Some(if program.starts_with('/') {
            program.clone()
        } else {
            CHILDE.to_owned()
        })
    }

    /// The renamer this launch starts, by base name: the program, or the
    /// script an interpreter runs.
    pub(crate) fn renamer(&self) -> Option<&'static str> {
        let (program, args) = self.words.split_first()?;
        let named = |word: &str| RENAMERS.into_iter().find(|r| *r == wm::base_name(word));
        named(program).or_else(|| {
            let interpreter = wm::base_name(program);
            INTERPRETERS
                .contains(&interpreter)
                .then(|| args.iter().find(|a| !a.starts_with('-')))
                .flatten()
                .and_then(|script| named(script))
        })
    }
}

/// Every launch of a session: its configuration's exec lines, the
/// autostart entries that start in it and the enabled user units.
fn launches(
    config: &Config,
    world: Option<&SessionWorld>,
    units: &[(String, Vec<String>, u32)],
) -> Vec<Launch> {
    let mut out = Vec::new();
    for exec in &config.execs {
        let words = wm::program_words(&exec.command);
        if words.is_empty() {
            continue;
        }
        out.push(Launch {
            words,
            path: exec.origin.path.clone(),
            line: Some(exec.origin.line),
            mechanism: "window manager exec",
        });
    }
    let model = world.and_then(|w| {
        w.models
            .iter()
            .find(|m| m.spec.session == config.session)
            .map(|m| (w, m))
    });
    if let Some((world, model)) = model {
        for item in autostart::evaluate(&world.inputs, model)
            .unwrap_or_default()
            .into_iter()
            .filter(autostart::Item::started)
        {
            let Some(entry) = item.winner else { continue };
            let (Some(exec), Some(program)) = (entry.keys.get("Exec"), entry.program()) else {
                continue;
            };
            let mut words = vec![program];
            words.extend(
                wm::lines::split_args(&exec.value)
                    .into_iter()
                    .skip(1)
                    .map(|arg| wm::lines::strip_quotes(&arg).to_owned()),
            );
            out.push(Launch {
                words,
                path: entry.path.clone(),
                line: Some(exec.line),
                mechanism: "session autostart",
            });
        }
    }
    for (path, words, line) in units {
        if words.is_empty() {
            continue;
        }
        out.push(Launch {
            words: words.clone(),
            path: path.clone(),
            line: Some(*line),
            mechanism: "enabled user unit",
        });
    }
    out
}

/// Where the value of [`OPTION`] was defined.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Definition {
    /// The file.
    pub path: String,
    /// The line.
    pub line: u32,
    /// The value as the resolver returns it.
    pub value: String,
}

/// A CFG-027 kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unshown {
    NoMarker,
    BadValue,
    ReplacedPartial,
    OldChilde,
    NoXrdb,
}

impl Unshown {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::NoMarker => "no-marker",
            Self::BadValue => "bad-value",
            Self::ReplacedPartial => "replaced-partial",
            Self::OldChilde => "old-childe",
            Self::NoXrdb => "no-xrdb",
        }
    }
}

/// How the daemon is asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Route {
    /// Through the option.
    Option,
    /// Through the user's start lines.
    User,
    /// Nothing more is cited (the value's definition is the deciding fact).
    None,
}

/// The facts that decide a session, without the configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Request {
    pub session: Session,
    pub value: Value,
    pub partials: Partials,
    /// `/usr/bin/childe`, which the option starts.
    pub option_childe: Childe,
    /// Whether the session's resources can reach it: always in sway, with
    /// `/usr/bin/xrdb` in i3.
    pub xrdb: bool,
    /// Each user start of the daemon: the childe it starts and what that
    /// file says.
    pub starts: Vec<(String, Childe)>,
}

impl Request {
    /// The option asks for the daemon as far as the childe test.
    pub(crate) fn option_requested(&self) -> bool {
        self.value == Value::On && self.partials.loaded_marked()
    }

    /// The option path holds.
    pub(crate) fn option_active(&self) -> bool {
        self.option_requested() && self.option_childe == Childe::Marked && self.xrdb
    }

    /// The user path holds.
    pub(crate) fn user_active(&self) -> bool {
        self.starts.iter().any(|(_, c)| *c == Childe::Marked)
    }

    /// The daemon is active in the session.
    pub(crate) fn active(&self) -> bool {
        self.option_active() || self.user_active()
    }

    /// CFG-027's kind for the session, the first that applies, with the
    /// path its deciding fact names (none for `bad-value`) and the route.
    pub(crate) fn unshown(&self) -> Option<(Unshown, Option<String>, Route)> {
        let partials = &self.partials;
        let any_marked = partials.loaded_marked() || partials.shipped_marked();
        if self.value != Value::Off && !any_marked {
            let path = partials.loaded_path(self.session);
            return Some((Unshown::NoMarker, Some(path), Route::Option));
        }
        if any_marked && self.value == Value::Neither {
            return Some((Unshown::BadValue, None, Route::None));
        }
        if self.value == Value::On && partials.shipped_marked() {
            if let Some((path, false)) = &partials.user {
                return Some((Unshown::ReplacedPartial, Some(path.clone()), Route::Option));
            }
        }
        let option = self.option_requested() && self.option_childe != Childe::Missing;
        if option && self.option_childe == Childe::Unmarked {
            return Some((Unshown::OldChilde, Some(CHILDE.to_owned()), Route::Option));
        }
        if let Some((path, _)) = self.starts.iter().find(|(_, c)| *c == Childe::Unmarked) {
            return Some((Unshown::OldChilde, Some(path.clone()), Route::User));
        }
        if !self.xrdb {
            if option {
                return Some((Unshown::NoXrdb, Some(XRDB.to_owned()), Route::Option));
            }
            if self.starts.iter().any(|(_, c)| *c != Childe::Missing) {
                return Some((Unshown::NoXrdb, Some(XRDB.to_owned()), Route::User));
            }
        }
        None
    }
}

/// One judged session.
pub(crate) struct State<'a> {
    pub config: &'a Config,
    pub request: Request,
    pub definition: Option<Definition>,
    pub resolved: Resolved,
    pub launches: Vec<Launch>,
}

impl State<'_> {
    fn session(&self) -> Session {
        self.config.session
    }

    fn value_evidence(&self) -> Vec<Evidence> {
        self.definition
            .iter()
            .map(|d| {
                Evidence::file(d.path.clone())
                    .at_line(d.line)
                    .with_note(format!("{OPTION}: {}", d.value))
            })
            .collect()
    }

    /// Every start line of `childe -w` / `--workspace-names`.
    fn start_evidence(&self) -> Vec<Evidence> {
        let mut seen = BTreeSet::new();
        self.launches
            .iter()
            .filter(|l| l.childe().is_some())
            .filter(|l| seen.insert((l.path.clone(), l.line)))
            .map(Launch::evidence)
            .collect()
    }

    fn launch_evidence(&self, route: &Route) -> Vec<Evidence> {
        match route {
            Route::Option => self.value_evidence(),
            Route::User => self.start_evidence(),
            Route::None => Vec::new(),
        }
    }

    /// What starts the daemon in an active session.
    fn active_launch(&self) -> Vec<Evidence> {
        self.launch_evidence(if self.request.option_active() {
            &Route::Option
        } else {
            &Route::User
        })
    }
}

/// The judged sessions of `facts`, with their launches when `launches` is
/// set.
pub(crate) fn gather<'a>(cx: &Context, facts: &'a Facts, launches: bool) -> Vec<State<'a>> {
    if facts.configs.is_empty() {
        return Vec::new();
    }
    let world = launches.then(|| SessionWorld::read(cx).ok()).flatten();
    let units: Vec<(String, Vec<String>, u32)> = world
        .as_ref()
        .and_then(|w| home_units(&w.inputs).ok())
        .unwrap_or_default()
        .into_iter()
        .map(|u| (u.path, u.exec.words, u.exec.line))
        .collect();
    let option_childe = inspect_childe(&cx.fs, CHILDE);
    let xrdb = cx.fs.kind(XRDB).ok() == Some(FileKind::File);
    facts
        .configs
        .iter()
        .map(|config| {
            let session = config.session;
            let resolved = resolve(&cx.fs, facts.world.home(), session);
            let definition = resolved.lookup(OPTION.as_bytes()).map(|entry| Definition {
                path: entry.definition.path.clone(),
                line: entry.definition.line,
                value: String::from_utf8_lossy(&entry.definition.value).into_owned(),
            });
            let launches = if launches {
                self::launches(config, world.as_ref(), &units)
            } else {
                Vec::new()
            };
            let starts = launches
                .iter()
                .filter_map(Launch::childe)
                .map(|path| {
                    let childe = inspect_childe(&cx.fs, &path);
                    (path, childe)
                })
                .collect();
            State {
                config,
                request: Request {
                    session,
                    value: read_value(definition.as_ref().map(|d| d.value.as_str())),
                    partials: Partials::of(&cx.fs, config),
                    option_childe,
                    xrdb: session == Session::Sway || xrdb,
                    starts,
                },
                definition,
                resolved,
                launches,
            }
        })
        .collect()
}

/// The definitions of [`OPTION`] CFG-027 reports as `no-marker`, as (file,
/// line): XRES-001 leaves these lines to it.
pub(crate) fn no_marker_definitions(cx: &Context) -> Vec<(String, u32)> {
    let facts = Facts::gather(cx);
    gather(cx, &facts, false)
        .into_iter()
        .filter(|s| matches!(s.request.unshown(), Some((Unshown::NoMarker, _, _))))
        .filter_map(|s| s.definition.map(|d| (d.path, d.line)))
        .collect()
}

fn kind_evidence(kind: &str) -> Evidence {
    Evidence::default().with_note(kind)
}

/// CFG-025: exact-name workspace targets in sessions whose workspace names
/// show their programs.
pub(super) fn stranded_targets(cx: &Context, facts: &Facts) -> Vec<Proposal> {
    let mut findings = Vec::new();
    for state in gather(cx, facts, true)
        .iter()
        .filter(|s| s.request.active())
    {
        let config = state.config;
        let wm = Wm::of(config.session);
        let wm_name = session_name(config.session);
        let names = workspaces::workspace_names(config, wm);
        if names.is_empty() {
            continue;
        }
        let launch = state.active_launch();
        for item in workspaces::judged(config, wm) {
            let hit = item.targets.iter().find_map(|target| {
                if target.reach != Reach::Name || target.form == Form::Output {
                    return None;
                }
                let n = workspaces::number(&target.text, wm)?;
                let (name, _) = names.get(&n)?;
                (target.text == *name).then(|| (target.form, n, name.clone()))
            });
            let Some((form, n, name)) = hit else {
                continue;
            };
            let kind = if form == Form::Switch {
                "missed"
            } else {
                "duplicate"
            };
            let origin = config.origin(item.file, item.line);
            let consequence = if form == Form::Switch {
                format!(
                    "once the daemon renames workspace {n}, {wm_name} no longer finds `{name}` and opens a fresh empty workspace of that name"
                )
            } else {
                format!(
                    "once the daemon renames workspace {n}, {wm_name} no longer finds `{name}` and brings a second workspace of that name into existence"
                )
            };
            let mut finding = Finding::new(
                StrandedTargets::ID,
                Severity::Warning,
                format!(
                    "{}:{}: the target `{name}` names workspace {n} by the name its binding gives it, and workspace names show their programs in the {wm_name} session: {consequence} ({kind})",
                    origin.path, origin.line
                ),
            )
            .with_sessions(&[config.session])
            .with_evidence(kind_evidence(kind))
            .with_evidence(
                line_evidence(config, item.file, item.line).with_note(format!(
                    "the target `{name}` is the name bound to workspace {n}"
                )),
            );
            for evidence in &launch {
                finding = finding.with_evidence(evidence.clone());
            }
            findings.push(finding.with_fix(
                FixClass::ReportOnly,
                format!(
                    "In the {wm_name} session, reach workspace {n} by number (`number {n}`, or `number` with the workspace variable), which keeps working whatever the workspace is called."
                ),
            ));
        }
    }
    findings.into_iter().map(Proposal::manual).collect()
}

/// The label keys of one desktop entry: (i3, sway).
pub(crate) fn label_keys(
    id: &str,
    program: Option<&str>,
    class: Option<&str>,
) -> (Option<String>, Option<String>) {
    let base = program.map(wm::base_name);
    if base.is_some_and(|b| b == "foot" || b == "footclient") {
        return (None, Some("foot".to_owned()));
    }
    let class = class.filter(|c| !c.is_empty());
    if let Some(base) = base.filter(|b| id.matches('.').count() >= 2 && class.is_none() && *b != id)
    {
        return (Some(base.to_lowercase()), Some(id.to_lowercase()));
    }
    let key = class.unwrap_or(id).to_lowercase();
    (Some(key.clone()), Some(key))
}

/// Every installed desktop entry's keys, by id: (i3, sway).
fn installed_keys(cx: &Context) -> BTreeMap<String, (Option<String>, Option<String>)> {
    let mut keys = BTreeMap::new();
    let Ok(world) = SessionWorld::read(cx) else {
        return keys;
    };
    for model in &world.models {
        for app in apps::evaluate(&world.inputs, model).unwrap_or_default() {
            if app.verdict == Verdict::Hidden || keys.contains_key(&app.id) {
                continue;
            }
            let id = app.id.strip_suffix(".desktop").unwrap_or(&app.id);
            let program = app.entry.program();
            let class = app.entry.keys.string("StartupWMClass");
            let pair = label_keys(id, program.as_deref(), class.as_deref());
            keys.insert(app.id.clone(), pair);
        }
    }
    keys
}

/// CFG-026: label definitions one session never displays.
pub(super) fn label_identity(cx: &Context, facts: &Facts) -> Vec<Proposal> {
    let states = gather(cx, facts, true);
    if !states.iter().any(|s| s.request.active()) {
        return Vec::new();
    }
    let keys = installed_keys(cx);
    let of = |session: Session, pair: &(Option<String>, Option<String>)| match session {
        Session::Sway => pair.1.clone(),
        _ => pair.0.clone(),
    };
    let mut findings = Vec::new();
    for state in states.iter().filter(|s| s.request.active()) {
        let session = state.session();
        let other = if session == Session::Sway {
            Session::I3
        } else {
            Session::Sway
        };
        let own: BTreeSet<String> = keys.values().filter_map(|p| of(session, p)).collect();
        let theirs: BTreeSet<String> = keys.values().filter_map(|p| of(other, p)).collect();
        let launch = state.active_launch();
        for entry in state.resolved.db.entries() {
            let definition = &entry.definition;
            let Ok(name) = std::str::from_utf8(&definition.name) else {
                continue;
            };
            let Some(id) = name.strip_prefix(ICON_PREFIX) else {
                continue;
            };
            if id.is_empty() || id.contains(['*', '?']) || own.contains(id) || !theirs.contains(id)
            {
                continue;
            }
            let alternatives: BTreeSet<String> = keys
                .values()
                .filter(|p| of(other, p).as_deref() == Some(id))
                .filter_map(|p| of(session, p))
                .filter(|k| k != id)
                .collect();
            let here = session_name(session);
            let there = session_name(other);
            let note = if alternatives.is_empty() {
                format!(
                    "`{name}` sets the label for the key `{id}`, which only {there} gives an installed program; {here} has no key for that program"
                )
            } else {
                let list: Vec<String> = alternatives.iter().map(|k| format!("`{k}`")).collect();
                format!(
                    "`{name}` sets the label for the key `{id}`, which only {there} gives an installed program; {here} knows the same program as {}",
                    list.join(" and ")
                )
            };
            let advice = if alternatives.is_empty() {
                format!("Nothing to do for the {here} session: the program shows no label there.")
            } else {
                let list: Vec<String> = alternatives
                    .iter()
                    .map(|k| format!("`{ICON_PREFIX}{k}`"))
                    .collect();
                format!(
                    "To label the program in the {here} session too, also define {}.",
                    list.join(" and ")
                )
            };
            let mut finding = Finding::new(
                LabelIdentity::ID,
                Severity::Info,
                format!(
                    "{}:{}: the label `{name}` never shows in the {here} session, where no installed program has the key `{id}` (wrong-id)",
                    definition.path, definition.line
                ),
            )
            .with_sessions(&[session])
            .with_evidence(kind_evidence("wrong-id"))
            .with_evidence(
                Evidence::file(definition.path.clone())
                    .at_line(definition.line)
                    .with_note(note),
            );
            for evidence in &launch {
                finding = finding.with_evidence(evidence.clone());
            }
            findings.push(finding.with_fix(FixClass::ReportOnly, advice));
        }
    }
    findings.into_iter().map(Proposal::manual).collect()
}

/// CFG-027: app names requested but never shown.
pub(super) fn unshown(cx: &Context, facts: &Facts) -> Vec<Proposal> {
    let mut findings = Vec::new();
    for state in gather(cx, facts, true) {
        let Some((kind, path, route)) = state.request.unshown() else {
            continue;
        };
        let session = state.session();
        let wm_name = session_name(session);
        let name = partial_name(session);
        let value = state
            .definition
            .as_ref()
            .map(|d| d.value.clone())
            .unwrap_or_default();
        let path = path.unwrap_or_default();
        let (message, note, fix) = match kind {
            Unshown::NoMarker => (
                format!(
                    "{OPTION} asks for workspace app names, but no {name} partial of the {wm_name} session can read the option, so the setting is ignored"
                ),
                format!("{path} carries no line that reads {OPTION}"),
                format!(
                    "Install a Regolith configuration whose {name} partial reads {OPTION}, or remove the setting."
                ),
            ),
            Unshown::BadValue => (
                format!(
                    "{OPTION} is `{value}`, which is neither on nor off: the {wm_name} session starts the daemon only for exactly `yes`"
                ),
                format!("{OPTION}: {value}"),
                "Set the value to `yes` to show app names, or to `no`.".to_owned(),
            ),
            Unshown::ReplacedPartial => (
                format!(
                    "{OPTION} is on, but the user partial {path} replaces the shipped {name} of the {wm_name} session without the line that reads the option"
                ),
                format!("{path} is in force and carries no line that reads {OPTION}"),
                format!(
                    "Copy the shipped partial's line that reads {OPTION} and its start line into {path}, or remove the user partial."
                ),
            ),
            Unshown::OldChilde => (
                format!(
                    "the {wm_name} session asks for childe --workspace-names, but {path} refuses the option when it starts, so no daemon ever runs"
                ),
                format!("{path} does not hold the option, so it refuses it at startup"),
                "Install a childe build that has the --workspace-names option.".to_owned(),
            ),
            Unshown::NoXrdb if route == Route::Option => (
                format!(
                    "{XRDB} is missing, so the i3 session never loads the resources: {OPTION} is never read and nothing gets renamed"
                ),
                format!("{XRDB} does not exist"),
                "Install the package that provides xrdb (x11-xserver-utils, or xrdb on rpm systems).".to_owned(),
            ),
            Unshown::NoXrdb => (
                format!(
                    "{XRDB} is missing, so the daemon started in the i3 session reads no resources and every label falls back to the bare identifier"
                ),
                format!("{XRDB} does not exist"),
                "Install the package that provides xrdb (x11-xserver-utils, or xrdb on rpm systems).".to_owned(),
            ),
        };
        let deciding = match kind {
            Unshown::BadValue => state.value_evidence(),
            _ => vec![Evidence::file(path.clone()).with_note(note)],
        };
        let mut finding = Finding::new(
            AppNamesUnshown::ID,
            Severity::Warning,
            format!("{message} ({})", kind.name()),
        )
        .with_sessions(&[session])
        .with_evidence(kind_evidence(kind.name()));
        for evidence in deciding.into_iter().chain(state.launch_evidence(&route)) {
            finding = finding.with_evidence(evidence);
        }
        findings.push(finding.with_fix(FixClass::ReportOnly, fix));
    }
    findings.into_iter().map(Proposal::manual).collect()
}

/// CFG-028: other programs that rename workspaces next to the daemon.
pub(super) fn second_renamer(cx: &Context, facts: &Facts) -> Vec<Proposal> {
    let mut findings = Vec::new();
    for state in gather(cx, facts, true)
        .iter()
        .filter(|s| s.request.active())
    {
        let session = state.session();
        let wm_name = session_name(session);
        let launch = state.active_launch();
        for start in &state.launches {
            let Some(renamer) = start.renamer() else {
                continue;
            };
            let place = match start.line {
                Some(line) => format!("{}:{line}", start.path),
                None => start.path.clone(),
            };
            let mut finding = Finding::new(
                SecondRenamer::ID,
                Severity::Warning,
                format!(
                    "{place}: {renamer} renames workspaces in the {wm_name} session, where childe already names them after their programs; the two keep overwriting each other's names (second-renamer)"
                ),
            )
            .with_sessions(&[session])
            .with_evidence(kind_evidence("second-renamer"))
            .with_evidence(start.evidence());
            for evidence in &launch {
                finding = finding.with_evidence(evidence.clone());
            }
            findings.push(finding.with_fix(
                FixClass::ReportOnly,
                format!(
                    "Keep one program that renames workspaces in the {wm_name} session: remove the start of {renamer}, or turn workspace app names off."
                ),
            ));
        }
    }
    findings.into_iter().map(Proposal::manual).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use doctor_core::testutil::TempTree;

    #[test]
    fn values_read_on_off_or_neither() {
        for on in ["yes", " yes", "yes\t", "\"yes\"", "'yes'", "  \"yes\"  "] {
            assert_eq!(read_value(Some(on)), Value::On, "{on:?}");
        }
        for off in ["", "no", "No", "FALSE", "off", "0", "\"\"", "'no'", "  "] {
            assert_eq!(read_value(Some(off)), Value::Off, "{off:?}");
        }
        assert_eq!(read_value(None), Value::Off);
        for neither in [
            "Yes",
            "true",
            "on",
            "1",
            "yes please",
            "\"yes'",
            "' yes '",
            "\"yes",
            "\"\"yes\"\"",
        ] {
            assert_eq!(read_value(Some(neither)), Value::Neither, "{neither:?}");
        }
    }

    #[test]
    fn partial_marker_needs_both_words_on_one_line() {
        assert!(has_partial_marker(
            b"# app names\nset_from_resource $wm.workspace.app_names wm.workspace.app_names no\n"
        ));
        assert!(!has_partial_marker(
            b"#   wm.workspace.app_names: yes\nset_from_resource $x wm.binding.next_free grave\n"
        ));
        assert!(!has_partial_marker(b""));
    }

    #[test]
    fn childe_marker_absent_unreadable_or_present() {
        let tree = TempTree::new();
        let fs = RootFs::new(tree.root()).unwrap();
        assert_eq!(inspect_childe(&fs, CHILDE), Childe::Missing);
        tree.file(CHILDE, "#!/bin/sh\n# workspace_names workspace-name\n");
        assert_eq!(inspect_childe(&fs, CHILDE), Childe::Unmarked);
        tree.file(CHILDE, "#!/bin/sh\n# option: workspace-names\n");
        assert_eq!(inspect_childe(&fs, CHILDE), Childe::Marked);
        tree.dir("/opt/childe");
        assert_eq!(inspect_childe(&fs, "/opt/childe"), Childe::Missing);
    }

    fn launch(command: &str) -> Launch {
        Launch {
            words: wm::program_words(command),
            path: "/home/user/.config/regolith3/i3/config.d/90_starts".to_owned(),
            line: Some(1),
            mechanism: "window manager exec",
        }
    }

    #[test]
    fn childe_starts_take_either_flag_and_the_path_as_written() {
        assert_eq!(launch("childe -w").childe().as_deref(), Some(CHILDE));
        assert_eq!(
            launch("--no-startup-id /opt/bin/childe --workspace-names")
                .childe()
                .as_deref(),
            Some("/opt/bin/childe")
        );
        assert_eq!(launch("childe --move-window").childe(), None);
        assert_eq!(
            launch("[ \"yes\" = yes ] && exec childe --workspace-names").childe(),
            None
        );
    }

    #[test]
    fn renamers_are_recognised_by_base_name() {
        for name in RENAMERS {
            assert_eq!(launch(name).renamer(), Some(name));
            assert_eq!(
                launch(&format!("/opt/bin/{name} --flag")).renamer(),
                Some(name)
            );
        }
        assert_eq!(
            launch("python3 /opt/autoname-workspaces.py").renamer(),
            Some("autoname-workspaces.py")
        );
        assert_eq!(launch("swayrd").renamer(), None);
        assert_eq!(launch("childe -w").renamer(), None);
        assert_eq!(launch("i3wsr-helper").renamer(), None);
    }

    #[test]
    fn label_keys_follow_the_three_rules() {
        assert_eq!(
            label_keys("foot", Some("foot"), None),
            (None, Some("foot".into()))
        );
        assert_eq!(
            label_keys("footclient", Some("/usr/bin/footclient"), None),
            (None, Some("foot".into()))
        );
        assert_eq!(
            label_keys(
                "org.gnome.Calculator",
                Some("/usr/bin/gnome-calculator"),
                None
            ),
            (
                Some("gnome-calculator".into()),
                Some("org.gnome.calculator".into())
            )
        );
        let same = |key: &str| (Some(key.to_owned()), Some(key.to_owned()));
        assert_eq!(
            label_keys("org.example.Paint", Some("paint"), Some("PaintWindow")),
            same("paintwindow")
        );
        assert_eq!(
            label_keys("org.example.Draw", Some("org.example.Draw"), None),
            same("org.example.draw")
        );
        assert_eq!(
            label_keys("firefox-esr", Some("firefox-esr"), Some("Firefox-ESR")),
            same("firefox-esr")
        );
        assert_eq!(
            label_keys("org.gnome", Some("gnome"), None),
            same("org.gnome")
        );
    }

    fn request(value: Value, loaded: bool, shipped: bool, user: Option<bool>) -> Request {
        let shipped_path = "/usr/share/regolith/i3/config.d/40_next-workspace".to_owned();
        let user_path = "/home/user/.config/regolith3/i3/config.d/40_next-workspace".to_owned();
        let partials = Partials {
            loaded: vec![(
                if user.is_some() {
                    user_path.clone()
                } else {
                    shipped_path.clone()
                },
                loaded,
            )],
            shipped: vec![(shipped_path, shipped)],
            user: user.map(|marked| (user_path, marked)),
        };
        Request {
            session: Session::I3,
            value,
            partials,
            option_childe: Childe::Marked,
            xrdb: true,
            starts: Vec::new(),
        }
    }

    fn kind(request: &Request) -> Option<Unshown> {
        request.unshown().map(|(kind, _, _)| kind)
    }

    #[test]
    fn unshown_kinds_come_in_their_fixed_order() {
        // Neither partial carries the marker: no-marker for any value
        // other than off, before every later kind.
        let mut old = request(Value::Neither, false, false, None);
        old.option_childe = Childe::Unmarked;
        old.xrdb = false;
        old.starts = vec![(CHILDE.to_owned(), Childe::Unmarked)];
        assert_eq!(kind(&old), Some(Unshown::NoMarker));
        old.value = Value::Off;
        assert_eq!(kind(&old), Some(Unshown::OldChilde));

        // A marked partial, in force or shipped, makes an odd value bad.
        let replaced = request(Value::Neither, false, true, Some(false));
        assert_eq!(kind(&replaced), Some(Unshown::BadValue));
        let user_marked = request(Value::Neither, true, false, Some(true));
        assert_eq!(kind(&user_marked), Some(Unshown::BadValue));

        // An unmarked user partial in force where the shipped one reads it.
        let mut replaced = request(Value::On, false, true, Some(false));
        replaced.xrdb = false;
        assert_eq!(kind(&replaced), Some(Unshown::ReplacedPartial));
        assert!(!replaced.active());
        let marked_override = request(Value::On, true, false, Some(true));
        assert_eq!(kind(&marked_override), None);
        assert!(marked_override.option_active());

        // The childe test, then xrdb.
        let mut childe = request(Value::On, true, true, None);
        childe.option_childe = Childe::Unmarked;
        childe.xrdb = false;
        assert_eq!(childe.unshown().map(|k| k.2), Some(Route::Option));
        assert_eq!(kind(&childe), Some(Unshown::OldChilde));
        childe.option_childe = Childe::Marked;
        assert_eq!(kind(&childe), Some(Unshown::NoXrdb));
        assert!(!childe.active());

        // A missing childe is never reported.
        childe.option_childe = Childe::Missing;
        assert_eq!(kind(&childe), None);
        let mut user = request(Value::Off, true, true, None);
        user.starts = vec![("/opt/bin/childe".to_owned(), Childe::Missing)];
        user.xrdb = false;
        assert_eq!(kind(&user), None);
        user.starts = vec![("/opt/bin/childe".to_owned(), Childe::Marked)];
        assert_eq!(
            user.unshown().map(|k| (k.0, k.2)),
            Some((Unshown::NoXrdb, Route::User))
        );
        assert!(user.active());
    }

    #[test]
    fn the_partial_in_force_follows_the_selection() {
        use doctor_core::wm::World;

        let tree = TempTree::new();
        tree.file(
            "/var/lib/dpkg/status",
            "Package: regolith-session-sway\nStatus: install ok installed\nArchitecture: all\nVersion: 1\n\n",
        )
        .file(
            "/etc/regolith/sway/config",
            "include \"$(/usr/bin/regolith-wm-partials sway)\"\n",
        )
        .file(
            "/usr/share/regolith/sway/config.d/40_childe",
            "set_from_resource $wm.workspace.app_names wm.workspace.app_names no\n",
        );
        let fs = RootFs::new(tree.root()).unwrap();
        let partials = |fs: &RootFs| {
            let world = World::read(fs, Some("/home/user"));
            Partials::of(fs, &world.config(fs, Session::Sway))
        };
        let shipped = partials(&fs);
        assert!(shipped.loaded_marked() && shipped.shipped_marked());
        assert_eq!(shipped.user, None);

        let user = "/home/user/.config/regolith3/sway/config.d/40_childe";
        tree.file(user, "bindsym $mod+grave exec childe\n");
        let copy = partials(&fs);
        assert!(!copy.loaded_marked() && copy.shipped_marked());
        assert_eq!(copy.user, Some((user.to_owned(), false)));

        tree.file(user, "");
        let empty = partials(&fs);
        assert_eq!(empty.user, Some((user.to_owned(), false)));
        assert!(empty.shipped_marked());
    }
}
