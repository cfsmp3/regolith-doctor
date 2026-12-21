//! XRES-007: workspace names that break their workspace.
//!
//! The resolved `wm.workspace.NN.name` values of each session (after the
//! quote rewrite) are judged: a name that does not start with a decimal
//! number, or starts with another number than NN's, breaks switching to the
//! workspace by number; a `;` or `,` in a name breaks the window manager
//! commands it is used in. A name nothing installed reads (XRES-001's
//! finding, such as `wm.workspace.2.name` for Regolith's
//! `wm.workspace.02.name`) names no workspace and is left out.

use std::collections::BTreeSet;

use doctor_core::fix::Proposal;
use doctor_core::{CheckError, Context, Finding, FixClass, Session, Severity};

use super::{Facts, SESSIONS, WorkspaceName, at, finding, proposal, splice, text, value_start};

/// One problem with one workspace name, for the sessions that have it.
struct Problem {
    key: String,
    /// The winning definition.
    path: String,
    line: u32,
    /// A `;` or `,` (true), or a missing or wrong number (false).
    separator: bool,
    value: Vec<u8>,
    sessions: Vec<Session>,
}

/// NN of `wm.workspace.NN.name`.
fn workspace_number(key: &str) -> Option<u64> {
    let digits = key.strip_prefix("wm.workspace.")?.strip_suffix(".name")?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// The number a name starts with, after leading blanks.
fn leading_number(value: &[u8]) -> Option<u64> {
    let rest: Vec<u8> = value
        .iter()
        .copied()
        .skip_while(|&b| b == b' ' || b == b'\t')
        .take_while(u8::is_ascii_digit)
        .collect();
    if rest.is_empty() {
        return None;
    }
    std::str::from_utf8(&rest)
        .ok()?
        .parse()
        .ok()
        .or(Some(u64::MAX))
}

pub(super) fn run(cx: &Context) -> Result<Vec<Finding>, CheckError> {
    Ok(fixes(cx)?.into_iter().map(|p| p.finding).collect())
}

pub(super) fn fixes(cx: &Context) -> Result<Vec<Proposal>, CheckError> {
    let Some(facts) = Facts::gather(cx)? else {
        return Ok(Vec::new());
    };
    let sources = facts.home_sources();
    // XRES-001's known keys: a name nothing reads is that check's finding.
    let known = super::keys::Known::gather(cx, &facts);
    let mut found: Vec<Problem> = Vec::new();
    for session in SESSIONS {
        let resolved = facts.session(*session);
        let mut keys: BTreeSet<String> = facts
            .readers(cx, *session)
            .into_iter()
            .map(|r| r.key)
            .collect();
        keys.extend(
            resolved
                .db
                .entries()
                .filter_map(|e| String::from_utf8(e.definition.name.clone()).ok()),
        );
        for key in keys {
            let Some(number) = workspace_number(&key).filter(|_| known.contains(&key)) else {
                continue;
            };
            let Some(entry) = resolved.lookup(key.as_bytes()) else {
                continue;
            };
            let value = &entry.definition.value;
            // sway uses the configuration's default for an empty value.
            if *session == Session::Sway && value.is_empty() {
                continue;
            }
            let mut problems = Vec::new();
            if leading_number(value) != Some(number) {
                problems.push(false);
            }
            if value.iter().any(|&b| b == b';' || b == b',') {
                problems.push(true);
            }
            for separator in problems {
                let def = &entry.definition;
                let same = |p: &&mut Problem| {
                    p.key == key
                        && p.path == def.path
                        && p.line == def.line
                        && p.separator == separator
                };
                match found.iter_mut().find(same) {
                    Some(problem) => problem.sessions.push(*session),
                    None => found.push(Problem {
                        key: key.clone(),
                        path: def.path.clone(),
                        line: def.line,
                        separator,
                        value: value.clone(),
                        sessions: vec![*session],
                    }),
                }
            }
        }
    }
    let mut proposals = Vec::new();
    for Problem {
        key,
        path,
        line,
        separator,
        value,
        sessions,
    } in found
    {
        let number = workspace_number(&key).unwrap_or_default();
        let shown = text(&value);
        if separator {
            let f = finding(
                WorkspaceName::ID,
                Severity::Warning,
                &sessions,
                format!(
                    "workspace {number}'s name `{shown}` contains `;` or `,`, which end the window manager commands the name is used in"
                ),
                at(&path, line, format!("{key}: {shown}")),
                FixClass::ReportOnly,
                "Remove the `;` and `,` from the name.",
            );
            proposals.push(proposal(f, None));
            continue;
        }
        let administrator = facts.administrator(&sessions, &path);
        let edits = if administrator {
            facts.overrides(&sessions, &[(&key, &format!("{number}:{shown}"))])
        } else if facts.in_home(&path) {
            sources.get(&path).and_then(|source| {
                let start = value_start(source, line, key.as_bytes())?;
                Some(vec![splice(
                    &path,
                    source,
                    start..start,
                    format!("{number}:").into_bytes(),
                )])
            })
        } else {
            None
        };
        let (class, fix) = if edits.is_some() {
            (
                FixClass::Guided,
                if administrator {
                    format!("Set `{key}: {number}:{shown}` in the user layer's Xresources.")
                } else {
                    format!("Start the name with `{number}:`.")
                },
            )
        } else {
            (
                FixClass::ReportOnly,
                format!(
                    "Set `{key}` in ~/.config/regolith3/Xresources to a name that starts with `{number}:`."
                ),
            )
        };
        let f = finding(
            WorkspaceName::ID,
            Severity::Warning,
            &sessions,
            format!(
                "workspace {number}'s name `{shown}` does not start with its number {number}, so the keys that switch to workspace {number} miss it"
            ),
            at(&path, line, format!("{key}: {shown}")),
            class,
            fix,
        );
        proposals.push(proposal(f, edits));
    }
    Ok(proposals)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers() {
        assert_eq!(workspace_number("wm.workspace.01.name"), Some(1));
        assert_eq!(workspace_number("wm.workspace.high.name"), None);
        assert_eq!(leading_number(b"  10: web"), Some(10));
        assert_eq!(leading_number(b"1:<span>"), Some(1));
        assert_eq!(leading_number(b"web"), None);
    }
}
