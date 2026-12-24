//! Checks for starts that do not go through a display-manager session entry.

mod model;
mod shell;

use std::collections::BTreeSet;

use doctor_core::fix::Proposal;
use doctor_core::registry::CheckRun;
use doctor_core::session::{X11Startup, join, settings};
use doctor_core::{
    Area, Check, CheckError, CheckId, CheckInfo, Context, Evidence, FileKind, Finding, FixClass,
    Judged, Session, Severity,
};

use self::model::{Model, Route};
use self::shell::{Kind, Start, spec};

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
        (
            5,
            "xrdp opens another desktop",
            &[Session::I3][..],
            xrdp_default as _,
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
        failures.push(finding(3, severity, &[Session::Sway],
            format!("TigerVNC session={} at {location}:{line} has no X session entry. The resulting start is {outcome}{program}. Use {x11} for X11 or wayvnc for remote sway.", config.name),
            target.evidence(), format!("Select the regolith-x11 session to use {x11}.")));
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

#[cfg(test)]
mod tests;
