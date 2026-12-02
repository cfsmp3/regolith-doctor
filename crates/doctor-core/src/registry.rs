//! The [`Check`] trait and the [`Registry`] that runs checks.

use std::path::PathBuf;

use crate::finding::{Finding, FixClass, Session};
use crate::fix::Proposal;
use crate::id::{Area, CheckId};
use crate::report::{CheckFailure, Report};
use crate::rootfs::{FsError, RootFs};

/// Static description of a check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckInfo {
    /// Stable identifier.
    pub id: CheckId,
    /// One-line title, the same as in `docs/checks/<ID>.md`.
    pub title: &'static str,
    /// Sessions the check is about.
    pub sessions: &'static [Session],
    /// The most the doctor may do to fix what the check finds.
    pub fix_class: FixClass,
}

/// What a check may look at during a run.
#[derive(Debug, Clone)]
pub struct Context {
    /// Files of the inspected system.
    pub fs: RootFs,
    /// The user's home directory as a path inside the root: `--home`, or
    /// `$HOME` when the root is `/`; `None` otherwise. Resolving it from the
    /// passwd database is planned.
    pub home: Option<PathBuf>,
    /// The user name given with `--user`.
    pub user: Option<String>,
}

impl Context {
    /// A context with no user information.
    pub fn new(fs: RootFs) -> Self {
        Context {
            fs,
            home: None,
            user: None,
        }
    }
}

/// Why a check could not finish.
#[derive(Debug, thiserror::Error)]
pub enum CheckError {
    /// A file could not be read.
    #[error(transparent)]
    Fs(#[from] FsError),
    /// Anything else.
    #[error("{0}")]
    Other(String),
}

/// One diagnostic check.
///
/// A check reads facts through the [`Context`] only and returns findings. It
/// never changes anything; fixes are proposals attached to findings, and a
/// check with file fixes also says which edits make them (see
/// [`fix`](crate::fix)).
pub trait Check: Send + Sync {
    /// The check's static description.
    fn info(&self) -> CheckInfo;

    /// Runs the check. An empty vector means nothing was found.
    fn run(&self, cx: &Context) -> Result<Vec<Finding>, CheckError>;

    /// Whether [`Check::fixes`] can propose file edits.
    fn has_file_fixes(&self) -> bool {
        false
    }

    /// Whether [`Check::fixes`] can propose commands for the user to run
    /// ([`Repair::Command`](crate::fix::Repair::Command)).
    fn has_commands(&self) -> bool {
        false
    }

    /// Runs the check for `fix`: every finding [`Check::run`] reports, each
    /// with the file edits that fix it. It may read more than `run` to work
    /// the edits out. By default every finding is left to the user.
    fn fixes(&self, cx: &Context) -> Result<Vec<Proposal>, CheckError> {
        Ok(self.run(cx)?.into_iter().map(Proposal::manual).collect())
    }
}

/// Which checks a run should include. Empty lists mean "all".
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Selection {
    /// Only these ids.
    pub ids: Vec<CheckId>,
    /// Only these areas.
    pub areas: Vec<Area>,
    /// Only checks that apply to this session, and only their findings
    /// about it (see [`Selection::scope`]).
    pub session: Option<Session>,
}

impl Selection {
    /// Whether a check is selected.
    pub fn matches(&self, info: &CheckInfo) -> bool {
        (self.ids.is_empty() || self.ids.contains(&info.id))
            && (self.areas.is_empty() || self.areas.contains(&info.id.area()))
            && self.session.is_none_or(|s| info.sessions.contains(&s))
    }

    /// A finding as the selection shows it. Without a session, unchanged.
    /// With one, a finding that names that session is kept and names only
    /// it; a finding that names other sessions only is dropped; a finding
    /// that names no session at all is about the system and is kept.
    pub fn scope(&self, mut finding: Finding) -> Option<Finding> {
        let Some(session) = self.session else {
            return Some(finding);
        };
        if finding.sessions.is_empty() {
            return Some(finding);
        }
        if !finding.sessions.contains(&session) {
            return None;
        }
        finding.sessions = vec![session];
        Some(finding)
    }
}

/// The set of known checks.
#[derive(Default)]
pub struct Registry {
    checks: Vec<Box<dyn Check>>,
}

impl std::fmt::Debug for Registry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list()
            .entries(self.checks.iter().map(|c| c.info().id))
            .finish()
    }
}

impl Registry {
    /// An empty registry.
    pub fn new() -> Self {
        Registry::default()
    }

    /// Adds a check, keeping the registry sorted by id.
    ///
    /// # Panics
    ///
    /// Panics if a check with the same id is already registered.
    pub fn register(&mut self, check: Box<dyn Check>) {
        let id = check.info().id;
        match self.checks.binary_search_by_key(&id, |c| c.info().id) {
            Ok(_) => panic!("check {id} registered twice"),
            Err(pos) => self.checks.insert(pos, check),
        }
    }

    /// Looks a check up by id.
    pub fn get(&self, id: CheckId) -> Option<&dyn Check> {
        self.checks
            .iter()
            .find(|c| c.info().id == id)
            .map(|c| c.as_ref())
    }

    /// All checks, sorted by id.
    pub fn iter(&self) -> impl Iterator<Item = &dyn Check> {
        self.checks.iter().map(|c| c.as_ref())
    }

    /// Runs the selected checks and collects a finished [`Report`].
    pub fn run(&self, cx: &Context, selection: &Selection) -> Report {
        let mut report = Report::default();
        for check in self.iter().filter(|c| selection.matches(&c.info())) {
            let id = check.info().id;
            report.checks.push(id);
            match check.run(cx) {
                Ok(findings) => report
                    .findings
                    .extend(findings.into_iter().filter_map(|f| selection.scope(f))),
                Err(e) => report.failures.push(CheckFailure {
                    id,
                    message: e.to_string(),
                }),
            }
        }
        report.finish();
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::finding::Severity;

    struct Fake {
        id: CheckId,
        sessions: &'static [Session],
        fail: bool,
    }

    impl Check for Fake {
        fn info(&self) -> CheckInfo {
            CheckInfo {
                id: self.id,
                title: "fake",
                sessions: self.sessions,
                fix_class: FixClass::ReportOnly,
            }
        }

        fn run(&self, _cx: &Context) -> Result<Vec<Finding>, CheckError> {
            if self.fail {
                return Err(CheckError::Other("broken".into()));
            }
            Ok(vec![
                Finding::new(self.id, Severity::Warning, "found").with_sessions(self.sessions),
            ])
        }
    }

    fn registry() -> Registry {
        let mut r = Registry::new();
        r.register(Box::new(Fake {
            id: CheckId::new(Area::Pwr, 1),
            sessions: &[Session::Sway],
            fail: false,
        }));
        r.register(Box::new(Fake {
            id: CheckId::new(Area::Apt, 1),
            sessions: &[Session::I3, Session::Sway],
            fail: false,
        }));
        r.register(Box::new(Fake {
            id: CheckId::new(Area::Apt, 2),
            sessions: &[Session::I3, Session::Sway],
            fail: true,
        }));
        r
    }

    fn context() -> Context {
        Context::new(RootFs::new(env!("CARGO_MANIFEST_DIR")).unwrap())
    }

    #[test]
    fn checks_are_kept_sorted() {
        let ids: Vec<String> = registry().iter().map(|c| c.info().id.to_string()).collect();
        assert_eq!(ids, ["APT-001", "APT-002", "PWR-001"]);
    }

    #[test]
    fn selection_filters_by_id_area_and_session() {
        let r = registry();
        let only_sway_pwr = Selection {
            areas: vec![Area::Pwr],
            ..Selection::default()
        };
        assert_eq!(r.run(&context(), &only_sway_pwr).checks.len(), 1);
        let i3 = Selection {
            session: Some(Session::I3),
            ..Selection::default()
        };
        let report = r.run(&context(), &i3);
        assert_eq!(report.checks.len(), 2);
        let one = Selection {
            ids: vec![CheckId::new(Area::Apt, 1)],
            ..Selection::default()
        };
        assert_eq!(r.run(&context(), &one).findings.len(), 1);
    }

    /// A check whose findings name different sessions.
    struct Mixed;

    impl Check for Mixed {
        fn info(&self) -> CheckInfo {
            CheckInfo {
                id: CheckId::new(Area::Ses, 1),
                title: "mixed",
                sessions: &[Session::I3, Session::Sway],
                fix_class: FixClass::ReportOnly,
            }
        }

        fn run(&self, _cx: &Context) -> Result<Vec<Finding>, CheckError> {
            let id = self.info().id;
            Ok(vec![
                Finding::new(id, Severity::Warning, "i3 only").with_sessions(&[Session::I3]),
                Finding::new(id, Severity::Error, "sway only").with_sessions(&[Session::Sway]),
                Finding::new(id, Severity::Info, "both")
                    .with_sessions(&[Session::I3, Session::Sway]),
                Finding::new(id, Severity::Info, "no session"),
            ])
        }
    }

    #[test]
    fn a_session_selection_keeps_only_findings_about_that_session() {
        let mut r = Registry::new();
        r.register(Box::new(Mixed));
        let shown = |session| {
            let report = r.run(
                &context(),
                &Selection {
                    session,
                    ..Selection::default()
                },
            );
            let status = report.exit_status();
            let findings: Vec<(String, Vec<Session>)> = report
                .findings
                .into_iter()
                .map(|f| (f.message, f.sessions))
                .collect();
            (findings, status)
        };
        let (all, status) = shown(None);
        assert_eq!(all.len(), 4);
        assert_eq!(status, crate::report::ExitStatus::Errors);
        let (i3, status) = shown(Some(Session::I3));
        assert_eq!(
            i3,
            [
                ("i3 only".to_owned(), vec![Session::I3]),
                ("both".to_owned(), vec![Session::I3]),
                ("no session".to_owned(), vec![]),
            ]
        );
        // The sway error is not shown, so it does not count either.
        assert_eq!(status, crate::report::ExitStatus::Warnings);
        let (sway, _) = shown(Some(Session::Sway));
        assert_eq!(
            sway,
            [
                ("sway only".to_owned(), vec![Session::Sway]),
                ("both".to_owned(), vec![Session::Sway]),
                ("no session".to_owned(), vec![]),
            ]
        );
    }

    #[test]
    fn a_failing_check_does_not_stop_the_others() {
        let report = registry().run(&context(), &Selection::default());
        assert_eq!(report.checks.len(), 3);
        assert_eq!(report.findings.len(), 2);
        assert_eq!(report.failures.len(), 1);
        assert_eq!(report.failures[0].id, CheckId::new(Area::Apt, 2));
    }

    #[test]
    #[should_panic(expected = "registered twice")]
    fn duplicate_ids_panic() {
        let mut r = registry();
        r.register(Box::new(Fake {
            id: CheckId::new(Area::Apt, 1),
            sessions: &[],
            fail: false,
        }));
    }
}
