//! NOTIF-004: keep the saved notifications Rofication can load.

mod json;

use doctor_core::fix::{ChangeKind, Edit, FileEdit, Proposal, Repair};
use doctor_core::installed::InstalledSet;
use doctor_core::session::notification_chain::Chain;
use doctor_core::{CheckError, Finding, Severity};
use json::{Node, Value};

use super::{NotificationQueue, World, at, finding, the_sessions};

const PACKAGE: &str = "regolith-rofication";
const QUEUE: &str = ".cache/rofication/notifications.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Variant {
    A,
    B,
}

#[derive(Debug)]
struct Diagnosis {
    severity: Severity,
    line: u32,
    replacement: Vec<u8>,
}

fn member<'a>(entries: &'a [(Vec<u16>, Node<'_>)], key: &str) -> Option<&'a Value<'a>> {
    entries
        .iter()
        .rev()
        .find(|(name, _)| name.iter().copied().eq(key.encode_utf16()))
        .map(|(_, node)| &node.value)
}

fn truth(value: &Value<'_>) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => *value != 0.0,
        Value::String(value) => !value.is_empty(),
        Value::Object(value) => !value.is_empty(),
        Value::Array(value) => !value.is_empty(),
    }
}

fn entry_problem(value: &Value<'_>, variant: Variant) -> Option<Severity> {
    let Value::Object(fields) = value else {
        return Some(Severity::Warning);
    };
    let urgency = match member(fields, "urgency") {
        None | Some(Value::Bool(_)) => true,
        Some(Value::Number(value)) => [0.0, 1.0, 2.0].contains(value),
        _ => false,
    };
    let actions = matches!(
        member(fields, "actions"),
        None | Some(Value::Object(_) | Value::String(_) | Value::Array(_))
    );
    if !urgency || !actions {
        return Some(Severity::Warning);
    }
    if let Some(Value::Object(hints)) = member(fields, "hints") {
        if member(hints, "transient").is_some_and(truth) {
            return None;
        }
    }
    match member(fields, "id") {
        Some(Value::Bool(_) | Value::Number(_)) => None,
        Some(Value::Object(_) | Value::Array(_)) if variant == Variant::A => {
            Some(Severity::Warning)
        }
        _ => Some(Severity::Error),
    }
}

fn empty_queue_at(line: u32) -> Diagnosis {
    Diagnosis {
        severity: Severity::Warning,
        line,
        replacement: b"[]\n".to_vec(),
    }
}

fn diagnose(bytes: &[u8], variant: Variant) -> Option<Diagnosis> {
    let source = match std::str::from_utf8(bytes) {
        Ok(text)
            if text
                .chars()
                .all(|ch| ch.is_whitespace() || matches!(ch, '\u{1c}'..='\u{1f}')) =>
        {
            return None;
        }
        Ok(text) => text,
        Err(error) => return Some(empty_queue_at(json::line(bytes, error.valid_up_to()))),
    };
    let root = match json::parse(source) {
        Ok(root) => root,
        Err(offset) => return Some(empty_queue_at(json::line(bytes, offset))),
    };
    let entries = match root.value {
        Value::Array(entries) => entries,
        Value::Object(fields) if fields.is_empty() => return None,
        Value::String(text) if text.is_empty() => return None,
        _ => return Some(empty_queue_at(1)),
    };
    let problems: Vec<_> = entries
        .iter()
        .map(|entry| entry_problem(&entry.value, variant))
        .collect();
    let severity = if problems.contains(&Some(Severity::Warning)) {
        Severity::Warning
    } else {
        Severity::Error
    };
    let first = problems
        .iter()
        .position(|problem| *problem == Some(severity))?;
    let kept: Vec<_> = entries
        .iter()
        .zip(problems)
        .filter_map(|(entry, problem)| (problem != Some(severity)).then_some(entry.text))
        .collect();
    let replacement = format!("[{}]\n", kept.join(", ")).into_bytes();
    Some(Diagnosis {
        severity,
        line: json::line(bytes, entries[first].offset),
        replacement,
    })
}

fn variant(world: &World) -> Result<Option<Variant>, CheckError> {
    let inputs = &world.inputs;
    let set = InstalledSet::new(&inputs.packages);
    let file_lists = set.files(&inputs.fs, |p| p.name() == PACKAGE)?;
    let mut variant = Variant::A;
    for (index, package) in set
        .packages()
        .iter()
        .enumerate()
        .filter(|(_, p)| p.name() == PACKAGE)
    {
        for path in file_lists
            .of(index)
            .iter()
            .filter(|path| path.ends_with("/rofication/_queue.py"))
        {
            let path = file_lists.diversions().locate(path, package.name());
            let Ok(Some(text)) = inputs.fs.read_to_string(path) else {
                continue;
            };
            if text.contains("def damaged_filename") {
                return Ok(None);
            }
            if text.contains("def load_all") {
                variant = Variant::B;
            }
        }
    }
    Ok(Some(variant))
}

pub(super) fn run(world: &World) -> Result<Vec<Finding>, CheckError> {
    Ok(fixes(world)?.into_iter().map(|p| p.finding).collect())
}

pub(super) fn fixes(world: &World) -> Result<Vec<Proposal>, CheckError> {
    let inputs = &world.inputs;
    if !inputs.is_installed(PACKAGE) {
        return Ok(Vec::new());
    }
    let Some(path) = inputs.in_home(QUEUE) else {
        return Ok(Vec::new());
    };
    let chain = Chain::read(inputs, &world.models)?;
    let sessions: Vec<_> = chain
        .sessions
        .iter()
        .filter(|session| session.starts_rofication())
        .map(|session| session.session)
        .collect();
    if sessions.is_empty() {
        return Ok(Vec::new());
    }
    let Some(variant) = variant(world)? else {
        return Ok(Vec::new());
    };
    let Some(bytes) = inputs.fs.read(&path)? else {
        return Ok(Vec::new());
    };
    let Some(problem) = diagnose(&bytes, variant) else {
        return Ok(Vec::new());
    };
    let symptom = if problem.severity == Severity::Warning {
        "will discard all saved notifications on startup"
    } else {
        "will exit on startup before it claims the notification name"
    };
    let finding = finding(
        NotificationQueue::ID,
        problem.severity,
        &sessions,
        format!(
            "Rofication {symptom} in {} because of {path}.",
            the_sessions(&sessions)
        ),
        vec![at(&path, Some(problem.line))],
        NotificationQueue::FIX_CLASS,
        "Drop the invalid saved notifications, keeping a backup for undo.",
    );
    let canonical_path = inputs.fs.canonical(&path)?;
    let owned = canonical_path.as_deref() == Some(std::path::Path::new(&path));
    let repair = if owned {
        Repair::Edits(vec![FileEdit {
            path,
            edit: Edit::Replace {
                bytes: problem.replacement,
                kind: ChangeKind::NotificationQueueReplaced,
            },
        }])
    } else {
        Repair::None
    };
    Ok(vec![Proposal { finding, repair }])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::fixture::{context, package, regolith};
    use doctor_core::Check;

    #[test]
    fn queue_repair_needs_a_selected_home() {
        let tree = regolith(&package("regolith-rofication", "1.0"));
        let mut cx = context(&tree);
        cx.home = None;
        assert!(NotificationQueue.run(&cx).unwrap().is_empty());
        assert!(NotificationQueue.fixes(&cx).unwrap().is_empty());
    }

    #[test]
    fn empty_and_malformed_queue_files_follow_loader_semantics() {
        for bytes in [" \n\u{1c}", "{}", "\"\"", "[]"] {
            assert!(
                diagnose(bytes.as_bytes(), Variant::A).is_none(),
                "{bytes:?}"
            );
        }
        for (bytes, line) in [
            (&b"[\n\xff]"[..], 2),
            (&b"[\n{"[..], 2),
            (&b"{\"id\": 1}"[..], 1),
        ] {
            let problem = diagnose(bytes, Variant::B).unwrap();
            assert_eq!(problem.severity, Severity::Warning);
            assert_eq!(problem.line, line);
            assert_eq!(problem.replacement, b"[]\n");
        }
    }

    #[test]
    fn transient_entries_are_discarded_before_id_checks() {
        for value in ["true", "1", "\"yes\"", "[0]", "{\"key\": null}"] {
            let queue = format!(r#"[{{"hints": {{"transient": {value}}}}}]"#);
            assert!(diagnose(queue.as_bytes(), Variant::B).is_none(), "{queue}");
        }
        for value in ["false", "0", "\"\"", "[]", "{}", "null"] {
            let queue = format!(r#"[{{"hints": {{"transient": {value}}}}}]"#);
            let problem = diagnose(queue.as_bytes(), Variant::B).unwrap();
            assert_eq!(problem.severity, Severity::Error, "{queue}");
        }
        let queue = br#"[{"id": 1, "urgency": "2"}, {"id": false, "urgency": 2, "actions": ""}]"#;
        let problem = diagnose(queue, Variant::B).unwrap();
        assert_eq!(problem.severity, Severity::Warning);
        assert_eq!(
            problem.replacement,
            b"[{\"id\": false, \"urgency\": 2, \"actions\": \"\"}]\n"
        );
    }

    #[test]
    fn warnings_take_precedence_and_kept_entries_keep_their_bytes() {
        let original = b"[\n {},\n {\"id\": 1.0, \"urgency\": true},\n{\"id\":4,\"actions\":5}]";
        let warning = diagnose(original, Variant::B).unwrap();
        assert_eq!(warning.severity, Severity::Warning);
        assert_eq!(warning.line, 4);
        assert_eq!(
            warning.replacement,
            b"[{}, {\"id\": 1.0, \"urgency\": true}]\n"
        );
        let error = diagnose(&warning.replacement, Variant::B).unwrap();
        assert_eq!(error.severity, Severity::Error);
        assert_eq!(error.replacement, b"[{\"id\": 1.0, \"urgency\": true}]\n");
    }

    #[test]
    fn variant_and_truthiness_decide_which_ids_break_startup() {
        let input = br#"[{"id":[],"hints":{"transient":false}}, {"hints":{"transient":"false"}}]"#;
        assert_eq!(
            diagnose(input, Variant::A).unwrap().severity,
            Severity::Warning
        );
        assert_eq!(
            diagnose(input, Variant::B).unwrap().severity,
            Severity::Error
        );
        assert!(
            diagnose(
                br#"[{"id":NaN},{"id":Infinity},{"id":-Infinity},{"id":1e400}]"#,
                Variant::A
            )
            .is_none()
        );
    }
}
