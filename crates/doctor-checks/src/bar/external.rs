//! BAR-012..015: third-party bars a session starts itself, judged from
//! the start records of [`doctor_core::external_bar`].
//!
//! - BAR-012: a bar next to the shipped `bar {}` block, or the same bar
//!   started twice.
//! - BAR-013: a bar the session cannot host (a Wayland-only bar in i3, an
//!   X11 bar in sway, which has no dock).
//! - BAR-014: a bar whose configuration cannot be loaded.
//! - BAR-015: modules written for another compositor, and a polybar tray
//!   the shipped i3 bar holds.

use std::collections::BTreeMap;

use doctor_core::external_bar::polybar::{self, Ini, NoBar};
use doctor_core::external_bar::waybar;
use doctor_core::external_bar::{
    Class, Command, Kind, Launch, Place, Source, Start, class, readable_text,
};
use doctor_core::fix::Proposal;
use doctor_core::session::autostart;
use doctor_core::wm::xwayland::{Mode, Xwayland};
use doctor_core::wm::{ExecKind, Model, Role};
use doctor_core::{CheckError, Evidence, FixClass, RootFs, Session, Severity};

use super::{BarCompatibility, BarComponents, BarDuplicates, BarLoad};
use crate::desktop::{Desktop, at, finding};
use crate::session::duplicate_autostart::graphical_units;

/// The i3 bar's tray resource and its default in the shipped partial.
const TRAY_RESOURCE: &str = "wm.bar.trayoutput";
const TRAY_DEFAULT: &str = "primary";

/// What one session starts.
struct SessionBars {
    session: Session,
    starts: Vec<Start>,
    /// sway with XWayland disabled.
    xwayland_off: bool,
    /// The shipped `bar {}` block: file and line.
    shipped_bar: Option<(String, u32)>,
    /// How the root configuration picks partials.
    model: Option<Model>,
    config_home: Option<String>,
}

impl SessionBars {
    /// Whether a start's bar can run in the session.
    fn can_run(&self, start: &Start) -> bool {
        match class(start.bar) {
            Class::Wayland => self.session == Session::Sway,
            Class::X11 => self.session == Session::I3 || !self.xwayland_off,
            Class::Both | Class::Unknown => true,
        }
    }

    fn sessions(&self) -> &'static [Session] {
        match self.session {
            Session::Sway => &[Session::Sway],
            _ => &[Session::I3],
        }
    }
}

fn name(session: Session) -> &'static str {
    match session {
        Session::Sway => "sway",
        _ => "i3",
    }
}

fn evidence(place: &Place) -> Evidence {
    at(&place.path, place.line, place.note.clone())
}

/// The evidence of start records, the kind word on the first.
fn origins<'a>(kind: &str, starts: impl IntoIterator<Item = &'a Start>) -> Vec<Evidence> {
    let mut out = vec![Evidence::default().with_note(kind)];
    for start in starts {
        for place in start.places() {
            let item = evidence(&place);
            if !out.contains(&item) {
                out.push(item);
            }
        }
    }
    out
}

/// The user units enabled for `graphical-session.target`, skipping masked
/// units and units with an `ExecCondition=` line.
fn unit_sources(
    fs: &RootFs,
    home: Option<&str>,
    search: Option<Vec<String>>,
) -> Result<Vec<Source>, CheckError> {
    Ok(graphical_units(fs, home)?
        .into_iter()
        .map(|unit| Source {
            kind: Kind::Unit,
            command: Command::Words(unit.exec.words),
            origin: vec![
                Place {
                    path: unit.link,
                    line: None,
                    note: format!("{} is enabled for graphical-session.target", unit.name),
                },
                Place {
                    path: unit.path,
                    line: Some(unit.exec.line),
                    note: "ExecStart".to_owned(),
                },
            ],
            search: search.clone(),
        })
        .collect())
}

/// Every session's start records.
fn session_bars(desktop: &mut Desktop<'_>) -> Result<Vec<SessionBars>, CheckError> {
    if !desktop.installed(Session::I3) && !desktop.installed(Session::Sway) {
        return Ok(Vec::new());
    }
    let world = crate::session::World::read(desktop.cx)?;
    let fs = &world.inputs.fs;
    let home = world.inputs.home.as_deref();
    let launch = Launch { fs, home };
    let mut out = Vec::new();
    for session in [Session::I3, Session::Sway] {
        if !desktop.installed(session) {
            continue;
        }
        let Some(model) = world.models.iter().find(|m| m.spec.session == session) else {
            continue;
        };
        let config = desktop.wm_config(session);
        if !config.installed {
            continue;
        }
        let mut sources = Vec::new();
        for exec in &config.execs {
            sources.push(Source {
                kind: match exec.kind {
                    ExecKind::Exec => Kind::Exec,
                    ExecKind::ExecAlways => Kind::ExecAlways,
                },
                command: Command::Line(exec.command.clone()),
                origin: vec![Place {
                    path: exec.origin.path.clone(),
                    line: Some(exec.origin.line),
                    note: "the exec line".to_owned(),
                }],
                search: model.wm_path(),
            });
        }
        for item in autostart::evaluate(&world.inputs, model)? {
            let Some(entry) = item.winner.as_ref().filter(|_| item.started()) else {
                continue;
            };
            let Some(exec) = entry.keys.string("Exec") else {
                continue;
            };
            sources.push(Source {
                kind: Kind::Autostart,
                command: Command::One(exec),
                origin: vec![Place {
                    path: entry.path.clone(),
                    line: None,
                    note: "the autostart entry".to_owned(),
                }],
                search: model.session_path(),
            });
        }
        sources.extend(unit_sources(fs, home, model.session_path())?);
        let mut starts = Vec::new();
        for source in &sources {
            starts.extend(launch.starts(source)?);
        }
        let config_home = model.config_home(&world.inputs);
        let mut accepted = Vec::new();
        for start in starts {
            if start.bar == "polybar" {
                let args = polybar::arguments(&start.args);
                if args.refused {
                    continue;
                }
                let missing_base = match polybar::locate(fs, &args, config_home.as_deref(), home)? {
                    polybar::Located::Found(path) => readable_text(fs, &path)?
                        .is_some_and(|text| Ini::parse(&path, &text).has_missing_base()),
                    _ => false,
                };
                if missing_base {
                    continue;
                }
            }
            accepted.push(start);
        }
        let shipped_bar = config
            .bars
            .iter()
            .find(|bar| config.files[bar.file].kind == Role::Shipped)
            .map(|bar| (bar.origin.path.clone(), bar.origin.line));
        out.push(SessionBars {
            session,
            starts: accepted,
            xwayland_off: session == Session::Sway
                && Xwayland::read(&config).mode == Mode::Disabled,
            shipped_bar,
            model: config.model,
            config_home,
        });
    }
    Ok(out)
}

fn report(
    id: doctor_core::CheckId,
    severity: Severity,
    bars: &SessionBars,
    message: String,
    evidence: Vec<Evidence>,
    advice: impl Into<String>,
) -> Proposal {
    Proposal::manual(finding(
        id,
        severity,
        FixClass::ReportOnly,
        bars.sessions(),
        message,
        evidence,
        advice,
    ))
}

/// BAR-012.
pub(super) fn evaluate_duplicates(desktop: &mut Desktop<'_>) -> Result<Vec<Proposal>, CheckError> {
    let mut out = Vec::new();
    for bars in session_bars(desktop)? {
        let session = name(bars.session);
        let mut by_bar: BTreeMap<&str, Vec<&Start>> = BTreeMap::new();
        for start in &bars.starts {
            if bars.xwayland_off && class(start.bar) == Class::X11 {
                continue;
            }
            by_bar.entry(start.bar).or_default().push(start);
        }
        for (bar, starts) in &by_bar {
            let shipped = bars
                .shipped_bar
                .as_ref()
                .filter(|_| bars.can_run(starts[0]));
            if let Some((path, line)) = shipped {
                let mut evidence = origins("beside-shipped", starts.iter().copied());
                evidence.push(at(path, Some(*line), "the shipped bar block"));
                let advice = match bars.model {
                    Some(Model::Replacement) => format!(
                        "Replace the shipped bar partial with a user partial of the same name that has no bar {{}} block (an empty file or a link to /dev/null), so that only {bar} draws."
                    ),
                    _ => format!(
                        "Remove the shipped bar package; the package checks accept {bar} as the bar provider."
                    ),
                };
                out.push(report(
                    BarDuplicates::ID,
                    Severity::Warning,
                    &bars,
                    format!(
                        "The {session} session starts {bar} while its configuration still loads the shipped bar block, so two bars are drawn"
                    ),
                    evidence,
                    advice,
                ));
            }
            let stacked = (starts.len() >= 2 && !starts.iter().all(|start| start.self_replacing))
                || starts
                    .iter()
                    .any(|s| s.kind == Kind::ExecAlways && !s.self_replacing);
            if stacked {
                let reload = if starts.len() < 2 {
                    " from an exec_always line that does not stop it first, so every reload adds another copy"
                } else {
                    " more than once without stopping the running copy"
                };
                out.push(report(
                    BarDuplicates::ID,
                    Severity::Warning,
                    &bars,
                    format!("The {session} session starts {bar}{reload}"),
                    origins("stacked", starts.iter().copied()),
                    format!(
                        "Start {bar} from one place, or stop the running copy first (killall -q {bar})."
                    ),
                ));
            }
        }
    }
    Ok(out)
}

/// The `override-redirect` (or `dock`) line that makes a polybar bar
/// unmanaged, read from the configuration the start would load.
fn override_redirect(
    fs: &RootFs,
    bars: &SessionBars,
    home: Option<&str>,
    start: &Start,
) -> Result<Option<(String, polybar::Key)>, CheckError> {
    let args = polybar::arguments(&start.args);
    let polybar::Located::Found(path) =
        polybar::locate(fs, &args, bars.config_home.as_deref(), home)?
    else {
        return Ok(None);
    };
    let Some(text) = readable_text(fs, &path)? else {
        return Ok(None);
    };
    let ini = Ini::parse(&path, &text);
    let Ok(bar) = ini.pick(args.name.as_deref()) else {
        return Ok(None);
    };
    let section = format!("bar/{bar}");
    Ok(["override-redirect", "dock"]
        .iter()
        .filter_map(|key| ini.key(&section, key))
        .find(|key| polybar::truthy(&key.value))
        .map(|key| (path, key)))
}

/// BAR-013.
pub(super) fn evaluate_compatibility(
    desktop: &mut Desktop<'_>,
) -> Result<Vec<Proposal>, CheckError> {
    let fs = &desktop.cx.fs;
    let home = desktop.home.clone();
    let mut out = Vec::new();
    for bars in session_bars(desktop)? {
        let session = name(bars.session);
        for start in &bars.starts {
            let bar = start.bar;
            match (bars.session, class(bar)) {
                (Session::I3, Class::Wayland) => out.push(report(
                    BarCompatibility::ID,
                    Severity::Error,
                    &bars,
                    format!(
                        "The {session} session starts {bar}, which runs only under Wayland and refuses to start on X11, so this setup has no bar"
                    ),
                    origins("wayland-only", [start]),
                    format!("Start {bar} from the sway session only, and give i3 an X11 bar."),
                )),
                (Session::Sway, Class::X11) if !bars.xwayland_off => {
                    let mut evidence = origins("no-dock", [start]);
                    let effect = if bar == "polybar" {
                        match override_redirect(fs, &bars, home.as_deref(), start)? {
                            Some((path, key)) => {
                                evidence.push(at(
                                    &path,
                                    Some(key.line),
                                    format!("{} makes the bar unmanaged", key.name),
                                ));
                                "with override-redirect it sits unmanaged over other windows at its own geometry and reserves no space"
                            }
                            None => {
                                "it becomes a floating managed window, centred with a title bar rather than at a screen edge, and reserves no space"
                            }
                        }
                    } else {
                        "sway offers no dock area for it"
                    };
                    out.push(report(
                        BarCompatibility::ID,
                        Severity::Warning,
                        &bars,
                        format!(
                            "The {session} session starts the X11 bar {bar} under XWayland, and sway has no dock window type: {effect}"
                        ),
                        evidence,
                        "Use a Wayland bar such as waybar in the sway session, and keep the X11 bar for i3.",
                    ));
                }
                _ => {}
            }
        }
    }
    Ok(out)
}

/// What a start loads: a readable configuration, or the BAR-014 problem.
enum Loaded {
    /// Not judged: another bar, an unknown path or a refused command line.
    Skip,
    /// The polybar configuration and bar.
    Polybar(Ini, String),
    /// The Waybar configuration.
    Waybar(String, waybar::Value),
    /// A BAR-014 finding: kind, message and the config path.
    Problem(&'static str, String, Option<String>),
}

fn load(
    fs: &RootFs,
    bars: &SessionBars,
    home: Option<&str>,
    start: &Start,
) -> Result<(String, Loaded), CheckError> {
    let config_home = bars.config_home.as_deref();
    let session = name(bars.session);
    match start.bar {
        "polybar" => {
            let args = polybar::arguments(&start.args);
            let name_key = args.name.clone().unwrap_or_default();
            Ok(match polybar::locate(fs, &args, config_home, home)? {
                polybar::Located::Unknown => (String::new(), Loaded::Skip),
                polybar::Located::SpaceConfig(path) => (
                    format!("polybar\0--config {path}\0{name_key}"),
                    Loaded::Problem(
                        "no-config",
                        format!(
                            "The {session} session starts polybar with --config {path}, which polybar refuses with a missing-argument error: it accepts the long option only written as --config={path}"
                        ),
                        None,
                    ),
                ),
                polybar::Located::Missing(path) => (
                    format!("polybar\0{path}\0{name_key}"),
                    Loaded::Problem(
                        "no-config",
                        format!(
                            "The {session} session starts polybar with the configuration {path}, which does not exist, so polybar stops"
                        ),
                        Some(path),
                    ),
                ),
                polybar::Located::NotFound(list) => (
                    format!("polybar\0\0{name_key}"),
                    Loaded::Problem(
                        "no-config",
                        format!(
                            "The {session} session starts polybar without a configuration, and none of its search paths exists ({}), so polybar stops",
                            list.join(", ")
                        ),
                        None,
                    ),
                ),
                polybar::Located::Found(path) => {
                    let key = format!("polybar\0{path}\0{name_key}");
                    let Some(text) = readable_text(fs, &path)? else {
                        return Ok((String::new(), Loaded::Skip));
                    };
                    let ini = Ini::parse(&path, &text);
                    match ini.pick(args.name.as_deref()) {
                        Ok(bar) => (key, Loaded::Polybar(ini, bar)),
                        Err(why) => {
                            let what = match why {
                                NoBar::Undefined(name) => {
                                    format!(
                                        "has no [bar/{name}] section, so the bar {name} is not defined"
                                    )
                                }
                                NoBar::None => "contains no bar section".to_owned(),
                                NoBar::Several => {
                                    "contains several bar sections, but the command names no bar"
                                        .to_owned()
                                }
                            };
                            (
                                key,
                                Loaded::Problem(
                                    "no-bar",
                                    format!(
                                        "The {session} session starts polybar, whose configuration {path} {what}; polybar stops"
                                    ),
                                    Some(path),
                                ),
                            )
                        }
                    }
                }
            })
        }
        "waybar" => {
            let args = waybar::arguments(&start.args);
            let config = waybar::locate_config(fs, &args, config_home, home)?;
            let style = waybar::locate_style(fs, &args, config_home, home)?;
            if config == waybar::Located::Unknown || style == waybar::Located::Unknown {
                return Ok((String::new(), Loaded::Skip));
            }
            let describe = |located: &waybar::Located| match located {
                waybar::Located::Found(path) | waybar::Located::Missing(path) => path.clone(),
                waybar::Located::NotFound(_) | waybar::Located::Unknown => String::new(),
            };
            let key = format!(
                "waybar\0{}\0{}",
                describe(&config),
                args.bar.unwrap_or_default()
            );
            let problem = |what: String, path: Option<String>| {
                Ok((key.clone(), Loaded::Problem("no-config", what, path)))
            };
            match (&config, &style) {
                (waybar::Located::Missing(path), _) => problem(
                    format!(
                        "The {session} session starts waybar with the configuration {path}, which does not exist, so Waybar draws no bar"
                    ),
                    Some(path.clone()),
                ),
                (waybar::Located::NotFound(list), _) => problem(
                    format!(
                        "The {session} session starts waybar, and no directory on its search list holds a configuration ({}), so Waybar draws no bar",
                        list.join(", ")
                    ),
                    None,
                ),
                (_, waybar::Located::Missing(path)) => problem(
                    format!(
                        "The {session} session starts waybar with the style sheet {path}, which does not exist, so Waybar draws no bar"
                    ),
                    Some(describe(&config)),
                ),
                (_, waybar::Located::NotFound(list)) => problem(
                    format!(
                        "The {session} session starts waybar without -s, and no directory on its search list holds a style.css ({}), so Waybar aborts and draws no bar",
                        list.join(", ")
                    ),
                    Some(describe(&config)),
                ),
                (waybar::Located::Found(path), _) => {
                    let Some(text) = readable_text(fs, path)? else {
                        return Ok((String::new(), Loaded::Skip));
                    };
                    Ok(match waybar::parse(&text) {
                        Some(value) => (key, Loaded::Waybar(path.clone(), value)),
                        None => (
                            key,
                            Loaded::Problem(
                                "invalid",
                                format!(
                                    "The {session} session starts waybar, whose configuration {path} is not valid JSON as Waybar reads it, so Waybar exits and draws no bar"
                                ),
                                Some(path.clone()),
                            ),
                        ),
                    })
                }
                _ => Ok((String::new(), Loaded::Skip)),
            }
        }
        _ => Ok((String::new(), Loaded::Skip)),
    }
}

struct ConfigProblem<'a> {
    kind: &'static str,
    message: String,
    path: Option<String>,
    starts: Vec<&'a Start>,
}

/// BAR-014.
pub(super) fn evaluate_load(desktop: &mut Desktop<'_>) -> Result<Vec<Proposal>, CheckError> {
    let fs = &desktop.cx.fs;
    let home = desktop.home.clone();
    let mut out = Vec::new();
    for bars in session_bars(desktop)? {
        let mut problems = BTreeMap::<_, ConfigProblem<'_>>::new();
        for start in bars.starts.iter().filter(|s| bars.can_run(s)) {
            let (key, loaded) = load(fs, &bars, home.as_deref(), start)?;
            let Loaded::Problem(kind, message, path) = loaded else {
                continue;
            };
            problems
                .entry(key)
                .or_insert_with(|| ConfigProblem {
                    kind,
                    message,
                    path,
                    starts: Vec::new(),
                })
                .starts
                .push(start);
        }
        for ConfigProblem {
            kind,
            message,
            path,
            starts,
        } in problems.into_values()
        {
            let mut evidence = origins(kind, starts);
            if let Some(path) = path {
                evidence.push(at(&path, None, "the configuration the bar would load"));
            }
            out.push(report(
                BarLoad::ID,
                Severity::Error,
                &bars,
                message,
                evidence,
                "Point the bar at a configuration that exists and defines the bar, or create it.",
            ));
        }
    }
    Ok(out)
}

/// The module names or tray settings and starts pointing at a line.
#[derive(Default)]
struct ComponentLine<'a> {
    facts: Vec<String>,
    starts: Vec<&'a Start>,
}

/// BAR-015.
pub(super) fn evaluate_components(desktop: &mut Desktop<'_>) -> Result<Vec<Proposal>, CheckError> {
    let fs = &desktop.cx.fs;
    let home = desktop.home.clone();
    let tray = desktop
        .resources(Session::I3)
        .value_or(TRAY_RESOURCE, TRAY_DEFAULT)
        .trim()
        .to_owned();
    let mut out = Vec::new();
    for bars in session_bars(desktop)? {
        let session = name(bars.session);
        // (kind, path, line) -> the starts pointing there.
        let mut lines = BTreeMap::<_, ComponentLine<'_>>::new();
        let mut add = |kind: &'static str, path: &str, line: u32, fact: &str, start| {
            let entry = lines.entry((kind, path.to_owned(), line)).or_default();
            if !entry.facts.iter().any(|existing| existing == fact) {
                entry.facts.push(fact.to_owned());
            }
            entry.starts.push(start);
        };
        for start in bars.starts.iter().filter(|s| bars.can_run(s)) {
            let (_, loaded) = load(fs, &bars, home.as_deref(), start)?;
            match (bars.session, loaded) {
                (Session::Sway, Loaded::Waybar(path, value)) => {
                    for bar in value.bars() {
                        for (module, line) in bar.modules() {
                            if waybar::other_compositor(&module) {
                                add("other-compositor", &path, line, &module, start);
                            }
                        }
                    }
                }
                (Session::Sway, Loaded::Polybar(ini, bar)) => {
                    for kind in ini.modules(&bar) {
                        match kind.value.as_str() {
                            "internal/i3" => {
                                add("i3-module", &ini.path, kind.line, &kind.value, start)
                            }
                            "internal/xworkspaces" => {
                                add("ewmh-only", &ini.path, kind.line, &kind.value, start)
                            }
                            _ => {}
                        }
                    }
                }
                (Session::I3, Loaded::Polybar(ini, bar))
                    if bars.shipped_bar.is_some() && tray != "none" =>
                {
                    if let Some(key) = ini
                        .key(&format!("bar/{bar}"), "tray-position")
                        .filter(|key| key.value.trim() != "none")
                    {
                        add("tray-taken", &ini.path, key.line, "tray-position", start);
                    }
                    for kind in ini.modules(&bar) {
                        if kind.value == "internal/tray" {
                            add("tray-taken", &ini.path, kind.line, &kind.value, start);
                        }
                    }
                }
                _ => {}
            }
        }
        for ((kind, path, line), component) in lines {
            let (severity, message, advice) = match kind {
                "other-compositor" => (
                    Severity::Warning,
                    format!(
                        "The waybar configuration the {session} session starts lists a module written for another compositor; under sway it renders nothing"
                    ),
                    "Replace the module with its sway/ or generic counterpart.",
                ),
                "i3-module" => (
                    Severity::Warning,
                    format!(
                        "The polybar bar the {session} session starts lists an internal/i3 module, which asks the i3 binary for its socket; sway never sets the root window atom it reads, so the module is disabled and the bar runs without it"
                    ),
                    "Remove the internal/i3 module from the bar polybar runs in sway, or use a Wayland bar there.",
                ),
                "ewmh-only" => (
                    Severity::Info,
                    format!(
                        "The polybar bar the {session} session starts lists an internal/xworkspaces module, which reads EWMH desktop properties sway never sets on the XWayland root, so it shows nothing"
                    ),
                    "Remove the internal/xworkspaces module from the bar polybar runs in sway, or use a Wayland bar there.",
                ),
                _ => (
                    Severity::Warning,
                    format!(
                        "The polybar bar the {session} session starts shows a tray, but the shipped i3bar holds the tray whenever its output resolves ({TRAY_RESOURCE} is {tray}), leaving polybar's tray empty"
                    ),
                    "Set wm.bar.trayoutput: none, or remove the tray from the polybar bar.",
                ),
            };
            let mut evidence = origins(kind, component.starts);
            evidence.push(at(&path, Some(line), component.facts.join(", ")));
            out.push(report(
                BarComponents::ID,
                severity,
                &bars,
                message,
                evidence,
                advice,
            ));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests;
