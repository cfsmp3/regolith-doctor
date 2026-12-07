//! What the window shows, worked out from the core's data without GTK:
//! which findings a filter shows, how they are grouped and counted, and
//! the text of every row and label.

use doctor_core::fix::{Action, Change, ManualDoc, Transaction};
use doctor_core::report::{CheckFailure, Skipped};
use doctor_core::{CheckId, Evidence, Finding, Registry, Report, Selection, Session, Severity};

/// How the findings are grouped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grouping {
    /// One group per area, by area code.
    Area,
    /// `Errors`, `Warnings`, `Info`.
    Severity,
}

/// Which findings are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Filter {
    /// The session selected, or `None` for both.
    pub session: Option<Session>,
    /// Whether info findings are shown.
    pub info: bool,
}

/// A row of the findings list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// Its label.
    pub label: String,
    /// The finding it shows, as the session filter shows it; `None` for
    /// the rows of `Skipped` and `Could not run`.
    pub finding: Option<Finding>,
}

/// A group of the findings list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    /// Its label.
    pub label: String,
    /// Its rows, in order.
    pub rows: Vec<Row>,
}

/// The findings a filter shows, out of a report of every check run for
/// both sessions: the findings `check --session` would print, without the
/// info findings when they are hidden.
pub fn shown(report: &Report, registry: &Registry, filter: Filter) -> Vec<Finding> {
    let selection = Selection {
        session: filter.session,
        ..Selection::default()
    };
    report
        .findings
        .iter()
        .filter(|f| {
            registry
                .get(f.id)
                .is_some_and(|check| selection.matches(&check.info()))
        })
        .filter_map(|f| selection.scope(f.clone()))
        .filter(|f| filter.info || f.severity != Severity::Info)
        .collect()
}

/// The groups of the findings list: the finding groups that have a
/// finding, then `Skipped` (each check with the reason it was skipped)
/// and `Could not run` when they have rows.
pub fn groups(
    shown: &[Finding],
    grouping: Grouping,
    skipped: &[Skipped],
    failures: &[CheckFailure],
) -> Vec<Group> {
    let mut groups = match grouping {
        Grouping::Area => by_area(shown),
        Grouping::Severity => by_severity(shown),
    };
    if !skipped.is_empty() {
        groups.push(Group {
            label: "Skipped".to_owned(),
            rows: skipped
                .iter()
                .map(|s| note(format!("{} ({})", s.id, s.reason)))
                .collect(),
        });
    }
    if !failures.is_empty() {
        groups.push(Group {
            label: "Could not run".to_owned(),
            rows: failures
                .iter()
                .map(|f| note(format!("{}: {}", f.id, f.message)))
                .collect(),
        });
    }
    groups
}

fn note(label: String) -> Row {
    Row {
        label,
        finding: None,
    }
}

fn finding_row(finding: &Finding) -> Row {
    Row {
        label: format!("{} {}: {}", finding.id, finding.severity, finding.message),
        finding: Some(finding.clone()),
    }
}

fn group(name: &str, findings: &[&Finding]) -> Group {
    Group {
        label: format!("{name} ({})", findings.len()),
        rows: findings.iter().map(|f| finding_row(f)).collect(),
    }
}

/// One group per area code, in the codes' order; errors, then warnings,
/// then info inside a group, each in the report's order.
fn by_area(shown: &[Finding]) -> Vec<Group> {
    let mut codes: Vec<&str> = shown.iter().map(|f| f.id.area().code()).collect();
    codes.sort_unstable();
    codes.dedup();
    codes
        .into_iter()
        .map(|code| {
            let mut members: Vec<&Finding> = shown
                .iter()
                .filter(|f| f.id.area().code() == code)
                .collect();
            members.sort_by_key(|f| std::cmp::Reverse(f.severity));
            group(code, &members)
        })
        .collect()
}

/// `Errors`, `Warnings` and `Info`, each by area code, then in the
/// report's order.
fn by_severity(shown: &[Finding]) -> Vec<Group> {
    [
        (Severity::Error, "Errors"),
        (Severity::Warning, "Warnings"),
        (Severity::Info, "Info"),
    ]
    .into_iter()
    .filter_map(|(severity, name)| {
        let mut members: Vec<&Finding> = shown.iter().filter(|f| f.severity == severity).collect();
        members.sort_by_key(|f| f.id.area().code());
        (!members.is_empty()).then(|| group(name, &members))
    })
    .collect()
}

/// The summary of the shown findings.
pub fn summary(shown: &[Finding]) -> String {
    if shown.is_empty() {
        return "No findings".to_owned();
    }
    let count = |severity| shown.iter().filter(|f| f.severity == severity).count();
    let plural = |n: usize, word: &str| format!("{n} {word}{}", if n == 1 { "" } else { "s" });
    format!(
        "{}, {}, {} info",
        plural(count(Severity::Error), "error"),
        plural(count(Severity::Warning), "warning"),
        count(Severity::Info)
    )
}

/// What identifies a finding across scans: its id, its message and its
/// first evidence (the path and line, or the probe and note).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Key {
    id: CheckId,
    message: String,
    anchor: Anchor,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Anchor {
    None,
    File(String, Option<u32>),
    Probe(String, Option<String>),
    Other(Evidence),
}

impl Key {
    /// The key of a finding.
    pub fn of(finding: &Finding) -> Self {
        let anchor = match finding.evidence.first() {
            None => Anchor::None,
            Some(Evidence {
                path: Some(path),
                line,
                ..
            }) => Anchor::File(path.clone(), *line),
            Some(Evidence {
                probe: Some(probe),
                note,
                ..
            }) => Anchor::Probe(probe.clone(), note.clone()),
            Some(other) => Anchor::Other(other.clone()),
        };
        Key {
            id: finding.id,
            message: finding.message.clone(),
            anchor,
        }
    }
}

/// The detail of one finding, in the order the detail area shows it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Detail {
    /// `<ID>: <title>`.
    pub check: String,
    /// `Severity: <severity>`.
    pub severity: String,
    /// `Sessions: <sessions>`.
    pub sessions: String,
    /// The message.
    pub message: String,
    /// One row per evidence item.
    pub evidence: Vec<String>,
    /// One row per fix proposal.
    pub fixes: Vec<String>,
    /// The check's documentation, as `explain` prints it.
    pub explanation: String,
}

impl Detail {
    /// The detail of a finding.
    pub fn of(finding: &Finding) -> Self {
        let doc = doctor_checks::docs::doc(finding.id).unwrap_or_default();
        let title = doctor_checks::docs::title(doc).unwrap_or_default();
        let sessions = if finding.sessions.is_empty() {
            "system".to_owned()
        } else {
            let names: Vec<String> = finding.sessions.iter().map(ToString::to_string).collect();
            names.join(", ")
        };
        Detail {
            check: format!("{}: {title}", finding.id),
            severity: format!("Severity: {}", finding.severity),
            sessions: format!("Sessions: {sessions}"),
            message: finding.message.clone(),
            evidence: finding.evidence.iter().map(evidence_row).collect(),
            fixes: finding
                .fixes
                .iter()
                .map(|fix| format!("{}: {}", fix.class, fix.summary))
                .collect(),
            explanation: doc.to_owned(),
        }
    }
}

/// An evidence row: the path with `:<line>` when there is a line, or else
/// the probe; then ` [<package>]` and ` — <note>` when present.
pub fn evidence_row(evidence: &Evidence) -> String {
    let mut row = match (&evidence.path, evidence.line, &evidence.probe) {
        (Some(path), Some(line), _) => format!("{path}:{line}"),
        (Some(path), None, _) => path.clone(),
        (None, _, Some(probe)) => probe.clone(),
        (None, _, None) => String::new(),
    };
    if let Some(package) = &evidence.package {
        row.push_str(&format!(" [{package}]"));
    }
    if let Some(note) = &evidence.note {
        row.push_str(&format!(" — {note}"));
    }
    row
}

/// A row of `Changes`: `<action> <path> (<ids>)`, and for a move
/// `move <path> to <destination> (<ids>)`.
pub fn change_row(change: &Change) -> String {
    let action = match change.action {
        Action::Edit => "edit",
        Action::Remove => "remove",
        Action::Create => "create",
        Action::Move => "move",
    };
    match &change.destination {
        Some(to) if change.action == Action::Move => {
            format!("{action} {} to {to} ({})", change.path, ids(&change.ids))
        }
        _ => format!("{action} {} ({})", change.path, ids(&change.ids)),
    }
}

/// A row of `Manual items`: `<ID> [<reason>] <message>`, with the command
/// and the undo command when the item has them, and the resource lines to
/// add when it is fixed by adding resources.
pub fn manual_row(item: &ManualDoc) -> String {
    let mut row = format!("{} [{}] {}", item.id, item.reason, item.message);
    if let Some(command) = &item.command {
        row.push_str(&format!(" — run: {command}"));
    }
    if let Some(undo) = &item.undo_command {
        row.push_str(&format!(" — undo: {undo}"));
    }
    if let Some(lines) = item.resources.as_deref().filter(|l| !l.is_empty()) {
        row.push_str(&format!(" — add resources: {}", lines.join("; ")));
    }
    row
}

/// A row of `Transactions`: `<txid> <state> (<ids>)`.
pub fn transaction_row(tx: &Transaction) -> String {
    format!("{} {} ({})", tx.txid, tx.state.as_str(), ids(&tx.ids))
}

fn ids(ids: &[CheckId]) -> String {
    ids.iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use doctor_core::fix::{Reason, TxState};
    use doctor_core::{Area, FixClass};

    fn finding(area: Area, n: u16, severity: Severity, sessions: &[Session]) -> Finding {
        Finding::new(
            CheckId::new(area, n),
            severity,
            format!("{area} {n} {severity}"),
        )
        .with_sessions(sessions)
        .with_evidence(Evidence::file(format!("/etc/{n}")).at_line(u32::from(n)))
    }

    fn labels(groups: &[Group]) -> Vec<(String, Vec<String>)> {
        groups
            .iter()
            .map(|g| {
                (
                    g.label.clone(),
                    g.rows.iter().map(|r| r.label.clone()).collect(),
                )
            })
            .collect()
    }

    fn sample() -> Vec<Finding> {
        vec![
            finding(Area::Apt, 2, Severity::Warning, &[]),
            finding(Area::Apt, 3, Severity::Error, &[]),
            finding(Area::Xres, 1, Severity::Info, &[Session::I3]),
            finding(Area::Bar, 4, Severity::Error, &[Session::Sway]),
        ]
    }

    #[test]
    fn groups_by_area_put_the_worst_first() {
        let groups = groups(&sample(), Grouping::Area, &[], &[]);
        assert_eq!(
            labels(&groups),
            vec![
                (
                    "APT (2)".to_owned(),
                    vec![
                        "APT-003 error: APT 3 error".to_owned(),
                        "APT-002 warning: APT 2 warning".to_owned()
                    ]
                ),
                (
                    "BAR (1)".to_owned(),
                    vec!["BAR-004 error: BAR 4 error".to_owned()]
                ),
                (
                    "XRES (1)".to_owned(),
                    vec!["XRES-001 info: XRES 1 info".to_owned()]
                ),
            ]
        );
    }

    #[test]
    fn groups_by_severity_order_by_area_code() {
        let groups = groups(&sample(), Grouping::Severity, &[], &[]);
        assert_eq!(
            labels(&groups),
            vec![
                (
                    "Errors (2)".to_owned(),
                    vec![
                        "APT-003 error: APT 3 error".to_owned(),
                        "BAR-004 error: BAR 4 error".to_owned()
                    ]
                ),
                (
                    "Warnings (1)".to_owned(),
                    vec!["APT-002 warning: APT 2 warning".to_owned()]
                ),
                (
                    "Info (1)".to_owned(),
                    vec!["XRES-001 info: XRES 1 info".to_owned()]
                ),
            ]
        );
    }

    #[test]
    fn skipped_checks_and_failures_follow_without_counts() {
        let skipped = [Skipped {
            id: CheckId::new(Area::Cfg, 15),
            reason: Skipped::NEEDS_SESSION.to_owned(),
        }];
        let failures = [CheckFailure {
            id: CheckId::new(Area::Pkg, 1),
            message: "cannot read /var/lib/dpkg/status".to_owned(),
        }];
        let groups = groups(&[], Grouping::Area, &skipped, &failures);
        assert_eq!(
            labels(&groups),
            vec![
                (
                    "Skipped".to_owned(),
                    vec!["CFG-015 (needs-session)".to_owned()]
                ),
                (
                    "Could not run".to_owned(),
                    vec!["PKG-001: cannot read /var/lib/dpkg/status".to_owned()]
                ),
            ]
        );
        assert!(
            groups
                .iter()
                .flat_map(|g| &g.rows)
                .all(|r| r.finding.is_none())
        );
    }

    #[test]
    fn the_summary_counts_with_singulars() {
        assert_eq!(summary(&[]), "No findings");
        assert_eq!(summary(&sample()), "2 errors, 1 warning, 1 info");
        let one = [finding(Area::Apt, 1, Severity::Error, &[])];
        assert_eq!(summary(&one), "1 error, 0 warnings, 0 info");
    }

    #[test]
    fn evidence_rows_mark_lines_packages_and_notes() {
        let row = |e: Evidence| evidence_row(&e);
        assert_eq!(row(Evidence::file("/etc/a").at_line(3)), "/etc/a:3");
        assert_eq!(row(Evidence::file("/etc/a")), "/etc/a");
        let probe = Evidence {
            probe: Some("wm.bars".to_owned()),
            note: Some("tray on no output".to_owned()),
            ..Evidence::default()
        };
        assert_eq!(row(probe), "wm.bars — tray on no output");
        let package = Evidence {
            package: Some("regolith-wm-config".to_owned()),
            ..Evidence::file("/usr/share/a").at_line(7)
        };
        assert_eq!(row(package), "/usr/share/a:7 [regolith-wm-config]");
        let line_only = Evidence {
            line: Some(4),
            probe: Some("journal".to_owned()),
            ..Evidence::default()
        };
        assert_eq!(row(line_only), "journal");
    }

    #[test]
    fn the_detail_names_the_system_for_findings_without_sessions() {
        let finding = finding(Area::Env, 1, Severity::Error, &[])
            .with_fix(FixClass::ReportOnly, "use a supported release");
        let detail = Detail::of(&finding);
        assert_eq!(detail.sessions, "Sessions: system");
        assert_eq!(detail.severity, "Severity: error");
        assert_eq!(detail.fixes, vec!["report-only: use a supported release"]);
        assert!(detail.check.starts_with("ENV-001: "));
        assert_eq!(
            detail.explanation,
            doctor_checks::docs::doc(finding.id).unwrap()
        );
        let both = finding.with_sessions(&[Session::Sway, Session::I3]);
        assert_eq!(Detail::of(&both).sessions, "Sessions: i3, sway");
    }

    #[test]
    fn keys_compare_the_first_evidence() {
        let a = finding(Area::Apt, 2, Severity::Warning, &[]);
        let mut b = a.clone();
        b.evidence[0].note = Some("other".to_owned());
        assert_eq!(Key::of(&a), Key::of(&b));
        b.evidence[0].line = Some(99);
        assert_ne!(Key::of(&a), Key::of(&b));
    }

    #[test]
    fn manual_rows_carry_their_commands() {
        let item = ManualDoc {
            id: CheckId::new(Area::Look, 1),
            path: None,
            line: None,
            reason: Reason::Manual,
            message: "the GTK theme is not installed".to_owned(),
            command: Some("gsettings reset org.gnome.desktop.interface gtk-theme".to_owned()),
            undo_command: Some("gsettings set org.gnome.desktop.interface gtk-theme X".to_owned()),
            resources: None,
        };
        assert_eq!(
            manual_row(&item),
            "LOOK-001 [manual] the GTK theme is not installed \
             — run: gsettings reset org.gnome.desktop.interface gtk-theme \
             — undo: gsettings set org.gnome.desktop.interface gtk-theme X"
        );
        let bar = ManualDoc {
            id: CheckId::new(Area::Bar, 5),
            path: Some("/home/u/.config/regolith3/i3/config.d/80-bar".to_owned()),
            line: Some(1),
            reason: Reason::Manual,
            message: "a copied bar block".to_owned(),
            command: None,
            undo_command: None,
            resources: Some(vec![
                "wm.bar.position: top".to_owned(),
                "wm.bar.font: pango:Sans 12".to_owned(),
            ]),
        };
        assert_eq!(
            manual_row(&bar),
            "BAR-005 [manual] a copied bar block \
             — add resources: wm.bar.position: top; wm.bar.font: pango:Sans 12"
        );
    }

    #[test]
    fn a_filter_shows_what_check_shows_for_its_session() {
        let tree = crate::fixtures::tree();
        let target =
            crate::doctor::Target::new(tree.root(), Some(std::path::Path::new("/home/user")), None)
                .unwrap();
        let mut report = target.scan().report;
        // An info finding of a check that ran, which the system has none of.
        let info = Finding::new(report.findings[0].id, Severity::Info, "an info finding");
        report.findings.push(info.clone());
        let registry = doctor_checks::registry();
        let both = Filter {
            session: None,
            info: true,
        };
        let all = shown(&report, &registry, both);
        assert_eq!(all, report.findings);
        // Without info, only errors and warnings.
        let no_info = shown(
            &report,
            &registry,
            Filter {
                info: false,
                ..both
            },
        );
        assert_eq!(no_info, report.findings[..report.findings.len() - 1]);
        assert!(all.contains(&info));
        // One session: the findings `check --session` prints, scoped to it.
        for session in [Session::I3, Session::Sway] {
            let one = shown(
                &report,
                &registry,
                Filter {
                    session: Some(session),
                    info: true,
                },
            );
            let selection = Selection {
                session: Some(session),
                ..Selection::default()
            };
            let expected: Vec<Finding> = report
                .findings
                .iter()
                .filter(|f| selection.matches(&registry.get(f.id).unwrap().info()))
                .filter_map(|f| selection.scope(f.clone()))
                .collect();
            assert_eq!(one, expected);
            assert!(
                one.iter()
                    .all(|f| f.sessions.is_empty() || f.sessions == [session])
            );
        }
        // A finding of a check the registry does not know is not shown.
        let mut unknown = report.clone();
        unknown.findings = vec![Finding::new(
            CheckId::new(Area::Env, 999),
            Severity::Error,
            "x",
        )];
        assert!(shown(&unknown, &registry, both).is_empty());
    }

    /// A check whose fixes are the proposals it was given.
    struct Fixes(Vec<doctor_core::fix::Proposal>);

    impl doctor_core::Check for Fixes {
        fn info(&self) -> doctor_core::CheckInfo {
            doctor_core::CheckInfo {
                id: CheckId::new(Area::Cfg, 90),
                title: "fixes",
                sessions: &[Session::I3, Session::Sway],
                fix_class: FixClass::Auto,
            }
        }

        fn run(&self, _cx: &doctor_core::Context) -> Result<Vec<Finding>, doctor_core::CheckError> {
            Ok(self.0.iter().map(|p| p.finding.clone()).collect())
        }

        fn has_file_fixes(&self) -> bool {
            true
        }

        fn fixes(
            &self,
            _cx: &doctor_core::Context,
        ) -> Result<Vec<doctor_core::fix::Proposal>, doctor_core::CheckError> {
            Ok(self.0.clone())
        }
    }

    /// A change of each kind, as a plan makes them: an edit, a removal, a
    /// creation and a move.
    fn changes_of_every_kind() -> Vec<Change> {
        use doctor_core::fix::{Edit, FileEdit, Proposal, Repair};
        let tree = doctor_core::testutil::TempTree::new();
        tree.file("/etc/edited", "old\n")
            .file(
                "/etc/apt/apt.conf.d/99insecure",
                "Acquire::AllowInsecureRepositories \"true\";\n",
            )
            .file("/etc/moved", "x\n");
        let edit = |path: &str, edit: Edit| FileEdit {
            path: path.to_owned(),
            edit,
        };
        let proposal = Proposal {
            finding: Finding::new(CheckId::new(Area::Cfg, 90), Severity::Warning, "m"),
            repair: Repair::Edits(vec![
                edit(
                    "/etc/edited",
                    Edit::Splice {
                        range: 0..3,
                        expect: b"old".to_vec(),
                        with: b"new".to_vec(),
                    },
                ),
                edit(
                    "/etc/apt/apt.conf.d/99insecure",
                    Edit::RemoveAptSetting {
                        key: "acquire::allowinsecurerepositories".to_owned(),
                        value: true,
                    },
                ),
                edit(
                    "/etc/created",
                    Edit::Create {
                        bytes: b"y\n".to_vec(),
                    },
                ),
                edit(
                    "/etc/moved",
                    Edit::Move {
                        to: "/etc/moved.disabled".to_owned(),
                    },
                ),
            ]),
        };
        let mut registry = Registry::new();
        registry.register(Box::new(Fixes(vec![proposal])));
        let cx = doctor_core::Context::new(doctor_core::RootFs::new(tree.root()).unwrap());
        let report = registry.run(&cx, &Selection::default());
        assert_eq!(report.findings.len(), 1);
        let plan = doctor_core::fix::Plan::build(&cx, &registry, &[]).unwrap();
        plan.changes(&plan.all()).unwrap()
    }

    #[test]
    fn change_and_transaction_rows_name_the_action_and_the_checks() {
        let rows: Vec<String> = changes_of_every_kind().iter().map(change_row).collect();
        assert_eq!(
            rows,
            [
                "remove /etc/apt/apt.conf.d/99insecure (CFG-090)",
                "create /etc/created (CFG-090)",
                "edit /etc/edited (CFG-090)",
                "move /etc/moved to /etc/moved.disabled (CFG-090)",
            ]
        );
        let tx = Transaction {
            txid: "20261207T000000.000000000Z".to_owned(),
            state: TxState::Applied,
            ids: vec![CheckId::new(Area::Xres, 1), CheckId::new(Area::Xres, 4)],
            paths: vec!["/home/u/.Xresources".to_owned()],
        };
        assert_eq!(
            transaction_row(&tx),
            "20261207T000000.000000000Z applied (XRES-001, XRES-004)"
        );
    }

    #[test]
    fn keys_of_findings_without_evidence_or_with_a_probe() {
        let bare = Finding::new(CheckId::new(Area::Env, 1), Severity::Error, "m");
        assert_eq!(Key::of(&bare).anchor, Anchor::None);
        let probe = bare.clone().with_evidence(Evidence {
            probe: Some("wm.bars".to_owned()),
            note: Some("bar-0".to_owned()),
            ..Evidence::default()
        });
        assert_eq!(
            Key::of(&probe).anchor,
            Anchor::Probe("wm.bars".to_owned(), Some("bar-0".to_owned()))
        );
        let other = bare.with_evidence(Evidence {
            package: Some("i3-wm".to_owned()),
            ..Evidence::default()
        });
        assert!(matches!(Key::of(&other).anchor, Anchor::Other(_)));
        // An evidence item with neither path nor probe has no place.
        assert_eq!(evidence_row(&Evidence::default()), "");
    }
}
