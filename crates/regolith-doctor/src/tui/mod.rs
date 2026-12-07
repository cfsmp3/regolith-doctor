//! `regolith-doctor tui`: a full-screen, keyboard-only console front end.
//!
//! It holds no check logic: the findings are the report the registry
//! makes, the plan is the one `fix` makes, an apply writes what `fix`
//! writes for the same answers (through the orchestration in
//! [`crate::fix`]), and an undo is `undo`'s.

mod app;
#[cfg(test)]
mod fixtures;
mod keys;
mod model;
mod term;
mod text;
mod view;

use std::convert::Infallible;
use std::mem::ManuallyDrop;
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};

use doctor_core::fix::Plan;
use doctor_core::probe::{LiveEnv, Probes};
use doctor_core::{Context, RootFs, Selection};
use ratatui::Terminal;

use crate::Failure;
use crate::cli::{Global, SessionArg};
use crate::fix;
use app::{App, Command, Scan, Screen};
use model::PlanView;
use term::{Event, Input, Screen as Backend, Session, Stop, Waker};
use text::Charset;
use view::Look;

/// Runs the front end until the user leaves it, and returns the exit
/// status. A root that cannot be opened, or standard input and output
/// that are not a usable terminal, are refused before anything is drawn.
pub fn run(global: &Global, probes: Arc<Probes>, session: SessionArg) -> Result<u8, Failure> {
    RootFs::new(&global.root).map_err(|e| Failure::Error(e.to_string()))?;
    let term = std::env::var_os("TERM").map(|t| t.to_string_lossy().into_owned());
    if let Some(why) = term::unusable(term.as_deref()) {
        return Err(Failure::Error(why.to_owned()));
    }
    let look = Look {
        charset: Charset::from_locale(|name| {
            std::env::var_os(name).map(|v| v.to_string_lossy().into_owned())
        }),
        color: !global.no_color && std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty()),
    };
    let failed = |e: std::io::Error| Failure::Error(format!("cannot use the terminal: {e}"));
    let mut input = Input::new().map_err(failed)?;
    let terminal_session = Session::start().map_err(failed)?;
    let (sender, results) = mpsc::channel();
    let scanner = Scanner {
        global: global.clone(),
        probes,
        sender,
    };
    let status = Terminal::new(Backend::new()).and_then(|terminal| {
        // Putting the terminal back is the session's job; ratatui's own
        // drop would show the cursor once more and complain when the
        // terminal is gone.
        let mut terminal = ManuallyDrop::new(terminal);
        let mut app = App::new(session.session());
        event_loop(
            &mut terminal,
            &mut input,
            &mut app,
            &scanner,
            &results,
            look,
        )
    });
    // The terminal is put back before any message is printed.
    drop(terminal_session);
    status.map_err(failed)
}

/// Draws, waits and reacts until the program is to end, and returns its
/// exit status. An error is one of the terminal's or the system's that
/// leaves the program unable to go on.
fn event_loop(
    terminal: &mut Terminal<Backend>,
    input: &mut Input,
    app: &mut App,
    scanner: &Scanner,
    results: &Receiver<Scan>,
    look: Look,
) -> std::io::Result<u8> {
    let start = |input: &Input| input.waker().map(|waker| scanner.start(waker));
    start(&*input)?;
    let mut dirty = true;
    loop {
        if dirty {
            // Frames go out only when something changed. A frame that
            // cannot be written means the terminal is gone.
            if terminal.draw(|frame| view::draw(frame, app, look)).is_err() {
                return Ok(Stop::Hangup.status());
            }
            dirty = false;
        }
        for event in input.wait() {
            dirty = true;
            match event {
                Event::Stop(stop) => return Ok(stop.status()),
                Event::Resize => {}
                Event::Wake => {
                    while let Ok(scan) = results.try_recv() {
                        app.scanned(scan);
                    }
                }
                Event::Key(key) => {
                    let rescan = match app.key(key) {
                        Command::Nothing => false,
                        Command::Quit(status) => return Ok(status),
                        Command::Rescan => true,
                        Command::Apply => {
                            apply(&scanner.global, app);
                            true
                        }
                        Command::Undo(txid) => {
                            undo(&scanner.global, app, &txid);
                            true
                        }
                    };
                    if rescan {
                        app.scanning = true;
                        start(&*input)?;
                    }
                }
            }
        }
    }
}

/// Runs the checks in the background, so that the screen stays alive.
struct Scanner {
    global: Global,
    probes: Arc<Probes>,
    sender: Sender<Scan>,
}

impl Scanner {
    fn start(&self, mut waker: Waker) {
        let global = self.global.clone();
        let probes = Arc::clone(&self.probes);
        let sender = self.sender.clone();
        std::thread::spawn(move || {
            let scanned = std::panic::catch_unwind(AssertUnwindSafe(|| scan(&global, &probes)))
                .unwrap_or_else(|_| {
                    let e = "a check stopped unexpectedly".to_owned();
                    Scan {
                        report: Err(e.clone()),
                        plan: Err(e.clone()),
                        history: Err(e),
                    }
                });
            let _ = sender.send(scanned);
            waker.wake();
        });
    }
}

/// Runs every check, makes the plan of every fix and reads the
/// transactions. A running session is asked afresh each time; its
/// actions are left to the user, as when the doctor runs from a snapshot.
fn scan(global: &Global, probes: &Arc<Probes>) -> Scan {
    let failed = |e: String| Scan {
        report: Err(e.clone()),
        plan: Err(e.clone()),
        history: Err(e),
    };
    let fs = match RootFs::new(&global.root) {
        Ok(fs) => fs,
        Err(e) => return failed(e.to_string()),
    };
    let probes = if probes.is_live() {
        Arc::new(Probes::live(
            LiveEnv::from_process(),
            crate::home(global),
            false,
        ))
    } else {
        Arc::clone(probes)
    };
    let cx = Context {
        fs: fs.clone(),
        home: crate::home(global),
        user: global.user.clone(),
        probes,
        runs: Arc::default(),
    };
    let registry = doctor_checks::registry();
    let report = registry.run(&cx, &Selection::default());
    let plan = Plan::build(&cx, &registry, &[])
        .map_err(|e| e.to_string())
        .and_then(|mut plan| {
            plan.without_session();
            PlanView::new(plan)
        });
    let history = fix::stores(global, fs)
        .history()
        .map(|(transactions, _damaged)| transactions)
        .map_err(|e| fix::refusal(&e));
    Scan {
        report: Ok(report),
        plan,
        history,
    }
}

/// Writes the chosen fixes as `fix` does when given the same answers, and
/// shows the outcome in the Fixes screen's `Result` pane.
fn apply(global: &Global, app: &mut App) {
    let Some(Ok(view)) = &app.plan else {
        return;
    };
    let mut lines = Vec::new();
    let status = match recover(global, &mut lines) {
        Err(reason) => {
            lines.push(format!("refused: {reason}"));
            format!("Nothing applied: {reason}")
        }
        // The plan on screen was made from the files before the roll back;
        // `fix` would plan again, so nothing is written from it.
        Ok(_) if !lines.is_empty() => {
            lines.push(
                "nothing was written: the plan was made before the roll back; review it again"
                    .to_owned(),
            );
            "Nothing applied: an interrupted transaction was rolled back first".to_owned()
        }
        Ok(state) => {
            let Ok(accepted) = fix::accept_in_order(&view.plan, |item| {
                Ok::<_, Infallible>(app.chosen.contains(&item))
            });
            match fix::write_accepted(&view.plan, &state, &accepted) {
                Ok(report) => {
                    let transactions = report.transaction_lines();
                    let written = transactions.len();
                    lines.extend(transactions);
                    lines.extend(report.skipped_lines());
                    lines.extend(report.applied_lines());
                    if report.sources_changed() {
                        lines.push(fix::APT_UPDATE_NOTE.to_owned());
                    }
                    if written == 0 {
                        lines.push("nothing was written".to_owned());
                    }
                    match written {
                        0 => "Applied nothing".to_owned(),
                        1 => "Applied the chosen fixes in one transaction".to_owned(),
                        n => format!("Applied the chosen fixes in {n} transactions"),
                    }
                }
                Err(e) => {
                    let reason = fix::refusal(&e);
                    lines.push(format!("refused: {reason}"));
                    format!("Nothing applied: {reason}")
                }
            }
        }
    };
    app.set_result(Screen::Fixes, lines);
    app.status = Some(status);
}

/// Undoes a transaction as `undo TXID` does, and shows the outcome in the
/// History screen's `Result` pane.
fn undo(global: &Global, app: &mut App, txid: &str) {
    let mut lines = Vec::new();
    let status = match recover(global, &mut lines) {
        Err(reason) => {
            lines.push(format!("refused: {reason}"));
            format!("Not undone: {reason}")
        }
        Ok(state) => match state.undo(Some(txid)) {
            Ok(tx) => {
                lines.extend(fix::undone_lines(&tx));
                format!("Transaction {} undone", tx.txid)
            }
            Err(e) => {
                let reason = fix::refusal(&e);
                lines.push(format!("refused: {reason}"));
                format!("Not undone: {reason}")
            }
        },
    };
    app.set_result(Screen::History, lines);
    app.status = Some(status);
}

/// The stores, after rolling back any interrupted transaction first, as
/// `fix` and `undo` do; what was rolled back is noted in `lines`.
fn recover(global: &Global, lines: &mut Vec<String>) -> Result<doctor_core::fix::Stores, String> {
    let fs = RootFs::new(&global.root).map_err(|e| e.to_string())?;
    let state = fix::stores(global, fs);
    let recovered = state.recover().map_err(|e| fix::refusal(&e))?;
    lines.extend(recovered.iter().map(|txid| fix::rolled_back(txid)));
    Ok(state)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use doctor_core::fix::TxState;
    use doctor_core::testutil::TempTree;

    use super::fixtures::{self, LIST, TRUSTED, USER_FILE};
    use super::*;

    fn read(tree: &TempTree, path: &str) -> String {
        std::fs::read_to_string(tree.path(path)).unwrap()
    }

    /// The transaction ids in the result lines.
    fn txids(app: &App, screen: Screen) -> Vec<String> {
        app.result(screen)
            .unwrap_or_default()
            .iter()
            .filter_map(|line| line.strip_prefix("transaction "))
            .map(|rest| rest.split(';').next().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn a_root_that_is_gone_fails_the_whole_scan() {
        let tree = TempTree::new();
        let mut global = fixtures::global(&tree);
        global.root = tree.path("/gone");
        let scan = scan(&global, &Arc::new(Probes::off()));
        let error = scan.report.unwrap_err();
        assert!(error.contains("gone"), "{error}");
        assert_eq!(scan.plan.err(), Some(error.clone()));
        assert_eq!(scan.history.err(), Some(error));
    }

    #[test]
    fn a_live_scan_asks_the_session_afresh_and_a_store_that_is_a_file_fails_the_history() {
        let tree = fixtures::tree();
        tree.file("/var/lib/regolith-doctor", "not a directory");
        let live = Arc::new(Probes::live(LiveEnv::default(), None, false));
        let scan = scan(&fixtures::global(&tree), &live);
        assert!(scan.report.is_ok() && scan.plan.is_ok());
        let error = scan.history.unwrap_err();
        assert!(error.contains("/var/lib/regolith-doctor"), "{error}");
    }

    #[test]
    fn a_check_that_cannot_run_leaves_no_plan() {
        let tree = fixtures::tree();
        let sources = tree.path("/etc/apt/sources.list.d");
        std::fs::set_permissions(&sources, std::fs::Permissions::from_mode(0o000)).unwrap();
        let scan = fixtures::scan(&tree);
        std::fs::set_permissions(&sources, std::fs::Permissions::from_mode(0o755)).unwrap();
        let error = scan.plan.err().unwrap();
        assert!(error.contains("failed to run"), "{error}");
        assert!(!scan.report.unwrap().failures.is_empty());
    }

    #[test]
    fn a_transaction_that_cannot_be_rolled_back_stops_apply_and_undo() {
        let tree = fixtures::tree();
        let global = fixtures::global(&tree);
        let mut app = fixtures::app(&tree);
        app.chosen = [0].into();
        apply(&global, &mut app);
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
        apply(&global, &mut app);
        let status = app.status.clone().unwrap();
        assert!(
            status.starts_with("Nothing applied: cannot roll back"),
            "{status}"
        );
        undo(&global, &mut app, "20261207T000000.000000000Z");
        let status = app.status.clone().unwrap();
        assert!(
            status.starts_with("Not undone: cannot roll back"),
            "{status}"
        );
    }

    #[test]
    fn applying_writes_the_chosen_and_automatic_fixes_in_each_store() {
        let tree = fixtures::tree();
        let global = fixtures::global(&tree);
        let mut app = fixtures::app(&tree);
        // Both guided fixes chosen; the resource fix needs no choice.
        app.chosen = [0, 1].into();
        apply(&global, &mut app);
        assert_eq!(
            app.status.as_deref(),
            Some("Applied the chosen fixes in 2 transactions")
        );
        let ids = txids(&app, Screen::Fixes);
        assert_eq!(ids.len(), 2);
        let lines = app.result(Screen::Fixes).unwrap();
        assert_eq!(
            &lines[2..],
            [
                "changed /etc/apt/sources.list.d/extra.list (APT-010)",
                "changed /etc/apt/sources.list.d/regolith.list (APT-001)",
                "changed /home/user/.config/regolith3/Xresources (XRES-002)",
                fix::APT_UPDATE_NOTE,
            ]
        );
        assert!(read(&tree, LIST).contains(" resolute v3.5"));
        assert!(!read(&tree, TRUSTED).contains("trusted=yes"));
        assert_eq!(read(&tree, USER_FILE), "wm.gaps.inner.size: 8\n");

        // Undo the system's transaction, then fail to undo it again.
        app.scanned(fixtures::scan(&tree));
        let system = app
            .history
            .as_ref()
            .unwrap()
            .iter()
            .find(|tx| tx.paths.iter().any(|p| p == LIST))
            .unwrap()
            .txid
            .clone();
        undo(&global, &mut app, &system);
        assert_eq!(
            app.status.as_deref(),
            Some(format!("Transaction {system} undone").as_str())
        );
        assert!(read(&tree, LIST).contains(" plucky v3.5"));
        assert!(!app.result(Screen::History).unwrap().is_empty());
        undo(&global, &mut app, &system);
        let status = app.status.clone().unwrap();
        assert!(status.starts_with("Not undone: "), "{status}");
        assert_eq!(
            app.result(Screen::History).unwrap(),
            [format!("refused: {}", &status["Not undone: ".len()..])]
        );
    }

    #[test]
    fn one_transaction_or_none() {
        let tree = fixtures::tree();
        let global = fixtures::global(&tree);
        let mut app = fixtures::app(&tree);
        // Nothing chosen: only the resource fix, in the home's store.
        apply(&global, &mut app);
        assert_eq!(
            app.status.as_deref(),
            Some("Applied the chosen fixes in one transaction")
        );
        assert_eq!(
            &app.result(Screen::Fixes).unwrap()[1..],
            [
                "skipped APT-010 /etc/apt/sources.list.d/extra.list (declined)",
                "skipped APT-001 /etc/apt/sources.list.d/regolith.list (declined)",
                "changed /home/user/.config/regolith3/Xresources (XRES-002)",
            ]
        );
        // A scan later, nothing is chosen and nothing is automatic.
        app.scanned(fixtures::scan(&tree));
        apply(&global, &mut app);
        assert_eq!(app.status.as_deref(), Some("Applied nothing"));
        assert_eq!(
            app.result(Screen::Fixes)
                .unwrap()
                .last()
                .map(String::as_str),
            Some("nothing was written")
        );
        // Without a plan there is nothing to apply.
        app.plan = None;
        app.status = None;
        apply(&global, &mut app);
        assert_eq!(app.status, None);
    }

    #[test]
    fn an_interrupted_transaction_is_rolled_back_and_nothing_applied() {
        let tree = fixtures::tree();
        let global = fixtures::global(&tree);
        let mut app = fixtures::app(&tree);
        app.chosen = [0].into();
        apply(&global, &mut app);
        let ids = txids(&app, Screen::Fixes);
        // As if the run had died before its journal said `applied`.
        let system = ids
            .iter()
            .find(|id| {
                tree.path(&format!("/var/lib/regolith-doctor/{id}"))
                    .exists()
            })
            .unwrap()
            .clone();
        let journal = tree.path(&format!("/var/lib/regolith-doctor/{system}/journal"));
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
        apply(&global, &mut app);
        assert_eq!(
            app.status.as_deref(),
            Some("Nothing applied: an interrupted transaction was rolled back first")
        );
        let lines = app.result(Screen::Fixes).unwrap();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], fix::rolled_back(&system));
        assert_eq!(
            lines[1],
            "nothing was written: the plan was made before the roll back; review it again"
        );
        assert!(read(&tree, LIST).contains(" plucky v3.5"));
        app.scanned(fixtures::scan(&tree));
        let rolled = app.history.as_ref().unwrap();
        assert!(
            rolled
                .iter()
                .any(|tx| tx.txid == system && tx.state == TxState::RolledBack)
        );
    }

    #[test]
    fn a_store_that_cannot_be_written_or_a_root_that_is_gone_refuses() {
        let tree = fixtures::tree();
        let global = fixtures::global(&tree);
        let mut app = fixtures::app(&tree);
        app.chosen = [0].into();
        // The system's store cannot be made: /var/lib is read-only.
        let lib = tree.path("/var/lib");
        std::fs::set_permissions(&lib, std::fs::Permissions::from_mode(0o555)).unwrap();
        apply(&global, &mut app);
        std::fs::set_permissions(&lib, std::fs::Permissions::from_mode(0o755)).unwrap();
        let status = app.status.clone().unwrap();
        assert!(status.starts_with("Nothing applied: "), "{status}");
        assert!(status.contains("/var/lib/regolith-doctor"), "{status}");
        assert!(read(&tree, LIST).contains(" plucky v3.5"));
        let mut gone = global.clone();
        gone.root = tree.path("/gone");
        apply(&gone, &mut app);
        let status = app.status.clone().unwrap();
        assert!(
            status.starts_with("Nothing applied: ") && status.contains("gone"),
            "{status}"
        );
        assert_eq!(
            app.result(Screen::Fixes).unwrap(),
            [format!("refused: {}", &status["Nothing applied: ".len()..])]
        );
        undo(&gone, &mut app, "20261207T000000.000000000Z");
        let status = app.status.clone().unwrap();
        assert!(
            status.starts_with("Not undone: ") && status.contains("gone"),
            "{status}"
        );
    }
}
