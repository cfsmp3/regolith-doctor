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
use crate::display::SplitRefused;
use crate::wm::{DuplicateBinding, Leftovers, NeedsSwayPatch, NeverRead, UndefinedVariable};

/// Validates `sessions`, i3 first, as the user: each installed session's
/// checker run on its root configuration, every message attributed, then
/// marked with the static check that already reports it. A message is
/// reported by CFG-001, CFG-004, CFG-007 or CFG-014 when that check has a
/// finding for the same session whose first evidence is the message's file
/// and line (the file alone for directories and unreadable files).
/// CFG-024 owns its sway parse errors at the judged file and line, and
/// DISP-018 the parse errors of the split, mirror and part lines it judges.
pub fn validate(cx: &Context, sessions: &[Session]) -> Result<Vec<Validation>, RunError> {
    let home = cx.home.as_deref().and_then(Path::to_str);
    let world = World::read(&cx.fs, home);
    let mut results = Vec::new();
    for &session in sessions {
        let config = world.config(&cx.fs, session);
        let defaults = world.config_at_defaults(&cx.fs, session);
        results.push(wmv::validate(&cx.fs, &config, &defaults, home)?);
    }
    mark(cx, &mut results);
    Ok(results)
}

/// Marks each message with the static check that already reports it. The
/// static checks run only when some message has a place.
fn mark(cx: &Context, results: &mut [Validation]) {
    if !results
        .iter()
        .any(|r| r.messages.iter().any(|m| m.path.is_some()))
    {
        return;
    }
    let statics = static_findings(cx);
    for result in results.iter_mut() {
        let session = result.session;
        for message in &mut result.messages {
            message.reported_by = reported_by(&statics, session, message);
        }
    }
}

/// The findings of the static checks a message can coincide with.
fn static_findings(cx: &Context) -> Vec<Finding> {
    let checks: [&dyn Check; 6] = [
        &DuplicateBinding,
        &NeverRead,
        &UndefinedVariable,
        &Leftovers,
        &NeedsSwayPatch,
        &SplitRefused,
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
            let evidence = if f.id == NeedsSwayPatch::ID {
                if message.kind != Kind::ParseError {
                    return false;
                }
                // CFG-024 names its kind before the judged line.
                f.evidence.get(1)
            } else if f.id == SplitRefused::ID {
                if message.kind != Kind::ParseError {
                    return false;
                }
                // DISP-018's first evidence is the judged line with its kind.
                f.evidence.first()
            } else {
                f.evidence.first()
            };
            evidence.is_some_and(|e| {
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
    Ok(judgement(validate(cx, &sessions)?))
}

/// CFG-011's findings and unjudged sessions from the validations.
fn judgement(results: Vec<Validation>) -> Judgement {
    let mut proposals = Vec::new();
    let mut unjudged = Vec::new();
    for result in results {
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
    (proposals, unjudged)
}

fn finding(result: &Validation, message: &Message) -> Finding {
    let program = result.program.rsplit('/').next().unwrap_or(result.program);
    let reports = format!("{program} reports: {}", message.text);
    let text = match &message.sway_criterion {
        Some(name) => format!(
            "`{name}` is a sway criterion; i3 does not support it and rejects the line ({reports})"
        ),
        None => reports,
    };
    let mut finding =
        Finding::new(WmRejects::ID, message.severity, text).with_sessions(&[result.session]);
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
    if let Some(name) = &message.sway_criterion {
        return finding.with_fix(
            FixClass::ReportOnly,
            format!(
                "In the files i3 reads, match the window without `{name}` (i3 knows the X11 `class` and `instance` instead), and keep the `{name}` criterion in a file only sway reads, such as ~/.config/regolith3/sway/config.d."
            ),
        );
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
        // CFG-011's findings are the judgement's, here none.
        let cx = Context::new(RootFs::new(t.root()).unwrap());
        assert!(rejects(&cx).unwrap().is_empty());
    }

    use doctor_core::wm::Origin;
    use doctor_core::wm::validate::Reason;
    use doctor_core::{Finding, Severity};

    fn message(kind: Kind, path: Option<&str>, line: Option<u32>, text: &str) -> Message {
        Message {
            kind,
            severity: kind.severity(),
            text: text.to_owned(),
            path: path.map(str::to_owned),
            line,
            wm_line: line,
            related: Vec::new(),
            reported_by: None,
            resource_defaults: false,
            sway_criterion: None,
        }
    }

    fn validation(session: Session, status: Status, messages: Vec<Message>) -> Validation {
        Validation {
            session,
            installed: true,
            root: Some("/etc/regolith/i3/config".to_owned()),
            program: if session == Session::I3 {
                "/usr/bin/i3"
            } else {
                "/usr/bin/sway"
            },
            status,
            reason: None,
            exit_status: Some(1),
            files: Vec::new(),
            messages,
        }
    }

    const CONFIG: &str = "/etc/regolith/i3/config";

    #[test]
    fn each_message_of_a_checked_session_is_a_finding_with_its_places() {
        let mut duplicate = message(
            Kind::Duplicate,
            Some(CONFIG),
            Some(2),
            "Duplicate keybinding in config file: Mod4+Return",
        );
        duplicate.related = vec![Origin {
            path: "/usr/share/regolith/i3/config.d/40_bindings".to_owned(),
            line: 7,
        }];
        let mut reported = message(
            Kind::ParseError,
            Some(CONFIG),
            Some(3),
            "Expected one of these tokens",
        );
        reported.reported_by = Some(UndefinedVariable::ID);
        let mut defaults = message(
            Kind::ParseError,
            Some(CONFIG),
            Some(4),
            "uses a changed resource",
        );
        defaults.resource_defaults = true;
        let bar = message(Kind::BarId, None, None, "Bar id bar-0 already in use");
        let i3 = validation(
            Session::I3,
            Status::Checked,
            vec![duplicate, reported, defaults],
        );
        let sway = validation(Session::Sway, Status::Checked, vec![bar]);
        let mut runs = validation(Session::Sway, Status::NotRun, Vec::new());
        runs.reason = Some(Reason {
            kind: Skipped::RUNS_COMMANDS,
            path: CONFIG.to_owned(),
            line: 1,
        });
        let mut not_installed = validation(
            Session::I3,
            Status::Checked,
            vec![message(Kind::Variable, Some(CONFIG), Some(1), "x")],
        );
        not_installed.installed = false;
        let unavailable = validation(
            Session::I3,
            Status::Unavailable,
            vec![message(Kind::Variable, Some(CONFIG), Some(1), "y")],
        );
        let (proposals, unjudged) = judgement(vec![i3, sway, runs, not_installed, unavailable]);
        // The reported, the resource-dependent, the not installed and the
        // not checked messages give nothing.
        let findings: Vec<Finding> = proposals.into_iter().map(|p| p.finding).collect();
        assert_eq!(findings.len(), 2);
        assert_eq!(findings[0].id, WmRejects::ID);
        assert_eq!(findings[0].severity, Kind::Duplicate.severity());
        assert_eq!(
            findings[0].message,
            "i3 reports: Duplicate keybinding in config file: Mod4+Return"
        );
        assert_eq!(findings[0].sessions, [Session::I3]);
        assert_eq!(
            findings[0].evidence,
            [
                Evidence::file(CONFIG).at_line(2),
                Evidence::file("/usr/share/regolith/i3/config.d/40_bindings").at_line(7),
            ]
        );
        let fix = &findings[0].fixes[0];
        assert_eq!(fix.class, FixClass::ReportOnly);
        assert!(
            fix.summary.starts_with("Bind the key once"),
            "{}",
            fix.summary
        );
        // A message with no place keeps its text as the evidence.
        assert_eq!(
            findings[1].message,
            "sway reports: Bar id bar-0 already in use"
        );
        assert_eq!(findings[1].sessions, [Session::Sway]);
        assert_eq!(
            findings[1].evidence[0].note.as_deref(),
            Some("Bar id bar-0 already in use")
        );
        assert_eq!(findings[1].evidence[0].path, None);
        assert_eq!(
            findings[1].fixes[0].summary,
            "Give each bar block an id of its own."
        );
        assert_eq!(unjudged, [(Session::Sway, Skipped::RUNS_COMMANDS)]);
    }

    #[test]
    fn every_kind_has_its_own_advice() {
        let advice = |kind: Kind| {
            let result = validation(Session::Sway, Status::Checked, Vec::new());
            finding(&result, &message(kind, Some(CONFIG), Some(1), "m")).fixes[0]
                .summary
                .clone()
        };
        assert!(advice(Kind::Overwrite).starts_with("Bind the key once"));
        assert!(advice(Kind::ParseError).starts_with("Correct or remove the line"));
        assert!(advice(Kind::Directory).starts_with("Point the include at files"));
        assert!(advice(Kind::Unreadable).starts_with("Make the file readable"));
        assert!(advice(Kind::Variable).starts_with("Give the variable a name"));
    }

    #[test]
    fn a_sway_criterion_i3_rejects_is_named() {
        // Seen live (mfisher87, bpalavikas): `for_window [app_id="firefox"
        // …]` in a file i3 reads; i3 4.24 stops at `app_id` and shows its
        // nagbar.
        let text = "CONFIG: Expected one of these tokens: 'class', 'instance', ']'";
        let mut rejected = message(Kind::ParseError, Some(CONFIG), Some(67), text);
        rejected.sway_criterion = Some("app_id".to_owned());
        let result = validation(Session::I3, Status::Checked, Vec::new());
        let found = finding(&result, &rejected);
        assert_eq!(
            found.message,
            format!(
                "`app_id` is a sway criterion; i3 does not support it and rejects the line (i3 reports: {text})"
            )
        );
        assert_eq!(found.evidence, [Evidence::file(CONFIG).at_line(67)]);
        assert_eq!(found.fixes[0].class, FixClass::ReportOnly);
        assert_eq!(
            found.fixes[0].summary,
            "In the files i3 reads, match the window without `app_id` (i3 knows the X11 `class` and `instance` instead), and keep the `app_id` criterion in a file only sway reads, such as ~/.config/regolith3/sway/config.d."
        );
    }

    #[test]
    fn a_message_is_reported_by_the_static_finding_at_its_place() {
        let at = |id: CheckId, line: Option<u32>, sessions: &[Session]| {
            let mut evidence = Evidence::file(CONFIG);
            evidence.line = line;
            Finding::new(id, Severity::Warning, "static")
                .with_sessions(sessions)
                .with_evidence(evidence)
        };
        let statics = [
            at(DuplicateBinding::ID, Some(5), &[Session::Sway]),
            at(NeverRead::ID, None, &[Session::I3]),
            at(UndefinedVariable::ID, Some(9), &[Session::I3]),
        ];
        let by = |kind, line| {
            reported_by(
                &statics,
                Session::I3,
                &message(kind, Some(CONFIG), line, "m"),
            )
        };
        // By file and line, for this session only.
        assert_eq!(by(Kind::ParseError, Some(9)), Some(UndefinedVariable::ID));
        assert_eq!(by(Kind::Duplicate, Some(5)), None);
        // Directories and unreadable files go by the file alone.
        assert_eq!(by(Kind::Directory, None), Some(NeverRead::ID));
        assert_eq!(by(Kind::Unreadable, Some(1)), Some(NeverRead::ID));
        // A message without a line or a file is reported by none.
        assert_eq!(by(Kind::ParseError, None), None);
        assert_eq!(
            reported_by(
                &statics,
                Session::I3,
                &message(Kind::BarId, None, None, "m")
            ),
            None
        );
    }

    #[test]
    fn validate_marks_messages_a_static_check_reports() {
        let t = tree("include ~/.config/regolith3/i3/config.d/*\n", "");
        t.file(
            "/home/u/.config/regolith3/i3/config.d/80_old",
            "bindsym Mod4+F2 exec $i3-wm.gone\n",
        );
        let mut cx = Context::new(RootFs::new(t.root()).unwrap());
        cx.home = Some("/home/u".into());
        let statics = static_findings(&cx);
        let undefined = statics
            .iter()
            .find(|f| f.id == UndefinedVariable::ID)
            .unwrap();
        let path = undefined.evidence[0].path.as_deref();
        let line = undefined.evidence[0].line;
        let mut results = vec![
            validation(
                Session::I3,
                Status::Checked,
                vec![
                    message(Kind::ParseError, path, line, "Unknown variable"),
                    message(Kind::ParseError, Some(CONFIG), Some(40), "elsewhere"),
                ],
            ),
            validation(
                Session::Sway,
                Status::Checked,
                vec![message(Kind::BarId, None, None, "id")],
            ),
        ];
        mark(&cx, &mut results);
        assert_eq!(
            results[0].messages[0].reported_by,
            Some(UndefinedVariable::ID)
        );
        assert_eq!(results[0].messages[1].reported_by, None);
        assert_eq!(results[1].messages[0].reported_by, None);
        // Without a message that has a place, nothing is asked.
        let mut placeless = vec![validation(
            Session::Sway,
            Status::Checked,
            vec![message(Kind::BarId, None, None, "id")],
        )];
        mark(&cx, &mut placeless);
        assert_eq!(placeless[0].messages[0].reported_by, None);
    }

    #[test]
    fn cfg_024_owns_its_sway_parse_errors() {
        let t = tree("", "");
        let path = "/home/u/.config/regolith3/sway/config";
        let refusal = "Invalid output subcommand: primary.";
        t.file(
            path,
            "output DP-7 primary on\noutput * mirror DP-7\nunknown_directive\n",
        );
        let mut cx = Context::new(RootFs::new(t.root()).unwrap());
        cx.home = Some("/home/u".into());

        let mut results = vec![validation(
            Session::Sway,
            Status::Checked,
            vec![
                message(Kind::ParseError, Some(path), Some(1), refusal),
                message(Kind::ParseError, Some(path), Some(2), refusal),
                message(Kind::ParseError, Some(path), Some(3), "Unknown command"),
            ],
        )];
        mark(&cx, &mut results);
        assert_eq!(results[0].messages[0].reported_by, Some(NeedsSwayPatch::ID));
        assert_eq!(results[0].messages[1].reported_by, None);
        assert_eq!(results[0].messages[2].reported_by, None);
        let (findings, skipped) = judgement(results);
        assert!(skipped.is_empty());
        assert_eq!(findings.len(), 2);
        assert_eq!(findings[0].finding.evidence[0].line, Some(2));
        assert_eq!(findings[1].finding.evidence[0].line, Some(3));
    }

    #[test]
    fn disp_018_owns_the_parse_errors_of_the_split_lines_it_judges() {
        let t = tree("", "");
        let path = "/home/u/.config/regolith3/sway/config";
        t.file("/usr/bin/sway", "Cannot split all outputs.")
            .file(
                "/usr/share/wayland-sessions/regolith-wayland.desktop",
                "[Desktop Entry]\nName=Regolith on Wayland\n",
            )
            .file(
                path,
                "output * split Tile 100x100+0+0\noutput DP-2 split Tile 100x100+0+0\n",
            );
        let mut cx = Context::new(RootFs::new(t.root()).unwrap());
        cx.home = Some("/home/u".into());
        let mut results = vec![validation(
            Session::Sway,
            Status::Checked,
            vec![
                message(
                    Kind::ParseError,
                    Some(path),
                    Some(1),
                    "Cannot split all outputs.",
                ),
                message(Kind::Duplicate, Some(path), Some(1), "not a parse error"),
                message(Kind::ParseError, Some(path), Some(2), "accepted line"),
            ],
        )];
        mark(&cx, &mut results);
        assert_eq!(results[0].messages[0].reported_by, Some(SplitRefused::ID));
        assert_eq!(results[0].messages[1].reported_by, None);
        assert_eq!(results[0].messages[2].reported_by, None);
    }
}
