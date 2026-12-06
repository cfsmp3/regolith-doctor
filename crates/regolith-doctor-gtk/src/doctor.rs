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
            .map_err(|e| e.to_string())
            .and_then(|mut plan| {
                // The window performs no action in the running session: an
                // action is left to the user, as without a session.
                plan.without_session();
                let changes = plan.changes(&plan.all()).map_err(|e| e.to_string())?;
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

/// The outcome line of a refusal: its reason word, or for an error that
/// has none, its message.
fn refused(error: &FixError) -> String {
    match error.reason() {
        Some(reason) => format!("refused: {reason}"),
        None => format!("refused: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_root_that_is_no_directory_is_refused() {
        assert!(Target::new(Path::new("/nonexistent/root"), None, None).is_err());
    }
}
