//! The `fix`, `undo` and `history` commands: confirmation and output on top
//! of the engine in `doctor_core::fix`. The console front end shares the
//! order of asking, the writing of the accepted fixes and the result text.

use std::io::{self, BufRead, Write};
use std::path::Path;
use std::sync::Arc;

use doctor_core::fix::{
    ActionDoc, Applied, ChangeDoc, FixError, Item, ManualDoc, PLAN_SCHEMA_VERSION, Plan, PlanDoc,
    Reason, SessionAction, Stores, Transaction,
};
use doctor_core::invocation::{root_option, sudo_fix_command};
use doctor_core::probe::action::{self, Kind};
use doctor_core::probe::{LiveEnv, Probes};
use doctor_core::{Check, CheckId, Context, ExitStatus, RootFs, Session};
use serde::Serialize;

use crate::Failure;
use crate::cli::Global;

/// What `fix` was asked to do.
pub struct FixArgs<'a> {
    pub dry_run: bool,
    pub ids: &'a [CheckId],
    pub yes: bool,
    pub plan: Option<&'a Path>,
}

fn open(global: &Global) -> Result<RootFs, Failure> {
    RootFs::new(&global.root).map_err(|e| Failure::Error(e.to_string()))
}

/// The transaction stores: the root's and, with a home, the home's.
pub(crate) fn stores(global: &Global, fs: RootFs) -> Stores {
    let home = crate::home(global);
    Stores::new(fs, home.as_deref().and_then(Path::to_str))
}

/// Refuses ids that name no implemented check, as `check --id` does.
fn check_ids(ids: &[CheckId]) -> Result<(), Failure> {
    let registry = doctor_checks::registry();
    for wanted in ids {
        if registry.get(*wanted).is_none() {
            return Err(match doctor_checks::docs::doc(*wanted) {
                Some(_) => Failure::NotImplemented(format!("check {wanted}")),
                None => Failure::Error(format!("unknown check {wanted}")),
            });
        }
    }
    Ok(())
}

pub fn fix(
    global: &Global,
    probes: Arc<Probes>,
    args: &FixArgs<'_>,
) -> Result<ExitStatus, Failure> {
    check_ids(args.ids)?;
    let stored = match args.plan {
        Some(path) => {
            let bytes = std::fs::read(path)
                .map_err(|e| Failure::Error(format!("cannot read {}: {e}", path.display())))?;
            let doc: PlanDoc = serde_json::from_slice(&bytes)
                .map_err(|e| Failure::Error(format!("{} is not a plan: {e}", path.display())))?;
            if doc.schema_version != PLAN_SCHEMA_VERSION {
                return Err(Failure::Error(format!(
                    "{} is a plan of schema version {}, not {PLAN_SCHEMA_VERSION}",
                    path.display(),
                    doc.schema_version
                )));
            }
            check_ids(&doc.ids)?;
            Some(doc)
        }
        None => None,
    };
    let fs = open(global)?;
    let state = stores(global, fs.clone());
    // A dry run writes nothing, so it completes no interrupted transaction.
    if !args.dry_run {
        recover(&state, global.json)?;
    }
    let cx = Context {
        fs,
        home: crate::home(global),
        user: global.user.clone(),
        probes,
        runs: Arc::default(),
    };
    let ids = stored.as_ref().map_or(args.ids, |doc| doc.ids.as_slice());
    let registry = doctor_checks::registry();
    let mut plan = match Plan::build(&cx, &registry, ids) {
        Ok(plan) => plan,
        Err(e) => return Err(Failure::Error(e.to_string())),
    };
    for warning in plan.warnings() {
        eprintln!("regolith-doctor: {warning}");
    }
    if let Some(doc) = &stored {
        if let Err(e) = plan.verify(doc) {
            return refused(&e, global.json);
        }
        settle_stale_actions(&mut plan, &cx.probes);
    }
    if args.dry_run {
        dry_run(&plan, global.json)
    } else {
        apply(&plan, &state, &cx, args.yes, global.json)
    }
}

/// The actions of a stored plan that the plan made now does not have.
/// One whose session still answers where it was planned has nothing left
/// to do: its findings are gone. Any other is left to the user, since the
/// session it was planned against is not there to act on.
fn settle_stale_actions(plan: &mut Plan, probes: &Probes) {
    let stale: Vec<ActionDoc> = plan.stale_actions().to_vec();
    for doc in &stale {
        let answers =
            probes.is_live() && action::session_at(Path::new(&doc.socket)) == Some(doc.session);
        if !answers {
            plan.leave_to_user(doc);
        }
    }
}

fn dry_run(plan: &Plan, json: bool) -> Result<ExitStatus, Failure> {
    let changes = plan
        .changes(&plan.all())
        .map_err(|e| Failure::Error(e.to_string()))?;
    let manual = plan.manual_docs();
    let actions = plan.action_docs();
    if json {
        print_json(&plan.doc(&changes))?;
    } else {
        let mut out = io::stdout().lock();
        out.write_all(&Plan::diff(&changes))
            .and_then(|()| out.flush())
            .map_err(|e| Failure::Error(format!("cannot write output: {e}")))?;
        for item in &manual {
            for line in manual_lines(item, plan.root()) {
                eprintln!("{line}");
            }
        }
        for action in &actions {
            eprintln!("action {} ({}): {}", action.id, action.kind, action.message);
        }
    }
    Ok(
        if changes.is_empty() && manual.is_empty() && actions.is_empty() {
            ExitStatus::Clean
        } else {
            ExitStatus::Warnings
        },
    )
}

/// An action of `fix`, with how it went.
#[derive(Debug, Serialize)]
struct ActionResultDoc {
    id: CheckId,
    session: Session,
    kind: Kind,
    target: String,
    message: String,
    socket: String,
    outcome: action::Outcome,
    detail: Option<String>,
}

/// Performs the plan's actions in the running session, each once.
fn perform_actions(plan: &Plan, cx: &Context) -> Vec<ActionResultDoc> {
    let Some(env) = cx.probes.env() else {
        return Vec::new();
    };
    plan.action_docs()
        .into_iter()
        .map(|doc| {
            let verdict = perform(&doc.action(), env, cx);
            ActionResultDoc {
                id: doc.id,
                session: doc.session,
                kind: doc.kind,
                target: doc.target,
                message: doc.message,
                socket: doc.socket,
                outcome: verdict.outcome,
                detail: verdict.detail,
            }
        })
        .collect()
}

/// Performs one action. A reload the window manager confirmed is done
/// only when the running configuration no longer differs from the files.
fn perform(planned: &SessionAction, env: &LiveEnv, cx: &Context) -> action::Verdict {
    match planned.kind {
        Kind::RestartUnit => action::restart_unit(env, &planned.target),
        Kind::Reload => {
            let verdict = action::reload(Path::new(&planned.target));
            if verdict.outcome != action::Outcome::Done {
                return verdict;
            }
            let fresh = Context {
                fs: cx.fs.clone(),
                home: cx.home.clone(),
                user: cx.user.clone(),
                probes: Arc::new(Probes::live(env.clone(), cx.home.clone(), false)),
                runs: Arc::clone(&cx.runs),
            };
            match doctor_checks::live::RunningConfig.run(&fresh) {
                Ok(findings) if findings.is_empty() => verdict,
                Ok(_) => action::Verdict {
                    outcome: action::Outcome::Failed,
                    detail: Some(
                        "the window manager reloaded, but the running configuration still differs from the files"
                            .to_owned(),
                    ),
                },
                Err(e) => action::Verdict {
                    outcome: action::Outcome::Failed,
                    detail: Some(format!("the configuration could not be read again: {e}")),
                },
            }
        }
    }
}

/// Asks about every guided fix, unless `yes`, then applies what was
/// accepted, then performs the actions.
fn apply(
    plan: &Plan,
    state: &Stores,
    cx: &Context,
    yes: bool,
    json: bool,
) -> Result<ExitStatus, Failure> {
    let mut answers = io::stdin().lock();
    let accepted = accept_in_order(plan, |index| {
        if yes {
            Ok(true)
        } else {
            confirm(plan, index, &mut answers)
        }
    })?;
    let mut report = match write_accepted(plan, state, &accepted) {
        Ok(report) => report,
        Err(e) => return refused(&e, json),
    };
    report.actions = perform_actions(plan, cx);
    if json {
        print_json(&report)?;
    } else {
        report.print_text();
    }
    let actions_done = report
        .actions
        .iter()
        .all(|a| a.outcome == action::Outcome::Done);
    Ok(if report.skipped.iter().any(|s| not_created(s.reason)) {
        ExitStatus::Errors
    } else if report.skipped.is_empty() && report.manual.is_empty() && actions_done {
        ExitStatus::Clean
    } else {
        ExitStatus::Warnings
    })
}

/// Which items of the plan are applied: every item with edits whose fix is
/// not guided, and each guided one `accept` agrees to. `accept` is asked
/// about the guided items in the order `fix` confirms them.
pub(crate) fn accept_in_order<E>(
    plan: &Plan,
    mut accept: impl FnMut(usize) -> Result<bool, E>,
) -> Result<Vec<bool>, E> {
    let items = plan.items();
    let mut accepted = vec![false; items.len()];
    for index in plan.confirmation_order() {
        accepted[index] = !items[index].is_guided() || accept(index)?;
    }
    Ok(accepted)
}

/// Writes the accepted items' changes and reports what was written and
/// what was not, the declined fixes included. Actions are not performed.
pub(crate) fn write_accepted(
    plan: &Plan,
    state: &Stores,
    accepted: &[bool],
) -> Result<ApplyReport, FixError> {
    let applied = plan.apply(state, accepted)?;
    let declined: Vec<usize> = plan
        .confirmation_order()
        .into_iter()
        .filter(|&i| !accepted[i])
        .collect();
    Ok(ApplyReport::new(plan, &applied, &declined))
}

/// The patch of one plan item alone: what `fix` shows when it asks about
/// that item's fix.
pub(crate) fn item_patch(plan: &Plan, index: usize) -> Result<Vec<u8>, String> {
    let mut only = vec![false; plan.items().len()];
    only[index] = true;
    let changes = plan.changes(&only).map_err(|e| e.to_string())?;
    Ok(Plan::diff(&changes))
}

/// Whether a skip is a file the doctor would not create where the fix
/// names it, rather than a question of rights or a declined fix.
fn not_created(reason: Reason) -> bool {
    matches!(reason, Reason::ThroughLink | Reason::Occupied)
}

/// What is in the way of a file that was not created, and what to do by
/// hand.
fn not_created_detail(reason: Reason, what: &str, root: &str, id: CheckId) -> String {
    let root = root_option(root);
    let by_hand = format!(
        "make the change yourself: `regolith-doctor{root} fix --dry-run --id {id}` shows it"
    );
    match reason {
        Reason::ThroughLink => {
            format!("{what}, and the doctor creates no file through a link; {by_hand}")
        }
        _ => {
            format!("{what}; move it aside and run `regolith-doctor{root} fix` again, or {by_hand}")
        }
    }
}

/// Shows one fix on standard error and reads the answer, one line from
/// standard input: `y` or `yes` in any case accepts; anything else and the
/// end of input decline.
fn confirm(plan: &Plan, index: usize, answers: &mut impl BufRead) -> Result<bool, Failure> {
    let item = &plan.items()[index];
    let patch = item_patch(plan, index).map_err(Failure::Error)?;
    let mut err = io::stderr().lock();
    let (path, line) = item.location();
    let place = match (path, line) {
        (Some(path), Some(line)) => format!("{path}:{line}: "),
        (Some(path), None) => format!("{path}: "),
        _ => String::new(),
    };
    let _ = writeln!(err, "{} {place}{}", item.finding.id, item.finding.message);
    let _ = err.write_all(&patch);
    let _ = write!(err, "Apply this fix? [y/N] ");
    let _ = err.flush();
    let mut answer = String::new();
    let read = answers
        .read_line(&mut answer)
        .map_err(|e| Failure::Error(format!("cannot read the answer: {e}")))?;
    if read == 0 {
        let _ = writeln!(err);
    }
    let answer = answer.trim();
    Ok(answer.eq_ignore_ascii_case("y") || answer.eq_ignore_ascii_case("yes"))
}

/// The command that undoes a transaction: with `sudo` when root owns the
/// transaction, and with the root when it is not `/`.
fn undo_command(root: &str, txid: &str) -> String {
    use std::os::unix::fs::MetadataExt;
    let tx_dir = Path::new(root)
        .join(doctor_core::fix::STATE_DIR.trim_start_matches('/'))
        .join(txid);
    let sudo = if std::fs::metadata(tx_dir).is_ok_and(|meta| meta.uid() == 0) {
        "sudo "
    } else {
        ""
    };
    format!("{sudo}regolith-doctor{} undo {txid}", root_option(root))
}

/// A manual item for people: what and why, then the command that fixes
/// it and the one that undoes it, when it has them.
fn manual_lines(item: &ManualDoc, root: &str) -> Vec<String> {
    let place = match (&item.path, item.line) {
        (Some(path), Some(line)) => format!(" {path}:{line}"),
        (Some(path), None) => format!(" {path}"),
        _ => String::new(),
    };
    let mut lines = vec![format!(
        "manual {}{place} ({}): {}",
        item.id, item.reason, item.message
    )];
    if let Some(command) = &item.command {
        let session = if root == "/" {
            "in your session".to_owned()
        } else {
            format!("in a session of the system at {root}, not on this one")
        };
        lines.push(format!("  run {session}: {command}"));
        if let Some(undo) = &item.undo_command {
            lines.push(format!("  undo it with: {undo}"));
        }
    }
    lines
}

/// A fix that was not applied, in `fix`'s output.
#[derive(Debug, Serialize)]
struct SkipDoc {
    id: CheckId,
    path: String,
    reason: Reason,
    /// The command that would apply it, when rights were the obstacle.
    #[serde(skip_serializing_if = "Option::is_none")]
    command: Option<String>,
    /// For a file that was not created: what is in the way and what to do
    /// by hand.
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
    message: String,
}

/// The result of `fix`.
#[derive(Debug, Serialize)]
pub(crate) struct ApplyReport {
    schema_version: u32,
    root: String,
    transaction: Option<String>,
    transactions: Vec<String>,
    applied: Vec<ChangeDoc>,
    skipped: Vec<SkipDoc>,
    manual: Vec<ManualDoc>,
    actions: Vec<ActionResultDoc>,
}

impl ApplyReport {
    fn new(plan: &Plan, applied: &Applied, declined: &[usize]) -> Self {
        let items = plan.items();
        let mut skipped: Vec<SkipDoc> = applied
            .skipped
            .iter()
            .map(|skip| {
                let item = &items[skip.item];
                let id = item.finding.id;
                let (command, detail) = if not_created(skip.reason) {
                    let what = skip.detail.as_deref().unwrap_or(&skip.path);
                    let detail = not_created_detail(skip.reason, what, plan.root(), id);
                    (None, Some(detail))
                } else {
                    (Some(sudo_fix_command(plan.root(), id)), None)
                };
                SkipDoc {
                    id,
                    path: skip.path.clone(),
                    reason: skip.reason,
                    command,
                    detail,
                    message: item.finding.message.clone(),
                }
            })
            .collect();
        skipped.extend(declined.iter().map(|&index| {
            let item: &Item = &items[index];
            SkipDoc {
                id: item.finding.id,
                path: item
                    .paths()
                    .first()
                    .map(|p| p.to_string())
                    .unwrap_or_default(),
                reason: Reason::Declined,
                command: None,
                detail: None,
                message: item.finding.message.clone(),
            }
        }));
        ApplyReport {
            schema_version: PLAN_SCHEMA_VERSION,
            root: plan.root().to_owned(),
            transaction: applied.transaction.clone(),
            transactions: applied.transactions.clone(),
            applied: applied.changes.iter().map(|c| c.doc()).collect(),
            skipped,
            manual: plan.manual_docs(),
            actions: Vec::new(),
        }
    }

    /// One line per change written: what happened to which file.
    pub(crate) fn applied_lines(&self) -> Vec<String> {
        let ids = |ids: &[CheckId]| {
            ids.iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        };
        self.applied
            .iter()
            .map(|change| {
                let verb = match change.action {
                    doctor_core::fix::Action::Edit => "changed",
                    doctor_core::fix::Action::Remove => "removed",
                    doctor_core::fix::Action::Create => "created",
                    doctor_core::fix::Action::Move => "moved",
                };
                match &change.destination {
                    Some(to) => format!("{verb} {} to {to} ({})", change.path, ids(&change.ids)),
                    None => format!("{verb} {} ({})", change.path, ids(&change.ids)),
                }
            })
            .collect()
    }

    /// One line per transaction written, with the command that reverses it.
    pub(crate) fn transaction_lines(&self) -> Vec<String> {
        self.transactions
            .iter()
            .map(|txid| {
                format!(
                    "transaction {txid}; `{}` reverses it",
                    undo_command(&self.root, txid)
                )
            })
            .collect()
    }

    /// One line per fix not applied: its reason, and the command to run as
    /// root or what to do by hand when there is one.
    pub(crate) fn skipped_lines(&self) -> Vec<String> {
        self.skipped
            .iter()
            .map(|skip| match (&skip.command, &skip.detail) {
                (Some(command), _) => format!(
                    "skipped {} {} ({}): run `{command}`",
                    skip.id, skip.path, skip.reason
                ),
                (None, Some(detail)) => format!(
                    "skipped {} {} ({}): not created: {detail}",
                    skip.id, skip.path, skip.reason
                ),
                (None, None) => format!("skipped {} {} ({})", skip.id, skip.path, skip.reason),
            })
            .collect()
    }

    /// Whether a file of apt's sources was written, so apt must read them
    /// again.
    pub(crate) fn sources_changed(&self) -> bool {
        self.applied
            .iter()
            .any(|c| c.path.starts_with("/etc/apt/sources.list"))
    }

    fn print_text(&self) {
        let lines = [
            self.applied_lines(),
            self.transaction_lines(),
            self.skipped_lines(),
        ];
        for line in lines.iter().flatten() {
            println!("{line}");
        }
        for item in &self.manual {
            for line in manual_lines(item, &self.root) {
                println!("{line}");
            }
        }
        for done in &self.actions {
            let detail = match &done.detail {
                Some(detail) if done.outcome != action::Outcome::Done => format!(": {detail}"),
                _ => String::new(),
            };
            println!(
                "action {} ({}): {}: {}{detail}",
                done.id,
                done.kind,
                done.message,
                done.outcome.as_str()
            );
        }
        if self.sources_changed() {
            println!("{APT_UPDATE_NOTE}");
        }
        if self.applied.is_empty()
            && self.skipped.is_empty()
            && self.manual.is_empty()
            && self.actions.is_empty()
        {
            println!("nothing to fix");
        }
    }
}

/// What `fix` prints after changing apt's sources.
pub(crate) const APT_UPDATE_NOTE: &str = "Run `apt update` so that apt reads the changed sources.";

/// A refusal or a rolled-back failure for people, with its reason word.
pub(crate) fn refusal(error: &FixError) -> String {
    match error.reason() {
        Some(reason) => format!("{error} ({reason})"),
        None => error.to_string(),
    }
}

/// Reports a refusal or a rolled-back failure; the exit status is 3.
fn refused(error: &FixError, json: bool) -> Result<ExitStatus, Failure> {
    #[derive(Serialize)]
    struct ErrorBody<'a> {
        reason: Option<Reason>,
        paths: &'a [String],
        message: String,
    }
    #[derive(Serialize)]
    struct ErrorDoc<'a> {
        error: ErrorBody<'a>,
        #[serde(skip_serializing_if = "Option::is_none")]
        transaction: Option<&'a str>,
    }
    let transaction = match error {
        FixError::WriteFailed { transaction, .. } => transaction.as_deref(),
        FixError::RollbackFailed { transaction, .. } => Some(transaction.as_str()),
        _ => None,
    };
    eprintln!("regolith-doctor: {}", refusal(error));
    if json {
        print_json(&ErrorDoc {
            error: ErrorBody {
                reason: error.reason(),
                paths: error.paths(),
                message: error.to_string(),
            },
            transaction,
        })?;
    }
    Ok(ExitStatus::Failure)
}

/// Completes an interrupted transaction before anything else.
fn recover(state: &Stores, json: bool) -> Result<(), Failure> {
    match state.recover() {
        Ok(recovered) => {
            for txid in recovered {
                eprintln!("regolith-doctor: {}", rolled_back(&txid));
            }
            Ok(())
        }
        Err(e) => {
            refused(&e, json)?;
            Err(Failure::Reported)
        }
    }
}

/// The note about an interrupted transaction that was rolled back.
pub(crate) fn rolled_back(txid: &str) -> String {
    format!("rolled back the interrupted transaction {txid}")
}

/// What `undo` reports for a transaction it undid: the files restored, in
/// the order they were restored, then the transaction.
pub(crate) fn undone_lines(tx: &Transaction) -> Vec<String> {
    tx.paths
        .iter()
        .rev()
        .map(|path| format!("restored {path}"))
        .chain(std::iter::once(format!("transaction {} undone", tx.txid)))
        .collect()
}

/// A transaction in the output of `undo` and `history`.
#[derive(Debug, Serialize)]
struct TransactionDoc {
    txid: String,
    state: &'static str,
    ids: Vec<CheckId>,
    paths: Vec<String>,
}

impl From<&Transaction> for TransactionDoc {
    fn from(tx: &Transaction) -> Self {
        TransactionDoc {
            txid: tx.txid.clone(),
            state: tx.state.as_str(),
            ids: tx.ids.clone(),
            paths: tx.paths.clone(),
        }
    }
}

pub fn undo(global: &Global, txid: Option<&str>) -> Result<ExitStatus, Failure> {
    let state = stores(global, open(global)?);
    recover(&state, global.json)?;
    match state.undo(txid) {
        Ok(tx) => {
            if global.json {
                print_json(&TransactionDoc::from(&tx))?;
            } else {
                for line in undone_lines(&tx) {
                    println!("{line}");
                }
            }
            Ok(ExitStatus::Clean)
        }
        Err(e) => refused(&e, global.json),
    }
}

pub fn history(global: &Global) -> Result<ExitStatus, Failure> {
    let state = stores(global, open(global)?);
    recover(&state, global.json)?;
    let (transactions, damaged) = match state.history() {
        Ok(found) => found,
        Err(e) => return refused(&e, global.json),
    };
    for txid in damaged {
        eprintln!("regolith-doctor: the journal of transaction {txid} does not verify");
    }
    if global.json {
        #[derive(Serialize)]
        struct HistoryDoc {
            schema_version: u32,
            transactions: Vec<TransactionDoc>,
        }
        print_json(&HistoryDoc {
            schema_version: PLAN_SCHEMA_VERSION,
            transactions: transactions.iter().map(TransactionDoc::from).collect(),
        })?;
    } else {
        for tx in &transactions {
            let ids: Vec<String> = tx.ids.iter().map(ToString::to_string).collect();
            println!(
                "{} {} {} {}",
                tx.txid,
                tx.state.as_str(),
                ids.join(","),
                tx.paths.join(" ")
            );
        }
    }
    Ok(ExitStatus::Clean)
}

fn print_json<T: Serialize>(value: &T) -> Result<(), Failure> {
    crate::print_json(value)
}
