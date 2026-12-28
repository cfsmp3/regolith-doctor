//! The checks about the keys the home's files set: keys nothing reads
//! (XRES-001), renamed keys (XRES-002), values of the wrong type
//! (XRES-005), including the values of program keys the doctor knows the
//! form of, and Regolith keys in `~/.Xresources` (XRES-008).

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use doctor_core::fix::{FileEdit, Proposal};
use doctor_core::installed::{self, PackageSystem};
use doctor_core::xres::cpp::{self, Layout, Options};
use doctor_core::xres::db::{self, Definition, Grammar};
use doctor_core::xres::lex::Source;
use doctor_core::xres::session::{self, LOOK_ROOT};
use doctor_core::xres::xrm;
use doctor_core::{CheckError, Context, FileKind, Finding, FixClass, Session, Severity};

use super::{
    Facts, RenamedKey, SESSIONS, UnknownKey, WrongType, XresourcesKeys, at, finding,
    first_component, key_range, proposal, splice, text, value_start,
};
use crate::bar::scripts::{self, BlockletKeys};
use crate::data::{self, ProgramType, Rename};
use crate::offer::{Offer, Offered};
use crate::session::input_methods::{IBUS_RESOURCE, has_ibus_opt_in};
use crate::wm::{app_names, debian};

/// First components of the keys XRES-001 judges.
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

/// First components of the Regolith keys XRES-008 looks for.
const REGOLITH: &[&[u8]] = &[b"wm", b"regolith", b"i3xrocks"];

/// The keys something on the system reads or defines: XRES-001's known
/// set, which XRES-004 also uses to judge patterns.
pub(super) struct Known {
    /// The catalogue of both sessions, every key a present look defines
    /// and the keys programs read.
    readable: BTreeSet<String>,
    /// The key families of the doctor's table whose program is installed
    /// with its marker.
    families: Vec<&'static data::ProgramFamily>,
}

impl Known {
    pub(super) fn gather(cx: &Context, facts: &Facts) -> Known {
        let mut readable: BTreeSet<String> =
            data::xresources().program_keys.iter().cloned().collect();
        for session in SESSIONS {
            readable.extend(facts.readers(cx, *session).into_iter().map(|r| r.key));
        }
        let mut folders = session::look_folders(&cx.fs, LOOK_ROOT);
        if let Some(home) = &facts.home {
            folders.extend(session::look_folders(&cx.fs, &home.looks()));
        }
        let options = Options {
            layout: Layout::Logical,
            include_dirs: facts.home.iter().map(|h| h.include_dir()).collect(),
            defines: vec![("COLOR".into(), "1".into())],
            stdin: false,
        };
        for folder in folders {
            let root = format!("{folder}/root");
            if let Some(output) = cpp::preprocess(&cx.fs, &root, &options) {
                for def in db::parse(&output, Grammar::Xrdb).definitions {
                    if let Ok(name) = String::from_utf8(def.name) {
                        readable.insert(name);
                    }
                }
            }
        }
        let families = data::xresources()
            .program_families
            .iter()
            .filter(|family| family.installed(&cx.fs))
            .collect();
        Known { readable, families }
    }

    /// Whether `key` belongs to a key family an installed program reads.
    fn in_family(&self, key: &str) -> bool {
        self.families.iter().any(|family| family.covers(key))
    }

    /// Whether `key` is known: readable, or an old name of the rename
    /// table that XRES-002 reports (a rename into one key counts only when
    /// that key is readable, so `i3-wm.<typo>` is not known).
    pub(super) fn contains(&self, key: &str) -> bool {
        self.readable.contains(key)
            || rename_of(key).is_some_and(|(_, new)| self.renamed_known(&new))
    }

    /// Adds keys something reads; XRES-001 adds the ones the bar's
    /// blocklets read, which no other check counts.
    fn add(&mut self, keys: impl IntoIterator<Item = String>) {
        self.readable.extend(keys);
    }

    /// Whether XRES-002 reports a rename into `new`: always for a rename
    /// into two keys, for one key only when something reads it.
    fn renamed_known(&self, new: &[String]) -> bool {
        new.len() > 1 || new.iter().all(|n| self.readable.contains(n))
    }

    /// Every known key that has a single spelling: the readable keys and
    /// the rename table's exact old names. (The prefix rename's old names,
    /// `i3-wm.<rest>`, have no first component XRES-004 judges.)
    pub(super) fn keys(&self) -> impl Iterator<Item = &str> {
        let old = data::xresources()
            .renames
            .iter()
            .filter(|r| !r.old.ends_with('.'))
            .map(|r| r.old.as_str());
        self.readable.iter().map(String::as_str).chain(old)
    }
}

/// The rename that covers `key`, with its new keys.
fn rename_of(key: &str) -> Option<(&'static Rename, Vec<String>)> {
    data::xresources()
        .renames
        .iter()
        .find_map(|r| r.new_keys(key).map(|new| (r, new)))
}

/// The edit distance between two keys, counted in characters.
use crate::text::levenshtein;

/// The single readable key closest to `key`, at most two edits away.
fn suggestion<'k>(known: &'k Known, key: &str) -> Option<&'k str> {
    let mut best: Option<(usize, Vec<&str>)> = None;
    for candidate in &known.readable {
        let distance = levenshtein(key, candidate);
        if distance > 2 {
            continue;
        }
        match &mut best {
            Some((d, list)) if *d == distance => list.push(candidate),
            Some((d, _)) if *d < distance => {}
            _ => best = Some((distance, vec![candidate])),
        }
    }
    match best {
        Some((_, list)) if list.len() == 1 => Some(list[0]),
        _ => None,
    }
}

/// A key a definition sets, when it is a plain dotted name.
fn plain_key(def: &Definition) -> Option<&str> {
    let key = std::str::from_utf8(&def.name).ok()?;
    let plain = !key.is_empty()
        && !xrm::is_pattern(key.as_bytes())
        && key
            .split('.')
            .all(|c| !c.is_empty() && !c.contains(char::is_whitespace));
    plain.then_some(key)
}

/// Whether the file of `def` also sets `key`.
fn set_in_file(defs: &[&Definition], def: &Definition, key: &str) -> bool {
    defs.iter()
        .any(|d| d.path == def.path && d.name == key.as_bytes())
}

/// Whether XRES-001 judges `key`: its first component is a judged one, or
/// it is an old name whose new names all are (`i3-wm.<rest>`).
fn judged(key: &str) -> bool {
    let judged_name = |k: &str| JUDGED.contains(&first_component(k.as_bytes()));
    judged_name(key) || rename_of(key).is_some_and(|(_, new)| new.iter().all(|n| judged_name(n)))
}

/// Whether a key is in the `i3xrocks` namespace, which XRES-001 judges
/// only in the sessions whose bar is in effect.
fn is_blocklet_key(key: &str) -> bool {
    first_component(key.as_bytes()) == b"i3xrocks"
}

/// The package whose partial reads `wm.program.1` to `wm.program.3`.
const USER_PROGRAMS: &str = "regolith-wm-user-programs";

/// On an rpm system, the advice for `wm.program.1` to `wm.program.3`
/// while regolith-wm-user-programs, whose partial reads them, is not
/// installed: install it, unless the enabled Regolith repositories are
/// known not to offer it. When `value` names a Debian-only program that
/// CFG-016 would report, the advice also asks for its Fedora equivalent,
/// in CFG-016's words.
fn user_programs_advice(
    cx: &Context,
    key: &str,
    value: &str,
    offer: &OnceCell<Offer>,
) -> Option<String> {
    let number = key.strip_prefix("wm.program.")?;
    if !matches!(number, "1" | "2" | "3")
        || !matches!(PackageSystem::of(&cx.fs), Ok(PackageSystem::Rpm))
    {
        return None;
    }
    let installed = installed::read_database(&cx.fs)
        .ok()
        .flatten()
        .unwrap_or_default()
        .iter()
        .any(|p| p.name == USER_PROGRAMS && p.is_installed());
    if installed || offer.get_or_init(|| Offer::read(cx)).offers(USER_PROGRAMS) == Offered::No {
        return None;
    }
    let mut advice = format!(
        "Install {USER_PROGRAMS} with `sudo dnf install {USER_PROGRAMS}`: its partial starts the programs `wm.program.1` to `wm.program.3` name when the session starts."
    );
    let home = cx.home.as_deref().and_then(Path::to_str);
    if let Some(replace) = debian::replacement_advice(&cx.fs, home, value) {
        advice.push(' ');
        advice.push_str(&replace);
    }
    Some(advice)
}

pub(super) fn run_unknown(cx: &Context) -> Result<Vec<Finding>, CheckError> {
    Ok(unknown(cx)?.into_iter().map(|p| p.finding).collect())
}

/// XRES-001: keys in judged namespaces that nothing installed reads.
pub(super) fn unknown(cx: &Context) -> Result<Vec<Proposal>, CheckError> {
    let Some(facts) = Facts::gather(cx)? else {
        return Ok(Vec::new());
    };
    let mut known = Known::gather(cx, &facts);
    let sources = facts.home_sources();
    let defs = facts.home_definitions(Session::I3);
    // The `i3xrocks` keys: judged in the sessions whose bar is in effect,
    // against what the blocklets read as well.
    let blocklets = if defs
        .iter()
        .any(|d| plain_key(d).is_some_and(is_blocklet_key))
    {
        scripts::blocklet_keys(cx)?
    } else {
        BlockletKeys {
            sessions: Vec::new(),
            keys: BTreeSet::new(),
        }
    };
    if !blocklets.sessions.is_empty() {
        known.add(blocklets.keys.iter().cloned());
    }
    // Inputd contributes this one key to XRES-001 without changing the
    // spelling suggestions for other keys.
    let inputd_reads_ibus =
        defs.iter().any(|d| plain_key(d) == Some(IBUS_RESOURCE)) && has_ibus_opt_in(&cx.fs)?;
    let offer: OnceCell<Offer> = OnceCell::new();
    let no_marker: OnceCell<Vec<(String, u32)>> = OnceCell::new();
    let mut proposals = Vec::new();
    for def in &defs {
        let Some(key) = plain_key(def) else {
            continue;
        };
        let sessions = if is_blocklet_key(key) {
            &blocklets.sessions[..]
        } else if judged(key) {
            SESSIONS
        } else {
            continue;
        };
        if sessions.is_empty()
            || known.contains(key)
            || known.in_family(key)
            || (inputd_reads_ibus && key == IBUS_RESOURCE)
        {
            continue;
        }
        // CFG-027 reports the app-names definition no partial can read.
        if key == app_names::OPTION
            && no_marker
                .get_or_init(|| app_names::no_marker_definitions(cx))
                .iter()
                .any(|(path, line)| *path == def.path && *line == def.line)
        {
            continue;
        }
        // An old name whose new name nothing reads: the closest key to the
        // new name, so one rename fixes the prefix and the spelling.
        let suggested = suggestion(&known, key).or_else(|| match rename_of(key) {
            Some((_, new)) if new.len() == 1 => suggestion(&known, &new[0]),
            _ => None,
        });
        let administrator = facts.administrator(sessions, &def.path);
        let edits: Option<Vec<FileEdit>> = suggested
            .filter(|s| !set_in_file(&defs, def, s))
            .and_then(|s| {
                if administrator {
                    return facts.overrides(sessions, &[(s, &text(&def.value))]);
                }
                let source = sources.get(&def.path)?;
                let range = key_range(source, def.line, &def.name)?;
                Some(vec![splice(
                    &def.path,
                    source,
                    range,
                    s.as_bytes().to_vec(),
                )])
            });
        let programs = suggested
            .is_none()
            .then(|| user_programs_advice(cx, key, &text(&def.value), &offer))
            .flatten();
        let message = match (suggested, &programs) {
            (Some(s), _) => format!(
                "nothing installed reads `{key}`, so the setting is ignored; `{s}` is the closest key something reads"
            ),
            (None, Some(_)) => format!(
                "nothing installed reads `{key}`, so the setting is ignored; {USER_PROGRAMS}, which is not installed, reads it"
            ),
            (None, None) => format!("nothing installed reads `{key}`, so the setting is ignored"),
        };
        let (class, fix) = match (suggested, &edits) {
            (None, _) if programs.is_some() => (
                FixClass::ReportOnly,
                programs.clone().unwrap_or_default(),
            ),
            (Some(s), Some(_)) if administrator => (FixClass::Guided, format!("Append `{s}` with this value to the user layer's Xresources.")),
            (Some(s), Some(_)) => (FixClass::Guided, format!("Rename the key to `{s}`.")),
            (Some(s), None) => (
                FixClass::ReportOnly,
                format!("Rename the key to `{s}` by hand, or remove the line; the file sets `{s}` already or the line cannot be edited safely."),
            ),
            (None, _) => (
                FixClass::ReportOnly,
                "Remove the line, or use a key the installed configuration reads (`regolith-doctor keys` lists them).".to_owned(),
            ),
        };
        let found = finding(
            UnknownKey::ID,
            Severity::Warning,
            sessions,
            message,
            at(&def.path, def.line, key),
            class,
            fix,
        );
        proposals.push(proposal(found, edits));
    }
    Ok(proposals)
}

pub(super) fn run_renamed(cx: &Context) -> Result<Vec<Finding>, CheckError> {
    Ok(renamed(cx)?.into_iter().map(|p| p.finding).collect())
}

/// XRES-002: keys whose name changed.
pub(super) fn renamed(cx: &Context) -> Result<Vec<Proposal>, CheckError> {
    let Some(facts) = Facts::gather(cx)? else {
        return Ok(Vec::new());
    };
    let known = Known::gather(cx, &facts);
    let sources = facts.home_sources();
    let defs = facts.home_definitions(Session::I3);
    let mut proposals = Vec::new();
    for def in &defs {
        let Some(key) = plain_key(def) else {
            continue;
        };
        let Some((rename, new)) = rename_of(key) else {
            continue;
        };
        if new.len() == 1 && !known.readable.contains(&new[0]) {
            continue;
        }
        let taken = new.iter().any(|n| set_in_file(&defs, def, n));
        let source = sources.get(&def.path);
        let administrator = facts.administrator(SESSIONS, &def.path);
        let value = text(&def.value);
        let edits = if administrator {
            let settings: Vec<_> = new
                .iter()
                .map(|key| (key.as_str(), value.as_str()))
                .collect();
            facts.overrides(SESSIONS, &settings)
        } else if taken {
            None
        } else if new.len() == 1 {
            source.and_then(|source| {
                let range = key_range(source, def.line, &def.name)?;
                Some(vec![splice(
                    &def.path,
                    source,
                    range,
                    new[0].as_bytes().to_vec(),
                )])
            })
        } else {
            source.and_then(|source| split_line(&def.path, source, def, &new))
        };
        let names = new
            .iter()
            .map(|n| format!("`{n}`"))
            .collect::<Vec<_>>()
            .join(" and ");
        let message = format!(
            "`{key}` was renamed to {names} in {}; the old name is ignored",
            rename.release
        );
        let (class, fix) = match (&edits, new.len()) {
            (Some(_), _) if administrator => (
                FixClass::Guided,
                format!("Append {names} with this value to the user layer's Xresources."),
            ),
            (Some(_), 1) => (FixClass::Auto, format!("Rename the key to {names}.")),
            (Some(_), _) => (
                FixClass::Guided,
                format!("Replace the line with one line for each of {names}, with the same value."),
            ),
            (None, _) => (
                FixClass::ReportOnly,
                format!(
                    "Move the value to {names} by hand: the file sets the new name already, or the line cannot be edited safely."
                ),
            ),
        };
        let found = finding(
            RenamedKey::ID,
            Severity::Warning,
            SESSIONS,
            message,
            at(&def.path, def.line, key),
            class,
            fix,
        );
        proposals.push(proposal(found, edits));
    }
    Ok(proposals)
}

/// The edit that turns a `key: value` line into one line per new key, each
/// with the line's own value and layout.
fn split_line(
    path: &str,
    source: &Source,
    def: &Definition,
    new: &[String],
) -> Option<Vec<FileEdit>> {
    let key = key_range(source, def.line, &def.name)?;
    let line = source.line_range(def.line);
    let eol: &[u8] = if source.bytes[line.end..].starts_with(b"\r\n") {
        b"\r\n"
    } else {
        b"\n"
    };
    let mut with = Vec::new();
    for (index, name) in new.iter().enumerate() {
        if index > 0 {
            with.extend_from_slice(eol);
        }
        with.extend_from_slice(&source.bytes[line.start..key.start]);
        with.extend_from_slice(name.as_bytes());
        with.extend_from_slice(&source.bytes[key.end..line.end]);
    }
    Some(vec![splice(path, source, line, with)])
}

/// The type a reader's default implies, or the doctor's table of program
/// keys gives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Type {
    Colour,
    Integer,
    Boolean,
    /// A boolean a program hands to `dconf write` as it stands.
    DconfBoolean,
}

impl Type {
    fn describe(self) -> &'static str {
        match self {
            Type::Colour => "a colour (`#` and 6 or 8 hexadecimal digits)",
            Type::Integer => "a whole number",
            Type::Boolean => "one of yes, no, true, false, on, off",
            Type::DconfBoolean => {
                "`true` or `false` (the value goes to dconf as it stands, and dconf takes no other spelling)"
            }
        }
    }

    fn accepts(self, value: &str) -> bool {
        match self {
            Type::Colour => is_colour(unquote(value), &[6, 8]),
            Type::Integer => !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()),
            Type::Boolean => BOOLEANS.contains(&value.to_ascii_lowercase().as_str()),
            Type::DconfBoolean => value == "true" || value == "false",
        }
    }

    /// The type of a program key in the doctor's table.
    fn of_program(key: &str) -> Option<Type> {
        data::xresources()
            .program_types
            .get(key)
            .map(|kind| match kind {
                ProgramType::DconfBoolean => Type::DconfBoolean,
                ProgramType::Integer => Type::Integer,
            })
    }
}

const BOOLEANS: &[&str] = &["yes", "no", "true", "false", "on", "off"];

/// A definition whose value does not have the type its readers expect.
struct Mismatch {
    value: String,
    kind: Type,
    /// The type comes from the doctor's table of program keys.
    program: bool,
    /// Values the directives take besides the type's.
    also: Vec<String>,
    sessions: Vec<Session>,
    /// The definition, for the fix.
    def: Definition,
}

impl Mismatch {
    fn expected(&self) -> String {
        let mut text = self.kind.describe().to_owned();
        for value in &self.also {
            text.push_str(&format!(", or `{value}`"));
        }
        text
    }
}

/// When regolith-init-term-profile, which hands the program keys of the
/// doctor's table to `dconf write`, runs: the look loader
/// (`default_loader.sh`) runs it when gnome-terminal is installed and
/// `gnome.terminal.update` is not set to anything but `true`. The session
/// start scripts run the loader at login while `~/.config/regolith3/flags`
/// does not exist (they create it after the loader succeeds);
/// `regolith-look refresh` and `regolith-look set` run it at any time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum TermProfile {
    /// At every login, until the loader once succeeds.
    AtLogin { default_path: bool },
    /// Only when the look is applied again.
    OnRefresh,
}

impl TermProfile {
    const SCRIPT: &str = "/usr/share/regolith-ftue/regolith-init-term-profile";
    const TERMINAL: &str = "/usr/bin/gnome-terminal";

    fn of(cx: &Context, resources: &doctor_core::xres::session::Resolved) -> Option<TermProfile> {
        let file = |path: &str| cx.fs.kind(path).ok() == Some(FileKind::File);
        if !file(Self::SCRIPT) || !file(Self::TERMINAL) {
            return None;
        }
        let update = resources
            .lookup(b"gnome.terminal.update")
            .is_none_or(|e| e.definition.value == b"true");
        if !update {
            return None;
        }
        let flags = resources.layers.user_path("flags")?;
        Some(match cx.fs.kind(&flags).ok() {
            Some(FileKind::Missing) | None => TermProfile::AtLogin {
                default_path: cx.home.as_deref().is_some_and(|home| {
                    home.join(".config/regolith3/flags") == std::path::Path::new(&flags)
                }),
            },
            Some(_) => TermProfile::OnRefresh,
        })
    }

    fn diagnostic(self) -> (Severity, String) {
        match self {
            Self::AtLogin { default_path } => {
                let flags = if default_path {
                    "~/.config/regolith3/flags"
                } else {
                    "the user layer's flags directory"
                };
                (
                    Severity::Error,
                    format!("the look loader runs regolith-init-term-profile at login while {flags} does not exist, its `dconf write` refuses the value, and the session start script stops with it: no session starts"),
                )
            }
            Self::OnRefresh => (
                Severity::Warning,
                "regolith-init-term-profile's `dconf write` refuses the value, so `regolith-look refresh` and `regolith-look set` stop there, and so would the next login that applies the look".into(),
            ),
        }
    }
}

/// Where a program value turns into a resource line of its own: a value
/// of the type, then, without a line break, the name of a dotted key and
/// its `:` (`falseregolith.wallpaper.file: ~/a.png`, two lines glued by a
/// missing newline). The offset of the glued key in the value.
fn glued(kind: Type, value: &str) -> Option<usize> {
    let lead = match kind {
        Type::DconfBoolean => ["true", "false"]
            .into_iter()
            .find(|v| value.starts_with(v))?
            .len(),
        _ => value.bytes().take_while(u8::is_ascii_digit).count(),
    };
    let rest = &value[lead..];
    let colon = rest.find(':')?;
    let name = rest[..colon].trim_end_matches([' ', '\t']);
    let valid = lead > 0
        && name.contains('.')
        && name.starts_with(|c: char| c.is_ascii_alphabetic())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
    valid.then_some(lead)
}

/// XRES-005 for a program key regolith-init-term-profile writes with
/// `dconf write`, when the script runs: dconf refuses the value, the
/// script stops (`set -e`), and with it the loader and the session start
/// script that runs it at login. The fix splits a line glued to the next
/// setting at the glue, or removes the line so that the script's default
/// applies.
fn term_profile_value(
    profile: TermProfile,
    sources: &BTreeMap<String, std::rc::Rc<Source>>,
    defs: &[&Definition],
    mismatch: &Mismatch,
    (path, line, key): (&str, u32, &str),
) -> Proposal {
    let (value, expected) = (&mismatch.value, mismatch.expected());
    let glue = glued(mismatch.kind, value);
    // The value as it stands on the line, not continued.
    let split = glue.and_then(|at| {
        let source = sources.get(path)?;
        let start = value_start(source, line, &mismatch.def.name)?;
        let range = start..start + mismatch.def.value.len();
        (source.bytes.get(range) == Some(mismatch.def.value.as_slice()))
            .then(|| vec![splice(path, source, start + at..start + at, b"\n".to_vec())])
    });
    let glued_note = glue
        .map(|at| {
            format!(
                " The line holds two settings: a line break is missing before `{}`.",
                &value[at..]
            )
        })
        .unwrap_or_default();
    let (severity, effect) = profile.diagnostic();
    let message = format!("`{key}` expects {expected}, not `{value}`: {effect}.{glued_note}");
    let (class, fix, edits) = match (split, glue) {
        (Some(edits), Some(at)) => (
            FixClass::Guided,
            format!(
                "Put a line break before `{}`, so that each setting has its line.",
                &value[at..]
            ),
            Some(edits),
        ),
        _ => match reset_to_default(sources, defs, &mismatch.def, key) {
            Some(edits) => (
                FixClass::Guided,
                format!(
                    "Remove the line, so that the script's default applies; or set `{key}` to {expected}."
                ),
                Some(edits),
            ),
            None => (
                FixClass::ReportOnly,
                format!("Set `{key}` to {expected}."),
                None,
            ),
        },
    };
    proposal(
        finding(
            WrongType::ID,
            severity,
            &mismatch.sessions,
            message,
            at(path, line, format!("{key}: {value}")),
            class,
            fix,
        ),
        edits,
    )
}

/// The key name inside a value written in double quotes (`"x"`), which X
/// resources keep as part of the value.
fn quoted_key(value: &str) -> Option<&str> {
    value
        .strip_prefix('"')?
        .strip_suffix('"')
        .filter(|inner| !inner.is_empty() && !inner.contains('"'))
}

fn unquote(value: &str) -> &str {
    value
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .unwrap_or(value)
}

fn is_colour(value: &str, lengths: &[usize]) -> bool {
    value.strip_prefix('#').is_some_and(|hex| {
        lengths.contains(&hex.len()) && hex.bytes().all(|b| b.is_ascii_hexdigit())
    })
}

/// The type of a default, when it has one.
fn type_of(default: &str) -> Option<Type> {
    if is_colour(unquote(default), &[6]) {
        Some(Type::Colour)
    } else if !default.is_empty() && default.bytes().all(|b| b.is_ascii_digit()) {
        Some(Type::Integer)
    } else if BOOLEANS.contains(&default) {
        Some(Type::Boolean)
    } else {
        None
    }
}

/// Values a directive takes besides the ones its default's type allows:
/// (directive, the sessions whose window manager takes them, values).
/// i3(5) and sway(5): `smart_gaps on|off|inverse_outer` in both,
/// `focus_follows_mouse yes|no|always` in sway (i3 knows yes and no, and
/// reads anything else as no).
const DIRECTIVE_VALUES: &[(&str, &[Session], &[&str])] = &[
    (
        "smart_gaps",
        &[Session::I3, Session::Sway],
        &["inverse_outer"],
    ),
    ("focus_follows_mouse", &[Session::Sway], &["always"]),
];

/// The edit that removes a definition's line, with its newline (the
/// newline before it for a last line without one), so that the key falls
/// back to its default. `None` when the line is not a plain `key: value`
/// line on its own (continued with a backslash, or produced another way), or when
/// another line of the home's files sets the key too: removing this one
/// would let that one apply, not the default.
fn reset_to_default(
    sources: &BTreeMap<String, std::rc::Rc<Source>>,
    defs: &[&Definition],
    def: &Definition,
    key: &str,
) -> Option<Vec<FileEdit>> {
    let others = defs
        .iter()
        .any(|d| plain_key(d) == Some(key) && (d.path != def.path || d.line != def.line));
    if others {
        return None;
    }
    let source = sources.get(&def.path)?;
    key_range(source, def.line, &def.name)?;
    let line = source.line_range(def.line);
    if source.bytes[line.clone()].ends_with(b"\\") {
        return None;
    }
    let rest = &source.bytes[line.end..];
    let range = if rest.starts_with(b"\r\n") {
        line.start..line.end + 2
    } else if rest.starts_with(b"\n") {
        line.start..line.end + 1
    } else if line.start > 0 {
        line.start - 1..line.end
    } else {
        line
    };
    Some(vec![splice(&def.path, source, range, Vec::new())])
}

pub(super) fn run_wrong_type(cx: &Context) -> Result<Vec<Finding>, CheckError> {
    Ok(wrong_type(cx)?.into_iter().map(|p| p.finding).collect())
}

/// XRES-005: values of the wrong type. An empty value i3 uses as it is and
/// a value that is not a colour where a colour is expected break the
/// lines that read them (a directive left without its argument, a colour
/// the window manager rejects), so for these the fix removes the line and
/// the default applies. A key name written in quotes keeps them, so the
/// binding names no key: the fix removes the quotes.
pub(super) fn wrong_type(cx: &Context) -> Result<Vec<Proposal>, CheckError> {
    let Some(facts) = Facts::gather(cx)? else {
        return Ok(Vec::new());
    };
    let sources = facts.home_sources();
    let mut all_defs = facts.home_definitions(Session::I3);
    for def in facts.home_definitions(Session::Sway) {
        if !all_defs.contains(&def) {
            all_defs.push(def);
        }
    }
    // key → (type when every default agrees, a default) per session.
    let mut types: BTreeMap<Session, BTreeMap<String, Option<Type>>> = BTreeMap::new();
    let mut catalogue_defaults: BTreeMap<String, String> = BTreeMap::new();
    // key → the values the directives reading it take as well, per session.
    let mut extras: BTreeMap<Session, BTreeMap<String, Vec<&str>>> = BTreeMap::new();
    // The keys that hold the name of a key a binding presses, per session.
    let mut key_names: BTreeMap<Session, BTreeSet<String>> = BTreeMap::new();
    for session in SESSIONS {
        let directives = facts.directive_variables(cx, *session);
        let session_extras = extras.entry(*session).or_default();
        for reader in facts.readers(cx, *session) {
            for directive in directives.get(&reader.variable).into_iter().flatten() {
                for (name, sessions, values) in DIRECTIVE_VALUES {
                    if name == directive && sessions.contains(session) {
                        session_extras
                            .entry(reader.key.clone())
                            .or_default()
                            .extend_from_slice(values);
                    }
                }
            }
        }
        let mut by_key: BTreeMap<String, Option<Type>> = BTreeMap::new();
        // A variable a binding uses in its key combination holds a key
        // name, whatever its default looks like (`wm.workspace.01.key`
        // defaults to `1`, the digit key; `F13` is as good).
        let key_variables = facts.binding_key_variables(cx, *session);
        for reader in facts.readers(cx, *session) {
            catalogue_defaults
                .entry(reader.key.clone())
                .or_insert_with(|| reader.default.clone());
            let kind = if key_variables.contains(&reader.variable) {
                key_names
                    .entry(*session)
                    .or_default()
                    .insert(reader.key.clone());
                None
            } else {
                type_of(&reader.default)
            };
            by_key
                .entry(reader.key)
                .and_modify(|t| {
                    if *t != kind {
                        *t = None;
                    }
                })
                .or_insert(kind);
        }
        types.insert(*session, by_key);
    }
    // Group mismatches only when the terminal profile loader runs at the same time.
    let mut wrong = BTreeMap::new();
    // (path, line, key) → a key name written in quotes and the sessions
    // whose bindings press it.
    let mut quoted: BTreeMap<(String, u32, String), (Definition, Vec<Session>)> = BTreeMap::new();
    let mut findings = Vec::new();
    for session in SESSIONS {
        let profile = TermProfile::of(cx, facts.session(*session));
        for def in facts.home_definitions(*session) {
            let Some(key) = plain_key(def) else {
                continue;
            };
            // CFG-027 judges the app-names opt-in's values.
            if key == app_names::OPTION {
                continue;
            }
            let value = text(&def.value);
            if value.is_empty() {
                if *session == Session::I3 {
                    if let Some(default) = catalogue_defaults.get(key) {
                        let administrator = facts.administrator(&[Session::I3], &def.path);
                        let edits = if administrator {
                            facts.overrides(&[Session::I3], &[(key, default)])
                        } else {
                            reset_to_default(&sources, &all_defs, def, key)
                        };
                        let (class, fix) = match edits {
                            Some(_) if administrator => (
                                FixClass::Guided,
                                format!("Set `{key}: {default}` in the user layer's Xresources."),
                            ),
                            Some(_) => (
                                FixClass::Guided,
                                format!(
                                    "Remove the line, so that i3 uses the default `{default}` as sway does; or give the key a value."
                                ),
                            ),
                            None => (
                                FixClass::ReportOnly,
                                "Give the key a value, or remove the line to use the default."
                                    .to_owned(),
                            ),
                        };
                        findings.push(proposal(
                            finding(
                                WrongType::ID,
                                Severity::Warning,
                                &[Session::I3],
                                format!(
                                    "`{key}` is set to an empty value: i3 uses it empty, so each line that reads it gets no value there (a directive left without its argument is a configuration error that brings up i3's error bar), while sway falls back to the default `{default}`"
                                ),
                                at(&def.path, def.line, key),
                                class,
                                fix,
                            ),
                            edits,
                        ));
                    }
                }
                continue;
            }
            if key_names.get(session).is_some_and(|k| k.contains(key))
                && quoted_key(&value).is_some()
            {
                quoted
                    .entry((def.path.clone(), def.line, key.to_owned()))
                    .or_insert_with(|| ((*def).clone(), Vec::new()))
                    .1
                    .push(*session);
                continue;
            }
            // A key the configuration reads takes its readers' type; a key
            // only a program reads, the type of the doctor's table.
            let (kind, program) = match types[session].get(key) {
                Some(kind) => (*kind, false),
                None => (Type::of_program(key), true),
            };
            let Some(kind) = kind else {
                continue;
            };
            let extra = extras[session]
                .get(key)
                .map(Vec::as_slice)
                .unwrap_or_default();
            if !kind.accepts(&value) && !extra.contains(&value.to_ascii_lowercase().as_str()) {
                wrong
                    .entry((
                        def.path.clone(),
                        def.line,
                        key.to_owned(),
                        if program { profile } else { None },
                    ))
                    .or_insert_with(|| Mismatch {
                        value: value.clone(),
                        kind,
                        program,
                        also: extra.iter().map(|v| (*v).to_owned()).collect(),
                        sessions: Vec::new(),
                        def: (*def).clone(),
                    })
                    .sessions
                    .push(*session);
            }
        }
    }
    for ((path, line, key, profile), mismatch) in wrong {
        let (value, expected) = (&mismatch.value, mismatch.expected());
        if facts.administrator(&mismatch.sessions, &path) {
            let good = catalogue_defaults
                .get(&key)
                .filter(|default| mismatch.kind.accepts(default))
                .map(String::as_str)
                .or_else(|| glued(mismatch.kind, value).map(|at| &value[..at]));
            let edits =
                good.and_then(|value| facts.overrides(&mismatch.sessions, &[(&key, value)]));
            let (class, fix) = match (good, &edits) {
                (Some(value), Some(_)) => (
                    FixClass::Guided,
                    format!("Set `{key}: {value}` in the user layer's Xresources."),
                ),
                _ => (
                    FixClass::ReportOnly,
                    format!("Set `{key}` to {expected} in the user layer's Xresources."),
                ),
            };
            let mut message = format!("`{key}` expects {expected}, not `{value}`");
            let mut severity = Severity::Warning;
            if let Some(profile) = profile {
                let (level, effect) = profile.diagnostic();
                severity = level;
                message.push_str(&format!(": {effect}."));
            }
            findings.push(proposal(
                finding(
                    WrongType::ID,
                    severity,
                    &mismatch.sessions,
                    message,
                    at(&path, line, format!("{key}: {value}")),
                    class,
                    fix,
                ),
                edits,
            ));
            continue;
        }
        if mismatch.program {
            if let Some(profile) = profile {
                findings.push(term_profile_value(
                    profile,
                    &sources,
                    &all_defs,
                    &mismatch,
                    (&path, line, &key),
                ));
                continue;
            }
        }
        // A colour the window manager cannot parse breaks the line that
        // reads it: sway rejects the line, i3 drops the colour.
        let edits = (mismatch.kind == Type::Colour)
            .then(|| reset_to_default(&sources, &all_defs, &mismatch.def, &key))
            .flatten();
        let (message, class, fix) = match edits {
            Some(_) => (
                format!(
                    "`{key}` expects {expected}, not `{value}`: the window manager rejects the colour in the line that reads it"
                ),
                FixClass::Guided,
                format!(
                    "Remove the line, so that the default colour applies; or set `{key}` to {expected}."
                ),
            ),
            None => (
                format!("`{key}` expects {expected}, not `{value}`"),
                FixClass::ReportOnly,
                format!("Set `{key}` to {expected}."),
            ),
        };
        findings.push(proposal(
            finding(
                WrongType::ID,
                Severity::Warning,
                &mismatch.sessions,
                message,
                at(&path, line, format!("{key}: {value}")),
                class,
                fix,
            ),
            edits,
        ));
    }
    for ((path, line, key), (def, sessions)) in quoted {
        let value = text(&def.value);
        let name = quoted_key(&value).unwrap_or_default();
        // The value as it stands on the line, not continued.
        let administrator = facts.administrator(&sessions, &path);
        let edits = if administrator {
            facts.overrides(&sessions, &[(&key, name)])
        } else {
            sources.get(&path).and_then(|source| {
                let start = value_start(source, line, &def.name)?;
                let range = start..start + def.value.len();
                (source.bytes.get(range.clone()) == Some(def.value.as_slice()))
                    .then(|| vec![splice(&path, source, range, name.as_bytes().to_vec())])
            })
        };
        let (class, fix) = match edits {
            Some(_) if administrator => (
                FixClass::Guided,
                format!("Set `{key}: {name}` in the user layer's Xresources."),
            ),
            Some(_) => (
                FixClass::Guided,
                format!("Remove the quotes, so that the key is `{name}`."),
            ),
            None => (
                FixClass::ReportOnly,
                format!("Write the value without quotes: `{key}: {name}`."),
            ),
        };
        findings.push(proposal(
            finding(
                WrongType::ID,
                Severity::Warning,
                &sessions,
                format!(
                    "`{key}` names a key, but its value `{value}` keeps the quotes: the window manager takes `{value}` for the name of the key, which names no key, so sway rejects the line that binds it and i3 cannot press the key"
                ),
                at(&path, line, format!("{key}: {value}")),
                class,
                fix,
            ),
            edits,
        ));
    }
    Ok(findings)
}

pub(super) fn run_in_xresources(cx: &Context) -> Result<Vec<Finding>, CheckError> {
    let Some(facts) = Facts::gather(cx)? else {
        return Ok(Vec::new());
    };
    let Some(home) = &facts.home else {
        return Ok(Vec::new());
    };
    let path = home.xresources();
    let sway_defs = facts.home_definitions(Session::Sway);
    let mut findings = Vec::new();
    for def in facts.home_definitions(Session::I3) {
        if def.path != path {
            continue;
        }
        let Some(key) = plain_key(def) else {
            continue;
        };
        if !REGOLITH.contains(&first_component(key.as_bytes())) {
            continue;
        }
        let mut overridden = Vec::new();
        let mut in_effect = Vec::new();
        let mut later = None;
        for session in SESSIONS {
            let read = *session == Session::I3
                || sway_defs
                    .iter()
                    .any(|d| d.path == def.path && d.line == def.line && d.name == def.name);
            if !read {
                continue;
            }
            let Some(entry) = facts.session(*session).db.get(&def.name) else {
                continue;
            };
            let winner = &entry.definition;
            if winner.path == def.path && winner.line == def.line {
                in_effect.push(*session);
            } else if winner.path != path {
                overridden.push(*session);
                later.get_or_insert_with(|| format!("{}:{}", winner.path, winner.line));
            }
        }
        let fix = |sessions: &[Session]| {
            let destinations: BTreeSet<_> = sessions
                .iter()
                .filter_map(|&session| facts.session(session).layers.user_path("Xresources"))
                .map(|path| home.tilde(&path))
                .collect();
            let user = destinations.into_iter().collect::<Vec<_>>().join(" or ");
            format!("Move the line to {user}, which is where Regolith settings belong.")
        };
        if let Some(later) = later {
            findings.push(finding(
                XresourcesKeys::ID,
                Severity::Warning,
                &overridden,
                format!(
                    "`{key}` in ~/.Xresources does nothing: {later} loads later and sets it again"
                ),
                at(&def.path, def.line, key),
                FixClass::ReportOnly,
                fix(&overridden),
            ));
        }
        if !in_effect.is_empty() {
            findings.push(finding(
                XresourcesKeys::ID,
                Severity::Info,
                &in_effect,
                format!("`{key}` is set in ~/.Xresources, which loads first and is easy to forget"),
                at(&def.path, def.line, key),
                FixClass::ReportOnly,
                fix(&in_effect),
            ));
        }
    }
    Ok(findings)
}

#[cfg(test)]
mod tests {
    use doctor_core::RootFs;
    use doctor_core::testutil::{Rpm, TempTree, rpm_database};

    use super::*;
    use crate::offer::tests::fedora_with_copr;

    #[test]
    fn user_program_keys_point_at_their_package_on_rpm() {
        let advice = |tree: &TempTree, key: &str| {
            let cx = Context::new(RootFs::new(tree.root()).unwrap());
            user_programs_advice(&cx, key, "/usr/bin/nm-applet", &OnceCell::new())
        };
        let uncached = TempTree::new();
        fedora_with_copr(&uncached, None);
        let text = advice(&uncached, "wm.program.1").unwrap();
        assert!(text.starts_with(
            "Install regolith-wm-user-programs with `sudo dnf install regolith-wm-user-programs`"
        ));
        assert!(advice(&uncached, "wm.program.3").is_some());
        assert_eq!(advice(&uncached, "wm.program.4"), None);
        assert_eq!(advice(&uncached, "wm.program.terminal"), None);
        // Offered: the same; known not to be offered: no advice of its own.
        let offered = TempTree::new();
        fedora_with_copr(&offered, Some(&[USER_PROGRAMS]));
        assert!(advice(&offered, "wm.program.2").is_some());
        let absent = TempTree::new();
        fedora_with_copr(&absent, Some(&["regolith-look-nord"]));
        assert_eq!(advice(&absent, "wm.program.2"), None);
        // Installed already: something else keeps the key from being read.
        let installed = TempTree::new();
        fedora_with_copr(&installed, None);
        installed.file(
            "/usr/lib/sysimage/rpm/rpmdb.sqlite",
            rpm_database(&[Rpm::regolith(USER_PROGRAMS)]),
        );
        assert_eq!(advice(&installed, "wm.program.1"), None);
        // dpkg: no advice of its own.
        let debian = TempTree::new();
        debian.file(
            "/etc/os-release",
            "ID=ubuntu
",
        );
        assert_eq!(advice(&debian, "wm.program.1"), None);
    }

    const INSTALL: &str = "Install regolith-wm-user-programs with `sudo dnf install regolith-wm-user-programs`: its partial starts the programs `wm.program.1` to `wm.program.3` name when the session starts.";

    /// A system XRES-001 judges, with `xresources` as the user's file: on
    /// rpm with the Regolith COPR enabled and nothing cached, or on dpkg.
    fn judged_tree(rpm: bool, xresources: &str) -> TempTree {
        let tree = TempTree::new();
        if rpm {
            fedora_with_copr(&tree, None);
            tree.file(
                "/usr/lib/sysimage/rpm/rpmdb.sqlite",
                rpm_database(&[Rpm::regolith("regolith-session-common")]),
            );
        } else {
            tree.file("/etc/os-release", "ID=ubuntu\n").file(
                "/var/lib/dpkg/status",
                "Package: regolith-session-common\nStatus: install ok installed\nArchitecture: all\nVersion: 1\n\n",
            );
        }
        tree.file("/home/user/.config/regolith3/Xresources", xresources);
        tree
    }

    /// (key, fix) of each XRES-001 finding.
    fn unknown_fixes(tree: &TempTree) -> Vec<(String, String)> {
        let mut cx = Context::new(RootFs::new(tree.root()).unwrap());
        cx.home = Some("/home/user".into());
        unknown(&cx)
            .unwrap()
            .into_iter()
            .map(|p| {
                let finding = p.finding;
                (
                    finding.evidence[0].note.clone().unwrap_or_default(),
                    finding.fixes[0].summary.clone(),
                )
            })
            .collect()
    }

    #[test]
    fn workspace_icon_keys_need_a_childe_that_reads_them() {
        let tree = judged_tree(
            false,
            "wm.workspace.icon.foot: term\nwm.workspace.icons.foot: typo\n",
        );
        let keys = || {
            unknown_fixes(&tree)
                .into_iter()
                .map(|(key, _)| key)
                .collect::<Vec<_>>()
        };
        tree.file("/usr/bin/childe", "#!/bin/sh\n# legacy\n");
        let old = keys();
        assert_eq!(old.len(), 2, "{old:?}");
        assert!(old.iter().any(|key| key.contains("wm.workspace.icon.foot")));
        tree.file("/usr/bin/childe", "#!/bin/sh\n# --workspace-names\n");
        let marked = keys();
        assert_eq!(marked.len(), 1, "{marked:?}");
        assert!(marked[0].contains("wm.workspace.icons.foot"));
    }

    #[test]
    fn workspace_app_names_are_judged_by_cfg_027() {
        let tree = judged_tree(false, "wm.workspace.app_names: yes\n");
        tree.file(
            "/var/lib/dpkg/status",
            "Package: regolith-session-common\nStatus: install ok installed\nArchitecture: all\nVersion: 1\n\n\
             Package: regolith-session-flashback\nStatus: install ok installed\nArchitecture: all\nVersion: 1\n\n",
        );
        let mut cx = Context::new(RootFs::new(tree.root()).unwrap());
        cx.home = Some("/home/user".into());
        let keys = || unknown_fixes(&tree);
        let resources = "/home/user/.config/regolith3/Xresources";
        let config = "/etc/regolith/i3/config";
        tree.file(config, "# older workspace bindings\n");
        assert!(keys().is_empty());
        tree.file(resources, "wm.workspace.app_names: no\n");
        assert_eq!(keys().len(), 1);
        tree.file(
            config,
            "set_from_resource $names wm.workspace.app_names no\nset_from_resource $flag wm.workspace.test_flag no\n",
        )
        .file(
            resources,
            "wm.workspace.app_names: 1\nwm.workspace.test_flag: 1\n",
        );
        let rows = run_wrong_type(&cx).unwrap();
        assert!(!rows.is_empty());
        assert!(
            rows.iter()
                .all(|row| row.message.contains("wm.workspace.test_flag")),
            "{rows:?}"
        );
    }

    #[test]
    fn blocklet_keys_are_checked_only_in_sessions_running_the_bar() {
        let tree = judged_tree(
            false,
            "i3xrocks.clock.format: %T\ni3xrocks.clock.formt: %H\n",
        );
        tree.file(
            "/usr/share/i3xrocks/scripts/clock",
            "#!/bin/sh\nxrescat i3xrocks.clock.format '%H:%M'\n",
        );
        let mut cx = Context::new(RootFs::new(tree.root()).unwrap());
        cx.home = Some("/home/user".into());
        assert!(unknown(&cx).unwrap().is_empty());

        tree.file(
            "/usr/share/xsessions/regolith-x11.desktop",
            "[Desktop Entry]\n",
        );
        let proposals = unknown(&cx).unwrap();
        assert_eq!(proposals.len(), 1);
        let finding = &proposals[0].finding;
        assert_eq!(finding.id, UnknownKey::ID);
        assert_eq!(finding.sessions, [Session::I3]);
        assert_eq!(finding.evidence[0].line, Some(2));
        assert_eq!(
            finding.evidence[0].note.as_deref(),
            Some("i3xrocks.clock.formt")
        );
        assert!(finding.message.contains("i3xrocks.clock.format"));

        tree.file(
            "/home/user/.config/regolith3/Xresources",
            "i3xrocks.clock.formt: %H\n",
        );
        let proposals = unknown(&cx).unwrap();
        assert_eq!(proposals.len(), 1);
        assert_eq!(proposals[0].finding.fixes[0].class, FixClass::Guided);
        assert_eq!(
            proposals[0].finding.fixes[0].summary,
            "Rename the key to `i3xrocks.clock.format`."
        );

        tree.file(
            "/etc/regolith/i3/config",
            "bar {\n  status_command other-bar\n}\n",
        );
        assert!(unknown(&cx).unwrap().is_empty());
    }

    #[test]
    fn invalid_terminal_profile_values_follow_when_the_look_loader_runs() {
        let value = "gnome.terminal.use-transparent-background: yes";
        let path = "/home/user/.config/regolith3/Xresources";
        let tree = judged_tree(false, value);
        tree.file(TermProfile::SCRIPT, "")
            .file(TermProfile::TERMINAL, "");
        let mut cx = Context::new(RootFs::new(tree.root()).unwrap());
        cx.home = Some("/home/user".into());

        let at_login = wrong_type(&cx).unwrap();
        assert_eq!(at_login.len(), 1);
        let finding = &at_login[0].finding;
        assert_eq!(finding.id, WrongType::ID);
        assert_eq!(finding.severity, Severity::Error);
        assert!(finding.message.contains("the session start script stops"));
        assert_eq!(finding.evidence[0], at(path, 1, value));
        assert_eq!(finding.fixes[0].class, FixClass::Guided);
        assert!(finding.fixes[0].summary.starts_with("Remove the line"));

        tree.dir("/home/user/.config/regolith3/flags")
            .file(path, format!("{value}\r\n"));
        let on_refresh = wrong_type(&cx).unwrap();
        assert_eq!(on_refresh.len(), 1);
        let finding = &on_refresh[0].finding;
        assert_eq!(finding.severity, Severity::Warning);
        assert!(finding.message.contains("regolith-look refresh"));
        assert_eq!(finding.evidence[0], at(path, 1, value));
        assert_eq!(finding.fixes[0].class, FixClass::Guided);

        tree.file(path, format!("gnome.terminal.update: false\n{value}\n"));
        let disabled = wrong_type(&cx).unwrap();
        assert_eq!(disabled.len(), 1);
        let finding = &disabled[0].finding;
        assert_eq!(finding.severity, Severity::Warning);
        assert_eq!(finding.evidence[0], at(path, 2, value));
        assert!(!finding.message.contains("regolith-init-term-profile"));
    }

    #[test]
    fn terminal_profile_severity_uses_each_sessions_flags() {
        let home = "/home/user";
        let i3_home = format!("{home}/.config-i3");
        let sway_home = format!("{home}/.config-sway");
        let tree = judged_tree(false, "");
        tree.file(TermProfile::SCRIPT, "")
            .file(TermProfile::TERMINAL, "")
            .file(
                "/home/user/.Xresources",
                "gnome.terminal.use-transparent-background: yes\n",
            )
            .file(
                "/home/user/.profile",
                format!("export XDG_CONFIG_HOME={sway_home}\n"),
            )
            .file(
                "/home/user/.xsessionrc",
                format!("export XDG_CONFIG_HOME={i3_home}\n"),
            )
            .dir("/etc/X11/Xsession.d")
            .dir(&format!("{i3_home}/regolith3/flags"));
        let mut cx = Context::new(RootFs::new(tree.root()).unwrap());
        cx.home = Some(home.into());
        let findings = wrong_type(&cx).unwrap();
        assert_eq!(
            findings
                .iter()
                .map(|p| (p.finding.sessions.as_slice(), p.finding.severity))
                .collect::<Vec<_>>(),
            [
                ([Session::Sway].as_slice(), Severity::Error),
                ([Session::I3].as_slice(), Severity::Warning)
            ],
        );
    }

    const DEBIAN_PROGRAMS: &str = "\
wm.program.1: /usr/lib/policykit-1-gnome/polkit-gnome-authentication-agent-1
wm.program.2: x-terminal-emulator -e htop
wm.program.3: /usr/bin/nm-applet
";

    #[test]
    fn a_glued_administrator_terminal_value_gets_a_user_override() {
        use doctor_core::fix::{Edit, Repair};

        let tree = judged_tree(false, "");
        let path = "/etc/xdg/regolith3/Xresources";
        tree.file(TermProfile::SCRIPT, "")
            .file(TermProfile::TERMINAL, "")
            .file(
                path,
                "gnome.terminal.use-transparent-background: falseregolith.wallpaper.file: ~/wall.jpg\n",
            );
        let mut cx = Context::new(RootFs::new(tree.root()).unwrap());
        cx.home = Some("/home/user".into());
        let fixes = wrong_type(&cx).unwrap();
        assert_eq!(fixes.len(), 1, "{fixes:#?}");
        let fix = &fixes[0];
        assert_eq!(fix.finding.sessions, [Session::I3, Session::Sway]);
        assert_eq!(fix.finding.severity, Severity::Error);
        assert_eq!(fix.finding.evidence[0].path.as_deref(), Some(path));
        assert_eq!(fix.finding.fixes[0].class, FixClass::Guided);
        assert_eq!(
            fix.repair,
            Repair::Edits(vec![FileEdit {
                path: "/home/user/.config/regolith3/Xresources".into(),
                edit: Edit::Append {
                    line: b"gnome.terminal.use-transparent-background: false\n".to_vec(),
                },
            }])
        );
    }

    #[test]
    fn user_program_keys_with_debian_programs_ask_for_the_fedora_ones_on_rpm() {
        let tree = judged_tree(true, DEBIAN_PROGRAMS);
        let polkit = "/usr/lib/policykit-1-gnome/polkit-gnome-authentication-agent-1";
        assert_eq!(
            unknown_fixes(&tree),
            [
                (
                    "wm.program.1".to_owned(),
                    format!(
                        "{INSTALL} Then replace the program with its Fedora equivalent, since `{polkit}` is a Debian path that Fedora does not have. Fedora does not package polkit-gnome; mate-polkit's agent, which Regolith's sway session uses, stands in: install mate-polkit with `sudo dnf install mate-polkit` and use /usr/libexec/polkit-mate-authentication-agent-1 instead."
                    )
                ),
                (
                    "wm.program.2".to_owned(),
                    format!(
                        "{INSTALL} Then replace the program with its Fedora equivalent, since `x-terminal-emulator` is Debian's alternative for the default terminal, which Fedora does not have. Fedora calls it `xdg-terminal-exec`: install it with `sudo dnf install xdg-terminal-exec` and use it instead."
                    )
                ),
                ("wm.program.3".to_owned(), INSTALL.to_owned()),
            ]
        );

        // CFG-016's lookup: what is installed is named as installed, and a
        // stand-in that resolves is respected.
        use std::os::unix::fs::PermissionsExt;
        tree.file(
            "/home/user/.config/regolith3/Xresources",
            "wm.program.1: /snap/bin/firefox\nwm.program.2: x-terminal-emulator -e htop\n",
        );
        for path in ["/usr/bin/firefox", "/usr/bin/x-terminal-emulator"] {
            tree.file(path, "#!/bin/sh\n");
            std::fs::set_permissions(tree.path(path), std::fs::Permissions::from_mode(0o755))
                .unwrap();
        }
        assert_eq!(
            unknown_fixes(&tree),
            [
                (
                    "wm.program.1".to_owned(),
                    format!(
                        "{INSTALL} Then replace the program with its Fedora equivalent, since `/snap/bin/firefox` is a Snap application that is not installed. Use /usr/bin/firefox instead; it is installed."
                    )
                ),
                ("wm.program.2".to_owned(), INSTALL.to_owned()),
            ]
        );
    }

    #[test]
    fn user_program_keys_with_debian_programs_are_unchanged_on_dpkg() {
        let tree = judged_tree(false, DEBIAN_PROGRAMS);
        let remove = "Remove the line, or use a key the installed configuration reads (`regolith-doctor keys` lists them).";
        assert_eq!(
            unknown_fixes(&tree),
            [
                ("wm.program.1".to_owned(), remove.to_owned()),
                ("wm.program.2".to_owned(), remove.to_owned()),
                ("wm.program.3".to_owned(), remove.to_owned()),
            ]
        );
    }

    #[test]
    fn edit_distance_and_types() {
        assert_eq!(levenshtein("wm.gaps.innner.size", "wm.gaps.inner.size"), 1);
        assert_eq!(levenshtein("abc", "acb"), 2);
        assert_eq!(levenshtein("", "ab"), 2);
        assert_eq!(type_of("\"#002b36\""), Some(Type::Colour));
        assert_eq!(type_of("5"), Some(Type::Integer));
        assert_eq!(type_of("yes"), Some(Type::Boolean));
        assert_eq!(type_of("Mod4"), None);
        assert!(Type::Colour.accepts("#11223344"));
        assert!(!Type::Colour.accepts("#1234"));
        assert!(Type::Boolean.accepts("TRUE"));
        assert!(!Type::Integer.accepts("10px"));
        assert!(Type::DconfBoolean.accepts("false"));
        assert!(!Type::DconfBoolean.accepts("yes"));
        assert!(!Type::DconfBoolean.accepts("True"));
        assert_eq!(
            Type::of_program("gnome.terminal.use-transparent-background"),
            Some(Type::DconfBoolean)
        );
        assert_eq!(
            Type::of_program("gnome.terminal.background-transparency-percent"),
            Some(Type::Integer)
        );
        assert_eq!(Type::of_program("gnome.terminal.font"), None);
    }

    #[test]
    fn a_value_glued_to_the_next_setting_splits_after_its_own_value() {
        let boolean = Type::DconfBoolean;
        assert_eq!(
            glued(boolean, "falseregolith.wallpaper.file: ~/a.png"),
            Some(5)
        );
        assert_eq!(glued(boolean, "truewm.x : 1"), Some(4));
        assert_eq!(glued(Type::Integer, "10gnome.terminal.font: Mono"), Some(2));
        for (kind, value) in [
            (boolean, "yes"),
            (boolean, "falsefoo: 1"),
            (boolean, "false1.x: 1"),
            (boolean, "falsea.b c: 1"),
            (boolean, "falsea.b"),
            (boolean, "nowm.x: 1"),
            (Type::Integer, "gnome.terminal.font: Mono"),
        ] {
            assert_eq!(glued(kind, value), None, "{value}");
        }
    }
}
