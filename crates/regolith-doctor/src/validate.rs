//! The `validate` command: what i3 and sway themselves say about each
//! session's configuration, every message mapped to its file and line.

use std::collections::BTreeMap;
use std::path::Path;

use doctor_core::probe::Probes;
use doctor_core::spawn::RunError;
use doctor_core::wm::validate::{Message, Status, Validation};
use doctor_core::{Context, ExitStatus, RootFs, Session, Severity};
use serde::Serialize;

use crate::Failure;
use crate::cli::{Global, SessionArg};

/// Version of the `validate --json` document.
const VALIDATE_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Serialize)]
struct ValidateDoc<'a> {
    schema_version: u32,
    sessions: BTreeMap<Session, &'a Validation>,
}

pub fn validate(global: &Global, session: SessionArg) -> Result<ExitStatus, Failure> {
    if global.snapshot.is_some() {
        return Err(Failure::Error(
            "validate starts i3 and sway themselves, which cannot judge a --snapshot".into(),
        ));
    }
    if !crate::is_live_root(global) {
        return Err(Failure::Error(format!(
            "validate starts i3 and sway themselves, which read the real filesystem; it cannot be used with --root {}",
            global.root.display()
        )));
    }
    let fs = RootFs::new(&global.root).map_err(|e| Failure::Error(e.to_string()))?;
    let cx = Context {
        fs,
        home: crate::home(global),
        user: global.user.clone(),
        probes: std::sync::Arc::new(Probes::off()),
        runs: std::sync::Arc::default(),
    };
    let sessions: Vec<Session> = match session.session() {
        Some(one) => vec![one],
        None => vec![Session::I3, Session::Sway],
    };
    // A checker that cannot start makes its session `unavailable`; what
    // remains is a `/tmp` without room for the private directories.
    let results = doctor_checks::programs::validate(&cx, &sessions)
        .map_err(|e: RunError| Failure::Error(e.to_string()))?;
    if global.json {
        let doc = ValidateDoc {
            schema_version: VALIDATE_SCHEMA_VERSION,
            sessions: results.iter().map(|r| (r.session, r)).collect(),
        };
        crate::print_json(&doc)?;
    } else {
        for (n, result) in results.iter().enumerate() {
            if n > 0 {
                println!();
            }
            print_text(result);
        }
    }
    Ok(exit_status(&results))
}

/// 2 for an error message, 1 for a warning or an installed session that
/// was not checked, else 0.
fn exit_status(results: &[Validation]) -> ExitStatus {
    let messages = || results.iter().flat_map(|r| &r.messages);
    if messages().any(|m| m.severity == Severity::Error) {
        ExitStatus::Errors
    } else if messages().any(|m| m.severity == Severity::Warning)
        || results
            .iter()
            .any(|r| r.installed && r.status != Status::Checked)
    {
        ExitStatus::Warnings
    } else {
        ExitStatus::Clean
    }
}

fn print_text(result: &Validation) {
    let installed = if result.installed {
        ""
    } else {
        " (not installed)"
    };
    let mut head = format!("{}{installed}: {}", result.session, result.status);
    if let Some(reason) = &result.reason {
        head.push_str(&format!(
            ", the include at {}:{} would run a command ({})",
            reason.path, reason.line, reason.kind
        ));
    }
    if result.status == Status::Checked || result.status == Status::Timeout {
        let program = Path::new(result.program).display();
        match result.exit_status {
            Some(code) => head.push_str(&format!(" ({program} exited {code})")),
            None => head.push_str(&format!(" ({program})")),
        }
    }
    println!("{head}");
    for message in &result.messages {
        println!("{}", message_line(message));
    }
}

/// `path:line: severity: text`, leaving out what the message lacks.
fn message_line(message: &Message) -> String {
    let place = match (&message.path, message.line) {
        (Some(path), Some(line)) => format!("{path}:{line}: "),
        (Some(path), None) => format!("{path}: "),
        (None, _) => String::new(),
    };
    format!("{place}{}: {}", message.severity, message.text)
}
