//! CFG-009: workspace targets in the user's files that cannot take effect.
//!
//! Workspace N's name, per session, is the target of the first `workspace
//! number <T>` command of a default-mode binding, in reading order, read
//! the way that window manager reads it; N is the number of T by the
//! session's rule (i3: the leading integer; sway: the leading digits, as
//! text). Regolith's shipped bindings name each workspace this way with
//! `$wsN`, whose value the look sets.
//!
//! The targets of the user's lines are read per window manager:
//!
//! - i3 replaces variables bare. A command (`workspace`, `move …
//!   workspace`) takes a double-quoted string or the text up to `;` or
//!   `,`; `assign` takes the rest of the line with one pair of surrounding
//!   quotes removed; the `workspace <name> output|gaps` directive takes one
//!   word: a double-quoted string, or the text up to a blank, tab, `]`,
//!   `,` or `;`.
//! - sway's shipped root configuration sets the workspace variables again
//!   inside double quotes (`set $ws1 "$ws1"`). Each line is split at blanks
//!   outside quotes; every argument that starts with a quote loses its
//!   unescaped quotes, and the target is the remaining arguments joined
//!   with single blanks. So `$ws1` gives the exact name, and `"$ws1"`
//!   leaves a doubled quote that names no workspace. A binding's or
//!   `for_window` line's commands are read the same way when they run.
//!
//! Reaching a workspace: by name (`assign` without `number`, `workspace
//! <T>`, `move … workspace <T>`), both window managers look the name up
//! without case and open a workspace named T when none has that name; by
//! number, a workspace with that number wins, and otherwise one named T
//! opens. An output assignment matches the exact name; i3 also matches
//! a target made of digits only by number, sway 1.11 does not. A sway
//! build whose installed manual says so ([`sway_matches_numbers`]) matches
//! such a target by number as i3 does, unless it starts with a zero.
//!
//! The body of an `exec` command is never read; output names are
//! DISP-003's, names without their number XRES-007's.

use std::collections::HashMap;

use doctor_core::fix::Proposal;
use doctor_core::wm::lines::{first_word, split_args};
use doctor_core::wm::{Config, Role, VarKind, Wm};
use doctor_core::xres::session::{Resolved, resolve};
use doctor_core::{Context, Evidence, FileKind, Finding, FixClass, RootFs, Session, Severity};

use super::{Facts, WorkspaceTargets, is_home, line_evidence, session_name, shipped_line};

/// The installed sway manual page.
pub(crate) const SWAY_MANUAL: &str = "/usr/share/man/man5/sway.5.gz";

/// The installed sway binary.
pub(crate) const SWAY_BINARY: &str = "/usr/bin/sway";

/// The sentence of the manual of a sway build that matches a digits-only
/// workspace name of a `workspace … output` line by number.
const NUMBER_MATCHING: &[u8] = b"consists of digits only, the outputs are also used for every";

/// The most the manual page may hold once uncompressed.
const MANUAL_LIMIT: usize = 16 << 20;

/// Whether the installed sway matches a digits-only `workspace … output`
/// target by number: `/usr/bin/sway` is there and its manual page,
/// gunzipped, holds [`NUMBER_MATCHING`]. A missing or unreadable page, or
/// no sway at all, counts as upstream sway, which does not.
pub(crate) fn sway_matches_numbers(fs: &RootFs) -> bool {
    if fs.kind(SWAY_BINARY).ok() != Some(FileKind::File) {
        return false;
    }
    fs.read(SWAY_MANUAL)
        .ok()
        .flatten()
        .and_then(|bytes| doctor_core::inflate::gunzip(&bytes, MANUAL_LIMIT).ok())
        .is_some_and(|text| {
            text.windows(NUMBER_MATCHING.len())
                .any(|w| w == NUMBER_MATCHING)
        })
}

/// Targets that name no workspace of their own.
const SPECIAL: [&str; 6] = [
    "next",
    "prev",
    "next_on_output",
    "prev_on_output",
    "current",
    "back_and_forth",
];

/// How a target reaches its workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Reach {
    /// By name.
    Name,
    /// By number (`number <T>`).
    Number,
}

/// The shape a target came in, for the advice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Form {
    /// `assign <criteria> … <T>`.
    Assign,
    /// `workspace … <T>`, a command.
    Switch,
    /// `move … workspace … <T>`, a command.
    Move,
    /// `workspace <T> output …`.
    Output,
}

/// A workspace target as the window manager reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Target {
    pub(super) text: String,
    pub(super) reach: Reach,
    pub(super) form: Form,
}

/// What can be wrong with a target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Duplicate,
    PlainName,
    NeverApplies,
    I3Rejects,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Duplicate => "duplicate",
            Kind::PlainName => "plain-name",
            Kind::NeverApplies => "never-applies",
            Kind::I3Rejects => "i3-rejects",
        }
    }
}

/// The number of a workspace name by `wm`'s rule, as text: i3 reads the
/// leading integer (blanks before it skipped), sway compares the leading
/// digits as written.
pub(super) fn number(target: &str, wm: Wm) -> Option<String> {
    let text = match wm {
        Wm::I3 => target.trim_start_matches([' ', '\t', '\n']),
        Wm::Sway => target,
    };
    let digits: String = text.chars().take_while(char::is_ascii_digit).collect();
    if digits.is_empty() {
        return None;
    }
    match wm {
        Wm::I3 => digits.parse::<u64>().ok().map(|n| n.to_string()),
        Wm::Sway => Some(digits),
    }
}

/// The text after a criteria block (`[ … ]`) at the start of `text`, quotes
/// inside it honoured (`'` as well as `"` for sway); `text` itself when it
/// does not start with one, `None` when the block never closes.
pub(crate) fn after_criteria(text: &str, wm: Wm) -> Option<&str> {
    let text = text.trim_start();
    if !text.starts_with('[') {
        return Some(text);
    }
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (at, c) in text.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match c {
            '\\' => escaped = true,
            '"' | '\'' if quote.is_none() && (c == '"' || wm == Wm::Sway) => quote = Some(c),
            c if Some(c) == quote => quote = None,
            ']' if quote.is_none() => return Some(text[at + 1..].trim_start()),
            _ => {}
        }
    }
    None
}

/// A command list split into its commands at `;` and `,` outside quotes:
/// double quotes for i3, double and single quotes for sway.
pub(crate) fn commands(list: &str, wm: Wm) -> Vec<&str> {
    let mut out = Vec::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut bracket = false;
    let mut start = 0;
    for (at, c) in list.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match c {
            '\\' => escaped = true,
            '"' | '\'' if quote.is_none() && (c == '"' || wm == Wm::Sway) => quote = Some(c),
            c if Some(c) == quote => quote = None,
            '[' if quote.is_none() => bracket = true,
            ']' if quote.is_none() => bracket = false,
            ';' | ',' if quote.is_none() && !bracket => {
                out.push(&list[start..at]);
                start = at + c.len_utf8();
            }
            _ => {}
        }
    }
    out.push(&list[start..]);
    out.into_iter()
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .collect()
}

/// sway's quote removal for an argument that starts with a quote: every
/// unescaped quote goes, a single quote inside double quotes (and the
/// reverse) staying.
fn sway_unquote(arg: &str) -> String {
    let mut out = String::with_capacity(arg.len());
    let (mut in_str, mut in_chr, mut escaped) = (false, false, false);
    for c in arg.chars() {
        match c {
            '\'' if !in_str && !escaped => in_chr = !in_chr,
            '"' if !in_chr && !escaped => in_str = !in_str,
            '\\' => {
                escaped = !escaped;
                out.push(c);
            }
            c => {
                escaped = false;
                out.push(c);
            }
        }
    }
    out
}

/// The arguments of a sway command after its quotes are removed.
pub(super) fn sway_words(text: &str) -> Vec<String> {
    split_args(text)
        .into_iter()
        .map(|a| {
            if a.starts_with(['"', '\'']) {
                sway_unquote(&a)
            } else {
                a
            }
        })
        .collect()
}

/// i3's reading of a string argument of a command or of a rest-of-line
/// argument: a double-quoted string (with `\"` for a quote), or the text
/// as it is, trailing blanks dropped.
fn i3_text(text: &str) -> String {
    let text = text.trim_start_matches([' ', '\t']);
    if let Some(inner) = text.strip_prefix('"') {
        let mut out = String::new();
        let mut chars = inner.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '\\' if chars.peek() == Some(&'"') => {
                    out.push('"');
                    chars.next();
                }
                '"' => break,
                c => out.push(c),
            }
        }
        return out;
    }
    text.trim_end_matches([' ', '\t', '\r']).to_owned()
}

/// A double-quoted string at the start of `text` as i3 reads it (`\"` for
/// a quote), and the text after its closing quote; `None` when it never
/// closes.
pub(super) fn i3_quoted(text: &str) -> Option<(String, &str)> {
    let inner = text.strip_prefix('"')?;
    let mut out = String::new();
    let mut chars = inner.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        match c {
            '\\' if chars.peek().is_some_and(|(_, n)| *n == '"') => {
                out.push('"');
                chars.next();
            }
            '"' => return Some((out, &inner[at + 1..])),
            c => out.push(c),
        }
    }
    None
}

/// Whether a target, read as a name, is one of the special targets or the
/// `to output …` of a moved workspace.
fn special(first: &str) -> bool {
    SPECIAL.iter().any(|s| first.eq_ignore_ascii_case(s)) || first.eq_ignore_ascii_case("to")
}

/// The words in front of a target: `workspace [--no-auto-back-and-forth]
/// [number]` or `move [window|container] [to] [--no-auto-back-and-forth]
/// workspace [--no-auto-back-and-forth] [number]`. Returns the form, the
/// reach and how many words were taken.
fn lead(words: &[&str]) -> Option<(Form, Reach, usize)> {
    let is = |at: usize, word: &str| words.get(at).is_some_and(|w| w.eq_ignore_ascii_case(word));
    let mut at = 1;
    let form = if is(0, "workspace") {
        Form::Switch
    } else if is(0, "move") {
        // Both window managers take these words in any order before
        // `workspace`.
        while ["window", "container", "to", "--no-auto-back-and-forth"]
            .iter()
            .any(|w| is(at, w))
        {
            at += 1;
        }
        if !is(at, "workspace") {
            return None;
        }
        at += 1;
        Form::Move
    } else {
        return None;
    };
    if is(at, "--no-auto-back-and-forth") {
        at += 1;
    }
    let reach = if is(at, "number") {
        at += 1;
        Reach::Number
    } else {
        Reach::Name
    };
    Some((form, reach, at))
}

/// Whether the command begins with a workspace operation, even if its
/// target is absent or malformed.
pub(super) fn is_workspace_command(command: &str, wm: Wm) -> bool {
    let list = commands(command, wm);
    let Some(&command) = list.first() else {
        return false;
    };
    match wm {
        Wm::I3 => lead(&command.split_ascii_whitespace().collect::<Vec<_>>()).is_some(),
        Wm::Sway => {
            let words = sway_words(command);
            lead(&words.iter().map(String::as_str).collect::<Vec<_>>()).is_some()
        }
    }
}

/// The target of one i3 command, if it is a workspace or move command.
fn i3_command(command: &str) -> Option<Target> {
    let command = after_criteria(command, Wm::I3)?;
    let mut words = Vec::new();
    let mut rest = command;
    // The words in front of the target are single words; the target is
    // whatever follows them.
    for _ in 0..6 {
        let (word, after) = first_word(rest);
        if word.is_empty() {
            break;
        }
        words.push(word);
        rest = after;
    }
    let (form, reach, taken) = lead(&words)?;
    let mut target = command;
    for _ in 0..taken {
        target = first_word(target).1;
    }
    let first = first_word(target).0;
    if target.is_empty() || (reach == Reach::Name && !target.starts_with('"') && special(first)) {
        return None;
    }
    Some(Target {
        text: i3_text(target),
        reach,
        form,
    })
}

/// The target of one sway command, if it is a workspace or move command.
fn sway_command(command: &str) -> Option<Target> {
    let command = after_criteria(command, Wm::Sway)?;
    let words = sway_words(command);
    let refs: Vec<&str> = words.iter().map(String::as_str).collect();
    let (form, reach, taken) = lead(&refs)?;
    let rest = &refs[taken..];
    let first = rest.first()?;
    // An output or gaps assignment run as a command assigns no target.
    if (reach == Reach::Name && special(first))
        || (form == Form::Switch
            && rest
                .iter()
                .any(|w| w.eq_ignore_ascii_case("output") || w.eq_ignore_ascii_case("gaps")))
    {
        return None;
    }
    Some(Target {
        text: rest.join(" "),
        reach,
        form,
    })
}

/// The targets of a command list as `wm` runs it; `exec` commands are not
/// read.
fn command_targets(list: &str, wm: Wm) -> Vec<Target> {
    commands(list, wm)
        .into_iter()
        .filter(|c| {
            let word = first_word(after_criteria(c, wm).unwrap_or(c)).0;
            !word.eq_ignore_ascii_case("exec") && !word.eq_ignore_ascii_case("exec_always")
        })
        .filter_map(|c| match wm {
            Wm::I3 => i3_command(c),
            Wm::Sway => sway_command(c),
        })
        .collect()
}

/// The words after an `assign` line's criteria that come before its
/// target: `[→] [workspace] [number]`. Returns the reach and the rest, or
/// `None` for an output assignment.
fn assign_lead<'a>(words: &'a [&'a str]) -> Option<(Reach, &'a [&'a str])> {
    let mut rest = words;
    if rest.first() == Some(&"→") {
        rest = &rest[1..];
    }
    if rest
        .first()
        .is_some_and(|w| w.eq_ignore_ascii_case("output"))
    {
        return None;
    }
    if rest
        .first()
        .is_some_and(|w| w.eq_ignore_ascii_case("workspace"))
    {
        rest = &rest[1..];
    }
    let reach = if rest
        .first()
        .is_some_and(|w| w.eq_ignore_ascii_case("number"))
    {
        rest = &rest[1..];
        Reach::Number
    } else {
        Reach::Name
    };
    Some((reach, rest))
}

/// The target of an `assign` line (its text after the keyword).
fn assign_target(rest: &str, wm: Wm) -> Option<Target> {
    let after = after_criteria(rest, wm)?;
    match wm {
        Wm::I3 => {
            let mut text = after;
            let mut words = Vec::new();
            for _ in 0..3 {
                let (word, next) = first_word(text);
                if word.is_empty() {
                    break;
                }
                words.push(word);
                text = next;
            }
            let (reach, left) = assign_lead(&words)?;
            let taken = words.len() - left.len();
            let mut target = after;
            for _ in 0..taken {
                target = first_word(target).1;
            }
            let target = target.trim_end_matches([' ', '\t', '\r']);
            let target = doctor_core::wm::lines::strip_quotes(target);
            (!target.is_empty()).then(|| Target {
                text: target.to_owned(),
                reach,
                form: Form::Assign,
            })
        }
        Wm::Sway => {
            let words = sway_words(after);
            let refs: Vec<&str> = words.iter().map(String::as_str).collect();
            let (reach, left) = assign_lead(&refs)?;
            (!left.is_empty()).then(|| Target {
                text: left.join(" "),
                reach,
                form: Form::Assign,
            })
        }
    }
}

/// The command list of a `for_window` line (its text after the keyword).
pub(super) fn for_window_commands(rest: &str, wm: Wm) -> Option<String> {
    let after = after_criteria(rest, wm)?;
    Some(match wm {
        Wm::I3 => after.to_owned(),
        Wm::Sway => split_args(after).join(" "),
    })
}

/// The name of each workspace number, with the binding that set it.
pub(super) fn workspace_names(config: &Config, wm: Wm) -> HashMap<String, (String, usize)> {
    let mut names: HashMap<String, (String, usize)> = HashMap::new();
    for (at, binding) in config.bindings.iter().enumerate() {
        if binding.mode != "default" {
            continue;
        }
        for target in command_targets(&binding.command, wm) {
            if target.reach != Reach::Number || target.form != Form::Switch {
                continue;
            }
            if let Some(n) = number(&target.text, wm) {
                names.entry(n).or_insert((target.text, at));
            }
        }
    }
    names
}

/// How the user's lines can name workspace N: the variable that holds its
/// name, as `$name`, or the name in double quotes.
fn reference(config: &Config, name: &str, wm: Wm) -> String {
    let holds = |value: &str| match wm {
        Wm::I3 => value == name,
        Wm::Sway => sway_unquote(value) == name,
    };
    config
        .variables
        .iter()
        .rev()
        .find(|v| holds(&v.value))
        .map_or_else(|| format!("\"{name}\""), |v| format!("${}", v.name))
}

/// The variables a raw word uses, longest name first at each `$` (i3
/// compares names without case), each one's definition in force.
fn used_variables<'a>(
    config: &'a Config,
    word: &str,
    wm: Wm,
) -> Vec<&'a doctor_core::wm::Variable> {
    let same = |a: &str, b: &str| match wm {
        Wm::I3 => a.eq_ignore_ascii_case(b),
        Wm::Sway => a == b,
    };
    let mut used = Vec::new();
    for (at, _) in word.match_indices('$') {
        let after = &word[at + 1..];
        let named = config
            .variables
            .iter()
            .filter(|v| after.get(..v.name.len()).is_some_and(|h| same(h, &v.name)))
            .max_by_key(|v| v.name.len());
        let Some(name) = named.map(|v| v.name.as_str()) else {
            continue;
        };
        if let Some(var) = config.variables.iter().rev().find(|v| same(&v.name, name)) {
            used.push(var);
        }
    }
    used
}

/// i3's `workspace <name> output|gaps …` directive whose unquoted name
/// word picks up a blank from a variable whose value for the session
/// differs from its default: i3 reads the name up to the blank and rejects
/// the line, while with the defaults (which `i3 -C` uses) it parses.
/// Returns the variable's resource key and the word i3 reads.
fn i3_rejects(config: &Config, file: usize, line: usize, text: &str) -> Option<(String, String)> {
    let raw = config.raw(file, line).trim();
    let (_, raw_rest) = first_word(raw);
    if raw_rest.starts_with('"') {
        return None;
    }
    let (raw_word, raw_after) = first_word(raw_rest);
    let directive = first_word(raw_after).0;
    if !directive.eq_ignore_ascii_case("output") && !directive.eq_ignore_ascii_case("gaps") {
        return None;
    }
    let (_, rest) = first_word(text);
    if rest.starts_with('"') {
        return None;
    }
    let end = rest.find([' ', '\t', ']', ',', ';']).unwrap_or(rest.len());
    let read = &rest[..end];
    let next = first_word(&rest[end..]).0;
    if next.eq_ignore_ascii_case("output") || next.eq_ignore_ascii_case("gaps") {
        return None;
    }
    used_variables(config, raw_word, Wm::I3)
        .into_iter()
        .find_map(|var| {
            let resource = var.resource.as_ref()?;
            let changed = var.kind == VarKind::SetFromResource
                && !resource.uses_default
                && var.default.as_deref() != Some(var.value.as_str());
            (changed && var.value.contains([' ', '\t']))
                .then(|| (resource.key.clone(), read.to_owned()))
        })
}

/// The target of a `workspace <T> output …` directive, as `wm` reads it;
/// `None` for any other `workspace` line.
pub(super) fn output_target(text: &str, wm: Wm) -> Option<Target> {
    let (_, rest) = first_word(text);
    let text = match wm {
        Wm::I3 => {
            let (name, after) = if rest.starts_with('"') {
                i3_quoted(rest)?
            } else {
                let end = rest.find([' ', '\t', ']', ',', ';']).unwrap_or(rest.len());
                (rest[..end].to_owned(), &rest[end..])
            };
            if !first_word(after).0.eq_ignore_ascii_case("output") {
                return None;
            }
            name
        }
        Wm::Sway => {
            let words = sway_words(rest);
            let at = words
                .iter()
                .position(|w| w.eq_ignore_ascii_case("output"))?;
            if at == 0 {
                return None;
            }
            words[..at].join(" ")
        }
    };
    Some(Target {
        text,
        reach: Reach::Name,
        form: Form::Output,
    })
}

/// One judged line: its file and line, and the targets it holds.
pub(super) struct Judged {
    pub(super) file: usize,
    pub(super) line: usize,
    pub(super) targets: Vec<Target>,
    /// The line's text after variable replacement, for directives.
    directive: Option<String>,
}

/// The user's lines with workspace targets, in reading order.
pub(super) fn judged(config: &Config, wm: Wm) -> Vec<Judged> {
    let check_file = |file: &doctor_core::wm::File| {
        is_home(config, file)
            || file.kind == doctor_core::wm::Role::Root
                && file.path != format!("/etc/regolith/{}/config", wm.name())
    };
    let mut out = Vec::new();
    for statement in &config.statements {
        let file = &config.files[statement.file];
        if !check_file(file) || statement.opens {
            continue;
        }
        let rest = first_word(&statement.text).1;
        let (targets, directive) = match statement.keyword.as_str() {
            "assign" if !statement.in_block => {
                (assign_target(rest, wm).into_iter().collect(), None)
            }
            "for_window" if !statement.in_block => (
                for_window_commands(rest, wm)
                    .map(|c| command_targets(&c, wm))
                    .unwrap_or_default(),
                None,
            ),
            "workspace" if !statement.in_block => (
                output_target(&statement.text, wm).into_iter().collect(),
                Some(statement.text.clone()),
            ),
            _ => continue,
        };
        out.push(Judged {
            file: statement.file,
            line: statement.line,
            targets,
            directive,
        });
    }
    for binding in &config.bindings {
        let file = &config.files[binding.file];
        if !check_file(file) {
            continue;
        }
        out.push(Judged {
            file: binding.file,
            line: binding.line,
            targets: command_targets(&binding.command, wm),
            directive: None,
        });
    }
    out.sort_by_key(|j| (j.file, j.line));
    out
}

/// The advice for a target: the spelling that reaches workspace N in the
/// session.
fn advice(target: &Target, reference: &str, wm: Wm) -> String {
    match (target.form, wm) {
        (Form::Assign, _) => format!("write the target as `number {reference}`"),
        (Form::Switch, _) => format!("write `workspace number {reference}`"),
        (Form::Move, _) => format!("write `move container to workspace number {reference}`"),
        (Form::Output, Wm::I3) => format!(
            "write the name in double quotes, `workspace \"{}\" output …`, or the number alone",
            reference.trim_matches('"')
        ),
        (Form::Output, Wm::Sway) => format!(
            "write the variable without quotes, `workspace {reference} output …` (sway's workspace variables already hold their quotes)"
        ),
    }
}

pub(super) fn workspace_targets(cx: &Context, facts: &Facts) -> Vec<Proposal> {
    let mut findings = Vec::new();
    // Read once, and only when a digits-only target is judged in sway.
    let mut numbers: Option<bool> = None;
    for config in &facts.configs {
        let wm = Wm::of(config.session);
        let names = workspace_names(config, wm);
        if names.is_empty() {
            continue;
        }
        let mut resolved: Option<Resolved> = None;
        let wm_name = session_name(config.session);
        for item in judged(config, wm) {
            let origin = config.origin(item.file, item.line);
            let here = format!("{}:{}", origin.path, origin.line);
            let mut kinds: Vec<Kind> = Vec::new();
            // i3 refuses the whole directive; nothing else applies to it.
            if wm == Wm::I3 {
                if let Some(text) = &item.directive {
                    if let Some((key, read)) = i3_rejects(config, item.file, item.line, text) {
                        let resolved = resolved.get_or_insert_with(|| {
                            resolve(&cx.fs, facts.world.home(), config.session)
                        });
                        let mut finding = Finding::new(
                            WorkspaceTargets::ID,
                            Severity::Error,
                            format!(
                                "{here}: with the session's value of {key}, the unquoted workspace name holds a blank, so i3 reads only `{read}` as the name and rejects the line (\"You have an error in your i3 config file\" at every login); i3 -C reads the default and sees nothing wrong ({}); put the name in double quotes",
                                Kind::I3Rejects.name()
                            ),
                        )
                        .with_sessions(&[Session::I3])
                        .with_evidence(line_evidence(config, item.file, item.line));
                        if let Some(entry) = resolved.lookup(key.as_bytes()) {
                            finding = finding.with_evidence(
                                Evidence::file(entry.definition.path.clone())
                                    .at_line(entry.definition.line)
                                    .with_note(format!(
                                        "{key}: {}",
                                        String::from_utf8_lossy(&entry.definition.value)
                                    )),
                            );
                        }
                        findings.push(finding.with_fix(
                            FixClass::ReportOnly,
                            "Put the workspace name in double quotes (`workspace \"$wsN\" output …`), so that i3 reads it whole.",
                        ));
                        continue;
                    }
                }
            }
            for target in &item.targets {
                let Some(n) = number(&target.text, wm) else {
                    continue;
                };
                let Some((name, at)) = names.get(&n) else {
                    continue;
                };
                let kind = match (target.form, target.reach) {
                    (Form::Output, _) => {
                        let digits = !target.text.is_empty()
                            && target.text.chars().all(|c| c.is_ascii_digit());
                        let by_number = digits
                            && match wm {
                                Wm::I3 => true,
                                Wm::Sway => {
                                    !target.text.starts_with('0')
                                        && *numbers
                                            .get_or_insert_with(|| sway_matches_numbers(&cx.fs))
                                }
                            };
                        if target.text == *name || by_number {
                            continue;
                        }
                        Kind::NeverApplies
                    }
                    (_, Reach::Name) if !target.text.eq_ignore_ascii_case(name) => Kind::Duplicate,
                    (_, Reach::Number) if !target.text.eq_ignore_ascii_case(name) => {
                        Kind::PlainName
                    }
                    _ => continue,
                };
                if kinds.contains(&kind) {
                    continue;
                }
                kinds.push(kind);
                let binding = &config.bindings[*at];
                let there = format!("{}:{}", binding.origin.path, binding.origin.line);
                let reference = reference(config, name, wm);
                let consequence = match kind {
                    Kind::Duplicate => format!(
                        "{wm_name} looks the workspace up by that name, finds none, and opens a second workspace {n} next to it"
                    ),
                    Kind::PlainName => format!(
                        "when workspace {n} is not open yet, {wm_name} opens it named `{}` instead",
                        target.text
                    ),
                    _ => match wm {
                        Wm::I3 => format!(
                            "i3 assigns an output to the workspace of exactly that name, or to workspace {n} only when the target is the number alone, so the line never applies"
                        ),
                        Wm::Sway => format!(
                            "sway assigns an output to the workspace of exactly that name, a number alone included, so the line never applies to workspace {n}"
                        ),
                    },
                };
                let evidence = if config.files[binding.file].kind == Role::Shipped {
                    shipped_line(config, binding.file, binding.line)
                } else {
                    line_evidence(config, binding.file, binding.line)
                };
                findings.push(
                    Finding::new(
                        WorkspaceTargets::ID,
                        Severity::Warning,
                        format!(
                            "{here}: the target `{}` stands for workspace {n}, which is named `{name}` (by the binding at {there}): {consequence} ({}); {}",
                            target.text,
                            kind.name(),
                            advice(target, &reference, wm)
                        ),
                    )
                    .with_sessions(&[config.session])
                    .with_evidence(line_evidence(config, item.file, item.line))
                    .with_evidence(evidence)
                    .with_fix(
                        FixClass::ReportOnly,
                        format!(
                            "In the {wm_name} session, {}.",
                            advice(target, &reference, wm)
                        ),
                    ),
                );
            }
        }
    }
    findings.into_iter().map(Proposal::manual).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_rule_commands_keep_workspace_operations_with_the_workspace_check() {
        for wm in [Wm::I3, Wm::Sway] {
            let raw = r#"[title="Invoice #[2]"] move container to workspace "Accounting West""#;
            let command = for_window_commands(raw, wm).unwrap();
            assert_eq!(command, r#"move container to workspace "Accounting West""#);
            assert!(is_workspace_command(&command, wm));
            assert!(is_workspace_command("workspace", wm));
            assert!(!is_workspace_command("", wm));
            assert!(!is_workspace_command("floating enable, workspace 3", wm));
            assert!(for_window_commands("[title=invoice", wm).is_none());
        }
    }

    mod check {
        use doctor_core::testutil::TempTree;
        use doctor_core::{Check, RootFs};

        use super::super::super::WorkspaceTargets;
        use super::*;

        const HOME: &str = "/home/user";
        const UC: &str = "/home/user/.config/regolith3/common-wm/config.d";
        const XR: &str = "/home/user/.config/regolith3/Xresources";
        const NAV: &str = "/usr/share/regolith/common/config.d/30_navigation";

        /// Both sessions; workspace 2 is named `2: two` by the user's
        /// resources, the shipped binding names it with `$ws2`, and sway's
        /// root sets the variable again inside double quotes.
        fn tree() -> TempTree {
            let t = TempTree::new();
            let status: String = ["regolith-session-flashback", "regolith-session-sway"]
                .iter()
                .map(|p| format!("Package: {p}\nStatus: install ok installed\nArchitecture: all\nVersion: 1\n\n"))
                .collect();
            t.file("/var/lib/dpkg/status", status);
            let root = "set_from_resource $mod wm.mod Mod4\nset_from_resource $ws2 wm.workspace.02.name \"2\"\n";
            let includes = "include /usr/share/regolith/common/config.d/*\ninclude ~/.config/regolith3/common-wm/config.d/*\n";
            t.file("/etc/regolith/i3/config", format!("{root}{includes}"))
                .file(
                    "/etc/regolith/sway/config",
                    format!("{root}set $ws2 \"$ws2\"\n{includes}"),
                )
                .file(NAV, "bindsym $mod+2 workspace number $ws2\n")
                .file(XR, "wm.workspace.02.name: 2: two\n");
            t
        }

        /// Severity, sessions, evidence (file and line) and kind.
        type Seen = (Severity, Vec<Session>, Vec<(String, Option<u32>)>, String);

        fn found(t: &TempTree) -> Vec<Seen> {
            let mut cx = Context::new(RootFs::new(t.root()).unwrap());
            cx.home = Some(HOME.into());
            WorkspaceTargets
                .run(&cx)
                .unwrap()
                .into_iter()
                .map(|f| {
                    let kind = ["duplicate", "plain-name", "never-applies", "i3-rejects"]
                        .into_iter()
                        .find(|k| f.message.contains(&format!("({k})")))
                        .unwrap_or_default()
                        .to_owned();
                    let evidence = f
                        .evidence
                        .iter()
                        .map(|e| (e.path.clone().unwrap_or_default(), e.line))
                        .collect();
                    (f.severity, f.sessions, evidence, kind)
                })
                .collect()
        }

        fn line(l: u32) -> (String, Option<u32>) {
            (format!("{UC}/50_ws"), Some(l))
        }

        #[test]
        fn targets_are_judged_per_window_manager() {
            let t = tree();
            t.file(
                &format!("{UC}/50_ws"),
                "assign [class=\"x\"] 2\nassign [class=\"y\"] number 2\nworkspace $ws2 output DP-1\nworkspace \"$ws2\" output DP-1\nassign [class=\"z\"] $ws2\nfor_window [class=\"w\"] floating enable, move container to workspace 2\nbindsym $mod+F2 exec i3-msg workspace 2\n",
            );
            let nav = (NAV.to_owned(), Some(1));
            let mut got = found(&t);
            got.sort();
            let mut want = vec![
                (
                    Severity::Warning,
                    vec![Session::I3],
                    vec![line(1), nav.clone()],
                    "duplicate".to_owned(),
                ),
                (
                    Severity::Warning,
                    vec![Session::Sway],
                    vec![line(1), nav.clone()],
                    "duplicate".to_owned(),
                ),
                (
                    Severity::Warning,
                    vec![Session::I3],
                    vec![line(2), nav.clone()],
                    "plain-name".to_owned(),
                ),
                (
                    Severity::Warning,
                    vec![Session::Sway],
                    vec![line(2), nav.clone()],
                    "plain-name".to_owned(),
                ),
                (
                    Severity::Error,
                    vec![Session::I3],
                    vec![line(3), (XR.to_owned(), Some(1))],
                    "i3-rejects".to_owned(),
                ),
                (
                    Severity::Warning,
                    vec![Session::Sway],
                    vec![line(4), nav.clone()],
                    "never-applies".to_owned(),
                ),
                (
                    Severity::Warning,
                    vec![Session::I3],
                    vec![line(6), nav.clone()],
                    "duplicate".to_owned(),
                ),
                (
                    Severity::Warning,
                    vec![Session::Sway],
                    vec![line(6), nav],
                    "duplicate".to_owned(),
                ),
            ];
            want.sort();
            assert_eq!(got, want);
        }

        #[test]
        fn digits_reach_an_output_in_i3_only_and_without_names_nothing_is_judged() {
            let t = tree();
            t.file(&format!("{UC}/50_ws"), "workspace 2 output DP-1\n");
            let got = found(&t);
            assert_eq!(got.len(), 1);
            assert_eq!(
                (&got[0].1, got[0].3.as_str()),
                (&vec![Session::Sway], "never-applies")
            );
            // A value without blanks parses in i3: no i3-rejects.
            let t = tree();
            t.file(XR, "wm.workspace.02.name: 2:two\n")
                .file(&format!("{UC}/50_ws"), "workspace $ws2 output DP-1\n");
            assert!(found(&t).is_empty());
            // No `workspace number` binding: no names, nothing judged.
            let t = tree();
            t.file(NAV, "bindsym $mod+2 workspace $ws2\n")
                .file(&format!("{UC}/50_ws"), "assign [class=\"x\"] 2\n");
            assert!(found(&t).is_empty());
        }

        #[test]
        fn output_targets_keep_known_resource_evidence_with_an_undefined_suffix() {
            let t = tree();
            t.file(
                NAV,
                "bindsym $mod+2 workspace number $ws2\nbindsym F10 workspace number Scratch\n",
            )
            .file(
                &format!("{UC}/50_ws"),
                "set $named \"2: two\"\nworkspace $named output DP-37\nworkspace $ws2$undefined output DP-37\n",
            );
            let got: Vec<_> = found(&t)
                .into_iter()
                .filter(|(_, sessions, _, _)| sessions == &[Session::I3])
                .collect();
            assert_eq!(
                got,
                [(
                    Severity::Error,
                    vec![Session::I3],
                    vec![line(3), (XR.to_owned(), Some(1))],
                    "i3-rejects".to_owned(),
                )],
            );
        }

        #[test]
        fn sway_number_assignments_follow_the_manual_for_the_installed_binary() {
            let manual = |text: &str| doctor_core::archive::gzip(text.as_bytes());
            let marker =
                ".SH COMMANDS\nconsists of digits only, the outputs are also used for every\n";
            let lines = "workspace 2 output DP-13\nworkspace 02 output DP-13\nworkspace \"$ws2\" output DP-13\nworkspace 2 output DP-11\n";
            let kinds = |t: &TempTree| {
                let mut got: Vec<(Vec<Session>, u32)> = found(t)
                    .into_iter()
                    .map(|(_, sessions, evidence, _)| (sessions, evidence[0].1.unwrap()))
                    .collect();
                got.sort();
                got
            };
            // The numbered binding opens `02: Archive Review` in this tree, so
            // sway derives its number from the spelling with the leading zero.
            let t = tree();
            t.file(XR, "wm.workspace.02.name: 02: Archive Review\n")
                .file(&format!("{UC}/63_number_bindings"), lines)
                .file(SWAY_BINARY, "sway\n")
                .file(SWAY_MANUAL, manual(marker));
            assert_eq!(
                kinds(&t),
                [(vec![Session::Sway], 2), (vec![Session::Sway], 3)]
            );
            // Only the plain decimal assignment starts to apply by number.
            // An exact name match still works and the extra quotes still matter.
            let t = tree();
            t.file(&format!("{UC}/63_number_bindings"), lines)
                .file(SWAY_BINARY, "sway\n")
                .file(SWAY_MANUAL, manual(marker));
            assert_eq!(kinds(&t), [(vec![Session::Sway], 3)]);
            // A near sentence, no manual, or no sway: nothing changes.
            for (binary, page) in [
                (true, Some(marker.replace("every", "each"))),
                (true, None),
                (false, Some(marker.to_owned())),
            ] {
                let t = tree();
                t.file(
                    &format!("{UC}/63_number_bindings"),
                    "workspace 2 output DP-13\n",
                );
                if binary {
                    t.file(SWAY_BINARY, "sway\n");
                }
                if let Some(page) = page {
                    t.file(SWAY_MANUAL, manual(&page));
                }
                assert_eq!(kinds(&t), [(vec![Session::Sway], 1)]);
            }
            assert!(!sway_matches_numbers(&RootFs::new(tree().root()).unwrap()));
        }

        #[test]
        fn user_workspace_names_drive_rule_advice_and_evidence() {
            let t = tree();
            t.file(
                NAV,
                "mode resize {\n  bindsym 2 workspace number \"2: resize\"\n}\n",
            )
            .file(
                &format!("{UC}/50_ws"),
                concat!(
                    "bindsym $mod+2 workspace number \"2: work\"\n",
                    "for_window [class=\"x\"] workspace 2, move container to workspace 2\n",
                    "workspace \"2: wrong\" output DP-1\n",
                    "assign [class=\"x\"] 3\n",
                    "assign [class=\"y\"] web\n",
                    "workspace $ws2 gaps inner 5\n",
                    "workspace 2: work output DP-1\n",
                ),
            );
            let seen = found(&t);
            for session in [Session::I3, Session::Sway] {
                for (rule, kind) in [(2, "duplicate"), (3, "never-applies")] {
                    assert_eq!(
                        seen.iter()
                            .filter(|(_, sessions, evidence, actual)| {
                                sessions == &[session]
                                    && evidence[0] == line(rule)
                                    && actual == kind
                            })
                            .map(|(_, _, evidence, _)| &evidence[1])
                            .collect::<Vec<_>>(),
                        [&line(1)],
                    );
                }
            }
            assert!(seen.contains(&(
                Severity::Error,
                vec![Session::I3],
                vec![line(6), (XR.to_owned(), Some(1))],
                "i3-rejects".to_owned(),
            )));
            assert_eq!(seen.len(), 5, "{seen:?}");

            let mut cx = Context::new(RootFs::new(t.root()).unwrap());
            cx.home = Some(HOME.into());
            let findings = WorkspaceTargets.run(&cx).unwrap();
            assert!(findings.iter().any(|finding| {
                finding.sessions == [Session::I3]
                    && finding.message.contains("workspace \"2: work\" output")
            }));
            assert!(
                findings
                    .iter()
                    .any(|finding| { finding.message.contains("workspace number \"2: work\"") })
            );
        }
    }

    #[test]
    fn numbers_follow_each_window_manager() {
        assert_eq!(number("3: web", Wm::I3).as_deref(), Some("3"));
        assert_eq!(number(" 07x", Wm::I3).as_deref(), Some("7"));
        assert_eq!(number("07x", Wm::Sway).as_deref(), Some("07"));
        assert_eq!(number(" 7", Wm::Sway), None);
        assert_eq!(number("web", Wm::I3), None);
    }

    #[test]
    fn command_lists_split_outside_quotes_and_criteria() {
        assert_eq!(
            commands(
                r#"floating enable, move container to workspace "a;b"; nop"#,
                Wm::I3
            ),
            [
                "floating enable",
                r#"move container to workspace "a;b""#,
                "nop"
            ]
        );
        assert_eq!(
            commands("[title=\"x,y\"] move to workspace 2, focus", Wm::Sway),
            ["[title=\"x,y\"] move to workspace 2", "focus"]
        );
        assert_eq!(commands("exec 'a; b'", Wm::Sway), ["exec 'a; b'"]);
    }

    #[test]
    fn escaped_quotes_do_not_end_a_criterion_or_workspace_name() {
        let list =
            r#"[title="a\";b"] workspace --no-auto-back-and-forth number "2: work\"space"; nop"#;
        let i3 = command_targets(list, Wm::I3);
        assert_eq!(i3.len(), 1);
        assert_eq!(i3[0].text, "2: work\"space");
        assert_eq!(i3[0].reach, Reach::Number);
        let sway = command_targets(list, Wm::Sway);
        assert_eq!(sway.len(), 1);
        assert_eq!(sway[0].text, r#"2: work\"space"#);
        assert_eq!(sway[0].reach, Reach::Number);
        assert!(command_targets("[title=\"unfinished\" workspace 2", Wm::I3).is_empty());

        assert_eq!(
            output_target(r#"workspace "2: work\"space" output DP-1"#, Wm::I3)
                .unwrap()
                .text,
            i3[0].text,
        );
        assert!(output_target("workspace \"2: unfinished output DP-1", Wm::I3).is_none());
        assert!(output_target("workspace output DP-1", Wm::Sway).is_none());
    }

    #[test]
    fn sway_drops_the_quotes_of_an_argument_that_starts_with_one() {
        assert_eq!(
            sway_unquote("\"1: <span a='b'>x</span>\""),
            "1: <span a='b'>x</span>"
        );
        assert_eq!(sway_unquote("\"\"2:<span>"), "2:<span>");
        assert_eq!(
            sway_words(r#"workspace ""2:<span> </span>2"" output X"#),
            ["workspace", "2:<span>", "</span>2\"\"", "output", "X"]
        );
    }

    #[test]
    fn command_targets_per_window_manager() {
        let one = |list: &str, wm| command_targets(list, wm);
        assert_eq!(
            one("workspace number 1:<span> </span>1 <i>x</i>", Wm::I3),
            [Target {
                text: "1:<span> </span>1 <i>x</i>".into(),
                reach: Reach::Number,
                form: Form::Switch,
            }]
        );
        assert_eq!(
            one("workspace number \"1: a b\"", Wm::Sway)[0].text,
            "1: a b"
        );
        assert_eq!(
            one(
                "move --no-auto-back-and-forth container to workspace 5",
                Wm::I3
            )[0],
            Target {
                text: "5".into(),
                reach: Reach::Name,
                form: Form::Move,
            }
        );
        for skipped in [
            "workspace next",
            "workspace back_and_forth",
            "move workspace to output left",
            "move container to output DP-1",
            "move container to workspace current",
            "exec i3-msg workspace 3",
            "workspace prev_on_output",
        ] {
            assert!(one(skipped, Wm::I3).is_empty(), "{skipped}");
            assert!(one(skipped, Wm::Sway).is_empty(), "{skipped}");
        }
    }

    #[test]
    fn assign_targets_per_window_manager() {
        let i3 = assign_target("[class=\"^KeePassXC$\"] → number 8", Wm::I3).unwrap();
        assert_eq!((i3.text.as_str(), i3.reach), ("8", Reach::Number));
        let i3 = assign_target("[class=\"x\"] \"2: a b\"", Wm::I3).unwrap();
        assert_eq!(i3.text, "2: a b");
        // sway: a doubled quote stays on the last argument.
        let sway = assign_target("[class=\"x\"] \"\"2: a b\"\"", Wm::Sway).unwrap();
        assert_eq!(sway.text, "2: a b\"\"");
        let sway = assign_target("[class=\"x\" instance=\"y\"] workspace 3", Wm::Sway).unwrap();
        assert_eq!((sway.text.as_str(), sway.reach), ("3", Reach::Name));
        assert!(assign_target("[class=\"x\"] output DP-1", Wm::I3).is_none());
    }

    #[test]
    fn output_targets_per_window_manager() {
        let i3 = output_target("workspace \"4: a b\" output HDMI-1", Wm::I3).unwrap();
        assert_eq!(i3.text, "4: a b");
        assert_eq!(
            output_target("workspace 1 output DP-4", Wm::I3)
                .unwrap()
                .text,
            "1"
        );
        assert!(output_target("workspace 4: a b output HDMI-1", Wm::I3).is_none());
        let sway = output_target("workspace \"4: a b\" output HDMI-1", Wm::Sway).unwrap();
        assert_eq!(sway.text, "4: a b");
        let sway = output_target("workspace \"\"4: a b\"\" output HDMI-1", Wm::Sway).unwrap();
        assert_eq!(sway.text, "4: a b\"\"");
        assert!(output_target("workspace 3 gaps inner 4", Wm::Sway).is_none());
    }
}
