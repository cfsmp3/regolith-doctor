//! CFG-007: Regolith 2 names, and variables nothing defines.
//!
//! A user line that still holds a `$name` once the session's variables
//! are replaced passes the name on as literal text; so does every line
//! using a variable read from a resource Regolith 3 renamed (`i3-wm.*`
//! became `wm.*`), whose value is then the line's default.

use doctor_core::fix::{Edit, FileEdit, Proposal};
use doctor_core::wm::lines::split_args;
use doctor_core::wm::vars::leftovers;
use doctor_core::wm::{File, Role};
use doctor_core::{Context, Finding, FixClass, Severity};

use super::{Facts, UndefinedVariable, is_home, line_evidence, proposal, session_name};

/// The prefix of the resource names Regolith 2 used.
const OLD_PREFIX: &str = "i3-wm.";

/// The prefix Regolith 3 uses instead.
const NEW_PREFIX: &str = "wm.";

/// Whether a line is a `set_from_resource` line reading a Regolith 2 key.
fn reads_old_key(text: &str) -> Option<String> {
    let args = split_args(text);
    let keyword = args.first()?;
    if !keyword.eq_ignore_ascii_case("set_from_resource") {
        return None;
    }
    args.get(2)
        .filter(|key| key.starts_with(OLD_PREFIX))
        .cloned()
}

/// The current name of a Regolith 2 name.
fn renamed(name: &str) -> Option<String> {
    name.strip_prefix(OLD_PREFIX)
        .map(|rest| format!("{NEW_PREFIX}{rest}"))
}

/// The edits that rename `i3-wm.` to `wm.` on every line of a file that
/// uses a `$i3-wm.` variable or reads an `i3-wm.` resource.
fn rename_edits(file: &File) -> Vec<FileEdit> {
    let mut edits = Vec::new();
    for line in &file.lines {
        if line.comment
            || (!line.text.contains(&format!("${OLD_PREFIX}"))
                && reads_old_key(&line.text).is_none())
        {
            continue;
        }
        let bytes = &file.bytes[line.range.clone()];
        let needle = OLD_PREFIX.as_bytes();
        let mut at = 0;
        while let Some(found) = bytes[at..].windows(needle.len()).position(|w| w == needle) {
            let start = line.range.start + at + found;
            edits.push(FileEdit {
                path: file.path.clone(),
                edit: Edit::Splice {
                    range: start..start + needle.len(),
                    expect: needle.to_vec(),
                    with: NEW_PREFIX.as_bytes().to_vec(),
                },
            });
            at += found + needle.len();
        }
    }
    edits
}

/// The names a statement defines (`set` and `set_from_resource`), which
/// are not left over.
fn defines(text: &str) -> Option<String> {
    let args = split_args(text);
    let keyword = args.first()?;
    if !keyword.eq_ignore_ascii_case("set") && !keyword.eq_ignore_ascii_case("set_from_resource") {
        return None;
    }
    args.get(1)?.strip_prefix('$').map(str::to_owned)
}

/// The names a statement leaves behind.
fn left_behind(text: &str) -> Vec<String> {
    let args = split_args(text);
    let keyword = args
        .first()
        .map(|k| k.to_ascii_lowercase())
        .unwrap_or_default();
    // A definition's value is replaced when the variable is used, and a
    // name left in it shows up there.
    if keyword == "set" {
        return Vec::new();
    }
    let defined = defines(text);
    let names = if keyword == "set_from_resource" {
        // The key and the default, not the name being defined.
        leftovers(&args.get(2..).unwrap_or_default().join(" "))
    } else {
        leftovers(text)
    };
    names
        .into_iter()
        .filter(|n| defined.as_deref() != Some(n.as_str()))
        .collect()
}

pub(super) fn undefined(_cx: &Context, facts: &Facts) -> Vec<Proposal> {
    let mut proposals = Vec::new();
    for config in &facts.configs {
        for statement in &config.statements {
            let file = &config.files[statement.file];
            if !is_home(config, file) {
                continue;
            }
            let names = left_behind(&statement.text);
            let old_key = reads_old_key(&statement.text);
            if names.is_empty() && old_key.is_none() {
                continue;
            }
            let origin = config.origin(statement.file, statement.line);
            let mut parts = Vec::new();
            if !names.is_empty() {
                let shown: Vec<String> = names
                    .iter()
                    .map(|n| match renamed(n) {
                        Some(new) => format!("${n} (now ${new})"),
                        None => format!("${n}"),
                    })
                    .collect();
                parts.push(format!(
                    "nothing defines {}, so the {} session passes it on as literal text",
                    shown.join(", "),
                    session_name(config.session)
                ));
            }
            if let Some(key) = &old_key {
                let new = renamed(key).unwrap_or_default();
                parts.push(format!(
                    "it reads the Regolith 2 resource {key}, which Regolith 3 renamed to {new}, so only the line's default applies"
                ));
            }
            // Only the rename can be made for the user.
            let only_renames = names.iter().all(|n| renamed(n).is_some());
            let edits = (only_renames && facts.world.in_home(&file.path))
                .then(|| rename_edits(file))
                .filter(|e| !e.is_empty());
            let finding = Finding::new(
                UndefinedVariable::ID,
                Severity::Warning,
                format!("{}:{}: {}", origin.path, origin.line, parts.join("; ")),
            )
            .with_sessions(&[config.session])
            .with_evidence(line_evidence(config, statement.file, statement.line));
            let finding = if edits.is_some() {
                finding.with_fix(
                    FixClass::Guided,
                    format!(
                        "Rename {OLD_PREFIX} to {NEW_PREFIX} on the lines of {} that use the Regolith 2 names.",
                        file.path
                    ),
                )
            } else {
                finding.with_fix(
                    FixClass::ReportOnly,
                    "Define the variable, or use the name the shipped partials define.",
                )
            };
            proposals.push(proposal(finding, edits));
        }
        proposals.extend(shipped_left_behind(config));
    }
    proposals
}

/// Variables the loaded shipped partials use and nothing defines, under a
/// user root configuration: the shipped root configuration defines what its
/// partials need, a copy from an older release does not. One finding per
/// variable, at its first use.
fn shipped_left_behind(config: &doctor_core::wm::Config) -> Vec<Proposal> {
    let Some(root) = config.root.as_ref().filter(|r| r.user) else {
        return Vec::new();
    };
    // name → (uses, first statement)
    let mut found: Vec<(String, usize, usize)> = Vec::new();
    for (index, statement) in config.statements.iter().enumerate() {
        if config.files[statement.file].kind != Role::Shipped {
            continue;
        }
        for name in left_behind(&statement.text) {
            match found.iter_mut().find(|(n, _, _)| *n == name) {
                Some(entry) => entry.1 += 1,
                None => found.push((name, 1, index)),
            }
        }
    }
    found
        .into_iter()
        .map(|(name, uses, first)| {
            let statement = &config.statements[first];
            let origin = config.origin(statement.file, statement.line);
            let lines = if uses == 1 {
                "a line".to_owned()
            } else {
                format!("{uses} lines")
            };
            let finding = Finding::new(
                UndefinedVariable::ID,
                Severity::Warning,
                format!(
                    "nothing defines ${name}, which {lines} of the shipped partials use (the first {}:{}), so the {} session passes it on as literal text: the user root configuration {} does not set it as the shipped root configuration does",
                    origin.path,
                    origin.line,
                    session_name(config.session),
                    root.path
                ),
            )
            .with_sessions(&[config.session])
            .with_evidence(line_evidence(config, statement.file, statement.line))
            .with_evidence(doctor_core::Evidence::file(root.path.clone()))
            .with_fix(
                FixClass::ReportOnly,
                format!(
                    "Define ${name} in {} the way the shipped root configuration does, or start again from a copy of the shipped one.",
                    root.path
                ),
            );
            proposal(finding, None)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regolith_2_names_are_recognised() {
        assert_eq!(
            reads_old_key("set_from_resource $x i3-wm.bar.font mono"),
            Some("i3-wm.bar.font".to_owned())
        );
        assert_eq!(reads_old_key("set_from_resource $x wm.bar.font mono"), None);
        assert_eq!(renamed("i3-wm.bar.font").as_deref(), Some("wm.bar.font"));
        assert_eq!(renamed("mod"), None);
        assert_eq!(defines("set_from_resource $a k d").as_deref(), Some("a"));
    }
}
