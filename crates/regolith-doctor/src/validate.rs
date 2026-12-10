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
    print!("{}", text(result));
}

/// The text form of one session's validation: a head line, then a line
/// per message.
fn text(result: &Validation) -> String {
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
    let mut text = format!("{head}\n");
    for message in &result.messages {
        text.push_str(&message_line(message));
        text.push('\n');
    }
    text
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

#[cfg(test)]
mod tests {
    use super::*;
    use doctor_core::wm::Origin;
    use doctor_core::wm::validate::{Kind, Reason};

    fn validation(session: Session, installed: bool, status: Status) -> Validation {
        Validation {
            session,
            installed,
            root: None,
            program: "/usr/bin/i3",
            status,
            reason: None,
            exit_status: None,
            files: Vec::new(),
            messages: Vec::new(),
        }
    }

    fn message(kind: Kind, path: Option<&str>, line: Option<u32>, text: &str) -> Message {
        Message {
            kind,
            severity: kind.severity(),
            text: text.to_owned(),
            path: path.map(str::to_owned),
            line,
            wm_line: None,
            related: vec![Origin {
                path: "/etc/regolith/i3/config".to_owned(),
                line: 1,
            }],
            reported_by: None,
            resource_defaults: false,
            sway_criterion: None,
        }
    }

    #[test]
    fn a_checked_session_lists_its_messages_at_their_places() {
        let mut checked = validation(Session::I3, true, Status::Checked);
        checked.exit_status = Some(1);
        checked.messages = vec![
            message(
                Kind::ParseError,
                Some("/etc/regolith/i3/config"),
                Some(3),
                "Expected one of these tokens",
            ),
            message(
                Kind::Directory,
                Some("/home/u/.config/regolith3/i3/config.d"),
                None,
                "is a directory",
            ),
            message(Kind::Variable, None, None, "Malformed variable"),
        ];
        assert_eq!(
            text(&checked),
            "i3: checked (/usr/bin/i3 exited 1)\n\
             /etc/regolith/i3/config:3: error: Expected one of these tokens\n\
             /home/u/.config/regolith3/i3/config.d: warning: is a directory\n\
             warning: Malformed variable\n"
        );
    }

    #[test]
    fn the_head_says_why_a_checker_did_not_run_or_ran_too_long() {
        let mut refused = validation(Session::Sway, true, Status::NotRun);
        refused.program = "/usr/bin/sway";
        refused.reason = Some(Reason {
            kind: "runs-commands",
            path: "/home/u/.config/regolith3/sway/config".to_owned(),
            line: 4,
        });
        assert_eq!(
            text(&refused),
            "sway: not-run, the include at /home/u/.config/regolith3/sway/config:4 would run a command (runs-commands)\n"
        );
        let mut slow = validation(Session::I3, true, Status::Timeout);
        slow.program = "/usr/bin/i3";
        assert_eq!(text(&slow), "i3: timeout (/usr/bin/i3)\n");
        let missing = validation(Session::Sway, false, Status::NotRun);
        assert_eq!(text(&missing), "sway (not installed): not-run\n");
    }

    #[test]
    fn the_exit_status_follows_the_worst_message_and_unchecked_sessions() {
        let clean = validation(Session::I3, true, Status::Checked);
        let absent = validation(Session::Sway, false, Status::NotRun);
        assert_eq!(
            exit_status(&[clean.clone(), absent.clone()]),
            ExitStatus::Clean
        );
        let unchecked = validation(Session::Sway, true, Status::Unavailable);
        assert_eq!(
            exit_status(&[clean.clone(), unchecked]),
            ExitStatus::Warnings
        );
        let mut warned = clean.clone();
        warned.messages = vec![message(Kind::Overwrite, None, None, "Overwriting binding")];
        assert_eq!(
            exit_status(&[warned.clone(), absent.clone()]),
            ExitStatus::Warnings
        );
        let mut failed = clean;
        failed.messages = vec![message(Kind::Duplicate, None, None, "Duplicate keybinding")];
        assert_eq!(exit_status(&[warned, failed]), ExitStatus::Errors);
    }
}
