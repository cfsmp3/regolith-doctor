//! The result of one run and how it maps to an exit status.

use serde::{Deserialize, Serialize};

use crate::finding::{Finding, Severity};
use crate::id::CheckId;

/// Version of the JSON report format. Bump it on any incompatible change.
pub const SCHEMA_VERSION: u32 = 1;

/// A check that could not run to completion (for example an unreadable
/// file). It is not a finding about the system.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckFailure {
    /// The check that failed.
    pub id: CheckId,
    /// What went wrong.
    pub message: String,
}

/// Everything one `check` run produced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    /// Always [`SCHEMA_VERSION`] when produced by this version.
    pub schema_version: u32,
    /// The checks that ran, sorted.
    pub checks: Vec<CheckId>,
    /// Findings, in a deterministic order (see [`Report::finish`]).
    pub findings: Vec<Finding>,
    /// Checks that failed to run.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failures: Vec<CheckFailure>,
    /// Checks that were selected but not run, sorted by id.
    #[serde(default)]
    pub skipped: Vec<Skipped>,
}

/// A check that was selected but not run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Skipped {
    /// The check.
    pub id: CheckId,
    /// Why it was not run.
    pub reason: String,
}

impl Skipped {
    /// The check judges the running session and there is no session data
    /// at all: no snapshot, and no running session found (or another
    /// root).
    pub const NEEDS_SESSION: &'static str = "needs-session";
    /// The check reads dpkg and apt, and the root's packages are rpm's.
    pub const NEEDS_DPKG: &'static str = "needs-dpkg";
    /// The check reads rpm and dnf, and the root's packages are dpkg's.
    pub const NEEDS_RPM: &'static str = "needs-rpm";

    /// The check asks the real programs, which run only for the root `/`
    /// and never for a snapshot.
    pub const NEEDS_PROGRAMS: &'static str = "needs-programs";
    /// The check needs the session's 3.2+ startup layout.
    pub const NEEDS_32_SESSION: &'static str = "needs-3.2-session";
    /// The check asks a window manager's own checker, which was not
    /// started for a session because an include line of its configuration
    /// would run a command (`validate`'s `runs-commands`).
    pub const RUNS_COMMANDS: &'static str = "runs-commands";
}

impl Default for Report {
    fn default() -> Self {
        Report {
            schema_version: SCHEMA_VERSION,
            checks: Vec::new(),
            findings: Vec::new(),
            failures: Vec::new(),
            skipped: Vec::new(),
        }
    }
}

impl Report {
    /// Sorts everything so that the same system always gives the same
    /// output: checks by id; findings by id, then most severe first, then by
    /// the first evidence path and line, then by message.
    pub fn finish(&mut self) {
        self.finish_keeping(|_| false);
    }

    /// [`Report::finish`], except that the findings of a check for which
    /// `keeps_order` holds stay in the order the check reported them (see
    /// [`order_keeping`]).
    pub fn finish_keeping(&mut self, keeps_order: impl Fn(CheckId) -> bool) {
        self.checks.sort_unstable();
        self.checks.dedup();
        self.failures.sort_by_key(|f| f.id);
        self.skipped.sort_by_key(|s| s.id);
        self.findings
            .sort_by(|a, b| order_keeping(a, b, &keeps_order));
    }

    /// The most severe finding, if any.
    pub fn max_severity(&self) -> Option<Severity> {
        self.findings.iter().map(|f| f.severity).max()
    }

    /// Count of findings with the given severity.
    pub fn count(&self, severity: Severity) -> usize {
        self.findings
            .iter()
            .filter(|f| f.severity == severity)
            .count()
    }

    /// The exit status this report maps to.
    pub fn exit_status(&self) -> ExitStatus {
        if !self.failures.is_empty() {
            return ExitStatus::Failure;
        }
        match self.max_severity() {
            Some(Severity::Error) => ExitStatus::Errors,
            Some(Severity::Warning) => ExitStatus::Warnings,
            Some(Severity::Info) | None => ExitStatus::Clean,
        }
    }
}

/// The order of findings in a report: by id, then most severe first, then
/// by the first evidence path and line, then by message.
pub fn order(a: &Finding, b: &Finding) -> std::cmp::Ordering {
    let first = |f: &Finding| {
        f.evidence
            .first()
            .map(|e| (e.path.clone(), e.line))
            .unwrap_or_default()
    };
    a.id.cmp(&b.id)
        .then(b.severity.cmp(&a.severity))
        .then_with(|| first(a).cmp(&first(b)))
        .then_with(|| a.message.cmp(&b.message))
}

/// [`order`], except that two findings of one check for which
/// `keeps_order` holds are equal, so that a stable sort leaves them in the
/// order the check reported them.
pub fn order_keeping(
    a: &Finding,
    b: &Finding,
    keeps_order: impl Fn(CheckId) -> bool,
) -> std::cmp::Ordering {
    if a.id == b.id && keeps_order(a.id) {
        return std::cmp::Ordering::Equal;
    }
    order(a, b)
}

/// Process exit statuses of `regolith-doctor`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitStatus {
    /// 0: no finding at warning level or above.
    Clean,
    /// 1: at least one warning, no errors.
    Warnings,
    /// 2: at least one error.
    Errors,
    /// 3: usage error, internal error, or a check that failed to run.
    Failure,
    /// 4: the requested command or option is not implemented yet.
    NotImplemented,
}

impl ExitStatus {
    /// The numeric process exit code.
    pub const fn code(self) -> u8 {
        match self {
            ExitStatus::Clean => 0,
            ExitStatus::Warnings => 1,
            ExitStatus::Errors => 2,
            ExitStatus::Failure => 3,
            ExitStatus::NotImplemented => 4,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::finding::Evidence;
    use crate::id::Area;

    fn finding(n: u16, severity: Severity, path: &str) -> Finding {
        Finding::new(CheckId::new(Area::Env, n), severity, "m").with_evidence(Evidence::file(path))
    }

    #[test]
    fn exit_status_follows_the_worst_finding() {
        let mut report = Report::default();
        assert_eq!(report.exit_status(), ExitStatus::Clean);
        report.findings.push(finding(1, Severity::Info, "/a"));
        assert_eq!(report.exit_status(), ExitStatus::Clean);
        report.findings.push(finding(1, Severity::Warning, "/a"));
        assert_eq!(report.exit_status(), ExitStatus::Warnings);
        report.findings.push(finding(1, Severity::Error, "/a"));
        assert_eq!(report.exit_status(), ExitStatus::Errors);
        report.failures.push(CheckFailure {
            id: CheckId::new(Area::Env, 1),
            message: "boom".into(),
        });
        assert_eq!(report.exit_status(), ExitStatus::Failure);
    }

    #[test]
    fn finish_orders_findings_deterministically() {
        let mut report = Report {
            findings: vec![
                finding(2, Severity::Info, "/b"),
                finding(1, Severity::Warning, "/z"),
                finding(1, Severity::Error, "/z"),
                finding(1, Severity::Warning, "/a"),
            ],
            ..Report::default()
        };
        report.finish();
        let order: Vec<(String, Severity, Option<String>)> = report
            .findings
            .iter()
            .map(|f| (f.id.to_string(), f.severity, f.evidence[0].path.clone()))
            .collect();
        assert_eq!(
            order,
            vec![
                ("ENV-001".into(), Severity::Error, Some("/z".into())),
                ("ENV-001".into(), Severity::Warning, Some("/a".into())),
                ("ENV-001".into(), Severity::Warning, Some("/z".into())),
                ("ENV-002".into(), Severity::Info, Some("/b".into())),
            ]
        );
    }

    #[test]
    fn a_check_may_keep_the_order_of_its_findings() {
        let mut report = Report {
            findings: vec![
                finding(2, Severity::Warning, "/b"),
                finding(1, Severity::Warning, "/z"),
                finding(2, Severity::Error, "/c"),
                finding(1, Severity::Error, "/a"),
            ],
            ..Report::default()
        };
        report.finish_keeping(|id| id == CheckId::new(Area::Env, 2));
        let paths: Vec<_> = report
            .findings
            .iter()
            .map(|f| f.evidence[0].path.as_deref())
            .collect();
        assert_eq!(paths, [Some("/a"), Some("/z"), Some("/b"), Some("/c")]);
    }
}
