//! CFG-007: Regolith 2 names, and variables nothing defines.
//!
//! A user line that still holds a `$name` once the session's variables
//! are replaced passes the name on as literal text; so does every line
//! using a variable read from a resource Regolith 3 renamed (`i3-wm.*`
//! became `wm.*`), whose value is then the line's default. An `exec`
//! line that uses, inside shell quotes, a variable whose value holds that
//! quote has its quoting broken before the shell reads it.

use std::ops::Range;

use doctor_core::fix::{Edit, FileEdit, Proposal};
use doctor_core::wm::lines::{Line, logical, split_args};
use doctor_core::wm::vars::leftovers;
use doctor_core::wm::{Config, File, Role, Variable, Wm};
use doctor_core::{Context, Finding, FixClass, Severity};

use super::{Facts, UndefinedVariable, is_home, line_evidence, proposal, session_name};

/// The prefix of the resource names Regolith 2 used.
pub(super) const OLD_PREFIX: &str = "i3-wm.";

/// The prefix Regolith 3 uses instead.
pub(super) const NEW_PREFIX: &str = "wm.";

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

/// Where the rename turns `i3-wm.` into `wm.`: every `i3-wm.` of each line
/// that uses a `$i3-wm.` variable or reads an `i3-wm.` resource, as byte
/// ranges of `bytes`, in order.
fn rename_ranges(bytes: &[u8], lines: &[Line]) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    for line in lines {
        if line.comment
            || (!line.text.contains(&format!("${OLD_PREFIX}"))
                && reads_old_key(&line.text).is_none())
        {
            continue;
        }
        let held = &bytes[line.range.clone()];
        let needle = OLD_PREFIX.as_bytes();
        let mut at = 0;
        while let Some(found) = held[at..].windows(needle.len()).position(|w| w == needle) {
            let start = line.range.start + at + found;
            ranges.push(start..start + needle.len());
            at += found + needle.len();
        }
    }
    ranges
}

/// The edits that rename `i3-wm.` to `wm.` on every line of a file that
/// uses a `$i3-wm.` variable or reads an `i3-wm.` resource.
fn rename_edits(file: &File) -> Vec<FileEdit> {
    rename_ranges(&file.bytes, &file.lines)
        .into_iter()
        .map(|range| FileEdit {
            path: file.path.clone(),
            edit: Edit::Splice {
                range,
                expect: OLD_PREFIX.as_bytes().to_vec(),
                with: NEW_PREFIX.as_bytes().to_vec(),
            },
        })
        .collect()
}

/// A copy of a file `wm` reads with the same rename made: the bytes are
/// kept, apart from `i3-wm.` becoming `wm.` on the lines CFG-007's rename
/// changes.
pub(super) fn renamed_copy(bytes: &[u8], wm: Wm) -> Vec<u8> {
    let lines = logical(bytes, wm);
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    for range in rename_ranges(bytes, &lines) {
        out.extend_from_slice(&bytes[at..range.start]);
        out.extend_from_slice(NEW_PREFIX.as_bytes());
        at = range.end;
    }
    out.extend_from_slice(&bytes[at..]);
    out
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

/// Whether CFG-007 reports an undefined name or a legacy resource on this line.
pub(super) fn reports(config: &Config, file: usize, line: usize) -> bool {
    is_home(config, &config.files[file])
        && config
            .statements
            .iter()
            .filter(|s| s.file == file && s.line == line)
            .any(|s| !left_behind(&s.text).is_empty() || reads_old_key(&s.text).is_some())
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
        proposals.extend(quoted_values(config));
    }
    proposals
}

/// The `$` signs of a command that sit inside shell quotes, each with
/// the quote around it, as `/bin/sh` reads the text: a backslash outside
/// quotes keeps the next character, single quotes keep everything up to
/// the next single quote, and inside double quotes a backslash keeps a
/// `"`, `\`, `$` or backquote after it.
fn quoted_dollars(text: &str) -> Vec<(usize, char)> {
    let mut out = Vec::new();
    let mut quote: Option<char> = None;
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        match (quote, c) {
            (None, '\\') => {
                chars.next();
            }
            (None, '\'' | '"') => quote = Some(c),
            (Some('"'), '\\') => {
                if chars
                    .peek()
                    .is_some_and(|(_, n)| matches!(n, '"' | '\\' | '$' | '`'))
                {
                    chars.next();
                }
            }
            (Some(q), c) if c == q => quote = None,
            (Some(q), '$') => out.push((at, q)),
            _ => {}
        }
    }
    out
}

/// Whether a value put inside `quote`-quoted shell text breaks it, read
/// the way `/bin/sh` reads it from inside that quote: the quoting breaks
/// when a quote of the value that has other text on both sides is taken
/// by the shell (it ends or opens quoting there and is dropped, as the
/// quotes of `foreground='#3584E4'` in single quotes), when text the value
/// takes out of the quotes holds a blank or a character the shell gives a
/// meaning to, or when the value leaves the quoting changed for the rest
/// of the line. Quotes at the edges that pair up, as in `"1"` (the default
/// of Regolith's workspace names) put into double quotes, are harmless.
fn breaks_quoting(value: &str, quote: char) -> bool {
    let is_quote = |c: char| c == '\'' || c == '"';
    let chars: Vec<char> = value.chars().collect();
    let first = chars.iter().position(|&c| !is_quote(c));
    let last = chars.iter().rposition(|&c| !is_quote(c));
    let mut state = Some(quote);
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match state {
            None => match c {
                '\\' => i += 1,
                '\'' | '"' => {
                    state = Some(c);
                    if first.is_some_and(|f| f < i) && last.is_some_and(|l| l > i) {
                        return true;
                    }
                }
                c if c.is_whitespace()
                    || matches!(
                        c,
                        '<' | '>' | '|' | '&' | ';' | '(' | ')' | '$' | '`' | '*' | '?' | '['
                    ) =>
                {
                    return true;
                }
                _ => {}
            },
            Some('"') if c == '\\' => i += 1,
            Some(q) if c == q => {
                state = None;
                if first.is_some_and(|f| f < i) && last.is_some_and(|l| l > i) {
                    return true;
                }
            }
            Some(_) => {}
        }
        i += 1;
    }
    state != Some(quote)
}

/// The workspace number of a variable when a definition of its name reads
/// a Regolith workspace name (`wm.workspace.<NN>.name`): sway's root
/// configuration sets the names again with `set $ws1 "$ws1"`.
fn workspace_number(config: &doctor_core::wm::Config, variable: &Variable) -> Option<u32> {
    config
        .variables
        .iter()
        .filter(|v| v.name == variable.name)
        .find_map(|v| {
            v.resource
                .as_ref()?
                .key
                .strip_prefix("wm.workspace.")?
                .strip_suffix(".name")?
                .parse()
                .ok()
        })
}

/// User `exec` and `exec_always` lines that use, inside shell quotes, a
/// variable whose value holds that quote character. The window managers
/// replace variables in the line before the shell reads it, so the quote
/// in the value ends the quoting the line opened: Regolith's workspace
/// names carry pango markup with single quotes
/// (`<span foreground='#3584E4'>`), and `i3-msg 'workspace $ws1'` hands
/// i3 a name with broken markup, which the bar then cannot show. One
/// finding per line and session.
fn quoted_values(config: &doctor_core::wm::Config) -> Vec<Proposal> {
    let i3 = config.session != doctor_core::Session::Sway;
    let mut proposals = Vec::new();
    for exec in &config.execs {
        let file = &config.files[exec.file];
        if !is_home(config, file) {
            continue;
        }
        let raw = config.raw(exec.file, exec.line);
        // (name as written, quote, variable)
        let mut broken: Vec<(String, char, &Variable)> = Vec::new();
        for (at, quote) in quoted_dollars(raw) {
            let after = &raw[at + 1..];
            let starts = |name: &str| {
                after.get(..name.len()).is_some_and(|head| {
                    if i3 {
                        head.eq_ignore_ascii_case(name)
                    } else {
                        head == name
                    }
                })
            };
            // The longest name that matches here is the one replaced.
            let Some(len) = config
                .variables
                .iter()
                .filter(|v| !v.name.is_empty() && starts(&v.name))
                .map(|v| v.name.len())
                .max()
            else {
                continue;
            };
            let written = &after[..len];
            let variable = config.variables.iter().rev().find(|v| {
                v.name.len() == len
                    && starts(&v.name)
                    && breaks_quoting(&v.value, quote)
                    && exec.command.contains(v.value.as_str())
            });
            if let Some(variable) = variable {
                if !broken.iter().any(|(n, q, _)| n == written && *q == quote) {
                    broken.push((written.to_owned(), quote, variable));
                }
            }
        }
        if broken.is_empty() {
            continue;
        }
        let quote_name = |q: char| if q == '\'' { "single" } else { "double" };
        let names: Vec<String> = broken.iter().map(|(n, _, _)| format!("${n}")).collect();
        let (_, quote, _) = broken[0];
        let workspace = broken
            .iter()
            .find_map(|(_, _, v)| workspace_number(config, v));
        let origin = config.origin(exec.file, exec.line);
        let mut message = format!(
            "{}:{}: {} {} inside {}-quoted shell text, and {} value holds that quote: the {} session puts variable values into the line before the shell reads it, so the quote in the value ends the quoting and the command runs with other text than written",
            origin.path,
            origin.line,
            names.join(", "),
            if names.len() == 1 {
                "is used"
            } else {
                "are used"
            },
            quote_name(quote),
            if names.len() == 1 { "its" } else { "each" },
            session_name(config.session),
        );
        if workspace.is_some() {
            message.push_str(&format!(
                " (a workspace name: its markup reaches {} broken, and the bar cannot show it)",
                session_name(config.session)
            ));
        }
        let other = if quote == '\'' { '"' } else { '\'' };
        let other_fits = broken
            .iter()
            .all(|(_, _, v)| !breaks_quoting(&v.value, other));
        let mut fix = String::new();
        if let Some(number) = workspace {
            fix.push_str(&format!(
                "Refer to the workspace by its number instead, as in `workspace number {number}`"
            ));
        }
        if other_fits {
            let alternative = format!(
                "put the part with the variable in {} quotes, which the value does not break",
                quote_name(other)
            );
            if fix.is_empty() {
                let mut chars = alternative.chars();
                let first = chars.next().map(|c| c.to_ascii_uppercase());
                fix.extend(first);
                fix.push_str(chars.as_str());
            } else {
                fix.push_str(", or ");
                fix.push_str(&alternative);
            }
        }
        if fix.is_empty() {
            fix.push_str(
                "Write the text out on the line instead of the variable, with its quotes escaped for the shell",
            );
        }
        fix.push('.');
        let finding = Finding::new(UndefinedVariable::ID, Severity::Warning, message)
            .with_sessions(&[config.session])
            .with_evidence(line_evidence(config, exec.file, exec.line))
            .with_fix(FixClass::ReportOnly, fix);
        proposals.push(proposal(finding, None));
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
