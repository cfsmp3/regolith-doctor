//! What the screens list, worked out from a scan: the findings as the
//! session filter shows them, grouped; the plan's rows; the transactions.
//! Nothing here draws or reads the terminal.

use std::collections::{BTreeMap, BTreeSet};

use doctor_core::fix::{Action, Change, ManualDoc, Plan, Transaction};
use doctor_core::report::{CheckFailure, Skipped};
use doctor_core::{CheckId, Evidence, Finding, Registry, Report, Selection, Session, Severity};

/// How the Findings list is grouped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grouping {
    Area,
    Severity,
}

impl Grouping {
    pub fn word(self) -> &'static str {
        match self {
            Grouping::Area => "area",
            Grouping::Severity => "severity",
        }
    }

    pub fn toggled(self) -> Grouping {
        match self {
            Grouping::Area => Grouping::Severity,
            Grouping::Severity => Grouping::Area,
        }
    }
}

/// The next session filter: both, i3, sway, and back to both.
pub fn next_session(session: Option<Session>) -> Option<Session> {
    match session {
        None => Some(Session::I3),
        Some(Session::I3) => Some(Session::Sway),
        Some(_) => None,
    }
}

/// The session filter's name in the header.
pub fn session_word(session: Option<Session>) -> String {
    session.map_or_else(|| "both".to_owned(), |s| s.to_string())
}

/// The part of a report the session filter and the info switch show.
#[derive(Debug, Clone, Default)]
pub struct Shown {
    pub findings: Vec<Finding>,
    pub skipped: Vec<Skipped>,
    pub failures: Vec<CheckFailure>,
}

impl Shown {
    /// The report as `check --session` would print it: with a session,
    /// only the checks about that session count, and each finding is
    /// scoped to it. Info findings are left out when `hide_info` is set.
    pub fn new(
        report: &Report,
        registry: &Registry,
        session: Option<Session>,
        hide_info: bool,
    ) -> Shown {
        let selection = Selection {
            session,
            ..Selection::default()
        };
        let selected = |id: CheckId| {
            registry
                .get(id)
                .is_none_or(|check| selection.matches(&check.info()))
        };
        Shown {
            findings: report
                .findings
                .iter()
                .filter(|f| selected(f.id))
                .filter_map(|f| selection.scope(f.clone()))
                .filter(|f| !(hide_info && f.severity == Severity::Info))
                .collect(),
            skipped: report
                .skipped
                .iter()
                .filter(|s| selected(s.id))
                .cloned()
                .collect(),
            failures: report
                .failures
                .iter()
                .filter(|f| selected(f.id))
                .cloned()
                .collect(),
        }
    }

    pub fn count(&self, severity: Severity) -> usize {
        self.findings
            .iter()
            .filter(|f| f.severity == severity)
            .count()
    }
}

/// A row of the Findings list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    Group {
        name: String,
        count: usize,
        folded: bool,
    },
    /// A shown finding, by its index in [`Shown::findings`].
    Finding(usize),
    /// A skipped check, by its index in [`Shown::skipped`].
    Skipped(usize),
    /// A check that could not run, by its index in [`Shown::failures`].
    Failure(usize),
}

/// What identifies a row across rebuilds of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowKey {
    Group(String),
    Finding(CheckId, String, Option<Evidence>),
    Skipped(CheckId),
    Failure(CheckId),
}

const SKIPPED: &str = "Skipped";
const FAILED: &str = "Could not run";

/// The Findings list: a group row for each non-empty group, with its
/// finding rows unless it is folded, then the skipped checks and the checks
/// that could not run.
pub fn finding_rows(shown: &Shown, grouping: Grouping, folded: &BTreeSet<String>) -> Vec<Row> {
    let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
    match grouping {
        Grouping::Area => {
            let mut by_area: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
            for (index, finding) in shown.findings.iter().enumerate() {
                by_area
                    .entry(finding.id.area().code())
                    .or_default()
                    .push(index);
            }
            for (area, mut members) in by_area {
                // Errors, warnings, info; each in the report's order.
                members.sort_by_key(|&i| std::cmp::Reverse(shown.findings[i].severity));
                groups.push((area.to_owned(), members));
            }
        }
        Grouping::Severity => {
            for (name, severity) in [
                ("Errors", Severity::Error),
                ("Warnings", Severity::Warning),
                ("Info", Severity::Info),
            ] {
                let mut members: Vec<usize> = (0..shown.findings.len())
                    .filter(|&i| shown.findings[i].severity == severity)
                    .collect();
                members.sort_by_key(|&i| shown.findings[i].id.area().code());
                if !members.is_empty() {
                    groups.push((name.to_owned(), members));
                }
            }
        }
    }
    let mut rows = Vec::new();
    let mut push = |name: &str, members: Vec<Row>| {
        if members.is_empty() {
            return;
        }
        let is_folded = folded.contains(name);
        rows.push(Row::Group {
            name: name.to_owned(),
            count: members.len(),
            folded: is_folded,
        });
        if !is_folded {
            rows.extend(members);
        }
    };
    for (name, members) in groups {
        push(&name, members.into_iter().map(Row::Finding).collect());
    }
    push(
        SKIPPED,
        (0..shown.skipped.len()).map(Row::Skipped).collect(),
    );
    push(
        FAILED,
        (0..shown.failures.len()).map(Row::Failure).collect(),
    );
    rows
}

/// The key a row keeps across rebuilds.
pub fn row_key(shown: &Shown, row: &Row) -> RowKey {
    match row {
        Row::Group { name, .. } => RowKey::Group(name.clone()),
        Row::Finding(i) => {
            let f = &shown.findings[*i];
            RowKey::Finding(f.id, f.message.clone(), f.evidence.first().cloned())
        }
        Row::Skipped(i) => RowKey::Skipped(shown.skipped[*i].id),
        Row::Failure(i) => RowKey::Failure(shown.failures[*i].id),
    }
}

/// A Findings row as text.
pub fn row_label(shown: &Shown, row: &Row) -> String {
    match row {
        Row::Group {
            name,
            count,
            folded,
        } => format!("{} {name} ({count})", if *folded { '+' } else { '-' }),
        Row::Finding(i) => {
            let f = &shown.findings[*i];
            format!("{} {}: {}", f.id, f.severity, f.message)
        }
        Row::Skipped(i) => {
            let s = &shown.skipped[*i];
            format!("{} {}", s.id, s.reason)
        }
        Row::Failure(i) => {
            let f = &shown.failures[*i];
            format!("{} failed to run: {}", f.id, f.message)
        }
    }
}

/// One evidence row: the file with its line, the package, the probe and
/// the note, those present joined by `, `.
pub fn evidence_label(evidence: &Evidence) -> String {
    let mut parts = Vec::new();
    if let Some(path) = &evidence.path {
        parts.push(match evidence.line {
            Some(line) => format!("{path}:{line}"),
            None => path.clone(),
        });
    }
    parts.extend(evidence.package.clone());
    parts.extend(evidence.probe.clone());
    parts.extend(evidence.note.clone());
    parts.join(", ")
}

/// The detail of a check: its id and title, then its documentation page.
pub struct CheckDoc {
    pub heading: String,
    pub page: &'static str,
}

/// The id, title and page of a check, as `explain --json` gives them.
pub fn check_doc(id: CheckId) -> CheckDoc {
    let page = doctor_checks::docs::doc(id).unwrap_or_default();
    let title = doctor_checks::docs::title(page).unwrap_or_default();
    CheckDoc {
        heading: format!("{id} {title}"),
        page,
    }
}

/// The detail pane's text for a row; empty for a group row.
pub fn detail(shown: &Shown, row: &Row) -> String {
    let mut out = String::new();
    let mut line = |text: &str| {
        out.push_str(text);
        out.push('\n');
    };
    match row {
        Row::Group { .. } => return String::new(),
        Row::Finding(i) => {
            let f = &shown.findings[*i];
            let doc = check_doc(f.id);
            line(&doc.heading);
            let sessions: Vec<String> = f.sessions.iter().map(ToString::to_string).collect();
            let sessions = if sessions.is_empty() {
                "none".to_owned()
            } else {
                sessions.join(", ")
            };
            line(&format!("Severity: {}; sessions: {sessions}", f.severity));
            line(&f.message);
            if !f.evidence.is_empty() {
                line("");
                for evidence in &f.evidence {
                    line(&evidence_label(evidence));
                }
            }
            if !f.fixes.is_empty() {
                line("");
                for fix in &f.fixes {
                    line(&format!("{}: {}", fix.class, fix.summary));
                }
            }
            line("");
            out.push_str(doc.page);
        }
        Row::Skipped(i) => {
            let s = &shown.skipped[*i];
            let doc = check_doc(s.id);
            line(&doc.heading);
            line(&format!(
                "Skipped ({}): {}",
                s.reason,
                skip_reason(&s.reason)
            ));
            line("");
            out.push_str(doc.page);
        }
        Row::Failure(i) => {
            let f = &shown.failures[*i];
            let doc = check_doc(f.id);
            line(&doc.heading);
            line(&format!("Could not run: {}", f.message));
            line("");
            out.push_str(doc.page);
        }
    }
    out
}

/// Why the report skipped a check, for people.
fn skip_reason(reason: &str) -> &'static str {
    match reason {
        Skipped::NEEDS_SESSION => {
            "it judges the running session, and there is none and no snapshot."
        }
        Skipped::NEEDS_PROGRAMS => {
            "it asks the real programs, which run only for the root `/` without a snapshot."
        }
        Skipped::NEEDS_DPKG => "it reads dpkg and apt, and this system's packages are rpm's.",
        Skipped::NEEDS_RPM => "it reads rpm and dnf, and this system's packages are dpkg's.",
        Skipped::NEEDS_32_SESSION => "it needs the 3.2+ session startup layout.",
        Skipped::RUNS_COMMANDS => {
            "an include line would run a command, so the window manager's checker was not started; `validate` names the line."
        }
        _ => "the check was not run.",
    }
}

/// The plan behind the Fixes screen, with the patch texts it shows.
pub struct PlanView {
    pub plan: Plan,
    /// The changes of every fix, as the dry run lists them.
    pub changes: Vec<Change>,
    /// Each change's own section of the dry run's patch.
    pub sections: Vec<Vec<u8>>,
    /// The patch `fix` shows when it asks about each item with edits.
    pub item_patches: BTreeMap<usize, Result<Vec<u8>, String>>,
    pub manual: Vec<ManualDoc>,
}

impl PlanView {
    /// The view of a plan whose actions were already left to the user.
    pub fn new(plan: Plan) -> Result<PlanView, String> {
        let changes = plan.changes(&plan.all()).map_err(|e| e.to_string())?;
        let sections = Plan::file_diffs(&changes);
        let item_patches = (0..plan.items().len())
            .filter(|&i| plan.items()[i].has_edits())
            .map(|i| (i, crate::fix::item_patch(&plan, i)))
            .collect();
        let manual = plan.manual_docs();
        Ok(PlanView {
            plan,
            changes,
            sections,
            item_patches,
            manual,
        })
    }

    /// The Plan pane's rows: each change with its fixes under it, then the
    /// manual items with their commands.
    pub fn rows(&self) -> Vec<PlanRow> {
        let mut rows = Vec::new();
        for (index, change) in self.changes.iter().enumerate() {
            rows.push(PlanRow::Change(index));
            for (item, fix) in self.plan.items().iter().enumerate() {
                if fix.paths().contains(&change.path.as_str()) {
                    rows.push(PlanRow::Fix { item });
                }
            }
        }
        for (index, manual) in self.manual.iter().enumerate() {
            rows.push(PlanRow::Manual(index));
            if manual.command.is_some() {
                rows.push(PlanRow::Command(index));
                if manual.undo_command.is_some() {
                    rows.push(PlanRow::Undo(index));
                }
            }
        }
        rows
    }

    /// A Plan row as text; `chosen` holds the guided items chosen.
    pub fn label(&self, row: &PlanRow, chosen: &BTreeSet<usize>) -> String {
        match row {
            PlanRow::Change(index) => {
                let change = &self.changes[*index];
                let ids: Vec<String> = change.ids.iter().map(ToString::to_string).collect();
                let action = match change.action {
                    Action::Edit => "edit",
                    Action::Create => "create",
                    Action::Move => "move",
                    Action::Remove => "remove",
                };
                match &change.destination {
                    Some(to) if change.action == Action::Move => {
                        format!("{action} {} to {to} ({})", change.path, ids.join(", "))
                    }
                    _ => format!("{action} {} ({})", change.path, ids.join(", ")),
                }
            }
            PlanRow::Fix { item } => {
                let fix = &self.plan.items()[*item];
                let mark = if !fix.is_guided() {
                    "[auto]"
                } else if chosen.contains(item) {
                    "[x]"
                } else {
                    "[ ]"
                };
                let summary = fix
                    .finding
                    .fixes
                    .first()
                    .map_or(fix.finding.message.as_str(), |f| f.summary.as_str());
                format!("  {mark} {} {summary}", fix.finding.id)
            }
            PlanRow::Manual(index) => {
                let m = &self.manual[*index];
                format!("{} {}: {}", m.id, m.reason, m.message)
            }
            PlanRow::Command(index) => {
                format!("$ {}", self.manual[*index].command.as_deref().unwrap_or(""))
            }
            PlanRow::Undo(index) => format!(
                "undo: $ {}",
                self.manual[*index].undo_command.as_deref().unwrap_or("")
            ),
        }
    }

    /// The patch a row shows: a change's dry-run section, or the patch
    /// `fix` shows for a fix; nothing for the other rows.
    pub fn patch(&self, row: &PlanRow) -> Result<Vec<u8>, String> {
        match row {
            PlanRow::Change(index) => Ok(self.sections[*index].clone()),
            PlanRow::Fix { item } => self
                .item_patches
                .get(item)
                .cloned()
                .unwrap_or_else(|| Ok(Vec::new())),
            _ => Ok(Vec::new()),
        }
    }

    /// What identifies a guided item across plans: its finding.
    pub fn item_key(&self, item: usize) -> RowKey {
        let f = &self.plan.items()[item].finding;
        RowKey::Finding(f.id, f.message.clone(), f.evidence.first().cloned())
    }

    /// Whether a row is a guided fix that can be chosen.
    pub fn guided(&self, row: &PlanRow) -> Option<usize> {
        match row {
            PlanRow::Fix { item } if self.plan.items()[*item].is_guided() => Some(*item),
            _ => None,
        }
    }
}

/// A row of the Plan pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanRow {
    /// A change, by its index in [`PlanView::changes`].
    Change(usize),
    /// A fix the change above carries, by its plan item.
    Fix { item: usize },
    /// A manual item, by its index in [`PlanView::manual`].
    Manual(usize),
    /// The manual item's command.
    Command(usize),
    /// The manual item's undo command.
    Undo(usize),
}

/// A Transactions row: its id, state and checks.
pub fn transaction_label(tx: &Transaction) -> String {
    let ids: Vec<String> = tx.ids.iter().map(ToString::to_string).collect();
    format!("{} {} {}", tx.txid, tx.state.as_str(), ids.join(","))
}

#[cfg(test)]
mod tests {
    use super::*;
    use doctor_core::Area;

    #[test]
    fn a_builtin_session_skip_explains_the_required_layout() {
        assert_eq!(
            skip_reason("needs-3.2-session"),
            "it needs the 3.2+ session startup layout."
        );
    }

    fn finding(area: Area, n: u16, severity: Severity, message: &str) -> Finding {
        Finding::new(CheckId::new(area, n), severity, message)
    }

    fn shown() -> Shown {
        Shown {
            findings: vec![
                finding(Area::Apt, 1, Severity::Info, "a"),
                finding(Area::Apt, 2, Severity::Error, "b"),
                finding(Area::Bar, 1, Severity::Warning, "c"),
                finding(Area::Apt, 3, Severity::Warning, "d"),
            ],
            skipped: vec![Skipped {
                id: CheckId::new(Area::Cfg, 15),
                reason: "needs-session".into(),
            }],
            failures: Vec::new(),
        }
    }

    fn labels(shown: &Shown, rows: &[Row]) -> Vec<String> {
        rows.iter().map(|r| row_label(shown, r)).collect()
    }

    #[test]
    fn by_area_errors_come_first_inside_a_group() {
        let shown = shown();
        let rows = finding_rows(&shown, Grouping::Area, &BTreeSet::new());
        assert_eq!(
            labels(&shown, &rows),
            [
                "- APT (3)",
                "APT-002 error: b",
                "APT-003 warning: d",
                "APT-001 info: a",
                "- BAR (1)",
                "BAR-001 warning: c",
                "- Skipped (1)",
                "CFG-015 needs-session",
            ]
        );
    }

    #[test]
    fn by_severity_groups_are_ordered_by_area_inside() {
        let shown = shown();
        let folded = BTreeSet::from(["Info".to_owned()]);
        let rows = finding_rows(&shown, Grouping::Severity, &folded);
        assert_eq!(
            labels(&shown, &rows),
            [
                "- Errors (1)",
                "APT-002 error: b",
                "- Warnings (2)",
                "APT-003 warning: d",
                "BAR-001 warning: c",
                "+ Info (1)",
                "- Skipped (1)",
                "CFG-015 needs-session",
            ]
        );
    }

    #[test]
    fn evidence_rows_join_the_present_fields() {
        let evidence = Evidence {
            path: Some("/etc/x".into()),
            line: Some(3),
            package: Some("pkg".into()),
            probe: None,
            note: Some("n".into()),
            layer: None,
        };
        assert_eq!(evidence_label(&evidence), "/etc/x:3, pkg, n");
        assert_eq!(
            evidence_label(&Evidence {
                probe: Some("wm.config".into()),
                ..Evidence::default()
            }),
            "wm.config"
        );
    }

    #[test]
    fn a_skipped_row_says_why_for_each_reason() {
        for (reason, words) in [
            (Skipped::NEEDS_SESSION, "running session"),
            (Skipped::NEEDS_PROGRAMS, "real programs"),
            (Skipped::NEEDS_DPKG, "dpkg and apt"),
            (Skipped::NEEDS_RPM, "rpm and dnf"),
            (Skipped::RUNS_COMMANDS, "run a command"),
        ] {
            let shown = Shown {
                skipped: vec![Skipped {
                    id: CheckId::new(Area::Cfg, 11),
                    reason: reason.into(),
                }],
                ..Shown::default()
            };
            let text = detail(&shown, &Row::Skipped(0));
            let why = text.lines().nth(1).unwrap_or_default();
            assert!(why.starts_with(&format!("Skipped ({reason}): ")), "{why}");
            assert!(why.contains(words), "{why}");
        }
    }

    #[test]
    fn the_session_filter_cycles() {
        assert_eq!(next_session(None), Some(Session::I3));
        assert_eq!(next_session(Some(Session::I3)), Some(Session::Sway));
        assert_eq!(next_session(Some(Session::Sway)), None);
    }

    use super::super::fixtures;
    use doctor_core::fix::{Reason, TxState};
    use doctor_core::{FixClass, FixProposal};

    #[test]
    fn grouping_words_and_session_names() {
        assert_eq!(Grouping::Area.word(), "area");
        assert_eq!(Grouping::Severity.word(), "severity");
        assert_eq!(Grouping::Area.toggled(), Grouping::Severity);
        assert_eq!(Grouping::Severity.toggled(), Grouping::Area);
        assert_eq!(session_word(None), "both");
        assert_eq!(session_word(Some(Session::Sway)), "sway");
    }

    fn report() -> Report {
        Report {
            schema_version: 1,
            checks: Vec::new(),
            findings: vec![
                finding(Area::Apt, 1, Severity::Info, "info"),
                finding(Area::Apt, 2, Severity::Error, "error"),
            ],
            failures: vec![CheckFailure {
                id: CheckId::new(Area::Apt, 3),
                message: "cannot read".into(),
            }],
            skipped: vec![Skipped {
                id: CheckId::new(Area::Apt, 4),
                reason: "other".into(),
            }],
        }
    }

    #[test]
    fn the_info_switch_hides_info_findings_only() {
        let registry = doctor_checks::registry();
        let shown = Shown::new(&report(), &registry, None, true);
        let messages: Vec<&str> = shown.findings.iter().map(|f| f.message.as_str()).collect();
        assert_eq!(messages, ["error"]);
        assert_eq!((shown.skipped.len(), shown.failures.len()), (1, 1));
        assert_eq!(shown.count(Severity::Error), 1);
        let all = Shown::new(&report(), &registry, None, false);
        assert_eq!(all.count(Severity::Info), 1);
    }

    #[test]
    fn checks_that_could_not_run_close_the_list_with_their_keys_and_labels() {
        let shown = Shown::new(&report(), &doctor_checks::registry(), None, false);
        let rows = finding_rows(&shown, Grouping::Area, &BTreeSet::new());
        assert_eq!(
            labels(&shown, &rows),
            [
                "- APT (2)",
                "APT-002 error: error",
                "APT-001 info: info",
                "- Skipped (1)",
                "APT-004 other",
                "- Could not run (1)",
                "APT-003 failed to run: cannot read",
            ]
        );
        let keys: Vec<RowKey> = rows.iter().map(|row| row_key(&shown, row)).collect();
        assert_eq!(keys[0], RowKey::Group("APT".into()));
        assert_eq!(
            keys[1],
            RowKey::Finding(CheckId::new(Area::Apt, 2), "error".into(), None)
        );
        assert_eq!(keys[4], RowKey::Skipped(CheckId::new(Area::Apt, 4)));
        assert_eq!(keys[6], RowKey::Failure(CheckId::new(Area::Apt, 3)));
        let failure = detail(&shown, &rows[6]);
        assert!(
            failure.starts_with("APT-003 ") && failure.contains("\nCould not run: cannot read\n\n"),
            "{failure}"
        );
        let skipped = detail(&shown, &rows[4]);
        assert!(
            skipped.contains("\nSkipped (other): the check was not run.\n"),
            "{skipped}"
        );
        assert_eq!(detail(&shown, &rows[0]), "");
    }

    #[test]
    fn a_findings_detail_gives_sessions_evidence_fixes_and_the_page() {
        let mut f = finding(Area::Apt, 1, Severity::Warning, "the suite is old");
        f.sessions = vec![Session::I3, Session::Sway];
        f.evidence = vec![Evidence {
            path: Some("/etc/apt/sources.list".into()),
            ..Evidence::default()
        }];
        f.fixes = vec![FixProposal {
            class: FixClass::Auto,
            summary: "change the suite".into(),
        }];
        let shown = Shown {
            findings: vec![f.clone(), finding(Area::Apt, 2, Severity::Info, "plain")],
            ..Shown::default()
        };
        let text = detail(&shown, &Row::Finding(0));
        let page = doctor_checks::docs::doc(CheckId::new(Area::Apt, 1)).unwrap();
        assert_eq!(
            text,
            format!(
                "{}\nSeverity: warning; sessions: i3, sway\nthe suite is old\n\n/etc/apt/sources.list\n\nauto: change the suite\n\n{page}",
                check_doc(f.id).heading
            )
        );
        let plain = detail(&shown, &Row::Finding(1));
        assert!(
            plain.contains("\nSeverity: info; sessions: none\nplain\n\n"),
            "{plain}"
        );
    }

    /// The plan view of the fixture tree's scan.
    fn view() -> PlanView {
        let tree = fixtures::tree();
        fixtures::scan(&tree).plan.unwrap()
    }

    #[test]
    fn plan_rows_list_each_change_with_its_fixes() {
        let view = view();
        let rows = view.rows();
        let chosen = BTreeSet::from([0]);
        let labels: Vec<String> = rows.iter().map(|row| view.label(row, &chosen)).collect();
        assert_eq!(
            labels,
            [
                "edit /etc/apt/sources.list.d/extra.list (APT-010)",
                "  [ ] APT-010 Remove this override; the Regolith archive is served over verified HTTPS and signed.",
                "edit /etc/apt/sources.list.d/regolith.list (APT-001)",
                "  [x] APT-001 Change the suite of this entry to `resolute`, then run `apt update`.",
                "edit /home/user/.config/regolith3/Xresources (XRES-002)",
                "  [auto] XRES-002 Rename the key to `wm.gaps.inner.size`.",
            ]
        );
        assert_eq!(view.guided(&rows[1]), Some(1));
        assert_eq!(view.guided(&rows[5]), None);
        assert_eq!(view.guided(&rows[0]), None);
        let patch = String::from_utf8(view.patch(&rows[2]).unwrap()).unwrap();
        assert!(
            patch.starts_with("--- a/etc/apt/sources.list.d/regolith.list\n"),
            "{patch}"
        );
        assert_eq!(view.patch(&rows[3]), view.patch(&rows[2]));
        assert_eq!(
            view.item_key(0),
            RowKey::Finding(
                view.plan.items()[0].finding.id,
                view.plan.items()[0].finding.message.clone(),
                view.plan.items()[0].finding.evidence.first().cloned()
            )
        );
    }

    #[test]
    fn other_actions_and_manual_items_read_as_rows() {
        let mut view = view();
        let edit = view.changes[0].clone();
        let action = |action: Action, destination: Option<&str>| {
            let mut change = edit.clone();
            change.action = action;
            change.destination = destination.map(Into::into);
            change
        };
        view.changes = vec![
            action(Action::Create, None),
            action(Action::Remove, None),
            action(
                Action::Move,
                Some("/etc/apt/sources.list.d/extra.list.disabled"),
            ),
        ];
        view.sections = vec![Vec::new(); 3];
        let manual = |command: Option<&str>, undo: Option<&str>| ManualDoc {
            id: CheckId::new(Area::Comp, 1),
            path: None,
            line: None,
            reason: Reason::NeedsSession,
            message: "restart the compositor".into(),
            command: command.map(Into::into),
            undo_command: undo.map(Into::into),
            resources: None,
        };
        view.manual = vec![
            manual(None, None),
            manual(Some("systemctl --user restart picom"), None),
            manual(
                Some("systemctl --user start picom"),
                Some("systemctl --user stop picom"),
            ),
        ];
        // No patch was made for the fix: it shows none.
        view.item_patches.clear();
        let rows = view.rows();
        let labels: Vec<String> = rows
            .iter()
            .filter(|row| !matches!(row, PlanRow::Fix { .. }))
            .map(|row| view.label(row, &BTreeSet::new()))
            .collect();
        let reason = Reason::NeedsSession;
        assert_eq!(
            labels,
            [
                "create /etc/apt/sources.list.d/extra.list (APT-010)".to_owned(),
                "remove /etc/apt/sources.list.d/extra.list (APT-010)".to_owned(),
                "move /etc/apt/sources.list.d/extra.list to /etc/apt/sources.list.d/extra.list.disabled (APT-010)".to_owned(),
                format!("COMP-001 {reason}: restart the compositor"),
                format!("COMP-001 {reason}: restart the compositor"),
                "$ systemctl --user restart picom".to_owned(),
                format!("COMP-001 {reason}: restart the compositor"),
                "$ systemctl --user start picom".to_owned(),
                "undo: $ systemctl --user stop picom".to_owned(),
            ]
        );
        let fix = rows
            .iter()
            .find(|row| matches!(row, PlanRow::Fix { .. }))
            .unwrap();
        assert_eq!(view.patch(fix), Ok(Vec::new()));
        assert_eq!(view.patch(&PlanRow::Command(1)), Ok(Vec::new()));
    }

    #[test]
    fn a_transaction_row_gives_its_id_state_and_checks() {
        let tx = Transaction {
            txid: "20261207T000000.000000000Z".into(),
            state: TxState::Undone,
            ids: vec![CheckId::new(Area::Apt, 1), CheckId::new(Area::Xres, 2)],
            paths: Vec::new(),
        };
        assert_eq!(
            transaction_label(&tx),
            "20261207T000000.000000000Z undone APT-001,XRES-002"
        );
    }
}
