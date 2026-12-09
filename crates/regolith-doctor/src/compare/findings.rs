//! The `findings` area: both sides' findings, paired by an identity that
//! leaves out lines, messages and fix texts.

use std::collections::{BTreeMap, BTreeSet};

use doctor_core::{CheckId, Context, Finding, Report, Selection, Session};
use serde_json::{Value, json};

use super::change::{Change, CompareArea, Skipped};

/// The evidence of a finding without its line: `(path, package, probe,
/// note)`.
type Evidence = (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);

/// A check id and the sorted multiset of its evidence.
type Identity = (CheckId, Vec<Evidence>);

/// Runs the whole registry for one side, as `check` does.
pub fn read(cx: &Context) -> Report {
    doctor_checks::registry().run(cx, &Selection::default())
}

/// What the findings area found.
#[derive(Debug, Default)]
pub struct Comparison {
    /// New, resolved and changed findings.
    pub changes: Vec<Change>,
    /// The sessions of each finding both sides agree on.
    pub persisting: Vec<Vec<Session>>,
    /// The checks that took no part.
    pub skipped: Vec<Skipped>,
}

fn identity(finding: &Finding) -> Identity {
    let mut evidence: Vec<Evidence> = finding
        .evidence
        .iter()
        .map(|e| {
            (
                e.path.clone(),
                e.package.clone(),
                e.probe.clone(),
                e.note.clone(),
            )
        })
        .collect();
    evidence.sort();
    (finding.id, evidence)
}

fn first_line(finding: &Finding) -> Option<u32> {
    finding.evidence.first().and_then(|e| e.line)
}

fn full(finding: &Finding) -> Value {
    json!({ "severity": finding.severity, "sessions": finding.sessions, "message": finding.message })
}

fn brief(finding: &Finding) -> Value {
    json!({ "severity": finding.severity, "sessions": finding.sessions })
}

/// The checks a report skipped, with the reason `check` gives (such as
/// `needs-session`), and the checks it could not run, as `failed`.
fn left_out(report: &Report) -> impl Iterator<Item = (CheckId, &str)> + '_ {
    let skipped = report.skipped.iter().map(|s| (s.id, s.reason.as_str()));
    skipped.chain(report.failures.iter().map(|f| (f.id, "failed")))
}

/// Pairs both sides' findings. A check skipped or failed on one side, or
/// on both, takes no part: it is listed as skipped instead, once per
/// reason.
pub fn diff(before: &Report, after: &Report) -> Comparison {
    let mut out = Comparison::default();
    let excluded: BTreeSet<(CheckId, &str)> = left_out(before).chain(left_out(after)).collect();
    for (id, reason) in &excluded {
        out.skipped.push(Skipped {
            area: Some(CompareArea::Findings),
            check: Some(id.to_string()),
            probe: None,
            reason: (*reason).to_owned(),
        });
    }
    let excluded: BTreeSet<CheckId> = excluded.into_iter().map(|(id, _)| id).collect();
    let mut groups: BTreeMap<Identity, (Vec<&Finding>, Vec<&Finding>)> = BTreeMap::new();
    for finding in before.findings.iter().filter(|f| !excluded.contains(&f.id)) {
        groups.entry(identity(finding)).or_default().0.push(finding);
    }
    for finding in after.findings.iter().filter(|f| !excluded.contains(&f.id)) {
        groups.entry(identity(finding)).or_default().1.push(finding);
    }
    for ((id, _), (mut a, mut b)) in groups {
        // Equal identities pair in the order of their first evidence lines.
        a.sort_by_key(|f| first_line(f));
        b.sort_by_key(|f| first_line(f));
        let key = id.to_string();
        let change = |kind, before: Value, after: Value, touches: Vec<Session>| {
            let mut change = Change::new(CompareArea::Findings, kind, key.clone(), before, after);
            change.touches = touches;
            change
        };
        for i in 0..a.len().max(b.len()) {
            match (a.get(i), b.get(i)) {
                (Some(x), Some(y)) if x.severity != y.severity || x.sessions != y.sessions => {
                    let mut touches = x.sessions.clone();
                    touches.extend(&y.sessions);
                    touches.sort_unstable();
                    touches.dedup();
                    out.changes
                        .push(change("changed", brief(x), brief(y), touches));
                }
                (Some(x), Some(_)) => out.persisting.push(x.sessions.clone()),
                (Some(x), None) => {
                    out.changes
                        .push(change("resolved", full(x), Value::Null, x.sessions.clone()));
                }
                (None, y) => out
                    .changes
                    .extend(y.map(|y| change("new", Value::Null, full(y), y.sessions.clone()))),
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use doctor_core::report::{CheckFailure, Skipped as SkippedCheck};
    use doctor_core::{Area, Evidence as Ev, Severity};

    fn finding(number: u16, line: u32, message: &str, severity: Severity) -> Finding {
        Finding::new(CheckId::new(Area::Apt, number), severity, message)
            .with_sessions(&[Session::I3, Session::Sway])
            .with_evidence(Ev::file("/etc/apt/sources.list").at_line(line))
    }

    fn report(findings: Vec<Finding>) -> Report {
        let mut report = Report {
            findings,
            ..Report::default()
        };
        report.finish();
        report
    }

    #[test]
    fn moved_lines_and_messages_with_lines_persist() {
        let a = report(vec![finding(4, 3, "at line 3", Severity::Warning)]);
        let b = report(vec![finding(4, 9, "at line 9", Severity::Warning)]);
        let out = diff(&a, &b);
        assert!(out.changes.is_empty());
        assert_eq!(out.persisting.len(), 1);
    }

    #[test]
    fn duplicates_pair_in_line_order_and_the_rest_is_new_or_resolved() {
        let a = report(vec![
            finding(4, 3, "x", Severity::Warning),
            finding(6, 1, "y", Severity::Info),
        ]);
        let b = report(vec![
            finding(4, 8, "x", Severity::Error),
            finding(4, 9, "x", Severity::Warning),
        ]);
        let out = diff(&a, &b);
        let kinds: Vec<(&str, &str)> = out
            .changes
            .iter()
            .map(|c| (c.kind, c.key.as_str()))
            .collect();
        assert_eq!(
            kinds,
            [
                ("changed", "APT-004"),
                ("new", "APT-004"),
                ("resolved", "APT-006")
            ]
        );
        assert_eq!(
            out.changes[0].before,
            json!({ "severity": "warning", "sessions": ["i3", "sway"] })
        );
        assert_eq!(
            out.changes[0].after,
            json!({ "severity": "error", "sessions": ["i3", "sway"] })
        );
    }

    #[test]
    fn duplicates_before_pair_in_line_order_too() {
        let a = report(vec![
            finding(4, 9, "at line 9", Severity::Warning),
            finding(4, 3, "at line 3", Severity::Warning),
        ]);
        let b = report(vec![finding(4, 5, "at line 5", Severity::Warning)]);
        let out = diff(&a, &b);
        // Line 3 pairs with line 5 and persists; line 9 is resolved.
        assert_eq!(out.persisting.len(), 1);
        assert_eq!(out.changes.len(), 1);
        assert_eq!(out.changes[0].kind, "resolved");
        assert_eq!(out.changes[0].before["message"], "at line 9");
    }

    #[test]
    fn checks_left_out_on_one_side_take_no_part() {
        let a = report(vec![finding(4, 3, "x", Severity::Warning)]);
        let mut b = report(vec![]);
        b.failures.push(CheckFailure {
            id: CheckId::new(Area::Apt, 4),
            message: "unreadable".into(),
        });
        let out = diff(&a, &b);
        assert!(out.changes.is_empty());
        assert!(out.persisting.is_empty());
        assert_eq!(out.skipped.len(), 1);
        assert_eq!(out.skipped[0].reason, "failed");
    }

    #[test]
    fn a_skipped_check_keeps_the_reason_check_gives() {
        let a = report(vec![finding(4, 3, "x", Severity::Warning)]);
        let mut b = report(vec![]);
        b.skipped.push(SkippedCheck {
            id: CheckId::new(Area::Apt, 4),
            reason: "needs-dpkg".into(),
        });
        let out = diff(&a, &b);
        assert!(out.changes.is_empty());
        assert_eq!(out.skipped.len(), 1);
        assert_eq!(out.skipped[0].reason, "needs-dpkg");
    }
}
