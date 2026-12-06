//! `validate` and CFG-011: the window managers' own checkers, their
//! messages reconciled with the static configuration checks.

use std::path::Path;

use doctor_core::fix::Proposal;
use doctor_core::report::Skipped;
use doctor_core::spawn::RunError;
use doctor_core::wm::World;
use doctor_core::wm::validate::{self as wmv, Kind, Message, Status, Validation};
use doctor_core::{Check, CheckId, Context, Evidence, Finding, FixClass, Session};

use super::WmRejects;
use crate::wm::{DuplicateBinding, Leftovers, NeverRead, UndefinedVariable};

/// Validates `sessions`, i3 first, as the user: each installed session's
/// checker run on its root configuration, every message attributed, then
/// marked with the static check that already reports it. A message is
/// reported by CFG-001, CFG-004, CFG-007 or CFG-014 when that check has a
/// finding for the same session whose first evidence is the message's file
/// and line (the file alone for directories and unreadable files).
pub fn validate(cx: &Context, sessions: &[Session]) -> Result<Vec<Validation>, RunError> {
    let home = cx.home.as_deref().and_then(Path::to_str);
    let world = World::read(&cx.fs, home);
    let mut statics: Option<Vec<Finding>> = None;
    let mut results = Vec::new();
    for &session in sessions {
        let config = world.config(&cx.fs, session);
        let defaults = world.config_at_defaults(&cx.fs, session);
        let mut result = wmv::validate(&cx.fs, &config, &defaults, home)?;
        if result.messages.iter().any(|m| m.path.is_some()) {
            let statics = statics.get_or_insert_with(|| static_findings(cx));
            for message in &mut result.messages {
                message.reported_by = reported_by(statics, session, message);
            }
        }
        results.push(result);
    }
    Ok(results)
}

/// The findings of the static checks a message can coincide with.
fn static_findings(cx: &Context) -> Vec<Finding> {
    let checks: [&dyn Check; 4] = [
        &DuplicateBinding,
        &NeverRead,
        &UndefinedVariable,
        &Leftovers,
    ];
    checks
        .iter()
        .flat_map(|check| check.run(cx).unwrap_or_default())
        .collect()
}

/// The static check whose finding for `session` starts at the message's
/// place.
fn reported_by(statics: &[Finding], session: Session, message: &Message) -> Option<CheckId> {
    let path = message.path.as_deref()?;
    let by_path = matches!(message.kind, Kind::Directory | Kind::Unreadable);
    if !by_path && message.line.is_none() {
        return None;
    }
    statics
        .iter()
        .filter(|f| f.sessions.contains(&session))
        .find(|f| {
            f.evidence.first().is_some_and(|e| {
                e.path.as_deref() == Some(path) && (by_path || e.line == message.line)
            })
        })
        .map(|f| f.id)
}

/// CFG-011: one finding per message of a checked, installed session that
/// no static check reports and that does not depend on resource defaults.
pub(super) fn rejects(cx: &Context) -> Result<Vec<Proposal>, RunError> {
    judge(cx).map(|(proposals, _)| proposals)
}

/// CFG-011's findings, and each installed session it could not judge with
/// the reason.
type Judgement = (Vec<Proposal>, Vec<(Session, &'static str)>);

/// CFG-011's findings, and the installed sessions it could not judge: those
/// whose checker was not started because an include line would run a
/// command, with the reason `runs-commands`.
pub(super) fn judge(cx: &Context) -> Result<Judgement, RunError> {
    let home = cx.home.as_deref().and_then(Path::to_str);
    let world = World::read(&cx.fs, home);
    let sessions: Vec<Session> = [Session::I3, Session::Sway]
        .into_iter()
        .filter(|s| world.is_installed(*s))
        .collect();
    let mut proposals = Vec::new();
    let mut unjudged = Vec::new();
    for result in validate(cx, &sessions)? {
        if result.installed && result.status == Status::NotRun && result.reason.is_some() {
            unjudged.push((result.session, Skipped::RUNS_COMMANDS));
        }
        if result.status != Status::Checked || !result.installed {
            continue;
        }
        for message in &result.messages {
            if message.reported_by.is_some() || message.resource_defaults {
                continue;
            }
            proposals.push(Proposal::manual(finding(&result, message)));
        }
    }
    Ok((proposals, unjudged))
}

fn finding(result: &Validation, message: &Message) -> Finding {
    let program = result.program.rsplit('/').next().unwrap_or(result.program);
    let mut finding = Finding::new(
        WmRejects::ID,
        message.severity,
        format!("{program} reports: {}", message.text),
    )
    .with_sessions(&[result.session]);
    match &message.path {
        Some(path) => {
            let mut evidence = Evidence::file(path.clone());
            evidence.line = message.line;
            finding = finding.with_evidence(evidence);
            for related in &message.related {
                finding = finding
                    .with_evidence(Evidence::file(related.path.clone()).at_line(related.line));
            }
        }
        None => {
            finding = finding.with_evidence(Evidence {
                note: Some(message.text.clone()),
                ..Evidence::default()
            });
        }
    }
    let summary = match message.kind {
        Kind::Duplicate | Kind::Overwrite => {
            "Bind the key once: change or remove one of the two bindings; where a user partial doubles a shipped binding, CFG-001's fix turns the partial off."
        }
        Kind::ParseError => {
            "Correct or remove the line the window manager cannot parse; where it uses a Regolith 2 name or an undefined variable, CFG-007's fix renames it."
        }
        Kind::Directory => {
            "Point the include at files rather than a directory, or move the directory away."
        }
        Kind::Unreadable => "Make the file readable by the user, or move it out of the folder.",
        Kind::Variable => "Give the variable a name starting with `$` and a value.",
        Kind::BarId => "Give each bar block an id of its own.",
    };
    finding.with_fix(FixClass::ReportOnly, summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use doctor_core::RootFs;
    use doctor_core::testutil::TempTree;
    use std::os::unix::fs::PermissionsExt;

    const STATUS: &str = "\
Package: regolith-session-flashback
Status: install ok installed
Architecture: all
Version: 1

Package: regolith-session-sway
Status: install ok installed
Architecture: all
Version: 1
";

    /// Both sessions installed with their checkers present; nothing here is
    /// started, since validate stops before it would start a checker.
    fn tree(i3: &str, sway: &str) -> TempTree {
        let t = TempTree::new();
        t.file("/var/lib/dpkg/status", STATUS)
            .file("/usr/bin/i3", "")
            .file("/usr/bin/sway", "")
            .file("/etc/regolith/i3/config", i3)
            .file("/etc/regolith/sway/config", sway)
            .dir("/home/u");
        for program in ["/usr/bin/i3", "/usr/bin/sway"] {
            std::fs::set_permissions(t.path(program), std::fs::Permissions::from_mode(0o755))
                .unwrap();
        }
        t
    }

    fn judged(t: &TempTree) -> Vec<(Session, &'static str)> {
        let mut cx = Context::new(RootFs::new(t.root()).unwrap());
        cx.home = Some("/home/u".into());
        let (proposals, unjudged) = judge(&cx).unwrap();
        assert!(proposals.is_empty());
        unjudged
    }

    #[test]
    fn sessions_validate_does_not_run_are_unjudged() {
        let runs = "include $(echo /etc/regolith/extra)\n";
        assert_eq!(
            judged(&tree(runs, runs)),
            [
                (Session::I3, Skipped::RUNS_COMMANDS),
                (Session::Sway, Skipped::RUNS_COMMANDS)
            ]
        );
        // A session validate looks at otherwise is not, here one without
        // a root configuration (which starts nothing either).
        let t = tree(runs, runs);
        std::fs::remove_file(t.path("/etc/regolith/i3/config")).unwrap();
        assert_eq!(judged(&t), [(Session::Sway, Skipped::RUNS_COMMANDS)]);
    }
}
