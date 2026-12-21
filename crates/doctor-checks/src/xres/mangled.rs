//! XRES-004: lines of the home's resource files that the preprocessor or
//! a session's parser reads differently from what they say.
//!
//! In both sessions: a `#` line that is no directive (dropped), a comment
//! marker inside a value, an include target starting with `~/` or `$HOME/`
//! or naming no file (everything after it is lost), a macro (`unix` and
//! `linux` too) changing a line, a line without `:`. In sway only: a line
//! continued with `\` or text after a comment spanning lines (the rest
//! becomes a line of its own), a file whose preprocessed text is not valid
//! UTF-8 (dropped whole), and an entry whose name trawl rejects while i3
//! uses it for a judged key. A macro, a continued line and a rejected
//! name count only on lines of keys Regolith reads.
//!
//! Three repairs are automatic: `#` becomes `!`, the `~` or `$HOME` of an
//! include becomes the home directory, and a continuation's backslash and
//! newline are removed.

use std::collections::BTreeSet;
use std::rc::Rc;

use doctor_core::fix::{FileEdit, Proposal};
use doctor_core::xres::cpp::{Event, Loc, Output};
use doctor_core::xres::db::{self, DropReason};
use doctor_core::xres::lex::Source;
use doctor_core::xres::session::Merge;
use doctor_core::xres::xrm;
use doctor_core::{CheckError, Context, Finding, FixClass, Session, Severity};

use super::keys::Known;
use super::{Facts, Mangled, at, finding, first_component, proposal, splice, text};

/// First components of the keys whose loss in sway is reported.
const JUDGED: &[&[u8]] = &[
    b"wm",
    b"regolith",
    b"gtk",
    b"gnome",
    b"ilia",
    b"sway",
    b"rofi",
    b"gtklock",
];

/// Whether Regolith reads the entry `name` in some session: a plain name
/// of a judged namespace or one something installed reads, or a pattern
/// that is the entry in effect, under i3 (sway takes no patterns), for a
/// known key of a judged namespace. A pattern every such key overrides
/// with a closer entry is never read.
fn regolith_reads(facts: &Facts, known: &Known, name: &[u8]) -> bool {
    if !xrm::is_pattern(name) {
        return JUDGED.contains(&first_component(name))
            || known.keys().any(|k| k.as_bytes() == name);
    }
    known.keys().any(|k| {
        JUDGED.contains(&first_component(k.as_bytes()))
            && xrm::matches(name, k.as_bytes())
            && facts
                .i3
                .lookup(k.as_bytes())
                .is_some_and(|entry| entry.definition.name == name)
    })
}

/// The key of a resource line, the text before its first `:` without the
/// blanks around it; `None` without a `:`.
fn line_key(line: &[u8]) -> Option<&[u8]> {
    let colon = line.iter().position(|&b| b == b':')?;
    Some(line[..colon].trim_ascii())
}

pub(super) fn run(cx: &Context) -> Result<Vec<Finding>, CheckError> {
    Ok(fixes(cx)?.into_iter().map(|p| p.finding).collect())
}

/// Each home file merged in a session, once.
fn merges(facts: &Facts, session: Session) -> Vec<&Merge> {
    let mut seen = BTreeSet::new();
    facts
        .home_merges(session)
        .filter(|m| seen.insert(m.path.clone()))
        .collect()
}

/// A place in a preprocessor output, as a path and the file's bytes.
fn place(output: &Output, loc: Loc) -> Option<(&str, &Rc<Source>)> {
    let file = output.files.get(loc.file)?;
    Some((file.path.as_str(), &file.source))
}

struct Collector<'f> {
    facts: &'f Facts,
    proposals: Vec<Proposal>,
    seen: BTreeSet<(String, u32, String)>,
}

impl Collector<'_> {
    #[allow(clippy::too_many_arguments)]
    fn add(
        &mut self,
        sessions: &[Session],
        path: &str,
        line: u32,
        note: String,
        message: String,
        fix: String,
        edits: Option<Vec<FileEdit>>,
    ) {
        let place = (sessions, path, line);
        self.add_as(Severity::Warning, place, note, message, fix, edits);
    }

    /// A comment written the wrong way (`# my settings`, `## gaps`): the
    /// line is lost, which is what its author wanted anyway, so it is
    /// worth knowing but changes nothing.
    #[allow(clippy::too_many_arguments)]
    fn add_comment(
        &mut self,
        sessions: &[Session],
        path: &str,
        line: u32,
        note: String,
        message: String,
        fix: String,
        edits: Option<Vec<FileEdit>>,
    ) {
        let place = (sessions, path, line);
        self.add_as(Severity::Info, place, note, message, fix, edits);
    }

    fn add_as(
        &mut self,
        severity: Severity,
        (sessions, path, line): (&[Session], &str, u32),
        note: String,
        message: String,
        fix: String,
        edits: Option<Vec<FileEdit>>,
    ) {
        if !self.facts.in_home(path) || !self.seen.insert((path.to_owned(), line, message.clone()))
        {
            return;
        }
        let (fix, edits) = if self.facts.administrator(sessions, path) {
            (
                String::from(
                    "Put the needed settings or a corrected include in your user layer's Xresources. Ask the administrator to repair this file.",
                ),
                None,
            )
        } else {
            (fix, edits)
        };
        let class = if edits.is_some() {
            FixClass::Auto
        } else {
            FixClass::ReportOnly
        };
        let found = finding(
            Mangled::ID,
            severity,
            sessions,
            message,
            at(path, line, note),
            class,
            fix,
        );
        self.proposals.push(proposal(found, edits));
    }
}

pub(super) fn fixes(cx: &Context) -> Result<Vec<Proposal>, CheckError> {
    let Some(facts) = Facts::gather(cx)? else {
        return Ok(Vec::new());
    };
    let Some(home) = facts.home.clone() else {
        return Ok(Vec::new());
    };
    let both = &[Session::I3, Session::Sway];
    let mut out = Collector {
        facts: &facts,
        proposals: Vec::new(),
        seen: BTreeSet::new(),
    };
    let known = Known::gather(cx, &facts);

    for merge in merges(&facts, Session::I3) {
        let output = &merge.output;
        for event in &output.events {
            match event {
                Event::NotADirective(loc) => {
                    let Some((path, source)) = place(output, *loc) else {
                        continue;
                    };
                    let line = source.line(loc.line);
                    let edits = hash_to_bang(path, source, loc.line);
                    out.add_comment(
                        both,
                        path,
                        loc.line,
                        text(line),
                        "this `#` line is not a preprocessor directive, so the line is dropped; comments in resource files start with `!`".into(),
                        "Start the comment with `!` instead of `#`.".into(),
                        edits,
                    );
                }
                Event::Include {
                    at: loc,
                    target,
                    found,
                    ..
                } => {
                    let Some((path, source)) = place(output, *loc) else {
                        continue;
                    };
                    let prefix = ["~/", "$HOME/"].into_iter().find(|p| target.starts_with(p));
                    if let Some(prefix) = prefix {
                        let edits = expand_home(path, source, loc.line, prefix, &home.home);
                        out.add(
                            both,
                            path,
                            loc.line,
                            target.clone(),
                            format!(
                                "the preprocessor does not expand `{}` in `#include`, so it looks for a file named `{target}`; a missing include target stops it, and nothing after this line loads",
                                prefix.trim_end_matches('/')
                            ),
                            format!("Write the home directory instead: `{}/{}`.", home.home.trim_end_matches('/'), &target[prefix.len()..]),
                            edits,
                        );
                    } else if found.is_none() {
                        out.add(
                            both,
                            path,
                            loc.line,
                            target.clone(),
                            format!("`#include` names `{target}`, which does not exist; the preprocessor stops there and nothing after this line loads"),
                            "Create the file, correct its name, or remove the line.".into(),
                            None,
                        );
                    }
                }
                Event::Break { .. } => {}
            }
        }
        for file in &output.files {
            for comment in &file.comments {
                if !comment.in_value || (comment.block && comment.end_line == comment.line) {
                    continue;
                }
                let line = text(file.source.line(comment.line));
                let message = if comment.block {
                    format!(
                        "a `/*` comment inside the value spans lines {} to {}; the preprocessor removes it with everything it covers",
                        comment.line, comment.end_line
                    )
                } else {
                    "`//` inside the value starts a comment, so the value is cut there".to_owned()
                };
                out.add(
                    both,
                    &file.path,
                    comment.line,
                    line,
                    message,
                    "Remove the comment from the value; put comments on lines of their own, starting with `!`.".into(),
                    None,
                );
            }
        }
        // A line of a key Regolith never reads changes nothing Regolith
        // does, macro or not (a colour scheme for terminals).
        let read = |key: &[u8]| regolith_reads(&facts, &known, key);
        for line in &output.lines {
            if line.macros.is_empty()
                || line.text.first() == Some(&b'!')
                || !line_key(&line.text).is_some_and(read)
            {
                continue;
            }
            let Some((path, _)) = place(output, line.start) else {
                continue;
            };
            let resulting = text(&line.text);
            out.add(
                both,
                path,
                line.start.line,
                resulting.clone(),
                format!(
                    "the preprocessor turns this line into `{resulting}` (macro {})",
                    line.macros
                        .iter()
                        .map(|m| format!("`{m}`"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                "Rename the macro or the word it replaces, or `#undef` it before the line.".into(),
                None,
            );
        }
        for dropped in &merge.parsed.dropped {
            if dropped.why == DropReason::NoColon {
                // `## heading` passes the preprocessor (`##` is no
                // directive marker) and sets nothing: a comment, as meant.
                let comment = dropped.text.trim_ascii_start().starts_with(b"#");
                let add = if comment {
                    Collector::add_comment
                } else {
                    Collector::add
                };
                add(
                    &mut out,
                    both,
                    &dropped.path,
                    dropped.line,
                    text(&dropped.text),
                    format!("`{}` has no `:`, so it sets nothing", text(&dropped.text)),
                    "Write the line as `key: value`, or make it a comment starting with `!`."
                        .into(),
                    None,
                );
            }
        }
        // Entries i3 uses that sway's key rule drops.
        for def in &merge.parsed.definitions {
            if db::is_trawl_key(&def.name) {
                continue;
            }
            if regolith_reads(&facts, &known, &def.name) {
                let name = text(&def.name);
                out.add(
                    &[Session::Sway],
                    &def.path,
                    def.line,
                    name.clone(),
                    format!("sway ignores `{name}`: its keys hold only letters, digits, `.`, `_` and `-`, so only i3 reads this line"),
                    "Write the key out in full as a plain dotted name.".into(),
                    None,
                );
            }
        }
    }

    for merge in merges(&facts, Session::Sway) {
        let output = &merge.output;
        if merge.parsed.invalid_utf8 {
            if let Some(line) = output
                .lines
                .iter()
                .find(|l| std::str::from_utf8(&l.text).is_err())
            {
                if let Some((path, _)) = place(output, line.origin) {
                    out.add(
                        &[Session::Sway],
                        path,
                        line.origin.line,
                        text(&line.text),
                        format!(
                            "this line is not valid UTF-8, so sway drops every setting of {}",
                            home.tilde(&merge.path)
                        ),
                        "Save the file as UTF-8.".into(),
                        None,
                    );
                }
            }
        }
        for event in &output.events {
            let Event::Break { at: loc, after } = event else {
                continue;
            };
            let Some((path, source)) = place(output, *loc) else {
                continue;
            };
            let file = &output.files[loc.file];
            // Every splice of the logical line, so that one fix joins it
            // whole.
            let spliced = continuation(source, *after);
            let first = spliced.first().map_or(*after, |s| s.line);
            // The rest of a line of a key Regolith never reads (an XTerm
            // translation table) sets nothing Regolith reads either; a
            // first line without `:` gives no key to judge.
            let read =
                line_key(source.line(first)).is_none_or(|key| regolith_reads(&facts, &known, key));
            if read
                && spliced
                    .iter()
                    .any(|s| s.line >= *after && s.line < loc.line)
            {
                let edits = spliced
                    .iter()
                    .flat_map(|s| {
                        [
                            splice(path, source, s.backslash.clone(), Vec::new()),
                            splice(path, source, s.newline.clone(), Vec::new()),
                        ]
                    })
                    .collect();
                out.add(
                    &[Session::Sway],
                    path,
                    first,
                    text(source.line(first)),
                    "the line is continued with `\\`; sway reads the continued text as a line of its own, while i3 joins it".into(),
                    "Join the lines: remove the backslash and the line break.".into(),
                    Some(edits),
                );
            }
            for comment in &file.comments {
                if comment.block
                    && comment.in_value
                    && comment.line < loc.line
                    && comment.end_line == loc.line
                {
                    out.add(
                        &[Session::Sway],
                        path,
                        comment.line,
                        text(source.line(comment.line)),
                        "the text after this comment spanning lines is a line of its own for sway, while i3 keeps it in the value".into(),
                        "Remove the comment from the value.".into(),
                        None,
                    );
                }
            }
        }
    }
    Ok(out.proposals)
}

/// The splices of the logical line that physical line `line` belongs to,
/// in order.
fn continuation(source: &Source, line: u32) -> Vec<doctor_core::xres::lex::Splice> {
    let ends_spliced = |l: u32| source.splices.iter().find(|s| s.line == l).cloned();
    let mut first = line;
    while first > 1 && ends_spliced(first - 1).is_some() {
        first -= 1;
    }
    let mut out = Vec::new();
    let mut current = first;
    while let Some(splice) = ends_spliced(current) {
        out.push(splice);
        current += 1;
    }
    out
}

/// `#` to `!` at the start of a line whose first non-blank byte is `#`.
fn hash_to_bang(path: &str, source: &Source, line: u32) -> Option<Vec<FileEdit>> {
    let range = source.line_range(line);
    let offset = source.bytes[range.clone()]
        .iter()
        .position(|&b| b != b' ' && b != b'\t')?;
    let at = range.start + offset;
    (source.bytes[at] == b'#').then(|| vec![splice(path, source, at..at + 1, b"!".to_vec())])
}

/// The `~` or `$HOME` of an include target turned into the home path.
fn expand_home(
    path: &str,
    source: &Source,
    line: u32,
    prefix: &str,
    home: &str,
) -> Option<Vec<FileEdit>> {
    let range = source.line_range(line);
    let bytes = &source.bytes[range.clone()];
    let include = find(bytes, b"include")?;
    let open = include
        + bytes[include..]
            .iter()
            .position(|&b| b == b'"' || b == b'<')?;
    let name = prefix.trim_end_matches('/');
    let target = &bytes[open + 1..];
    if !target.starts_with(prefix.as_bytes()) {
        return None;
    }
    let start = range.start + open + 1;
    Some(vec![splice(
        path,
        source,
        start..start + name.len(),
        home.trim_end_matches('/').as_bytes().to_vec(),
    )])
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}
