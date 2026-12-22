//! `regolith-doctor`: diagnose Regolith Desktop problems.
//!
//! This binary parses the command line and prints results; checks and core
//! types live in the `doctor-checks` and `doctor-core` crates.

mod bar;
mod cli;
mod compare;
mod config;
mod fix;
mod keyboard;
mod keys;
mod live;
mod report;
mod session;
mod settings;
mod snapshot;
mod tui;
mod upgrade;
mod validate;

use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use clap::error::ErrorKind;
use clap::parser::ValueSource;
use clap::{ArgMatches, CommandFactory, FromArgMatches};
use doctor_core::probe::{LiveEnv, Probes};
use doctor_core::report::Skipped;
use doctor_core::{Area, CheckId, Context, ExitStatus, Report, RootFs, Selection, Severity};
use serde::Serialize;

use cli::{Cli, Command, Global, SessionArg, SnapshotAction};

/// Why a command did not produce a normal result.
#[derive(Debug)]
enum Failure {
    /// The command or option exists but is not implemented yet.
    NotImplemented(String),
    /// Bad input or an internal error.
    Error(String),
    /// An error that was already reported.
    Reported,
}

/// Whether an option was given on the command line, before or after the
/// command.
fn given(matches: &ArgMatches, id: &str) -> bool {
    matches.value_source(id) == Some(ValueSource::CommandLine)
        || matches.subcommand().is_some_and(|(_, sub)| given(sub, id))
}

fn main() -> ExitCode {
    let parsed = Cli::command()
        .try_get_matches()
        .and_then(|matches| Cli::from_arg_matches(&matches).map(|cli| (cli, matches)));
    let (cli, matches) = match parsed {
        Ok(parsed) => parsed,
        Err(e) => {
            // Help and version go to stdout and exit 0; real usage errors
            // exit with the doctor's usage status.
            let _ = e.print();
            return if e.use_stderr() {
                ExitCode::from(ExitStatus::Failure.code())
            } else {
                ExitCode::SUCCESS
            };
        }
    };
    if let Command::Tui { session } = &cli.command {
        if cli.global.json {
            // The console draws screens; there is no JSON form of it.
            let _ = Cli::command()
                .error(
                    ErrorKind::ArgumentConflict,
                    "the argument '--json' cannot be used with 'tui'",
                )
                .print();
            return ExitCode::from(ExitStatus::Failure.code());
        }
        return ExitCode::from(tui_status(&cli.global, &cli.command, *session));
    }
    let root_or_snapshot_given = given(&matches, "root") || given(&matches, "snapshot");
    ExitCode::from(exit_status(run(&cli, root_or_snapshot_given)).code())
}

/// The exit status of a command's result, with any failure reported on
/// standard error.
fn exit_status(result: Result<ExitStatus, Failure>) -> ExitStatus {
    match result {
        Ok(status) => status,
        Err(Failure::NotImplemented(what)) => {
            eprintln!("regolith-doctor: {what} is not implemented yet");
            ExitStatus::NotImplemented
        }
        Err(Failure::Error(message)) => {
            eprintln!("regolith-doctor: {message}");
            ExitStatus::Failure
        }
        Err(Failure::Reported) => ExitStatus::Failure,
    }
}

/// Runs the console front end. Its exit status says how the session ended,
/// not what was found, so it is a plain process status.
fn tui_status(global: &Global, command: &Command, session: SessionArg) -> u8 {
    if global.user.is_some() {
        let failure = Failure::NotImplemented("`--user`".into());
        return exit_status(Err(failure)).code();
    }
    let started = probes(global, command).and_then(|probes| tui::run(global, probes, session));
    match started {
        Ok(code) => code,
        Err(failure) => exit_status(Err(failure)).code(),
    }
}

fn run(cli: &Cli, root_or_snapshot_given: bool) -> Result<ExitStatus, Failure> {
    let global = &cli.global;
    if let Command::Compare {
        from,
        to,
        from_snapshot,
        to_snapshot,
        area,
        session,
        all,
    } = &cli.command
    {
        // `compare` brings its own sides and probes.
        return compare::compare(
            global,
            &compare::CompareArgs {
                from,
                to,
                from_snapshot: from_snapshot.as_deref(),
                to_snapshot: to_snapshot.as_deref(),
                areas: area,
                session: *session,
                all: *all,
                root_or_snapshot_given,
            },
        );
    }
    // It asks no session, so it never loads a snapshot.
    if let Command::UpgradeCheck { to, lists } = &cli.command {
        return upgrade::upgrade_check(global, to.as_deref(), lists.as_deref());
    }
    let probes = probes(global, &cli.command)?;
    match &cli.command {
        Command::Check { area, id, session } => {
            let fs = RootFs::new(&global.root).map_err(|e| Failure::Error(e.to_string()))?;
            let cx = Context {
                fs,
                home: home(global),
                user: global.user.clone(),
                probes,
                runs: Arc::default(),
            };
            let selection = Selection {
                ids: id.clone(),
                areas: area.clone(),
                session: session.session(),
                ..Selection::default()
            };
            let registry = doctor_checks::registry();
            for wanted in id {
                if registry.get(*wanted).is_none() {
                    return Err(match doctor_checks::docs::doc(*wanted) {
                        Some(_) => Failure::NotImplemented(format!("check {wanted}")),
                        None => Failure::Error(format!("unknown check {wanted}")),
                    });
                }
            }
            let report = registry.run(&cx, &selection);
            if global.json {
                print_json(&report)?;
            } else {
                print!("{}", findings_text(&report, true));
            }
            Ok(report.exit_status())
        }
        Command::Explain { topic } => explain(topic, global.json),
        Command::Session { session, vars } => session::session(global, *session, vars),
        Command::Keys { session, keys } => keys::keys(global, *session, keys),
        Command::Fix {
            dry_run,
            id,
            yes,
            plan,
        } => fix::fix(
            global,
            probes,
            &fix::FixArgs {
                dry_run: *dry_run,
                ids: id,
                yes: *yes,
                plan: plan.as_deref(),
            },
        ),
        Command::Live { session } => live::live(global, &probes, *session),
        Command::Snapshot {
            action: SnapshotAction::Save { dir },
        } => snapshot::save(global, &probes, dir),
        Command::Settings {
            session,
            schema,
            key,
        } => settings::settings(global, *session, schema.as_deref(), key.as_deref()),
        Command::Bar { session } => bar::bar(global, *session),
        Command::Keyboard {
            session,
            layout,
            variant,
            options,
            model,
        } => keyboard::keyboard(
            global,
            *session,
            layout.as_deref().map(|layout| keyboard::Explicit {
                layout,
                variant: variant.as_deref(),
                options: options.as_deref(),
                model: model.as_deref(),
            }),
        ),
        Command::Report {
            session,
            no_redact,
            redact: _,
            output,
        } => report::report(
            global,
            probes,
            &report::ReportArgs {
                session: *session,
                redact: !no_redact,
                output: output.as_deref(),
            },
        ),
        Command::Undo { txid } => fix::undo(global, txid.as_deref()),
        Command::Config { session } => config::config(global, *session),
        Command::History => fix::history(global),
        Command::Validate { session } => validate::validate(global, *session),
        // Each returned or was run before the probes.
        Command::Compare { .. } | Command::UpgradeCheck { .. } | Command::Tui { .. } => {
            unreachable!("compare, upgrade-check and tui run before the probes are read")
        }
    }
}

/// Whether the root is `/`, the only root whose session can be asked.
pub(crate) fn is_live_root(global: &Global) -> bool {
    doctor_core::invocation::is_live_root(&global.root)
}

/// The probes of a run. With `--snapshot`, the recording, for every
/// command (an unusable recording is a usage error). Otherwise the running
/// session, for the commands that judge it and only for the root `/`;
/// the journal is read only by the commands that report it (`check`,
/// `live`, `snapshot save` and `report`, never `fix` or `tui`). Every
/// other run asks nothing.
fn probes(global: &Global, command: &Command) -> Result<Arc<Probes>, Failure> {
    if let Some(dir) = &global.snapshot {
        let recording =
            doctor_core::probe::snapshot::load(dir).map_err(|e| Failure::Error(e.to_string()))?;
        return Ok(Arc::new(Probes::replay(recording)));
    }
    let journal = match command {
        Command::Check { .. }
        | Command::Live { .. }
        | Command::Snapshot { .. }
        | Command::Report { .. } => true,
        Command::Fix { .. } | Command::Tui { .. } => false,
        _ => return Ok(Arc::new(Probes::off())),
    };
    if !is_live_root(global) {
        return Ok(Arc::new(Probes::off()));
    }
    Ok(Arc::new(Probes::live(
        LiveEnv::from_process(),
        home(global),
        journal,
    )))
}

/// The user's home directory as a path inside the root: `--home`, or the
/// process's own `$HOME` when the root is `/`; otherwise there is none.
/// `.` and `..` are resolved lexically, and a relative `--home` is taken
/// from the root.
pub(crate) fn home(global: &Global) -> Option<PathBuf> {
    doctor_core::invocation::home(global.home.as_deref(), is_live_root(global))
}

fn explain(topic: &str, json: bool) -> Result<ExitStatus, Failure> {
    let id: CheckId = topic
        .parse()
        .map_err(|_| Failure::NotImplemented("explaining topics other than check ids".into()))?;
    let doc = doctor_checks::docs::doc(id)
        .ok_or_else(|| Failure::Error(format!("unknown check {id}")))?;
    let implemented = doctor_checks::registry().get(id).is_some();
    if json {
        #[derive(Serialize)]
        struct Explanation<'a> {
            id: CheckId,
            title: &'a str,
            implemented: bool,
            text: &'a str,
        }
        print_json(&Explanation {
            id,
            title: doctor_checks::docs::title(doc).unwrap_or_default(),
            implemented,
            text: doc,
        })?;
    } else {
        print!("{doc}");
        if !implemented {
            println!("\nNote: regolith-doctor does not run this check yet.");
        }
    }
    Ok(ExitStatus::Clean)
}

pub(crate) fn print_json<T: Serialize>(value: &T) -> Result<(), Failure> {
    let mut out = std::io::stdout().lock();
    serde_json::to_writer_pretty(&mut out, value)
        .map_err(|e| Failure::Error(format!("cannot write JSON: {e}")))?;
    writeln!(out).map_err(|e| Failure::Error(format!("cannot write output: {e}")))
}

/// The text form of a `check` report, summary line included.
pub(crate) fn findings_text(report: &Report, show_capture_checks: bool) -> String {
    use std::fmt::Write as _;
    // Writing to a String cannot fail, so the results are ignored.
    let mut out = String::new();
    for finding in &report.findings {
        let sessions: Vec<String> = finding.sessions.iter().map(ToString::to_string).collect();
        let _ = writeln!(
            out,
            "{} {} [{}]: {}",
            finding.id,
            finding.severity,
            sessions.join(", "),
            finding.message
        );
        for evidence in &finding.evidence {
            if let Some(path) = &evidence.path {
                let layer = evidence
                    .layer
                    .as_ref()
                    .map_or_else(String::new, |layer| format!(" (layer: {layer})"));
                let _ = match evidence.line {
                    Some(line) => writeln!(out, "  at {path}:{line}{layer}"),
                    None => writeln!(out, "  at {path}{layer}"),
                };
            }
            if let Some(note) = &evidence.note {
                let _ = writeln!(out, "  found: {note}");
            }
        }
        for fix in &finding.fixes {
            let _ = writeln!(out, "  fix ({}): {}", fix.class, fix.summary);
        }
    }
    for failure in &report.failures {
        let _ = writeln!(out, "{} failed to run: {}", failure.id, failure.message);
    }
    for (reason, why) in [
        (Skipped::NEEDS_SESSION, "no running session and no snapshot"),
        (Skipped::NEEDS_DPKG, "not a dpkg system"),
        (Skipped::NEEDS_RPM, "not an rpm system"),
        (
            Skipped::NEEDS_PROGRAMS,
            "no programs are started for another root, a snapshot or a report",
        ),
        (
            Skipped::RUNS_COMMANDS,
            "an include line would run a command, so the window manager's checker was not started (`validate` names the line)",
        ),
        (
            Skipped::NEEDS_32_SESSION,
            "needs-3.2-session (a builtin session uses the older startup layout)",
        ),
    ] {
        let ids: Vec<String> = report
            .skipped
            .iter()
            .filter(|s| s.reason == reason)
            .map(|s| s.id.to_string())
            .collect();
        if !ids.is_empty() {
            let _ = writeln!(out, "skipped, {why}: {}", ids.join(", "));
        }
    }
    if show_capture_checks {
        let capture_checks: Vec<_> = report
            .checks
            .iter()
            .filter(|&&id| id.area() == Area::Cap || id == CheckId::new(Area::Port, 5))
            .map(ToString::to_string)
            .collect();
        if !capture_checks.is_empty() {
            let _ = writeln!(
                out,
                "Screen capture checks run: {}",
                capture_checks.join(", ")
            );
        }
    }
    let plural = |n: usize, word: &str| format!("{n} {word}{}", if n == 1 { "" } else { "s" });
    let _ = writeln!(
        out,
        "{} run: {}, {}, {} info{}",
        plural(report.checks.len(), "check"),
        plural(report.count(Severity::Error), "error"),
        plural(report.count(Severity::Warning), "warning"),
        report.count(Severity::Info),
        if report.failures.is_empty() {
            String::new()
        } else {
            format!(", {} failed", report.failures.len())
        }
    );
    out
}
