//! The [`Check`] trait and the [`Registry`] that runs checks.

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::finding::{Finding, FixClass, Session};
use crate::fix::Proposal;
use crate::id::{Area, CheckId};
use crate::installed::PackageSystem;
use crate::probe::{Probes, Source};
use crate::report::{CheckFailure, Report, Skipped};
use crate::rootfs::{FsError, RootFs};
use crate::spawn::Runs;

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
    /// What the running session answers, live or from a snapshot.
    pub probes: Arc<Probes>,
    /// The programs this command has run, shared by its checks (see
    /// [`spawn::Runs`](crate::spawn::Runs)).
    pub runs: Arc<Runs>,
}

impl Context {
    /// A context with no user information and no session.
    pub fn new(fs: RootFs) -> Self {
        Context {
            fs,
            home: None,
            user: None,
            probes: Arc::new(Probes::off()),
            runs: Arc::default(),
        }
    }

    /// Whether the doctor may start programs (see
    /// [`spawn`](crate::spawn)): only for the root `/`, never while a
    /// snapshot is replayed, and not for a command that starts none.
    pub fn programs_allowed(&self) -> bool {
        self.runs.allowed()
            && self.probes.source() != Some(Source::Snapshot)
            && std::fs::canonicalize(self.fs.root()).is_ok_and(|r| r == Path::new("/"))
    }

    /// The same context for a command that starts no program.
    pub fn without_programs(&self) -> Context {
        Context {
            runs: Arc::new(Runs::forbidden()),
            ..self.clone()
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

/// Models shared by selected checks during one report or fix plan.
#[derive(Default)]
pub struct CheckRun {
    models: HashMap<TypeId, Box<dyn Any>>,
    session: Option<Session>,
}

impl CheckRun {
    /// The session explicitly selected for this report, if any.
    pub fn session(&self) -> Option<Session> {
        self.session
    }

    /// Loads the model once for this run and returns the saved value
    /// thereafter. The value is mutable, so that a model can fill in parts
    /// that only some checks need the first time one asks for them.
    pub fn model<T: 'static>(
        &mut self,
        load: impl FnOnce() -> Result<T, CheckError>,
    ) -> Result<&mut T, CheckError> {
        use std::collections::hash_map::Entry;

        let model = match self.models.entry(TypeId::of::<T>()) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(Box::new(load()?)),
        };
        Ok(model.downcast_mut().expect("model stored by its type"))
    }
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
    /// ([`Repair::Command`](crate::fix::Repair::Command)) or resource lines
    /// for the user to add ([`Repair::Resources`](crate::fix::Repair::Resources)).
    fn has_commands(&self) -> bool {
        false
    }

    /// Whether [`Check::fixes`] can propose actions in the running session
    /// ([`Repair::Action`](crate::fix::Repair::Action)).
    fn has_actions(&self) -> bool {
        false
    }

    /// Whether the check's findings keep the order the check reports them
    /// in: a report places them among the other checks' findings by id
    /// only, not by severity, evidence or message (see
    /// [`report::order_keeping`](crate::report::order_keeping)).
    fn keeps_order(&self) -> bool {
        false
    }

    /// Whether the check judges the running session: it draws its facts
    /// from the probes, and is skipped when there is no session data at
    /// all.
    fn needs_session(&self) -> bool {
        false
    }

    /// The package system the check is about, when it is about one: it is
    /// skipped, and listed as such, on a root whose packages another one
    /// keeps ([`PackageSystem::of`]).
    fn package_system(&self) -> Option<PackageSystem> {
        None
    }

    /// Whether the check asks the real programs (see
    /// [`spawn`](crate::spawn)), and is skipped where they may not
    /// run: under another root or with a snapshot.
    fn needs_programs(&self) -> bool {
        false
    }

    /// Once every selected check has run, lets a check that ran settle
    /// what the run found: a check whose program run outranks another
    /// check's static verdict removes that verdict from `findings` here.
    /// It reads what the run learnt from [`Context::runs`] and starts
    /// nothing. By default nothing changes.
    fn reconcile(&self, _cx: &Context, _findings: &mut Vec<Finding>) {}

    /// Runs the check for `fix`: every finding [`Check::run`] reports, each
    /// with the file edits that fix it. It may read more than `run` to work
    /// the edits out. By default every finding is left to the user.
    fn fixes(&self, cx: &Context) -> Result<Vec<Proposal>, CheckError> {
        Ok(self.run(cx)?.into_iter().map(Proposal::manual).collect())
    }

    /// Collects proposals using models shared within this plan.
    fn fixes_in(&self, cx: &Context, _run: &mut CheckRun) -> Result<Vec<Proposal>, CheckError> {
        self.fixes(cx)
    }

    /// Runs the check for a report: the findings [`Check::run`] reports,
    /// and the sessions the check ran for but could not judge, which only
    /// running it can tell. By default it judges every session.
    fn judge(&self, cx: &Context) -> Result<Judged, CheckError> {
        Ok(Judged {
            findings: self.run(cx)?,
            unjudged: Vec::new(),
        })
    }

    /// Judges the check using models shared within this report.
    fn judge_in(&self, cx: &Context, _run: &mut CheckRun) -> Result<Judged, CheckError> {
        self.judge(cx)
    }
}

/// What a check gave a report ([`Check::judge`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Judged {
    /// The findings.
    pub findings: Vec<Finding>,
    /// Each session the check could not judge, with the reason: one of
    /// [`Skipped`]'s.
    pub unjudged: Vec<(Session, &'static str)>,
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
    /// Skip the checks that ask the real programs even where they may run,
    /// for a command that starts none (`report`).
    pub skip_programs: bool,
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

/// The Regolith sessions installed under the root: a session is installed
/// when its session file exists, the rule the GSettings checks judge
/// sessions by (see [`gsettings::sessions`](crate::gsettings::sessions)).
/// Empty when neither is, or when the files cannot be read.
pub fn installed_sessions(fs: &RootFs) -> Vec<Session> {
    crate::gsettings::sessions(fs)
        .map(|infos| {
            infos
                .into_iter()
                .filter(|info| info.installed)
                .map(|info| info.session)
                .collect()
        })
        .unwrap_or_default()
}

/// A finding with the Regolith sessions (i3, sway) that are not installed
/// taken out of its sessions. It is left as it is when nothing is
/// installed, or when it names no installed Regolith session: a check that
/// tags a finding with one session only has judged that session on purpose.
fn only_installed(mut finding: Finding, installed: &[Session]) -> Finding {
    let regolith = |s: &Session| matches!(s, Session::I3 | Session::Sway);
    let kept: Vec<Session> = finding
        .sessions
        .iter()
        .copied()
        .filter(|s| !regolith(s) || installed.contains(s))
        .collect();
    if kept.iter().any(regolith) {
        finding.sessions = kept;
    }
    finding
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

    /// Runs the selected checks and collects a finished [`Report`]. Each
    /// finding names only the Regolith sessions installed under the root
    /// (see [`installed_sessions`]), then the selection scopes it. A check
    /// that needs a session is skipped, and listed as such, when there is
    /// no session data at all. A check that could not judge a session the
    /// selection covers is listed as skipped too, with the reason it gives
    /// ([`Check::judge`]), its findings about the other sessions kept. Once
    /// all have run, each check that ran reconciles the findings
    /// ([`Check::reconcile`]).
    pub fn run(&self, cx: &Context, selection: &Selection) -> Report {
        let quiet;
        let cx = if selection.skip_programs {
            quiet = cx.without_programs();
            &quiet
        } else {
            cx
        };
        let mut report = Report::default();
        let mut ran = Vec::new();
        let mut findings = Vec::new();
        let mut run = CheckRun {
            session: selection.session,
            ..CheckRun::default()
        };
        let installed = installed_sessions(&cx.fs);
        let system = PackageSystem::of(&cx.fs).ok();
        for check in self.iter().filter(|c| selection.matches(&c.info())) {
            let id = check.info().id;
            report.checks.push(id);
            if let Some(wanted) = check.package_system() {
                if system.is_some_and(|s| s != wanted) {
                    report.skipped.push(Skipped {
                        id,
                        reason: match wanted {
                            PackageSystem::Dpkg => Skipped::NEEDS_DPKG,
                            PackageSystem::Rpm => Skipped::NEEDS_RPM,
                        }
                        .to_owned(),
                    });
                    continue;
                }
            }
            if check.needs_session() && !cx.probes.has_session_data() {
                report.skipped.push(Skipped {
                    id,
                    reason: Skipped::NEEDS_SESSION.to_owned(),
                });
                continue;
            }
            if check.needs_programs() && (selection.skip_programs || !cx.programs_allowed()) {
                report.skipped.push(Skipped {
                    id,
                    reason: Skipped::NEEDS_PROGRAMS.to_owned(),
                });
                continue;
            }
            match check.judge_in(cx, &mut run) {
                Ok(judged) => {
                    findings.extend(judged.findings);
                    let reason = judged
                        .unjudged
                        .iter()
                        .find(|(session, _)| selection.session.is_none_or(|s| s == *session))
                        .map(|(_, reason)| *reason);
                    if let Some(reason) = reason {
                        report.skipped.push(Skipped {
                            id,
                            reason: reason.to_owned(),
                        });
                    }
                    ran.push(check);
                }
                Err(e) => report.failures.push(CheckFailure {
                    id,
                    message: e.to_string(),
                }),
            }
        }
        for check in ran {
            check.reconcile(cx, &mut findings);
        }
        // On Fedora Atomic, dnf advice becomes rpm-ostree's (see
        // [`atomic`](crate::atomic)); a root whose files cannot tell keeps
        // the advice as the checks wrote it.
        let atomic = crate::atomic::is_atomic(&cx.fs).unwrap_or(false);
        report.findings = findings
            .into_iter()
            .map(|f| if atomic { crate::atomic::finding(f) } else { f })
            .filter_map(|f| selection.scope(only_installed(f, &installed)))
            .collect();
        use crate::session::settings::Layers;
        let layers =
            [Session::I3, Session::Sway].map(|session| (session, std::cell::OnceCell::new()));
        for finding in &mut report.findings {
            for evidence in &mut finding.evidence {
                if evidence.layer.is_some() {
                    continue;
                }
                let Some(path) = evidence.path.as_deref() else {
                    continue;
                };
                if !["Xresources", "looks", "/flags", "/config", "/env"]
                    .iter()
                    .any(|part| path.contains(part))
                {
                    continue;
                }
                evidence.layer = layers
                    .iter()
                    .filter(|(session, _)| {
                        finding.sessions.is_empty() || finding.sessions.contains(session)
                    })
                    .filter_map(|(session, layer)| {
                        layer
                            .get_or_init(|| Layers::for_context(cx, *session))
                            .layer_of(path)
                    })
                    .min()
                    .map(|layer| layer.to_string());
            }
        }
        report.finish_keeping(|id| self.keeps_order(id));
        report
    }

    /// Whether the check with this id keeps the order of its findings (see
    /// [`Check::keeps_order`]).
    pub fn keeps_order(&self, id: CheckId) -> bool {
        self.get(id).is_some_and(|c| c.keeps_order())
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

    /// A check whose one finding advises a dnf command.
    struct Advises;

    impl Check for Advises {
        fn info(&self) -> CheckInfo {
            CheckInfo {
                id: CheckId::new(Area::Pkg, 7),
                title: "advises",
                sessions: &[Session::I3, Session::Sway],
                fix_class: FixClass::Guided,
            }
        }

        fn run(&self, _cx: &Context) -> Result<Vec<Finding>, CheckError> {
            Ok(vec![
                Finding::new(self.info().id, Severity::Warning, "changed").with_fix(
                    FixClass::Guided,
                    "Restore it with `sudo dnf reinstall regolith-wm-config`.",
                ),
            ])
        }
    }

    #[test]
    fn dnf_advice_is_rewritten_on_fedora_atomic_only() {
        let mut r = Registry::new();
        r.register(Box::new(Advises));
        let tree = crate::testutil::TempTree::new();
        let advice = |tree: &crate::testutil::TempTree| {
            let cx = Context::new(RootFs::new(tree.root()).unwrap());
            r.run(&cx, &Selection::default()).findings[0].fixes[0]
                .summary
                .clone()
        };
        let plain = "Restore it with `sudo dnf reinstall regolith-wm-config`.";
        tree.file("/etc/os-release", "ID=fedora\nVERSION_ID=44\n");
        assert_eq!(advice(&tree), plain);
        tree.file(
            "/etc/os-release",
            "ID=fedora\nVERSION_ID=44\nVARIANT_ID=kinoite\n",
        );
        assert!(
            advice(&tree).starts_with(
                "On Fedora Atomic, dnf cannot change the image's packages: `sudo dnf reinstall regolith-wm-config` does not work there"
            ),
            "{}",
            advice(&tree)
        );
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

    /// A check that judges the running session.
    struct NeedsSession;

    impl Check for NeedsSession {
        fn info(&self) -> CheckInfo {
            CheckInfo {
                id: CheckId::new(Area::Cfg, 12),
                title: "needs a session",
                sessions: &[Session::I3, Session::Sway],
                fix_class: FixClass::ReportOnly,
            }
        }

        fn needs_session(&self) -> bool {
            true
        }

        fn run(&self, _cx: &Context) -> Result<Vec<Finding>, CheckError> {
            Ok(vec![Finding::new(self.info().id, Severity::Info, "judged")])
        }
    }

    #[test]
    fn checks_of_the_session_run_only_with_session_data() {
        let mut r = Registry::new();
        r.register(Box::new(NeedsSession));
        assert_eq!(format!("{r:?}"), "[CheckId { area: Cfg, number: 12 }]");
        let outcome = |cx: &Context| {
            let report = r.run(cx, &Selection::default());
            let skipped: Vec<String> = report.skipped.iter().map(|s| s.reason.clone()).collect();
            (report.findings.len(), skipped)
        };
        assert_eq!(
            outcome(&context()),
            (0, vec![Skipped::NEEDS_SESSION.to_owned()])
        );
        let mut cx = context();
        cx.probes = Arc::new(crate::probe::Probes::replay(crate::probe::Recording {
            session: Some(Session::Sway),
            socket: None,
            recorded_at: None,
            probes: std::collections::BTreeMap::new(),
        }));
        assert_eq!(outcome(&cx), (1, vec![]));
    }

    /// A check that says it asks the real programs (it starts none).
    struct AsksPrograms;

    impl Check for AsksPrograms {
        fn info(&self) -> CheckInfo {
            CheckInfo {
                id: CheckId::new(Area::Cfg, 11),
                title: "asks programs",
                sessions: &[Session::I3, Session::Sway],
                fix_class: FixClass::ReportOnly,
            }
        }

        fn needs_programs(&self) -> bool {
            true
        }

        fn run(&self, _cx: &Context) -> Result<Vec<Finding>, CheckError> {
            Ok(vec![Finding::new(self.info().id, Severity::Info, "ran")])
        }
    }

    #[test]
    fn checks_that_need_programs_run_only_where_programs_may_start() {
        let mut r = Registry::new();
        r.register(Box::new(AsksPrograms));
        let outcome = |cx: &Context, selection: &Selection| {
            let report = r.run(cx, selection);
            let skipped: Vec<String> = report.skipped.iter().map(|s| s.reason.clone()).collect();
            (report.findings.len(), skipped)
        };
        let slash = Context::new(RootFs::new("/").unwrap());
        assert_eq!(outcome(&slash, &Selection::default()), (1, vec![]));
        // `report` starts no program, even for the root `/`.
        let report = Selection {
            skip_programs: true,
            ..Selection::default()
        };
        let skipped = (0, vec![Skipped::NEEDS_PROGRAMS.to_owned()]);
        assert_eq!(outcome(&slash, &report), skipped);
        // Another root: the programs would read the real system.
        assert_eq!(outcome(&context(), &Selection::default()), skipped);
    }

    /// A check that withdraws APT-001's findings once everything has run.
    struct Overrules;

    impl Check for Overrules {
        fn info(&self) -> CheckInfo {
            CheckInfo {
                id: CheckId::new(Area::Apt, 3),
                title: "overrules",
                sessions: &[Session::I3, Session::Sway],
                fix_class: FixClass::ReportOnly,
            }
        }

        fn run(&self, _cx: &Context) -> Result<Vec<Finding>, CheckError> {
            Ok(Vec::new())
        }

        fn reconcile(&self, _cx: &Context, findings: &mut Vec<Finding>) {
            findings.retain(|f| f.id != CheckId::new(Area::Apt, 1));
        }
    }

    #[test]
    fn checks_that_ran_reconcile_the_findings_of_the_run() {
        let mut r = registry();
        r.register(Box::new(Overrules));
        let ids = |selection: &Selection| -> Vec<String> {
            r.run(&context(), selection)
                .findings
                .iter()
                .map(|f| f.id.to_string())
                .collect()
        };
        assert_eq!(ids(&Selection::default()), ["PWR-001"]);
        // Not selected, it reconciles nothing.
        let apt1 = Selection {
            ids: vec![CheckId::new(Area::Apt, 1)],
            ..Selection::default()
        };
        assert_eq!(ids(&apt1), ["APT-001"]);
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
    fn findings_name_only_the_installed_sessions() {
        let tree = crate::testutil::TempTree::new();
        let mut r = Registry::new();
        r.register(Box::new(Mixed));
        let shown = |session| -> Vec<(String, Vec<Session>)> {
            let cx = Context::new(RootFs::new(tree.root()).unwrap());
            let selection = Selection {
                session,
                ..Selection::default()
            };
            r.run(&cx, &selection)
                .findings
                .into_iter()
                .map(|f| (f.message, f.sessions))
                .collect()
        };
        let (i3, sway) = (vec![Session::I3], vec![Session::Sway]);
        let both = vec![Session::I3, Session::Sway];
        let pairs = |list: &[(&str, &Vec<Session>)]| -> Vec<(String, Vec<Session>)> {
            list.iter()
                .map(|(m, s)| ((*m).to_owned(), (*s).clone()))
                .collect()
        };
        // Neither session installed: the tags stay as the check gave them.
        assert_eq!(
            shown(None),
            pairs(&[
                ("sway only", &sway),
                ("i3 only", &i3),
                ("both", &both),
                ("no session", &vec![]),
            ])
        );
        // Only sway installed.
        tree.file(
            "/usr/share/wayland-sessions/regolith-wayland.desktop",
            "[Desktop Entry]\nName=Regolith on Wayland\n",
        );
        assert_eq!(installed_sessions(&RootFs::new(tree.root()).unwrap()), sway);
        assert_eq!(
            shown(None),
            pairs(&[
                ("sway only", &sway),
                ("i3 only", &i3),
                ("both", &sway),
                ("no session", &vec![]),
            ])
        );
        // The finding about both sessions is about sway alone here, so the
        // i3 selection does not show it.
        assert_eq!(
            shown(Some(Session::I3)),
            pairs(&[("i3 only", &i3), ("no session", &vec![])])
        );
        // Both installed.
        tree.file(
            "/usr/share/xsessions/regolith-x11.desktop",
            "[Desktop Entry]\nName=Regolith on X11\n",
        );
        assert_eq!(shown(None)[2], ("both".to_owned(), both));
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

    /// A check about one package system.
    struct OfSystem(CheckId, PackageSystem);

    impl Check for OfSystem {
        fn info(&self) -> CheckInfo {
            CheckInfo {
                id: self.0,
                title: "package system",
                sessions: &[Session::I3, Session::Sway],
                fix_class: FixClass::ReportOnly,
            }
        }

        fn package_system(&self) -> Option<PackageSystem> {
            Some(self.1)
        }

        fn run(&self, _cx: &Context) -> Result<Vec<Finding>, CheckError> {
            Ok(vec![Finding::new(self.0, Severity::Info, "ran")])
        }
    }

    /// A check that judged i3 and could not judge sway.
    struct HalfJudged;

    impl Check for HalfJudged {
        fn info(&self) -> CheckInfo {
            CheckInfo {
                id: CheckId::new(Area::Cfg, 11),
                title: "half judged",
                sessions: &[Session::I3, Session::Sway],
                fix_class: FixClass::ReportOnly,
            }
        }

        fn run(&self, cx: &Context) -> Result<Vec<Finding>, CheckError> {
            Ok(self.judge(cx)?.findings)
        }

        fn judge(&self, _cx: &Context) -> Result<Judged, CheckError> {
            Ok(Judged {
                findings: vec![
                    Finding::new(self.info().id, Severity::Error, "i3 says no")
                        .with_sessions(&[Session::I3]),
                ],
                unjudged: vec![(Session::Sway, Skipped::RUNS_COMMANDS)],
            })
        }
    }

    #[test]
    fn a_session_a_check_could_not_judge_lists_it_as_skipped() {
        let mut r = Registry::new();
        r.register(Box::new(HalfJudged));
        let run = |session| {
            let report = r.run(
                &context(),
                &Selection {
                    session,
                    ..Selection::default()
                },
            );
            let found: Vec<String> = report.findings.iter().map(|f| f.message.clone()).collect();
            let skipped: Vec<(String, String)> = report
                .skipped
                .iter()
                .map(|s| (s.id.to_string(), s.reason.clone()))
                .collect();
            (report.checks.len(), found, skipped)
        };
        let skipped = vec![("CFG-011".to_owned(), "runs-commands".to_owned())];
        // Both sessions: the findings about i3 and the skip for sway.
        assert_eq!(
            run(None),
            (1, vec!["i3 says no".to_owned()], skipped.clone())
        );
        assert_eq!(run(Some(Session::Sway)), (1, Vec::new(), skipped));
        // i3 alone was judged.
        assert_eq!(
            run(Some(Session::I3)),
            (1, vec!["i3 says no".to_owned()], Vec::new())
        );
        // A skip does not change the exit status.
        let report = r.run(
            &context(),
            &Selection {
                session: Some(Session::Sway),
                ..Selection::default()
            },
        );
        assert_eq!(report.exit_status(), crate::report::ExitStatus::Clean);
        // Run alone, it reports what it judged.
        let found = HalfJudged.run(&context()).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].message, "i3 says no");
    }

    #[test]
    fn checks_of_the_other_package_system_are_skipped() {
        let mut r = Registry::new();
        r.register(Box::new(OfSystem(
            CheckId::new(Area::Apt, 1),
            PackageSystem::Dpkg,
        )));
        r.register(Box::new(OfSystem(
            CheckId::new(Area::Dnf, 1),
            PackageSystem::Rpm,
        )));
        let tree = crate::testutil::TempTree::new();
        let run = || {
            let report = r.run(
                &Context::new(RootFs::new(tree.root()).unwrap()),
                &Selection::default(),
            );
            let ran: Vec<String> = report.findings.iter().map(|f| f.id.to_string()).collect();
            let skipped: Vec<(String, String)> = report
                .skipped
                .iter()
                .map(|s| (s.id.to_string(), s.reason.clone()))
                .collect();
            (report.checks.len(), ran, skipped)
        };
        assert_eq!(
            run(),
            (
                2,
                vec!["APT-001".to_owned()],
                vec![("DNF-001".to_owned(), "needs-rpm".to_owned())]
            )
        );
        tree.file("/etc/os-release", "ID=fedora\n");
        assert_eq!(
            run(),
            (
                2,
                vec!["DNF-001".to_owned()],
                vec![("APT-001".to_owned(), "needs-dpkg".to_owned())]
            )
        );
    }
}
