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
mod upgrade;
mod validate;

use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use clap::parser::ValueSource;
use clap::{ArgMatches, CommandFactory, FromArgMatches};
use doctor_core::probe::{LiveEnv, Probes};
use doctor_core::report::Skipped;
use doctor_core::{CheckId, Context, ExitStatus, Report, RootFs, Selection, Severity};
use serde::Serialize;

use cli::{Cli, Command, Global, SnapshotAction};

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
    let root_or_snapshot_given = given(&matches, "root") || given(&matches, "snapshot");
    let status = match run(&cli, root_or_snapshot_given) {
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
    };
    ExitCode::from(status.code())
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
                print!("{}", findings_text(&report));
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
        // Both returned above, before the probes.
        Command::Compare { .. } | Command::UpgradeCheck { .. } => {
            unreachable!("compare and upgrade-check run before the probes are read")
        }
    }
}

/// Whether the root is `/`, the only root whose session can be asked.
pub(crate) fn is_live_root(global: &Global) -> bool {
    std::fs::canonicalize(&global.root).is_ok_and(|r| r == Path::new("/"))
}

/// The probes of a run. With `--snapshot`, the recording, for every
/// command (an unusable recording is a usage error). Otherwise the running
/// session, for the commands that judge it and only for the root `/`;
/// the journal is read only by the commands that report it (`check`,
/// `live`, `snapshot save` and `report`, never `fix`). Every other run
/// asks nothing.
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
        Command::Fix { .. } => false,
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
    home_for(global.home.as_deref(), is_live_root(global))
}

/// The home as a path inside a root: `given`, or the process's own `$HOME`
/// when `live` (the root is `/`); otherwise there is none.
pub(crate) fn home_for(given: Option<&Path>, live: bool) -> Option<PathBuf> {
    let given = match given {
        Some(home) => home.to_path_buf(),
        None => {
            let home = std::env::var_os("HOME")
                .filter(|_| live)
                .map(PathBuf::from)?;
            if !home.is_absolute() {
                return None;
            }
            home
        }
    };
    let mut normal = PathBuf::from("/");
    for component in Path::new("/").join(given).components() {
        match component {
            Component::Normal(part) => normal.push(part),
            Component::ParentDir => {
                normal.pop();
            }
            Component::RootDir | Component::CurDir | Component::Prefix(_) => {}
        }
    }
    Some(normal)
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
pub(crate) fn findings_text(report: &Report) -> String {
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
                let _ = match evidence.line {
                    Some(line) => writeln!(out, "  at {path}:{line}"),
                    None => writeln!(out, "  at {path}"),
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
