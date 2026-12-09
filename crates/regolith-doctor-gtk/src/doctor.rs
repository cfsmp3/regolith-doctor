//! The window's way into the doctor's core: the same report as `check`,
//! the same plan as `fix --dry-run`, the same writes as `fix` and `undo`,
//! and the same list as `history`, for one root, home and snapshot.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use doctor_core::fix::{Change, FixError, Plan, Reason, Stores, Transaction};
use doctor_core::invocation::{self, sudo_fix_command};
use doctor_core::probe::{LiveEnv, Probes, Recording};
use doctor_core::{CheckId, Context, Report, RootFs, Selection};

/// What one window inspects: the root, the home inside it, and the
/// recorded session it replays, if any.
#[derive(Debug, Clone)]
pub struct Target {
    fs: RootFs,
    home: Option<PathBuf>,
    recording: Option<Recording>,
    live: bool,
}

/// One look at the system: the report of every check, the fix plan with
/// the changes it makes when every fix is accepted, and the transactions.
#[derive(Debug)]
pub struct Scan {
    /// The report of every check, for both sessions.
    pub report: Report,
    /// The plan of every check with fixes, or why it could not be made.
    pub plan: Result<Planned, String>,
    /// The transactions of both stores, oldest first.
    pub history: Vec<Transaction>,
}

/// A fix plan and the changes it makes when every fix is accepted.
#[derive(Debug)]
pub struct Planned {
    /// The plan.
    pub plan: Plan,
    /// One change per file, as `fix --dry-run` shows them.
    pub changes: Vec<Change>,
}

impl Target {
    /// The target of `--root`, `--home` and `--snapshot`, refused as the
    /// command line refuses them: a root that is not a directory, or a
    /// snapshot that cannot be read or is not valid.
    pub fn new(root: &Path, home: Option<&Path>, snapshot: Option<&Path>) -> Result<Self, String> {
        let fs = RootFs::new(root).map_err(|e| e.to_string())?;
        let recording = snapshot
            .map(doctor_core::probe::snapshot::load)
            .transpose()
            .map_err(|e| e.to_string())?;
        let live = invocation::is_live_root(root);
        Ok(Target {
            fs,
            home: invocation::home(home, live),
            recording,
            live,
        })
    }

    /// The context of one run. Only the root `/` without a snapshot asks
    /// the running session, as `check` (with the journal) and `fix`
    /// (without it) do; every other run asks nobody and starts nothing.
    fn context(&self, journal: bool) -> Context {
        let probes = match &self.recording {
            Some(recording) => Probes::replay(recording.clone()),
            None if self.live => Probes::live(LiveEnv::from_process(), self.home.clone(), journal),
            None => Probes::off(),
        };
        Context {
            fs: self.fs.clone(),
            home: self.home.clone(),
            user: None,
            probes: Arc::new(probes),
            runs: Arc::default(),
        }
    }

    /// The transaction stores: the root's and, with a home, the home's.
    fn stores(&self) -> Stores {
        Stores::new(self.fs.clone(), self.home.as_deref().and_then(Path::to_str))
    }

    /// Runs every check, makes the fix plan and reads the history. Writes
    /// nothing: an interrupted transaction is left for `fix` or `undo` to
    /// roll back.
    pub fn scan(&self) -> Scan {
        let registry = doctor_checks::registry();
        let report = registry.run(&self.context(true), &Selection::default());
        let plan = Plan::build(&self.context(false), &registry, &[])
            .map_err(text)
            .and_then(|mut plan| {
                // The window performs no action in the running session: an
                // action is left to the user, as without a session.
                plan.without_session();
                let changes = plan.changes(&plan.all()).map_err(text)?;
                Ok(Planned { plan, changes })
            });
        let history = self
            .stores()
            .history()
            .map(|(transactions, _)| transactions)
            .unwrap_or_default();
        Scan {
            report,
            plan,
            history,
        }
    }

    /// Applies the plan as `fix` does when the guided fixes `chosen` (plan
    /// item indices) are accepted and every other guided fix is declined.
    /// Returns the outcome, one line per entry.
    pub fn apply(&self, plan: &Plan, chosen: &[usize]) -> Vec<String> {
        let stores = self.stores();
        if let Err(e) = stores.recover() {
            return vec![refused(&e)];
        }
        let items = plan.items();
        let mut accepted = vec![false; items.len()];
        let order = plan.confirmation_order();
        for &index in &order {
            accepted[index] = !items[index].is_guided() || chosen.contains(&index);
        }
        let applied = match plan.apply(&stores, &accepted) {
            Ok(applied) => applied,
            Err(e) => return vec![refused(&e)],
        };
        let mut lines: Vec<String> = applied
            .transactions
            .iter()
            .map(|txid| format!("transaction {txid}"))
            .collect();
        let declined = order.iter().filter(|&&i| !accepted[i]).map(|&i| {
            let item = &items[i];
            let path = item.paths().first().map(|p| p.to_string());
            (item.finding.id, path.unwrap_or_default(), Reason::Declined)
        });
        let skipped: Vec<(CheckId, String, Reason)> = applied
            .skipped
            .iter()
            .map(|skip| (items[skip.item].finding.id, skip.path.clone(), skip.reason))
            .chain(declined)
            .collect();
        lines.extend(
            skipped
                .iter()
                .map(|(id, path, reason)| format!("skipped {id} {path} ({reason})")),
        );
        lines.extend(
            skipped
                .iter()
                .filter(|(_, _, reason)| matches!(reason, Reason::NeedsRoot | Reason::NotPermitted))
                .map(|(id, _, _)| format!("needs root: {}", sudo_fix_command(plan.root(), *id))),
        );
        if lines.is_empty() {
            lines.push("nothing to apply".to_owned());
        }
        lines
    }

    /// Undoes transaction `txid`, or the newest `applied` one, as `undo`
    /// does. Returns the outcome.
    pub fn undo(&self, txid: Option<&str>) -> String {
        let stores = self.stores();
        if let Err(e) = stores.recover() {
            return refused(&e);
        }
        match stores.undo(txid) {
            Ok(tx) => format!("undone {}", tx.txid),
            Err(e) => refused(&e),
        }
    }
}

/// The text of a plan, or of its changes, that could not be made.
fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// The outcome line of a refusal: its reason word, or for an error that
/// has none, its message.
fn refused(error: &FixError) -> String {
    let word = error.reason().map(|reason| reason.to_string());
    format!("refused: {}", word.unwrap_or(error.to_string()))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::os::unix::fs::PermissionsExt;

    use doctor_core::Session;
    use doctor_core::testutil::TempTree;

    use super::*;
    use crate::fixtures::{self, LIST, TRUSTED, USER_FILE, read};

    fn target(tree: &TempTree) -> Target {
        Target::new(tree.root(), Some(Path::new("/home/user")), None).unwrap()
    }

    /// The plan of a scan, and the indices of its guided items.
    fn planned(scan: Scan) -> (Plan, Vec<usize>) {
        let planned = scan.plan.unwrap();
        let guided = (0..planned.plan.items().len())
            .filter(|&i| planned.plan.items()[i].is_guided())
            .collect();
        (planned.plan, guided)
    }

    fn mode(tree: &TempTree, path: &str, mode: u32) {
        std::fs::set_permissions(tree.path(path), std::fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn a_refusal_names_its_reason_or_says_what_went_wrong() {
        let changed = FixError::Changed {
            message: "/etc/a changed".to_owned(),
            paths: vec!["/etc/a".to_owned()],
        };
        assert_eq!(refused(&changed), "refused: changed");
        let plan = FixError::Plan("APT-001 failed to run: denied".to_owned());
        assert_eq!(refused(&plan), format!("refused: {plan}"));
    }

    #[test]
    fn a_root_that_is_no_directory_or_a_bad_snapshot_is_refused() {
        assert!(Target::new(Path::new("/nonexistent/root"), None, None).is_err());
        let tree = fixtures::tree();
        let missing = tree.path("/no-snapshot");
        let error = Target::new(tree.root(), None, Some(&missing)).unwrap_err();
        assert!(error.contains("no-snapshot"), "{error}");
    }

    #[test]
    fn a_snapshot_is_replayed_another_root_asks_nobody_and_the_running_system_is_asked() {
        let tree = fixtures::tree();
        let recording = Recording {
            session: Some(Session::Sway),
            socket: None,
            recorded_at: None,
            probes: BTreeMap::new(),
        };
        let snapshot = tree.path("/snapshot");
        doctor_core::probe::snapshot::save(&snapshot, &recording.to_json()).unwrap();
        let replayed = Target::new(tree.root(), None, Some(&snapshot)).unwrap();
        let cx = replayed.context(true);
        assert_eq!(cx.probes.session(), Some(Session::Sway));
        assert!(!cx.probes.is_live());
        assert_eq!(cx.home, None);
        let other = target(&tree);
        let cx = other.context(false);
        assert!(!cx.probes.is_live() && !cx.probes.has_session_data());
        assert_eq!(cx.home.as_deref(), Some(Path::new("/home/user")));
        // The root `/` without a snapshot asks the running session.
        let live = Target {
            live: true,
            ..target(&tree)
        };
        assert!(live.context(true).probes.is_live());
    }

    #[test]
    fn a_scan_reports_plans_and_lists_without_writing() {
        let tree = fixtures::tree();
        let scan = target(&tree).scan();
        assert!(!scan.report.findings.is_empty());
        assert!(scan.history.is_empty());
        let planned = scan.plan.unwrap();
        let paths: Vec<&str> = planned.changes.iter().map(|c| c.path.as_str()).collect();
        assert!(
            paths.contains(&LIST) && paths.contains(&TRUSTED) && paths.contains(&USER_FILE),
            "{paths:?}"
        );
        assert!(read(&tree, LIST).contains(" plucky v3.5"));
        assert!(!tree.path("/var/lib/regolith-doctor").exists());
    }

    #[test]
    fn a_check_that_cannot_run_leaves_no_plan_and_a_store_that_is_a_file_no_history() {
        let tree = fixtures::tree();
        tree.file("/var/lib/regolith-doctor", "not a directory");
        mode(&tree, "/etc/apt/sources.list.d", 0o000);
        let scan = target(&tree).scan();
        mode(&tree, "/etc/apt/sources.list.d", 0o755);
        let error = scan.plan.unwrap_err();
        assert!(error.contains("failed to run"), "{error}");
        assert!(scan.history.is_empty());
    }

    #[test]
    fn applying_the_chosen_fixes_and_declining_the_rest() {
        let tree = fixtures::tree();
        let target = target(&tree);
        let (plan, guided) = planned(target.scan());
        assert_eq!(guided.len(), 2, "{guided:?}");
        let lines = target.apply(&plan, &guided[..1]);
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert!(
            lines[0].starts_with("transaction ") && lines[1].starts_with("transaction "),
            "{lines:?}"
        );
        assert!(
            lines[2].starts_with("skipped ") && lines[2].ends_with(" (declined)"),
            "{lines:?}"
        );
        let history = target.scan().history;
        assert_eq!(history.len(), 2);
        assert!(!read(&tree, USER_FILE).contains("i3-wm."));
        // Undo the newest, then a named one, then there is nothing left.
        let newest = target.undo(None);
        assert!(newest.starts_with("undone "), "{newest}");
        let named = history
            .iter()
            .map(|tx| tx.txid.clone())
            .find(|txid| !newest.ends_with(txid.as_str()))
            .unwrap();
        assert_eq!(target.undo(Some(&named)), format!("undone {named}"));
        assert_eq!(read(&tree, USER_FILE), "i3-wm.gaps.inner.size: 8\n");
        assert!(read(&tree, LIST).contains(" plucky v3.5"));
        // Nothing applied is left, and no transaction has that id.
        assert_eq!(target.undo(None), "refused: changed");
        assert_eq!(
            target.undo(Some("20000101T000000.000000000Z")),
            "refused: changed"
        );
    }

    #[test]
    fn nothing_to_apply_and_fixes_that_need_root() {
        let tree = TempTree::new();
        tree.file("/etc/os-release", "ID=ubuntu\nVERSION_ID=\"26.04\"\n");
        let empty = Target::new(tree.root(), None, None).unwrap();
        let (plan, _) = planned(empty.scan());
        assert_eq!(empty.apply(&plan, &[]), ["nothing to apply"]);
        let tree = fixtures::tree();
        let target = target(&tree);
        let (plan, guided) = planned(target.scan());
        // The sources folder cannot be written: every apt fix is skipped.
        mode(&tree, "/etc/apt/sources.list.d", 0o555);
        let lines = target.apply(&plan, &guided);
        mode(&tree, "/etc/apt/sources.list.d", 0o755);
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("skipped ") && l.ends_with(" (not-permitted)")),
            "{lines:?}"
        );
        assert!(
            lines.iter().any(|l| l.starts_with("needs root: sudo ")),
            "{lines:?}"
        );
    }

    #[test]
    fn a_changed_root_and_an_interrupted_transaction_that_cannot_be_rolled_back_refuse() {
        let tree = fixtures::tree();
        let target = target(&tree);
        let (plan, guided) = planned(target.scan());
        tree.file(LIST, "deb http://elsewhere/ubuntu resolute main\n");
        let lines = target.apply(&plan, &guided);
        assert_eq!(lines, ["refused: changed"]);
        let tree = fixtures::tree();
        let target = self::target(&tree);
        let (plan, guided) = planned(target.scan());
        target.apply(&plan, &guided);
        let dir = tree.path("/var/lib/regolith-doctor");
        let system = std::fs::read_dir(&dir)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        // Interrupted, and its backups are gone.
        let journal = system.join("journal");
        let text = std::fs::read_to_string(&journal).unwrap();
        let body = text
            .split_once('\n')
            .unwrap()
            .1
            .replace("\"applied\"", "\"applying\"");
        std::fs::write(
            &journal,
            format!("{}\n{body}", doctor_core::sha256::hex(body.as_bytes())),
        )
        .unwrap();
        std::fs::remove_dir_all(system.join("backup")).unwrap();
        let (plan, guided) = planned(target.scan());
        let lines = target.apply(&plan, &guided);
        assert_eq!(lines, ["refused: rollback-failed"]);
        assert_eq!(target.undo(None), "refused: rollback-failed");
    }
}
