//! CFG-018: binding commands the window manager refuses when the key is
//! pressed, and desktop-entry field codes handed to programs.
//!
//! Neither `i3 -C` nor `sway -C` reads a binding's command: both store it
//! and read it only at the key press. The command of every binding of
//! each judged session (`bindsym` and `bindcode` in every mode, and sway's
//! `bindswitch`) is read here as that session stores it, with
//! [`doctor_core::wm::commands`]: i3's parser for the X11 session, sway's
//! command words and handlers for the Wayland one.
//!
//! A binding whose key the session cannot resolve is left out: no key
//! press runs its command. That is a key with an unknown keysym or
//! modifier, as KBD-002 reads it (a variable that leaves the key empty or
//! glues text to it), and under i3 a line with a flag only sway takes
//! (`bindsym --no-warn …`), which i3 reads as the key; CFG-012 names
//! that flag as sway-only.
//!
//! - `refused` (error): the window manager would refuse the command.
//! - `field-code` (warning): an `exec` hands the program a desktop-entry
//!   field code (`%U`, `%f`…) as a word of its own. Under i3 a code right
//!   after the closing quote of a quoted `exec` argument is where the
//!   parser stops, which is `refused`.
//!
//! The fix removes field codes written on a binding line in the home,
//! inside the `exec` argument or right after its closing quote.

use std::ops::Range;

use doctor_core::fix::{Edit, FileEdit, Proposal};
use doctor_core::wm::bind::{self, BindKind};
use doctor_core::wm::commands::{self, Cause, FieldCode, Verdict};
use doctor_core::wm::lines::{first_word, split_arg_ranges, split_args, strip_quotes};
use doctor_core::wm::{Binding, Config, VarKind, Wm};
use doctor_core::{Context, Evidence, Finding, FixClass, Severity};

use super::{BindingCommands, Facts, is_home, line_evidence, names, proposal, session_name};
use crate::wm_view::key_resolves;

/// The modes a sway configuration defines besides `default`: its
/// top-level `mode … {` blocks, empty ones included, and the modes its
/// bindings are in.
pub(crate) fn modes(config: &Config) -> Vec<String> {
    let blocks = config
        .statements
        .iter()
        .filter(|s| s.keyword == "mode" && s.opens && !s.in_block)
        .map(|s| {
            let (_, rest) = first_word(&s.text);
            let name = rest.trim_end_matches('{').trim();
            let name = name
                .strip_prefix("--pango_markup")
                .map_or(name, str::trim_start);
            strip_quotes(name.trim()).to_owned()
        });
    let bound = config.bindings.iter().map(|b| b.mode.clone());
    let mut modes: Vec<String> = Vec::new();
    for mode in blocks.chain(bound) {
        if mode != "default" && !modes.contains(&mode) {
            modes.push(mode);
        }
    }
    modes
}

/// The judged line followed by the home `set` and resource origins, in
/// order of use. CFG-018 needs only resource values that change the text.
pub(super) fn evidence(
    config: &Config,
    file: usize,
    line: usize,
    uses: &[usize],
    include_equal_defaults: bool,
) -> Vec<Evidence> {
    let mut list = vec![line_evidence(config, file, line)];
    for &index in uses {
        let variable = &config.variables[index];
        let item = match variable.kind {
            VarKind::Set if is_home(config, &config.files[variable.file]) => {
                Some(Evidence::file(variable.origin.path.clone()).at_line(variable.origin.line))
            }
            VarKind::SetFromResource => variable
                .resource
                .as_ref()
                .filter(|r| {
                    !r.uses_default
                        && (include_equal_defaults
                            || variable.default.as_ref() != Some(&variable.value))
                })
                .and_then(|r| r.source.as_ref())
                .map(|source| Evidence::file(source.path.clone()).at_line(source.line)),
            VarKind::Set => None,
        };
        if let Some(item) = item {
            if !list.contains(&item) {
                list.push(item);
            }
        }
    }
    list
}

pub(super) fn shown_codes(codes: &[FieldCode]) -> String {
    codes
        .iter()
        .map(|c| c.code.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Where the command of the binding on `line` starts and ends in the line
/// as written, when the command stands on the line as the window manager
/// stores it (one physical line, the command not quoted as a whole).
fn command_span(config: &Config, binding: &Binding, wm: Wm) -> Option<Range<usize>> {
    let file = &config.files[binding.file];
    let line = &file.lines[binding.line];
    if line.first != line.last || file.bytes.get(line.range.clone())? != line.text.as_bytes() {
        return None;
    }
    let text = line.text.as_str();
    let end = text.trim_end_matches([' ', '\t', '\r']).len();
    match wm {
        Wm::I3 => {
            let (word, rest) = first_word(text);
            let kind = match word.to_ascii_lowercase().as_str() {
                "bindsym" => BindKind::Bindsym,
                _ => BindKind::Bindcode,
            };
            let parsed = bind::parse_i3(kind, rest)?;
            let start = end.checked_sub(parsed.command.len())?;
            (text[start..end] == parsed.command).then_some(start..end)
        }
        Wm::Sway => {
            let parsed = bind::parse_sway(&split_args(text))?;
            let ranges = split_arg_ranges(text);
            let words = split_args(&parsed.command).len();
            let first = ranges.len().checked_sub(words)?;
            Some(ranges[first].start..ranges.last()?.end)
        }
    }
}

/// The range of a code together with the blanks before it.
fn with_blanks(text: &[u8], range: &Range<usize>) -> Range<usize> {
    let mut start = range.start;
    while start > 0 && matches!(text[start - 1], b' ' | b'\t') {
        start -= 1;
    }
    start..range.end
}

/// The command with these ranges removed.
fn without(command: &str, ranges: &[Range<usize>]) -> String {
    let mut out = String::with_capacity(command.len());
    let mut at = 0;
    for range in ranges {
        out.push_str(&command[at..range.start]);
        at = range.end;
    }
    out.push_str(&command[at..]);
    out
}

/// The edits that remove the offending field codes from the binding line,
/// when they are all written on it in the home, in the first piece of the
/// command, and the window manager takes the command without them.
fn edits(
    facts: &Facts,
    config: &Config,
    binding: &Binding,
    wm: Wm,
    modes: &[String],
    offending: &[FieldCode],
) -> Option<Vec<FileEdit>> {
    let file = &config.files[binding.file];
    if offending.is_empty()
        || !is_home(config, file)
        || !facts.world.in_home(&file.path)
        || offending.iter().any(|c| c.piece != 0)
    {
        return None;
    }
    // Without the codes the command must be taken as it is, with no code.
    let removed: Vec<Range<usize>> = offending
        .iter()
        .map(|c| with_blanks(binding.command.as_bytes(), &c.range))
        .collect();
    let rest = without(&binding.command, &removed);
    if commands::judge(wm, &rest, modes) != Verdict::Accepted(Vec::new()) {
        return None;
    }
    // The same codes must stand on the line as written.
    let span = command_span(config, binding, wm)?;
    let line = &file.lines[binding.line];
    let written = &line.text[span.clone()];
    let literal = match commands::judge(wm, written, modes) {
        Verdict::Accepted(codes) => codes,
        Verdict::Refused(refusal) => refusal.codes,
    };
    let same = literal.len() == offending.len()
        && literal
            .iter()
            .zip(offending)
            .all(|(a, b)| a.code == b.code && a.piece == 0);
    if !same {
        return None;
    }
    let base = line.range.start + span.start;
    Some(
        literal
            .iter()
            .map(|code| {
                let range = with_blanks(written.as_bytes(), &code.range);
                let range = base + range.start..base + range.end;
                FileEdit {
                    path: file.path.clone(),
                    edit: Edit::Splice {
                        expect: file.bytes[range.clone()].to_vec(),
                        range,
                        with: Vec::new(),
                    },
                }
            })
            .collect(),
    )
}

fn refused_message(cause: &Cause, command: &str) -> String {
    match cause {
        Cause::StopsAt(word) => format!(
            "refused under i3: its command parser stops at \"{word}\" in \"{command}\", so every key press brings up i3's error bar (i3-nagbar); the commands before that point have already run"
        ),
        Cause::Unfinished(word) if word == "[" => format!(
            "refused under i3: its command parser reaches the end of \"{command}\" inside unfinished criteria, so every key press brings up i3's error bar (i3-nagbar); the commands before that point have already run"
        ),
        Cause::Unfinished(word) => format!(
            "refused under i3: \"{command}\" ends before the command \"{word}\" is complete, so every key press brings up i3's error bar (i3-nagbar); the commands before that point have already run"
        ),
        Cause::Piece { text, reason } => format!(
            "refused under sway: it turns down the piece \"{text}\" ({reason}); the pieces before it have run, the ones after it are skipped, and sway shows nothing"
        ),
    }
}

pub(super) fn binding_commands(_cx: &Context, facts: &Facts) -> Vec<Proposal> {
    let mut proposals = Vec::new();
    for config in &facts.configs {
        let wm = Wm::of(config.session);
        let modes = match wm {
            Wm::Sway => modes(config),
            Wm::I3 => Vec::new(),
        };
        for binding in &config.bindings {
            if wm == Wm::I3 && binding.kind == BindKind::Bindswitch {
                continue;
            }
            // A `$name` nothing defines is CFG-007's.
            if names::reports(config, binding.file, binding.line) {
                continue;
            }
            // No key press runs the command of a binding whose key the
            // session cannot resolve: KBD-002 reports such a binding, and
            // CFG-012 an i3 line with a flag only sway takes.
            if config
                .statements
                .iter()
                .find(|s| s.file == binding.file && s.line == binding.line)
                .is_some_and(|s| !key_resolves(config.session, binding.kind, &s.text))
            {
                continue;
            }
            let (severity, message, offending) = match commands::judge(wm, &binding.command, &modes)
            {
                Verdict::Accepted(codes) if codes.is_empty() => continue,
                Verdict::Accepted(codes) => (
                    Severity::Warning,
                    format!(
                        "field-code under {}: the program started by \"{}\" receives the desktop-entry field codes {} as literal text; only application launchers fill them in",
                        session_name(config.session),
                        binding.command,
                        shown_codes(&codes)
                    ),
                    codes,
                ),
                Verdict::Refused(refusal) => (
                    Severity::Error,
                    refused_message(&refusal.cause, &binding.command),
                    refusal.codes,
                ),
            };
            let origin = &binding.origin;
            let edits = edits(facts, config, binding, wm, &modes, &offending);
            let mut finding = Finding::new(
                BindingCommands::ID,
                severity,
                format!("{}:{}: {message}", origin.path, origin.line),
            )
            .with_sessions(&[config.session]);
            for item in evidence(config, binding.file, binding.line, &binding.uses, false) {
                finding = finding.with_evidence(item);
            }
            let finding = if edits.is_some() {
                finding.with_fix(
                    FixClass::Guided,
                    format!(
                        "Remove the field codes {} from line {} of {}.",
                        shown_codes(&offending),
                        origin.line,
                        origin.path
                    ),
                )
            } else if offending.is_empty() {
                finding.with_fix(
                    FixClass::ReportOnly,
                    format!(
                        "Change the binding's command into one {} takes when the key is pressed.",
                        session_name(config.session)
                    ),
                )
            } else {
                finding.with_fix(
                    FixClass::ReportOnly,
                    format!(
                        "Remove the field codes {} where they are written: the variable or resource value the command takes, or the command after its separator.",
                        shown_codes(&offending)
                    ),
                )
            };
            proposals.push(proposal(finding, edits));
        }
    }
    proposals
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_go_with_the_blanks_before_them() {
        let text = br#"exec "/opt/x"  %U"#;
        assert_eq!(with_blanks(text, &(15..17)), 13..17);
        assert_eq!(
            without(r#"exec "/opt/x" %u  %U"#, &[13..16, 16..20]),
            r#"exec "/opt/x""#
        );
    }
}
