//! Checks for starts that do not go through a display-manager session entry.

pub(crate) mod console;
mod model;
mod shell;

use std::collections::BTreeSet;

use doctor_core::fix::Proposal;
use doctor_core::os_release;
use doctor_core::registry::CheckRun;
use doctor_core::session::{X11Startup, join, settings};
use doctor_core::{
    Area, Check, CheckError, CheckId, CheckInfo, Context, Evidence, FileKind, Finding, FixClass,
    Judged, Session, Severity,
};

use self::console::Line;
use self::model::{Model, Route};
use self::shell::{Kind, Start, spec};
use crate::power::units;

const BOTH: &[Session] = &[Session::I3, Session::Sway];

struct StartCheck {
    number: u16,
    title: &'static str,
    sessions: &'static [Session],
    evaluate: fn(&Model) -> Result<Vec<Finding>, CheckError>,
}

impl Check for StartCheck {
    fn info(&self) -> CheckInfo {
        CheckInfo {
            id: CheckId::new(Area::Start, self.number),
            title: self.title,
            sessions: self.sessions,
            fix_class: FixClass::ReportOnly,
        }
    }

    fn run(&self, cx: &Context) -> Result<Vec<Finding>, CheckError> {
        Ok(self.judge_in(cx, &mut CheckRun::default())?.findings)
    }

    /// The start-path model is read once per report and shared by the
    /// selected START checks.
    fn judge_in(&self, cx: &Context, run: &mut CheckRun) -> Result<Judged, CheckError> {
        let model = run.model(|| Model::read(cx).map_err(CheckError::from))?;
        Ok(Judged {
            findings: (self.evaluate)(model)?,
            unjudged: Vec::new(),
        })
    }

    fn fixes(&self, cx: &Context) -> Result<Vec<Proposal>, CheckError> {
        self.fixes_in(cx, &mut CheckRun::default())
    }

    /// Every finding is left to the user; the model is shared within the plan.
    fn fixes_in(&self, cx: &Context, run: &mut CheckRun) -> Result<Vec<Proposal>, CheckError> {
        Ok(self
            .judge_in(cx, run)?
            .findings
            .into_iter()
            .map(Proposal::manual)
            .collect())
    }
}

pub(super) fn checks() -> Vec<Box<dyn Check>> {
    [
        (
            1,
            "A start file runs a removed launcher or a plain window manager",
            BOTH,
            unsafe_start as _,
        ),
        (
            2,
            "A start file calls gnome-session directly",
            BOTH,
            direct_session as _,
        ),
        (
            3,
            "A Wayland session on a machine that only runs an X server",
            &[Session::Sway][..],
            remote_session as _,
        ),
        (4, "A console-only start", BOTH, console_only as _),
        (
            5,
            "xrdp opens another desktop",
            &[Session::I3][..],
            xrdp_default as _,
        ),
        (
            6,
            "A console start that never brings its session up",
            BOTH,
            console_failure as _,
        ),
    ]
    .into_iter()
    .map(|(number, title, sessions, evaluate)| {
        Box::new(StartCheck {
            number,
            title,
            sessions,
            evaluate,
        }) as Box<dyn Check>
    })
    .collect()
}

fn finding(
    number: u16,
    severity: Severity,
    tags: &[Session],
    message: String,
    evidence: impl IntoIterator<Item = Evidence>,
    fix: String,
) -> Finding {
    let mut finding = Finding::new(CheckId::new(Area::Start, number), severity, message)
        .with_sessions(tags)
        .with_fix(FixClass::ReportOnly, fix);
    finding.evidence.extend(evidence);
    finding
}

fn replacement(tags: &[Session]) -> String {
    tags.iter()
        .map(|&tag| format!("exec {}", spec(tag).launcher))
        .collect::<Vec<_>>()
        .join(" or ")
}

fn by_file(model: &Model) -> impl Iterator<Item = (&Start, &Route)> {
    let mut seen = BTreeSet::new();
    model.starts().filter_map(move |route| {
        let start = route.start.as_ref()?;
        let key = start
            .source
            .as_ref()
            .and_then(|source| source.path.as_deref())
            .unwrap_or(&start.program);
        seen.insert(key).then_some((start, route))
    })
}

fn wm_start(model: &Model, start: &Start, wm: Session) -> Result<String, CheckError> {
    Ok(match start.configuration(&model.inputs, wm)? {
        Some(config) => format!(
            "{} reads {config} and bypasses the Regolith session setup",
            start.program
        ),
        None => format!(
            "{} has no configuration file and cannot start",
            start.program
        ),
    })
}

fn unsafe_start(model: &Model) -> Result<Vec<Finding>, CheckError> {
    let mut findings = Vec::new();
    for (start, route) in by_file(model) {
        let tags = model.tags(start.kind);
        if tags.is_empty() {
            continue;
        }
        let fix = replacement(&tags);
        let (severity, message) = match start.kind {
            Kind::Removed(_) => (
                Severity::Error,
                format!(
                    "{} is a removed launcher or an invalid invocation of the legacy launcher. Use {fix}.",
                    start.program
                ),
            ),
            Kind::Wm(wm) => (
                Severity::Warning,
                format!("{}. Use {fix}.", wm_start(model, start, wm)?),
            ),
            _ => continue,
        };
        findings.push(finding(
            1,
            severity,
            &tags,
            message,
            route.evidence(),
            format!("Replace the start line with {fix}."),
        ));
    }
    Ok(findings)
}

fn scoped_contents(model: &Model, session: Session) -> Result<Option<Vec<String>>, CheckError> {
    let dir = spec(session).xdg_dir;
    if model.inputs.fs.kind(dir)? != FileKind::Dir {
        return Ok(None);
    }
    let mut contents = Vec::new();
    let mask = join(dir, "autostart/picom.desktop");
    if model.inputs.fs.kind(&mask)? == FileKind::File {
        contents.push(mask);
    }
    if session == Session::I3 {
        let gtk = join(dir, "gtk-3.0/settings.ini");
        if model.inputs.fs.kind(&gtk)? == FileKind::File {
            contents.push(gtk);
        }
        let admin = settings::settings_dir(dir);
        if model.inputs.fs.kind(&admin)? == FileKind::Dir {
            contents.push(admin);
        }
    }
    Ok(Some(contents))
}

fn direct_session(model: &Model) -> Result<Vec<Finding>, CheckError> {
    let mut findings = Vec::new();
    for (start, route) in by_file(model) {
        let Kind::Direct { session, builtin } = start.kind else {
            continue;
        };
        let assigned = start.env.get("XDG_CURRENT_DESKTOP");
        let spec = spec(session);
        let fix = format!("Use exec {}.", spec.launcher);
        let issue = |severity, message, evidence| {
            finding(
                2,
                severity,
                &[session],
                format!("{message} {fix}"),
                evidence,
                fix.clone(),
            )
        };
        let unsupported = model
            .markers
            .gnome
            .as_ref()
            .filter(|marker| builtin && !marker.builtin);
        if let Some(marker) = unsupported {
            let mut evidence = route.evidence();
            evidence.push(Evidence::file(marker.path));
            findings.push(issue(
                Severity::Error,
                format!(
                    "{} passes --builtin, which {} does not support.",
                    start.program, marker.path
                ),
                evidence,
            ));
        }
        if !start.env.dirs().iter().any(|dir| dir == spec.xdg_dir) {
            if let Some(contents) = scoped_contents(model, session)? {
                let suffix = if contents.is_empty() {
                    String::new()
                } else {
                    format!(" It contains {}.", contents.join(", "))
                };
                findings.push(issue(
                    Severity::Warning,
                    format!(
                        "The direct {} start omits {} from XDG_CONFIG_DIRS.{suffix}",
                        start.program, spec.xdg_dir
                    ),
                    route.evidence(),
                ));
            }
        }
        if let Some(assigned) = assigned.filter(|value| *value != spec.default_desktops.join(":")) {
            findings.push(issue(
                Severity::Info,
                format!(
                    "The direct {} start sets XDG_CURRENT_DESKTOP to {assigned:?}, rather than {}.",
                    start.program,
                    spec.default_desktops.join(":")
                ),
                route.evidence(),
            ));
        }
    }
    Ok(findings)
}

fn remote_session(model: &Model) -> Result<Vec<Finding>, CheckError> {
    let x11 = spec(Session::I3).launcher;
    let mut failures = Vec::new();
    let mut seen = BTreeSet::new();
    for route in [&model.xrdp, &model.vnc] {
        if let Some(start) = route.start.as_ref().filter(|start| start.kind.wayland()) {
            let evidence = route.evidence();
            if !seen.insert(evidence.first().and_then(|source| source.path.clone())) {
                continue;
            }
            failures.push(finding(3, Severity::Error, &[Session::Sway],
                format!("{} starts a Wayland session on an X-only remote path. Use {x11} for X11 or wayvnc for remote sway.", start.program),
                evidence, format!("Use exec {x11}, or connect to sway with wayvnc.")));
        }
    }
    if let Some(config) = &model.configured_vnc {
        let target = &config.target;
        let outcome = target.outcome().unwrap_or("no program");
        let program = target
            .start
            .as_ref()
            .map(|start| start.program.as_str())
            .filter(|program| *program != outcome)
            .map_or_else(String::new, |program| format!(" ({program})"));
        let x11_winner = target.start.as_ref().is_some_and(|start| {
            matches!(
                start.kind,
                Kind::Launcher(Session::I3) | Kind::Classic(Session::I3)
            )
        });
        let location = config.source.path.as_deref().unwrap_or("TigerVNC config");
        let line = config.source.line.unwrap_or_default();
        let severity = if x11_winner {
            Severity::Info
        } else {
            Severity::Error
        };
        // The `session=` line comes first, then what the target reached.
        let evidence = std::iter::once(config.source.clone()).chain(
            target
                .evidence()
                .into_iter()
                .filter(|evidence| *evidence != config.source),
        );
        failures.push(finding(3, severity, &[Session::Sway],
            format!("TigerVNC session={} at {location}:{line} has no X session entry. The resulting start is {outcome}{program}. Use {x11} for X11 or wayvnc for remote sway.", config.name),
            evidence, format!("Select the regolith-x11 session to use {x11}.")));
    }
    Ok(failures)
}

fn xrdp_default(model: &Model) -> Result<Vec<Finding>, CheckError> {
    let route = &model.xrdp;
    let Some(stock) = model.stock_xrdp.as_ref().filter(|_| !route.user) else {
        return Ok(Vec::new());
    };
    if route
        .start
        .as_ref()
        .is_some_and(|start| start.kind.regolith_launcher())
    {
        return Ok(Vec::new());
    }
    let Some(target) = route.outcome() else {
        return Ok(Vec::new());
    };
    let line = format!("exec {}", spec(Session::I3).launcher);
    let fix = if route.user_xsession_disabled {
        format!("Put {line} in an executable ~/startwm.sh.")
    } else if model.inputs.x11_family == Some(X11Startup::Xinit) {
        format!("Put {line} in an executable ~/.xsession or ~/startwm.sh.")
    } else {
        format!("Put {line} in ~/.xsession or in an executable ~/startwm.sh.")
    };
    Ok(vec![finding(
        5,
        Severity::Warning,
        &[Session::I3],
        format!("The stock xrdp start reaches {target}. {fix}"),
        std::iter::once(stock.clone()).chain(route.trace.iter().cloned()),
        fix,
    )])
}

/// The leader's string from gnome-session 50 on: a start with session type
/// `tty` becomes a Wayland session.
const TTY_MARKER: &[u8] = b"Launched from the TTY. Launching a Wayland session";

/// The string of gnome-session 46 to 48: when the session target cannot
/// start, the session manager runs its own startup instead.
const FALLBACK_MARKER: &[u8] = b"Falling back to non-systemd startup procedure";

/// The session leader.
const LEADER: &str = "/usr/bin/gnome-session";

/// The session manager of gnome-session 48 and earlier.
const LEADER_BINARY: &str = "/usr/libexec/gnome-session-binary";

/// The file whose `VERSION_CODENAME` the launchers source.
const OS_RELEASE: &str = "/etc/os-release";

/// What the installed gnome-session does with a session type of `tty`,
/// decided by its bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Leader {
    /// The type becomes `wayland`.
    Wayland,
    /// The session manager falls back to its own startup.
    Fallback,
    /// The leader asks for `gnome-session-tty@<session>.target` and aborts.
    Aborts,
    /// No gnome-session that decides it.
    Unknown,
}

fn contains(bytes: &[u8], marker: &[u8]) -> bool {
    bytes.windows(marker.len()).any(|window| window == marker)
}

fn leader(model: &Model) -> Result<Leader, CheckError> {
    let fs = &model.inputs.fs;
    let program = fs.read(LEADER)?;
    if program
        .as_deref()
        .is_some_and(|bytes| contains(bytes, TTY_MARKER))
    {
        return Ok(Leader::Wayland);
    }
    if fs
        .read(LEADER_BINARY)?
        .is_some_and(|bytes| contains(&bytes, FALLBACK_MARKER))
    {
        return Ok(Leader::Fallback);
    }
    Ok(if program.is_some() {
        Leader::Aborts
    } else {
        Leader::Unknown
    })
}

/// The last `VERSION_CODENAME` of `/etc/os-release` and its line.
fn codename(model: &Model) -> Result<Option<(String, u32)>, CheckError> {
    let Some(text) = model.inputs.fs.read_to_string(OS_RELEASE)? else {
        return Ok(None);
    };
    Ok(text
        .lines()
        .enumerate()
        .filter_map(|(index, line)| {
            os_release::parse_line(line)
                .filter(|(key, _)| *key == "VERSION_CODENAME")
                .map(|(_, value)| (value, index as u32 + 1))
        })
        .last())
}

/// A console start: a line that may run a launcher or gnome-session, whether
/// an X server runs under it, and the login lines that lead to it.
struct ConsoleStart<'a> {
    start: &'a Start,
    under_x: bool,
    via: Vec<Evidence>,
}

/// The console starts of the root: the console-only lines themselves (a),
/// the start file at the end of the startx route while the route exists
/// (b), and the clients the console-only `startx`/`xinit` lines name (c).
fn console_starts(model: &Model) -> Vec<ConsoleStart<'_>> {
    let console = &model.console;
    let mut starts = Vec::new();
    for line in &console.lines {
        match &line.startx {
            None => starts.push(ConsoleStart {
                start: &line.start,
                under_x: false,
                via: Vec::new(),
            }),
            Some(Some(client)) if console.xinit => starts.push(ConsoleStart {
                start: client,
                under_x: true,
                via: Vec::new(),
            }),
            Some(_) => {}
        }
    }
    if let Some(start) = model.startx.start.as_ref().filter(|_| console.xinit) {
        starts.push(ConsoleStart {
            start,
            under_x: true,
            via: console
                .lines
                .iter()
                .filter(|line| matches!(line.startx, Some(None)))
                .map(Line::source)
                .collect(),
        });
    }
    starts
}

/// START-006's findings, with every login line they cover.
fn console_errors(model: &Model) -> Result<(Vec<Finding>, Vec<Evidence>), CheckError> {
    let fs = &model.inputs.fs;
    let leader = leader(model)?;
    let codename = codename(model)?;
    let mut findings: Vec<Finding> = Vec::new();
    let mut covered = Vec::new();
    for console in console_starts(model) {
        let start = console.start;
        let (session, launcher) = match start.kind {
            Kind::Launcher(session) => (session, true),
            Kind::Direct {
                session,
                builtin: false,
            } => (session, false),
            _ => continue,
        };
        // An X11 start is judged only under an X server.
        if session == Session::I3 && !console.under_x {
            continue;
        }
        let Some(source) = start.source.clone() else {
            continue;
        };
        let (value, name) = match session {
            Session::Sway => ("wayland", spec(session).name),
            _ => ("x11", spec(Session::I3).name),
        };
        let path = spec(session).launcher;
        if launcher {
            let marker = format!("export XDG_SESSION_TYPE={value}");
            if fs
                .read_to_string(path)?
                .is_some_and(|text| text.lines().any(|line| line.trim() == marker))
            {
                continue;
            }
            // Only there does the launcher pass --builtin.
            if codename
                .as_ref()
                .is_some_and(|(codename, _)| matches!(codename.as_str(), "jammy" | "bookworm"))
            {
                continue;
            }
        }
        if start
            .env
            .assignments("XDG_SESSION_TYPE")
            .any(|(assigned, _)| assigned == Some(value))
        {
            continue;
        }
        let outcome = match leader {
            Leader::Wayland if session == Session::I3 => format!(
                "The session type stays tty, so {LEADER} rewrites it to wayland and starts gnome-session@{name}.target, whose regolith-x11.service its ConditionEnvironment=XDG_SESSION_TYPE=x11 skips: GNOME Flashback comes up without i3."
            ),
            Leader::Aborts => format!(
                "The session type stays tty, so {LEADER} requests gnome-session-tty@{name}.target, which nothing provides, and aborts: the session never comes up."
            ),
            _ => continue,
        };
        covered.push(source.clone());
        covered.extend(console.via.iter().cloned());
        if let Some(existing) = findings
            .iter_mut()
            .find(|finding| finding.evidence.first() == Some(&source))
        {
            for via in console.via {
                if !existing.evidence.contains(&via) {
                    existing.evidence.push(via);
                }
            }
            continue;
        }
        let location = format!(
            "{}:{}",
            source.path.as_deref().unwrap_or_default(),
            source.line.unwrap_or_default()
        );
        let setter = if launcher {
            format!("neither {path} nor the lines above it set XDG_SESSION_TYPE={value}")
        } else {
            format!("a direct gnome-session call with no XDG_SESSION_TYPE={value} above it")
        };
        let mut evidence = vec![source];
        evidence.extend(console.via);
        if launcher {
            evidence.push(Evidence::file(path));
        }
        if let Some((_, line)) = &codename {
            evidence.push(Evidence::file(OS_RELEASE).at_line(*line));
        }
        if let Some((_, line)) = start.env.assignments("XDG_SESSION_TYPE").last() {
            evidence.extend(start.source.iter().map(|source| {
                Evidence::file(source.path.clone().unwrap_or_default()).at_line(line)
            }));
        }
        evidence.push(Evidence::file(LEADER));
        if leader == Leader::Wayland {
            if let Some(condition) = units::environment_condition(
                fs,
                model.inputs.home.as_deref(),
                "regolith-x11.service",
                "XDG_SESSION_TYPE=x11",
            )? {
                evidence.push(Evidence::file(condition.path).at_line(condition.line));
            }
        }
        findings.push(finding(
            6,
            Severity::Error,
            &[session],
            format!(
                "{} at {location} starts the {name} session from a text console, and {setter}. {outcome}",
                start.program
            ),
            evidence,
            format!(
                "Put export XDG_SESSION_TYPE={value} above the line, or start the session from the display manager."
            ),
        ));
    }
    Ok((findings, covered))
}

fn console_failure(model: &Model) -> Result<Vec<Finding>, CheckError> {
    Ok(console_errors(model)?.0)
}

/// The sentence added for an X11 start no X server runs under.
const NO_X_SERVER: &str = " Nothing on the console path starts an X server for it.";

/// What a start runs, in START-001's classes.
fn describe(model: &Model, start: &Start, under_x: bool) -> Result<String, CheckError> {
    let x11 = !under_x;
    Ok(match start.kind {
        Kind::Wm(wm) => {
            let mut text = format!("On the console path {}.", wm_start(model, start, wm)?);
            if wm == Session::I3 && x11 {
                text.push_str(NO_X_SERVER);
            }
            text
        }
        Kind::Launcher(session) => format!(
            "{} is the supported {} launcher.{}",
            start.program,
            if session == Session::I3 {
                "X11"
            } else {
                "Wayland"
            },
            if session == Session::I3 && x11 {
                NO_X_SERVER
            } else {
                ""
            }
        ),
        Kind::Direct { session, .. } => format!(
            "{} is a direct gnome-session call for the {} session.{}",
            start.program,
            spec(session).name,
            if session == Session::I3 && x11 {
                NO_X_SERVER
            } else {
                ""
            }
        ),
        Kind::Classic(session) => format!(
            "{} is the classic launcher {} for the {} session.",
            start.program,
            shell::CLASSIC,
            spec(session).name
        ),
        _ => format!("{} starts there.", start.program),
    })
}

/// What a removed launcher is, with its replacement.
fn removed(start: &Start, tags: &[Session]) -> String {
    format!(
        "{} is a removed launcher or an invalid invocation of the legacy launcher; its replacement is {}.",
        start.program,
        replacement(tags)
    )
}

/// What a console-only `startx` or `xinit` line leads to.
fn startx_route(
    model: &Model,
    line: &Line,
    client: Option<&Start>,
    evidence: &mut Vec<Evidence>,
) -> Result<String, CheckError> {
    let name = line.startx_name();
    if !model.console.xinit {
        return Ok(format!(
            "It invokes {name}, but no xinit package is installed, so there is no startx route to follow."
        ));
    }
    let what = |start: &Start| -> Result<String, CheckError> {
        if matches!(start.kind, Kind::Removed(_)) {
            Ok(removed(start, &model.tags(start.kind)))
        } else {
            describe(model, start, true)
        }
    };
    if let Some(client) = client {
        return Ok(format!(
            "{name} runs the client {} in place of the start file. {}",
            client.program,
            what(client)?
        ));
    }
    let route = &model.startx;
    for item in route.evidence() {
        if !evidence.contains(&item) {
            evidence.push(item);
        }
    }
    Ok(match &route.start {
        Some(start) => {
            // A start with no file of its own is the system Xclients' choice.
            let file = match start.source.as_ref().and_then(|source| source.path.clone()) {
                Some(path) => path,
                None => {
                    let xclients = Evidence::file(model::XCLIENTS);
                    if !evidence.contains(&xclients) {
                        evidence.push(xclients);
                    }
                    model::XCLIENTS.to_owned()
                }
            };
            format!(
                "The console path takes the startx route to {file}, which runs {}. {}",
                start.program,
                what(start)?
            )
        }
        None => format!(
            "The console path takes the startx route, which reaches {}.",
            route.outcome().unwrap_or("no start")
        ),
    })
}

fn console_only(model: &Model) -> Result<Vec<Finding>, CheckError> {
    let (_, covered) = console_errors(model)?;
    let mut findings = Vec::new();
    for line in &model.console.lines {
        let source = line.source();
        if covered.contains(&source) {
            continue;
        }
        let tags = line
            .session()
            .map_or_else(|| model.tags(line.start.kind), |session| vec![session]);
        if tags.is_empty() {
            continue;
        }
        let path = source.path.clone().unwrap_or_default();
        let mut evidence = vec![source.clone()];
        if let Some(condition) = line
            .condition
            .filter(|&condition| Some(condition) != source.line)
        {
            evidence.push(Evidence::file(&path).at_line(condition));
        }
        let description = match &line.startx {
            Some(client) => startx_route(model, line, client.as_ref(), &mut evidence)?,
            None if matches!(line.start.kind, Kind::Removed(_)) => removed(&line.start, &tags),
            None => describe(model, &line.start, false)?,
        };
        findings.push(finding(
            4,
            Severity::Info,
            &tags,
            format!(
                "{} at {path}:{} runs only from a text console: its guard is false in every display-manager session that reads the file. {description}",
                line.start.program,
                source.line.unwrap_or_default()
            ),
            evidence,
            format!(
                "Keep the line for console logins; the regular Regolith session starts from the display manager or with {}.",
                replacement(&tags)
            ),
        ));
    }
    Ok(findings)
}

#[cfg(test)]
mod tests;
