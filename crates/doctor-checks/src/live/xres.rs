//! XRES-009: the loaded resources differ from layered Xresources files.

use doctor_core::fix::{Command, Proposal, Repair};
use doctor_core::probe::view::{self, is_blank};
use doctor_core::session::settings::Layers;
use doctor_core::{CheckError, Severity};

use super::{Live, LoadedResources, at, probe};

/// The command that loads the resource files again.
pub(crate) const REFRESH: &str = "regolith-look refresh";

/// A literal resource line of an Xresources file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Literal {
    /// Its line number.
    pub line: u32,
    /// The name, before the first colon, trimmed.
    pub name: String,
    /// The value, after the first colon, trimmed.
    pub value: String,
    /// The byte range of the line, its newline left out.
    pub span: std::ops::Range<usize>,
}

/// Whether a line is a preprocessor line: `#` its first non-blank
/// character.
pub(crate) fn is_preprocessor(line: &str) -> bool {
    line.trim_start_matches(is_blank).starts_with('#')
}

/// Whether a resource name uses only the characters both stores keep:
/// ASCII letters, digits, `.`, `_` and `-`.
fn is_plain_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Whether a value ends with an odd number of backslashes, so the line
/// continues on the next one.
fn continues(text: &str) -> bool {
    text.bytes().rev().take_while(|&b| b == b'\\').count() % 2 == 1
}

/// Every line holding `name: value`, in order, with the line ranges. A
/// line that continues on the next one, and the lines it continues into,
/// are left out.
pub(crate) fn literals(text: &str) -> Vec<Literal> {
    let mut found = Vec::new();
    let mut offset = 0;
    let mut continued = false;
    for (index, raw) in text.split_inclusive('\n').enumerate() {
        let start = offset;
        offset += raw.len();
        let body = raw.strip_suffix('\n').unwrap_or(raw);
        let body = body.strip_suffix('\r').unwrap_or(body);
        let was_continued = continued;
        continued = continues(body);
        if was_continued || continued {
            continue;
        }
        let Some((name, value)) = body.split_once(':') else {
            continue;
        };
        found.push(Literal {
            line: u32::try_from(index + 1).unwrap_or(u32::MAX),
            name: name.trim_matches(is_blank).to_owned(),
            value: value.trim_matches(is_blank).to_owned(),
            span: start..start + body.len(),
        });
    }
    found
}

pub(crate) fn differ(live: &Live<'_>) -> Result<Vec<Proposal>, CheckError> {
    let Some(database) = view::resources(live.probes, live.session) else {
        return Ok(Vec::new());
    };
    let probe_name = view::resources_probe(live.session);
    let mut proposals = Vec::new();
    let layers = Layers::for_context(live.cx, live.session);
    let mut lines = Vec::new();
    for (dir, _) in layers.priority().rev() {
        let path = format!("{dir}/Xresources");
        let Ok(Some(text)) = live.cx.fs.read_to_string(&path) else {
            continue;
        };
        if text.lines().any(is_preprocessor) {
            return Ok(Vec::new());
        }
        lines.extend(
            literals(&text)
                .into_iter()
                .filter(|l| is_plain_name(&l.name))
                .map(|literal| (path.clone(), literal)),
        );
    }
    for (index, (path, literal)) in lines.iter().enumerate() {
        // The loaded database keeps the last line of a name; the earlier
        // ones were replaced and are not compared.
        let (before, after) = (&lines[..index], &lines[index + 1..]);
        if after.iter().any(|(_, l)| l.name == literal.name) {
            continue;
        }
        let loaded = database
            .get(&literal.name)
            .map(|v| v.trim_matches(is_blank));
        let (message, note) = match loaded {
            Some(value) if value == literal.value => continue,
            Some(value) => (
                format!(
                    "{} is {:?} in {path} but {:?} in the running session",
                    literal.name, literal.value, value
                ),
                format!("loaded: {value}"),
            ),
            None => (
                format!(
                    "{} is set in {path} but the running session has not loaded it",
                    literal.name
                ),
                "not loaded".to_owned(),
            ),
        };
        let mut finding = live
            .finding(LoadedResources::ID, Severity::Warning, message)
            .with_evidence(at(path, Some(literal.line)))
            .with_evidence(probe(probe_name, note));
        for (earlier, replaced) in before.iter().filter(|(_, l)| l.name == literal.name) {
            let winner = if earlier == path {
                format!("line {}", literal.line)
            } else {
                format!("{path}:{}", literal.line)
            };
            finding = finding.with_evidence(at(earlier, Some(replaced.line)).with_note(format!(
                "{} is set again on {winner}, which replaces this line",
                literal.name
            )));
        }
        let finding = finding.with_fix(
            LoadedResources::FIX_CLASS,
            format!("Run `{REFRESH}` in the session to load the file again."),
        );
        proposals.push(Proposal {
            finding,
            repair: Repair::Command(Command {
                command: REFRESH.to_owned(),
                undo: None,
            }),
        });
    }
    Ok(proposals)
}
