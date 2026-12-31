//! DISP-013, DISP-014 and DISP-016: the output words and workspace
//! assignments of the user's files, judged per session.
//!
//! The lines read are those of home files (the user partials of the
//! common, i3 and sway folders, and a user root configuration), once for
//! each session that loads the file, with that session's variables
//! replaced, read the way CFG-009 reads them ([`super::workspaces`]):
//!
//! - top-level `workspace <T> output <words…>` lines;
//! - each command of a `bindsym` or `bindcode` binding, modes included,
//!   the command list split as CFG-009 splits it;
//! - in sway only, top-level `move …` and `focus output …` lines.
//!
//! The commands read are `move [window|container] [to] output <words>`,
//! `move workspace to output <words>` and `focus output <words>`. `exec`
//! bodies, `for_window` and `assign` lines, `bar { }` blocks and `gaps`
//! lines are never read. The words `left`, `right`, `up`, `down`, `next`,
//! `prev`, `current` and `*` name no output; `primary` and `nonprimary`
//! are DISP-014's.
//!
//! DISP-013 and DISP-014 say nothing about a line that DISP-003 reports
//! for the same session in the same run.

use doctor_core::fix::Proposal;
use doctor_core::wm::bind::BindKind;
use doctor_core::wm::lines::first_word;
use doctor_core::wm::{Config, Wm};
use doctor_core::{CheckError, Context, Evidence, FixClass, RootFs, Session, Severity};

use super::is_home;
use super::workspaces::{
    SWAY_BINARY, after_criteria, commands, i3_quoted, output_target, sway_words,
};
use crate::desktop::{Desktop, at, finding};
use crate::display::{ForeignOutputNames, PrimaryOutputWords, RepeatedAssignments};

/// The kernel's connector type names (libdrm's list), which sway's output
/// names are made of: `<type>-<N>`.
const DRM_TYPES: [&str; 21] = [
    "Unknown",
    "VGA",
    "DVI-I",
    "DVI-D",
    "DVI-A",
    "Composite",
    "SVIDEO",
    "LVDS",
    "Component",
    "DIN",
    "DP",
    "HDMI-A",
    "HDMI-B",
    "TV",
    "eDP",
    "Virtual",
    "DSI",
    "DPI",
    "Writeback",
    "SPI",
    "USB",
];

/// The X modesetting driver's connector type names; a type past the end of
/// its list is named `Unknown<t>`.
const MODESETTING_TYPES: [&str; 18] = [
    "None",
    "VGA",
    "DVI-I",
    "DVI-D",
    "DVI-A",
    "Composite",
    "SVIDEO",
    "LVDS",
    "CTV",
    "DIN",
    "DP",
    "HDMI",
    "HDMI-B",
    "TV",
    "eDP",
    "Virtual",
    "DSI",
    "DPI",
];

/// The types the X intel driver glues to their number (`HDMI1`).
const INTEL_TYPES: [&str; 9] = [
    "VGA", "LVDS", "DVI", "HDMI", "DP", "eDP", "TV", "DSI", "VIRTUAL",
];

/// The types amdgpu names apart from modesetting, at any index.
const AMDGPU_TYPES: [&str; 3] = ["DisplayPort", "HDMI-A", "HDMI-B"];

/// The types of the ati/radeon driver.
const RADEON_TYPES: [&str; 4] = ["DisplayPort", "HDMI", "DVI", "VGA"];

/// The types of the proprietary NVIDIA driver.
const NVIDIA_TYPES: [&str; 7] = ["DP", "HDMI", "DVI-D", "DVI-I", "VGA", "eDP", "LVDS"];

/// The panels amdgpu and radeon name without a number.
const BARE_PANELS: [&str; 2] = ["eDP", "LVDS"];

/// Words in output position that name no output.
const NOT_NAMES: [&str; 8] = [
    "left", "right", "up", "down", "next", "prev", "current", "*",
];

/// The kernel's DRM devices: `card<k>-<connector>` entries.
const DRM: &str = "/sys/class/drm";

/// What a sway build that knows the `primary` output keyword holds.
const PRIMARY_MARKER: &[u8] = b"Expected 'output <name> primary on|off'";

/// An X driver's naming scheme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scheme {
    Modesetting,
    Amdgpu,
    Radeon,
    Intel,
    Nvidia,
}

impl Scheme {
    fn word(self) -> &'static str {
        match self {
            Scheme::Modesetting => "modesetting",
            Scheme::Amdgpu => "amdgpu",
            Scheme::Radeon => "radeon",
            Scheme::Intel => "intel",
            Scheme::Nvidia => "nvidia",
        }
    }
}

/// The screen tags of the X server's log, with their drivers.
const TAGS: [(&str, Scheme); 5] = [
    ("modeset", Scheme::Modesetting),
    ("AMDGPU", Scheme::Amdgpu),
    ("RADEON", Scheme::Radeon),
    ("intel", Scheme::Intel),
    ("NVIDIA", Scheme::Nvidia),
];

/// A decimal index without leading zeros.
fn index(text: &str) -> Option<u64> {
    let ok = !text.is_empty()
        && text.bytes().all(|b| b.is_ascii_digit())
        && (text == "0" || !text.starts_with('0'));
    ok.then(|| text.parse().ok()).flatten()
}

/// The text after `<kind>-` at the start of `word`, the type compared
/// without case.
fn after_type<'a>(word: &'a str, kind: &str) -> Option<&'a str> {
    let head = word.get(..kind.len())?;
    if !head.eq_ignore_ascii_case(kind) {
        return None;
    }
    word[kind.len()..].strip_prefix('-')
}

/// `<n>` (at least `first`) and then any port-path groups, `-<m>`, and
/// `.<m>` too when `dots`.
fn indexed(rest: &str, first: u64, dots: bool) -> bool {
    let mut parts = rest.split(|c| c == '-' || (dots && c == '.'));
    parts.next().and_then(index).is_some_and(|n| n >= first)
        && parts.all(|part| index(part).is_some())
}

/// Whether a word has the shape of sway's output names: a connector type
/// of [`DRM_TYPES`], a dash, and a number from 1 without leading zeros.
pub(super) fn sway_shaped(word: &str) -> bool {
    DRM_TYPES.iter().any(|kind| {
        after_type(word, kind)
            .and_then(index)
            .is_some_and(|n| n >= 1)
    })
}

/// The X driver whose naming a word follows, first match in this order:
/// intel's glued names, amdgpu's own, modesetting's, radeon's, NVIDIA's.
/// Only words that fail [`sway_shaped`] are asked.
pub(super) fn x_scheme(word: &str) -> Option<Scheme> {
    let glued = INTEL_TYPES.iter().any(|kind| {
        word.get(..kind.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(kind))
            && word[kind.len()..].starts_with(|c: char| c.is_ascii_digit())
            && indexed(&word[kind.len()..], 1, false)
    });
    if glued {
        return Some(Scheme::Intel);
    }
    let dashed = |kinds: &[&str], first: u64, dots: bool| {
        kinds
            .iter()
            .any(|kind| after_type(word, kind).is_some_and(|rest| indexed(rest, first, dots)))
    };
    if dashed(&AMDGPU_TYPES, 0, false) || BARE_PANELS.iter().any(|p| word.eq_ignore_ascii_case(p)) {
        return Some(Scheme::Amdgpu);
    }
    let unknown = word
        .get(..7)
        .is_some_and(|head| head.eq_ignore_ascii_case("Unknown"))
        && word[7..]
            .split_once('-')
            .is_some_and(|(kind, rest)| index(kind).is_some() && indexed(rest, 1, false));
    if unknown || dashed(&MODESETTING_TYPES, 1, false) {
        return Some(Scheme::Modesetting);
    }
    if dashed(&RADEON_TYPES, 0, false) {
        return Some(Scheme::Radeon);
    }
    if dashed(&NVIDIA_TYPES, 0, true) {
        return Some(Scheme::Nvidia);
    }
    None
}

/// The driver of a log line's screen tag (`modeset(0)`, `AMDGPU(G1)`), the
/// earliest in the line.
pub(crate) fn screen_tag(line: &str) -> Option<Scheme> {
    let mut best: Option<(usize, Scheme)> = None;
    for (tag, scheme) in TAGS {
        for (at, _) in line.match_indices(tag) {
            let alone = line[..at]
                .chars()
                .next_back()
                .is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_');
            let screen = line[at + tag.len()..]
                .strip_prefix('(')
                .map(|inner| inner.strip_prefix('G').unwrap_or(inner))
                .is_some_and(|inner| {
                    let digits = inner.bytes().take_while(u8::is_ascii_digit).count();
                    digits > 0 && inner[digits..].starts_with(')')
                });
            if alone && screen {
                if best.is_none_or(|(b, _)| at < b) {
                    best = Some((at, scheme));
                }
                break;
            }
        }
    }
    best.map(|(_, scheme)| scheme)
}

/// The output a log line records: `Output <name> connected`, `…
/// disconnected`, `… has no monitor section`, `… using monitor section …`
/// or `EDID for output <name>`.
pub(super) fn output_record(line: &str) -> Option<&str> {
    if let Some(at) = line.find("EDID for output ") {
        return line[at + 16..].split_whitespace().next();
    }
    let mut search = line;
    while let Some(at) = search.find("Output ") {
        let rest = &search[at + 7..];
        let end = rest.find([' ', '\t']).unwrap_or(rest.len());
        let (name, after) = rest.split_at(end);
        let record = [
            " connected",
            " disconnected",
            " has no monitor section",
            " using monitor section",
        ]
        .iter()
        .any(|p| {
            after
                .strip_prefix(p)
                .is_some_and(|tail| !tail.starts_with(|c: char| c.is_ascii_alphanumeric()))
        });
        if !name.is_empty() && record {
            return Some(name);
        }
        search = rest;
    }
    None
}

/// What the newest X server log says.
struct XLog {
    path: String,
    /// The driver of the earliest line with a screen tag, with that line.
    driver: Option<(Scheme, u32)>,
    /// The output names its output lines record, in order, each once.
    names: Vec<String>,
}

impl XLog {
    /// The newest log, as the GL check finds it; `None` when there is none
    /// or it cannot be read.
    fn read(fs: &RootFs, home: Option<&str>) -> Option<XLog> {
        let path = crate::session::newest_log(fs, home)?;
        let bytes = fs.read(&path).ok().flatten()?;
        let text = String::from_utf8_lossy(&bytes);
        let mut log = XLog {
            path,
            driver: None,
            names: Vec::new(),
        };
        for (number, line) in (1u32..).zip(text.lines()) {
            if log.driver.is_none() {
                log.driver = screen_tag(line).map(|scheme| (scheme, number));
            }
            if let Some(name) = output_record(line) {
                if !log.names.iter().any(|n| n == name) {
                    log.names.push(name.to_owned());
                }
            }
        }
        Some(log)
    }

    fn lists(&self, word: &str) -> bool {
        self.names.iter().any(|n| n.eq_ignore_ascii_case(word))
    }
}

/// sway's outputs as the kernel lists them: each `card<k>-<name>` entry of
/// `/sys/class/drm`, without its `card<k>-`.
fn connectors(fs: &RootFs) -> Vec<String> {
    connector_entries(fs)
        .into_iter()
        .map(|(_, name)| name)
        .collect()
}

/// The `card<k>-<name>` entries of `/sys/class/drm`, each as its path and
/// the connector name without `card<k>-`.
pub(crate) fn connector_entries(fs: &RootFs) -> Vec<(String, String)> {
    fs.read_dir(DRM)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|entry| {
            let rest = entry.strip_prefix("card")?;
            let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
            let name = rest[digits..].strip_prefix('-')?;
            (digits > 0 && !name.is_empty()).then(|| (format!("{DRM}/{entry}"), name.to_owned()))
        })
        .collect()
}

/// i3's reading of the words of a directive or command: double-quoted
/// strings, or the text up to a blank, tab, `]`, `,` or `;`.
fn i3_words(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    loop {
        rest = rest.trim_start_matches([' ', '\t', ']', ',', ';']);
        if rest.is_empty() {
            break;
        }
        if rest.starts_with('"') {
            let Some((word, after)) = i3_quoted(rest) else {
                break;
            };
            out.push(word);
            rest = after;
        } else {
            let end = rest.find([' ', '\t', ']', ',', ';']).unwrap_or(rest.len());
            out.push(rest[..end].to_owned());
            rest = &rest[end..];
        }
    }
    out
}

/// A `workspace <T> output <words…>` line: T as CFG-009 reads it, and the
/// output words. `None` for any other `workspace` line.
pub(super) fn assignment(text: &str, wm: Wm) -> Option<(String, Vec<String>)> {
    let target = output_target(text, wm)?;
    let rest = first_word(text).1;
    let words = match wm {
        Wm::I3 => {
            let after = if rest.starts_with('"') {
                i3_quoted(rest)?.1
            } else {
                let end = rest.find([' ', '\t', ']', ',', ';']).unwrap_or(rest.len());
                &rest[end..]
            };
            i3_words(first_word(after).1)
        }
        Wm::Sway => {
            let words = sway_words(rest);
            let at = words
                .iter()
                .position(|w| w.eq_ignore_ascii_case("output"))?;
            words[at + 1..].to_vec()
        }
    };
    Some((target.text, words))
}

/// The output words of one command, when it is `move [window|container]
/// [to] output …`, `move workspace to output …` or `focus output …`.
pub(super) fn command_outputs(command: &str, wm: Wm) -> Option<Vec<String>> {
    let command = after_criteria(command, wm)?;
    let words = match wm {
        Wm::I3 => i3_words(command),
        Wm::Sway => sway_words(command),
    };
    let is = |at: usize, word: &str| words.get(at).is_some_and(|w| w.eq_ignore_ascii_case(word));
    let start = if is(0, "focus") && is(1, "output") {
        2
    } else if is(0, "move") && is(1, "workspace") {
        if !(is(2, "to") && is(3, "output")) {
            return None;
        }
        4
    } else if is(0, "move") {
        let mut at = 1;
        if is(at, "window") || is(at, "container") {
            at += 1;
        }
        if is(at, "to") {
            at += 1;
        }
        if !is(at, "output") {
            return None;
        }
        at + 1
    } else {
        return None;
    };
    Some(words[start..].to_vec())
}

/// A line of a home file that holds output words.
pub(crate) struct OutputLine {
    /// The file's path.
    pub(crate) path: String,
    /// The line's number in it.
    pub(crate) number: u32,
    /// The output words, in order.
    pub(crate) words: Vec<String>,
}

impl OutputLine {
    pub(crate) fn here(&self) -> String {
        format!("{}:{}", self.path, self.number)
    }

    /// The words that may name an output: not a direction, position or
    /// wildcard, and not `primary` or `nonprimary`. Each once, in order.
    pub(crate) fn names(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for word in &self.words {
            let special = NOT_NAMES
                .iter()
                .chain(&["primary", "nonprimary"])
                .any(|n| word.eq_ignore_ascii_case(n));
            if !special && !word.is_empty() && !out.contains(&word.as_str()) {
                out.push(word);
            }
        }
        out
    }

    fn has(&self, word: &str) -> bool {
        self.words.iter().any(|w| w.eq_ignore_ascii_case(word))
    }

    /// The line as evidence, its note the kind.
    pub(crate) fn evidence(&self, kind: &str) -> Evidence {
        at(&self.path, Some(self.number), kind)
    }
}

/// The `output` lines inside the `bar { }` blocks of the session's home
/// files, in reading order, each with its words read as the session reads
/// a directive's words (a bar may hold several `output` lines).
pub(crate) fn bar_output_lines(config: &Config) -> Vec<OutputLine> {
    let wm = Wm::of(config.session);
    config
        .statements
        .iter()
        .filter(|s| s.in_block && !s.opens && s.keyword == "output")
        .filter(|s| is_home(config, &config.files[s.file]))
        .filter(|s| {
            s.block_header
                .and_then(|header| config.statements.get(header))
                .is_some_and(|header| header.keyword == "bar")
        })
        .map(|s| {
            let rest = first_word(&s.text).1;
            let words = match wm {
                Wm::I3 => i3_words(rest),
                Wm::Sway => sway_words(rest),
            };
            let origin = config.origin(s.file, s.line);
            OutputLine {
                path: origin.path,
                number: origin.line,
                words,
            }
        })
        .collect()
}

/// The lines of the session's home files that hold output words, in
/// reading order.
pub(crate) fn output_lines(config: &Config) -> Vec<OutputLine> {
    let wm = Wm::of(config.session);
    let mut found: Vec<(usize, usize, Vec<String>)> = Vec::new();
    for statement in &config.statements {
        let file = &config.files[statement.file];
        if !is_home(config, file) || statement.in_block || statement.opens {
            continue;
        }
        let words = match (statement.keyword.as_str(), wm) {
            ("workspace", _) => assignment(&statement.text, wm).map(|(_, words)| words),
            ("move" | "focus", Wm::Sway) => command_outputs(&statement.text, wm),
            _ => None,
        };
        if let Some(words) = words.filter(|w| !w.is_empty()) {
            found.push((statement.file, statement.line, words));
        }
    }
    for binding in &config.bindings {
        let file = &config.files[binding.file];
        if !matches!(binding.kind, BindKind::Bindsym | BindKind::Bindcode) || !is_home(config, file)
        {
            continue;
        }
        let words: Vec<String> = commands(&binding.command, wm)
            .into_iter()
            .filter_map(|command| command_outputs(command, wm))
            .flatten()
            .collect();
        if !words.is_empty() {
            found.push((binding.file, binding.line, words));
        }
    }
    found.sort_by_key(|(file, line, _)| (*file, *line));
    found
        .into_iter()
        .map(|(file, line, words)| {
            let origin = config.origin(file, line);
            OutputLine {
                path: origin.path,
                number: origin.line,
                words,
            }
        })
        .collect()
}

/// The lines DISP-003 reports in this run, read once.
struct Reported<'a> {
    cx: &'a Context,
    lines: Option<Vec<(Session, String, u32)>>,
}

impl<'a> Reported<'a> {
    fn new(cx: &'a Context) -> Self {
        Reported { cx, lines: None }
    }

    /// Whether DISP-003 reports the line in the session. A DISP-003 that
    /// cannot run reports nothing.
    fn has(&mut self, session: Session, line: &OutputLine) -> bool {
        let lines = self.lines.get_or_insert_with(|| {
            crate::live::workspace_output_lines(self.cx).unwrap_or_default()
        });
        lines
            .iter()
            .any(|(s, path, number)| *s == session && *path == line.path && *number == line.number)
    }
}

/// Words for a message: each in backticks, joined with commas.
fn quoted(words: &[&str]) -> String {
    words
        .iter()
        .map(|w| format!("`{w}`"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The advice of DISP-013, from the project documentation.
const TWO_LINES: &str = "Keep two lines, one in each session's own folder: the X session's name of the port in ~/.config/regolith3/i3/config.d, sway's name of the same port in ~/.config/regolith3/sway/config.d.";

/// DISP-013.
/// Which sessions' naming schemes produce an output name, by its shape
/// alone, as DISP-013 places words: sway's when it is [`sway_shaped`];
/// the X session's when a word failing that test has an X driver's shape
/// ([`x_scheme`]), or, for a sway-shaped word, when the modesetting
/// driver (X's default) names a connector that way too (`eDP-1`, `DP-1`,
/// but not `HDMI-A-1`). Returns `(sway, x11)`.
pub(crate) fn produced_by(word: &str) -> (bool, bool) {
    let sway = sway_shaped(word);
    let x11 = if sway {
        MODESETTING_TYPES
            .iter()
            .any(|kind| after_type(word, kind).is_some_and(|rest| indexed(rest, 1, false)))
    } else {
        x_scheme(word).is_some()
    };
    (sway, x11)
}

pub(crate) fn foreign_names(desktop: &mut Desktop<'_>) -> Result<Vec<Proposal>, CheckError> {
    let sessions: Vec<Session> = [Session::I3, Session::Sway]
        .into_iter()
        .filter(|s| desktop.installed(*s))
        .collect();
    let cx = desktop.cx;
    let mut log: Option<Option<XLog>> = None;
    let mut reported = Reported::new(cx);
    let mut out = Vec::new();
    for session in sessions {
        let config = desktop.wm_config(session);
        if config.root.is_none() {
            continue;
        }
        let lines = output_lines(&config);
        if lines.is_empty() {
            continue;
        }
        // A word naming one of the session's own areas (an X11 area of i3,
        // a split part of sway) is the user's own name, never judged.
        let areas =
            crate::display::split::own_area_names(&cx.fs, desktop.home(), &config, session)?;
        let own = |word: &&str| areas.iter().any(|area| area.eq_ignore_ascii_case(word));
        let log = log
            .get_or_insert_with(|| XLog::read(&cx.fs, desktop.home()))
            .as_ref();
        match session {
            Session::Sway => {
                let drm = connectors(&cx.fs);
                for line in &lines {
                    let names: Vec<&str> = line.names().into_iter().filter(|w| !own(w)).collect();
                    let foreign: Vec<(&str, Scheme)> = names
                        .iter()
                        .filter(|w| !sway_shaped(w))
                        .filter_map(|w| x_scheme(w).map(|s| (*w, s)))
                        .collect();
                    let absent: Vec<&str> = names
                        .iter()
                        .copied()
                        .filter(|w| {
                            !drm.is_empty()
                                && sway_shaped(w)
                                && !drm.iter().any(|c| c.eq_ignore_ascii_case(w))
                        })
                        .collect();
                    if (foreign.is_empty() && absent.is_empty()) || reported.has(session, line) {
                        continue;
                    }
                    out.push(if foreign.is_empty() {
                        no_connector(line, &absent, &drm)
                    } else {
                        x11_name(line, &foreign, log)
                    });
                }
            }
            _ => {
                // Without the X server's own names there is nothing to
                // compare with: the i3 session is not judged.
                let Some(log) = log.filter(|l| !l.names.is_empty()) else {
                    continue;
                };
                for line in &lines {
                    let missing: Vec<&str> = line
                        .names()
                        .into_iter()
                        .filter(|w| !own(w) && sway_shaped(w) && !log.lists(w))
                        .collect();
                    if missing.is_empty() || reported.has(session, line) {
                        continue;
                    }
                    out.push(wayland_name(line, &missing, log));
                }
            }
        }
    }
    Ok(out.into_iter().map(Proposal::manual).collect())
}

fn x11_name(
    line: &OutputLine,
    foreign: &[(&str, Scheme)],
    log: Option<&XLog>,
) -> doctor_core::Finding {
    let words: Vec<&str> = foreign.iter().map(|(w, _)| *w).collect();
    let mut evidence = vec![line.evidence("x11-name")];
    let (scheme, why) = match log.and_then(|l| l.driver.map(|d| (l, d))) {
        Some((log, (scheme, number))) => {
            evidence.push(at(
                &log.path,
                Some(number),
                "the first screen tag of the X server's log",
            ));
            (
                scheme,
                format!(
                    "the X server's log names the driver at {}:{number}",
                    log.path
                ),
            )
        }
        None => (foreign[0].1, "the shape of the name decides".to_owned()),
    };
    let (subject, verb) = if words.len() == 1 {
        ("an output name", "is")
    } else {
        ("output names", "are")
    };
    let message = format!(
        "{}: {} {verb} {subject} of the X session, in the {} naming scheme ({why}), which sway never uses: sway names each output after its kernel connector (`HDMI-A-1`, `DP-1`), so in the sway session the line names no output, the workspace opens elsewhere and a move or focus does nothing (x11-name)",
        line.here(),
        quoted(&words),
        scheme.word()
    );
    finding(
        ForeignOutputNames::ID,
        Severity::Warning,
        FixClass::ReportOnly,
        &[Session::Sway],
        message,
        evidence,
        TWO_LINES,
    )
}

fn no_connector(line: &OutputLine, absent: &[&str], drm: &[String]) -> doctor_core::Finding {
    let message = format!(
        "{}: {} {} sway's naming, but the machine has no such connector ({DRM} lists {}), so sway never has that output (no-connector)",
        line.here(),
        quoted(absent),
        if absent.len() == 1 {
            "follows"
        } else {
            "follow"
        },
        drm.join(", ")
    );
    finding(
        ForeignOutputNames::ID,
        Severity::Warning,
        FixClass::ReportOnly,
        &[Session::Sway],
        message,
        vec![
            line.evidence("no-connector"),
            at(DRM, None, format!("connectors: {}", drm.join(", "))),
        ],
        "Name a connector the machine has, as /sys/class/drm lists it, in the sway session's own folder (~/.config/regolith3/sway/config.d).",
    )
}

fn wayland_name(line: &OutputLine, missing: &[&str], log: &XLog) -> doctor_core::Finding {
    let message = format!(
        "{}: {} {} sway's name for a kernel connector, and the X server's log {} records no such output (it records {}), so in the i3 session the line names no output, the workspace opens elsewhere and a move or focus does nothing (wayland-name)",
        line.here(),
        quoted(missing),
        if missing.len() == 1 { "is" } else { "are" },
        log.path,
        log.names.join(", ")
    );
    finding(
        ForeignOutputNames::ID,
        Severity::Warning,
        FixClass::ReportOnly,
        &[Session::I3],
        message,
        vec![
            line.evidence("wayland-name"),
            at(
                &log.path,
                None,
                format!("outputs: {}", log.names.join(", ")),
            ),
        ],
        TWO_LINES,
    )
}

/// The lines of the session's configuration that make an output primary,
/// `output <name-or-identifier> primary on`: whether one names an output,
/// and the `output * primary on` lines, which sway rejects.
fn primary_lines(config: &Config) -> (bool, Vec<(usize, usize)>) {
    let mut named = false;
    let mut wildcards = Vec::new();
    for statement in &config.statements {
        if statement.keyword != "output" || statement.in_block || statement.opens {
            continue;
        }
        let words = sway_words(&statement.text);
        let primary_on = words.get(2..).is_some_and(|rest| {
            rest.windows(2).any(|pair| {
                pair[0].eq_ignore_ascii_case("primary") && pair[1].eq_ignore_ascii_case("on")
            })
        });
        if !primary_on {
            continue;
        }
        if words[1] == "*" {
            wildcards.push((statement.file, statement.line));
        } else {
            named = true;
        }
    }
    (named, wildcards)
}

/// DISP-014.
pub(crate) fn primary_words(desktop: &mut Desktop<'_>) -> Result<Vec<Proposal>, CheckError> {
    if !desktop.installed(Session::Sway) {
        return Ok(Vec::new());
    }
    let cx = desktop.cx;
    let config = desktop.wm_config(Session::Sway);
    if config.root.is_none() {
        return Ok(Vec::new());
    }
    let lines: Vec<OutputLine> = output_lines(&config)
        .into_iter()
        .filter(|l| l.has("primary") || l.has("nonprimary"))
        .collect();
    if lines.is_empty() {
        return Ok(Vec::new());
    }
    let Some([marker]) =
        crate::session::input_methods::markers(&cx.fs, SWAY_BINARY, [PRIMARY_MARKER])?
    else {
        return Ok(Vec::new());
    };
    let (named, wildcards) = primary_lines(&config);
    let mut reported = Reported::new(cx);
    let mut out = Vec::new();
    for line in &lines {
        let kind = if !marker {
            "no-primary"
        } else if line.has("primary") && !named {
            "primary-unset"
        } else {
            continue;
        };
        if reported.has(Session::Sway, line) {
            continue;
        }
        let mut evidence = vec![line.evidence(kind)];
        let message = if marker {
            evidence.push(at(
                SWAY_BINARY,
                None,
                "holds the marker of the `primary` output keyword (Expected 'output <name> primary on|off')",
            ));
            for (file, number) in &wildcards {
                let origin = config.origin(*file, *number);
                evidence.push(at(
                    &origin.path,
                    Some(origin.line),
                    "`output * primary on`, which sway rejects",
                ));
            }
            format!(
                "{}: `primary` names no output: no line of sway's configuration marks an output primary (`output <name> primary on`; an `output * primary on` line is rejected), so the word resolves to nothing and the line falls back to its other outputs, or a move or focus does nothing (primary-unset)",
                line.here()
            )
        } else {
            evidence.push(at(
                SWAY_BINARY,
                None,
                "lacks the marker of the `primary` output keyword (Expected 'output <name> primary on|off')",
            ));
            let words: Vec<&str> = ["primary", "nonprimary"]
                .into_iter()
                .filter(|w| line.has(w))
                .collect();
            format!(
                "{}: the installed sway has no `primary` output keyword, so {} {} to nothing: a workspace line drops to its remaining outputs, or to wherever sway puts the workspace, and a move or focus does nothing (no-primary)",
                line.here(),
                quoted(&words),
                if words.len() == 1 {
                    "resolves"
                } else {
                    "resolve"
                }
            )
        };
        out.push(Proposal::manual(finding(
            PrimaryOutputWords::ID,
            Severity::Warning,
            FixClass::ReportOnly,
            &[Session::Sway],
            message,
            evidence,
            if marker {
                "Mark one output primary with an `output <name> primary on` line in the sway session's folder, or name the output itself."
            } else {
                "Name the output itself in the sway session's folder (~/.config/regolith3/sway/config.d)."
            },
        )));
    }
    Ok(out)
}

/// DISP-016.
pub(crate) fn repeated_assignments(desktop: &mut Desktop<'_>) -> Result<Vec<Proposal>, CheckError> {
    let mut out = Vec::new();
    for session in [Session::I3, Session::Sway] {
        if !desktop.installed(session) {
            continue;
        }
        let config = desktop.wm_config(session);
        if config.root.is_none() {
            continue;
        }
        let wm = Wm::of(session);
        let assignments: Vec<(usize, usize, String)> = config
            .statements
            .iter()
            .filter(|s| s.keyword == "workspace" && !s.in_block && !s.opens)
            .filter_map(|s| assignment(&s.text, wm).map(|(name, _)| (s.file, s.line, name)))
            .collect();
        for (later, (file, line, name)) in assignments.iter().enumerate() {
            if !is_home(&config, &config.files[*file]) {
                continue;
            }
            let earlier = &assignments[..later];
            let (kind, (first_file, first_line, first_name)) =
                match earlier.iter().find(|(_, _, n)| n == name) {
                    Some(first) => (
                        match wm {
                            Wm::I3 => "ignored",
                            Wm::Sway => "fallback",
                        },
                        first,
                    ),
                    None => match earlier
                        .iter()
                        .find(|(_, _, n)| n.eq_ignore_ascii_case(name))
                    {
                        Some(first) => ("case", first),
                        None => continue,
                    },
                };
            let here = config.origin(*file, *line);
            let there = config.origin(*first_file, *first_line);
            let at_here = format!("{}:{}", here.path, here.line);
            let at_there = format!("{}:{}", there.path, there.line);
            let (message, fix) = match kind {
                "ignored" => (
                    format!(
                        "{at_here}: workspace `{name}` already has an assignment line at {at_there}; i3 keeps the first assignment line of a workspace and drops this whole line (ignored)"
                    ),
                    "Put every output for the workspace on its first assignment line (i3 tries them in order), and remove the later line.",
                ),
                "fallback" => (
                    format!(
                        "{at_here}: workspace `{name}` already has an assignment line at {at_there}; sway adds this line's outputs after the earlier ones, so they are tried only when those are missing (fallback)"
                    ),
                    "Nothing to do when the outputs are meant as fallbacks; otherwise keep one line with the outputs in the order wanted.",
                ),
                _ => match wm {
                    Wm::I3 => (
                        format!(
                            "{at_here}: workspace `{name}` differs only in letter case from `{first_name}` at {at_there}; i3 compares assignment names without case and drops this line as a repeat, while it opens workspaces by their exact name, so a workspace named `{name}` keeps no assignment (case)"
                        ),
                        "Spell the workspace name the same way on every line, and keep one assignment line for it.",
                    ),
                    Wm::Sway => (
                        format!(
                            "{at_here}: workspace `{name}` differs only in letter case from `{first_name}` at {at_there}; sway compares names byte for byte, so the two lines assign outputs to two different workspaces (case)"
                        ),
                        "Spell the workspace name the same way on every line, unless two workspaces are meant.",
                    ),
                },
            };
            out.push(Proposal::manual(finding(
                RepeatedAssignments::ID,
                if kind == "fallback" {
                    Severity::Info
                } else {
                    Severity::Warning
                },
                FixClass::ReportOnly,
                &[session],
                message,
                vec![
                    at(&here.path, Some(here.line), kind),
                    at(&there.path, Some(there.line), "the earlier assignment line"),
                ],
                fix,
            )));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kernel_connector_names_use_positive_decimal_indices() {
        for word in DRM_TYPES.iter().map(|t| format!("{t}-1")) {
            assert!(sway_shaped(&word), "{word}");
        }
        assert!(sway_shaped("HDMI-A-12"));
        for word in [
            "HDMI-1",
            "eDP-0",
            "DP-01",
            "DP-7-5",
            "DP-7.5",
            "HDMI13",
            "eDP",
            "DisplayPort-14",
            "DPP-19",
            "HDMI-A-019",
            "DP-",
        ] {
            assert!(!sway_shaped(word), "{word}");
        }
    }

    #[test]
    fn driver_shapes_choose_a_scheme_in_priority_order() {
        let cases = [
            ("HDMI13", Some(Scheme::Intel)),
            ("eDP1", Some(Scheme::Intel)),
            ("DP1-2", Some(Scheme::Intel)),
            ("DisplayPort-14", Some(Scheme::Amdgpu)),
            ("DisplayPort-9-2", Some(Scheme::Amdgpu)),
            ("HDMI-B-0", Some(Scheme::Amdgpu)),
            ("HDMI-A-1-0", Some(Scheme::Amdgpu)),
            ("eDP", Some(Scheme::Amdgpu)),
            ("LVDS", Some(Scheme::Amdgpu)),
            ("HDMI-1", Some(Scheme::Modesetting)),
            ("DP-7-5", Some(Scheme::Modesetting)),
            ("DP-1-2-8", Some(Scheme::Modesetting)),
            ("Unknown16-4", Some(Scheme::Modesetting)),
            ("VGA-0", Some(Scheme::Radeon)),
            ("DVI-14", Some(Scheme::Radeon)),
            ("DVI-1", Some(Scheme::Radeon)),
            ("eDP-0", Some(Scheme::Nvidia)),
            ("DP-7.5", Some(Scheme::Nvidia)),
            ("DVI-I-0", Some(Scheme::Nvidia)),
            ("DPP-19", None),
            ("HDMI-A-019", None),
            ("Editing Bay 16", None),
            ("HEADLESS-18", None),
        ];
        for (word, scheme) in cases {
            assert_eq!(x_scheme(word), scheme, "{word}");
        }
    }

    #[test]
    fn xorg_log_parsing_recognizes_driver_tags_and_connector_records() {
        assert_eq!(
            screen_tag("[  17.392] (II) modeset(4): Output HDMI-1 connected"),
            Some(Scheme::Modesetting)
        );
        assert_eq!(
            screen_tag("[2026-03-19 08:47:15] (II) AMDGPU(G1): Output HDMI-A-1 connected"),
            Some(Scheme::Amdgpu)
        );
        assert_eq!(
            screen_tag("(II) NVIDIA(GPU-4): detected a second display"),
            None
        );
        assert_eq!(screen_tag("(II) FBDEV(1): initialized framebuffer"), None);
        assert_eq!(screen_tag("(II) LoadModule: modesetting"), None);
        assert_eq!(
            screen_tag("(II) sampleintel(6): RADEON(2): using KMS"),
            Some(Scheme::Radeon)
        );
        assert_eq!(
            screen_tag("(II) modeset(2): intel(5): secondary screen tag"),
            Some(Scheme::Modesetting)
        );
        for (line, name) in [
            ("(II) modeset(4): Output DP-2 connected", Some("DP-2")),
            ("(II) modeset(4): Output DP-3 disconnected", Some("DP-3")),
            (
                "(II) modeset(4): Output DP-4 has no monitor section",
                Some("DP-4"),
            ),
            (
                "(II) modeset(4): Output DP-5 using monitor section DeskPanel",
                Some("DP-5"),
            ),
            ("(II) modeset(4): EDID for output DP-6", Some("DP-6")),
            (
                "(II) modeset(2): Output DP-22 connectedness; Output DP-23 connected",
                Some("DP-23"),
            ),
            ("(II) NVIDIA(0): Setting mode \"DP-1: 1920x1080\"", None),
            ("(II) NVIDIA(0): (DFP-19): connected", None),
        ] {
            assert_eq!(output_record(line), name, "{line}");
        }
    }

    #[test]
    fn parsed_output_arguments_follow_each_window_managers_grammar() {
        let words = |list: &str, wm| {
            commands(list, wm)
                .into_iter()
                .filter_map(|c| command_outputs(c, wm))
                .flatten()
                .collect::<Vec<_>>()
        };
        assert_eq!(
            words(
                "move workspace to output HDMI-17, focus output DP-7-5",
                Wm::Sway
            ),
            ["HDMI-17", "DP-7-5"]
        );
        assert_eq!(
            words("move window to output HDMI13; focus output DP12", Wm::I3),
            ["HDMI13", "DP12"]
        );
        assert_eq!(words("move output DP-7.5", Wm::Sway), ["DP-7.5"]);
        assert_eq!(words("move container to output \"A B\"", Wm::I3), ["A B"]);
        assert_eq!(
            command_outputs("focus output DP14 \"unfinished", Wm::I3),
            Some(vec!["DP14".to_owned()])
        );
        assert!(words("exec swaymsg focus output HDMI-17", Wm::Sway).is_empty());
        assert!(words("move workspace output HDMI-31", Wm::Sway).is_empty());
        assert!(words("move container to workspace 19", Wm::I3).is_empty());
        assert_eq!(
            assignment(
                "workspace \"16: Audio Review\" output HDMI-1 \"DP-2\"",
                Wm::I3
            ),
            Some((
                "16: Audio Review".to_owned(),
                vec!["HDMI-1".to_owned(), "DP-2".to_owned()]
            ))
        );
        assert_eq!(
            assignment("workspace Dispatch output \"HDMI-1\" DP-2", Wm::Sway),
            Some((
                "Dispatch".to_owned(),
                vec!["HDMI-1".to_owned(), "DP-2".to_owned()]
            ))
        );
        assert_eq!(assignment("workspace 7 gaps inner 29", Wm::Sway), None);
        assert_eq!(assignment("workspace 7 gaps inner 29", Wm::I3), None);
    }

    mod check {
        use doctor_core::testutil::TempTree;
        use doctor_core::{Check, Context, RootFs};

        use super::super::super::workspaces::SWAY_BINARY;
        use crate::display::{ForeignOutputNames, PrimaryOutputWords, RepeatedAssignments};

        const HOME: &str = "/home/user";
        const COMMON: &str = "/home/user/.config/regolith3/common-wm/config.d/57_docking";
        const SWAY: &str = "/home/user/.config/regolith3/sway/config.d/57_docking";

        fn tree() -> TempTree {
            let t = TempTree::new();
            let status: String = ["regolith-session-flashback", "regolith-session-sway"]
                .iter()
                .map(|p| {
                    format!(
                        "Package: {p}\nStatus: install ok installed\nArchitecture: all\nVersion: 1\n\n"
                    )
                })
                .collect();
            t.file("/var/lib/dpkg/status", status)
                .file(
                    "/usr/share/xsessions/regolith-x11.desktop",
                    "[Desktop Entry]\nName=Regolith (i3)\n",
                )
                .file(
                    "/usr/share/wayland-sessions/regolith-wayland.desktop",
                    "[Desktop Entry]\nName=Regolith (sway)\n",
                );
            for wm in ["i3", "sway"] {
                t.file(
                    &format!("/etc/regolith/{wm}/config"),
                    format!(
                        "include /usr/share/regolith/{wm}/config.d/*\ninclude ~/.config/regolith3/common-wm/config.d/*\ninclude ~/.config/regolith3/{wm}/config.d/*\n"
                    ),
                );
            }
            t
        }

        /// Sessions, first evidence (path, line, note) and message.
        fn found(t: &TempTree, check: &dyn Check) -> Vec<(String, String, String)> {
            let mut cx = Context::new(RootFs::new(t.root()).unwrap());
            cx.home = Some(HOME.into());
            check
                .run(&cx)
                .unwrap()
                .into_iter()
                .map(|f| {
                    let first = &f.evidence[0];
                    (
                        format!("{}", f.sessions[0]),
                        format!(
                            "{}:{} {}",
                            first.path.clone().unwrap_or_default(),
                            first.line.unwrap_or_default(),
                            first.note.clone().unwrap_or_default()
                        ),
                        f.message,
                    )
                })
                .collect()
        }

        #[test]
        fn each_session_reports_names_belonging_to_the_other() {
            let t = tree();
            t.file(
                COMMON,
                "workspace Advisories output DP1-2 HDMI-1\nworkspace Operations output HDMI-A-1\nworkspace Status output left primary\n",
            )
            .file(
                "/home/user/.local/share/xorg/Xorg.0.log",
                "[  1.0] (II) modeset(4): Output HDMI-1 connected\n",
            );
            let got = found(&t, &ForeignOutputNames);
            assert_eq!(got.len(), 2, "{got:?}");
            assert_eq!(got[0].0, "i3");
            assert_eq!(got[0].1, format!("{COMMON}:2 wayland-name"));
            assert_eq!(got[1].0, "sway");
            assert_eq!(got[1].1, format!("{COMMON}:1 x11-name"));
            // The first word looks like Intel. Prefer the driver in the log.
            assert!(got[1].2.contains("modesetting") && !got[1].2.contains("intel"));
        }

        #[test]
        fn same_session_areas_are_valid_even_when_their_names_look_foreign() {
            let t = tree();
            let i3 = "/home/user/.config/regolith3/i3/config.d/57_docking";
            t.file(
                "/home/user/.local/share/xorg/Xorg.0.log",
                "[  1.0] (II) modeset(4): Output HDMI-2 connected\n",
            )
            .file(i3, "workspace Desk output hdmi-a-1\n")
            .file(SWAY, "workspace Desk output hdmi-1\n");
            let got = found(&t, &ForeignOutputNames);
            assert_eq!(got.len(), 2, "{got:?}");
            assert_eq!(got[0].1, format!("{i3}:1 wayland-name"));
            assert_eq!(got[1].1, format!("{SWAY}:1 x11-name"));

            t.file(
                "/home/user/.xprofile",
                "xrandr --setmonitor HDMI-A-1 auto HDMI-2\n",
            )
            .file(
                SWAY,
                "output HDMI-A-1 split HDMI-1 100x100+0+0\nworkspace Desk output hdmi-1\n",
            );
            assert!(found(&t, &ForeignOutputNames).is_empty());
            t.file("/etc/X11/xinit/xinitrc-common", "");
            let xinit = found(&t, &ForeignOutputNames);
            assert_eq!(xinit.len(), 1, "{xinit:?}");
            assert_eq!(xinit[0].1, format!("{i3}:1 wayland-name"));
            t.dir("/etc/X11/Xsession.d");
            t.file(
                SWAY,
                "output HDMI-A-1 split HDMI-1 bad\nworkspace Desk output hdmi-1\n",
            );
            assert!(found(&t, &ForeignOutputNames).is_empty());
        }

        #[test]
        fn sway_names_the_driver_from_each_recognized_xorg_screen_tag() {
            let t = tree();
            t.file(SWAY, "workspace Render output HDMI-19\n");
            for (screen, driver) in [
                ("AMDGPU(3)", "amdgpu"),
                ("RADEON(4)", "radeon"),
                ("intel(5)", "intel"),
                ("NVIDIA(6)", "nvidia"),
            ] {
                t.file(
                    "/var/log/Xorg.2.log",
                    format!("(II) {screen}: initializing the display\n"),
                );
                let got = found(&t, &ForeignOutputNames);
                assert_eq!(got.len(), 1, "{got:?}");
                assert!(got[0].2.contains(&format!("in the {driver} naming scheme")));
            }
        }

        #[test]
        fn kernel_connector_evidence_yields_to_an_x_only_name() {
            let t = tree();
            t.file(SWAY, "workspace Advisories output DP-4 DSI-9 DP-4\nworkspace Operations output dp-2\nworkspace Status output DP-8 HDMI-1\n");
            let without_drm = found(&t, &ForeignOutputNames);
            assert_eq!(without_drm.len(), 1);
            assert_eq!(without_drm[0].1, format!("{SWAY}:3 x11-name"));
            t.dir("/sys/class/drm/card3-DP-2")
                .dir("/sys/class/drm/card3-eDP-1")
                .dir("/sys/class/drm/renderD132");
            let got = found(&t, &ForeignOutputNames);
            let firsts: Vec<&str> = got.iter().map(|g| g.1.as_str()).collect();
            assert_eq!(
                firsts,
                [
                    format!("{SWAY}:1 no-connector"),
                    format!("{SWAY}:3 x11-name")
                ]
            );
            assert!(got[0].2.contains("`DP-4`, `DSI-9` follow sway's naming"));
            // Without a log, the first X-only word's shape decides.
            assert!(got[1].2.contains("modesetting"));
            t.file(SWAY, "workspace Inspection output DP-42\n");
            let got = found(&t, &ForeignOutputNames);
            assert_eq!(got.len(), 1, "{got:?}");
            assert!(got[0].2.contains("`DP-42` follows sway's naming"));
        }

        #[test]
        fn i3_needs_output_records_from_the_newest_xorg_log() {
            use std::fs::{File, FileTimes};
            use std::time::{Duration, UNIX_EPOCH};

            let t = tree();
            let home_log = "/home/user/.local/share/xorg/Xorg.5.log";
            let system_log = "/var/log/Xorg.5.log";
            t.file(COMMON, "workspace Dispatch output HDMI-A-6 USB-11\n");
            assert!(found(&t, &ForeignOutputNames).is_empty());
            for text in [
                "[    9.0] (II) LoadModule: modesetting\n",
                "[    9.0] (II) NVIDIA(0): (DFP-3): connected\n",
            ] {
                t.file(home_log, text);
                assert!(found(&t, &ForeignOutputNames).is_empty());
            }
            t.file(
                home_log,
                "[    9.0] (II) modeset(4): Output HDMI-A-6 connected\n",
            )
            .file(
                system_log,
                "[    9.0] (II) modeset(4): Output HDMI-6 connected\n[    9.1] (II) modeset(4): EDID for output HDMI-6\n",
            );
            for (path, age) in [(home_log, 1), (system_log, 2)] {
                File::open(t.path(path))
                    .unwrap()
                    .set_times(FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(age)))
                    .unwrap();
            }
            let got = found(&t, &ForeignOutputNames);
            assert_eq!(got.len(), 1);
            assert_eq!(got[0].0, "i3");
            assert_eq!(got[0].1, format!("{COMMON}:1 wayland-name"));
            assert!(got[0].2.contains("`HDMI-A-6`, `USB-11` are"));
            assert!(got[0].2.contains("(it records HDMI-6)"));
        }

        #[test]
        fn only_output_directives_and_bindings_are_judged() {
            let t = tree();
            t.file(
                COMMON,
                "exec swaymsg focus output HDMI-7\n\
                 for_window [class=Proof] move container to output HDMI-7\n\
                 assign [class=Proof] output HDMI-7\n\
                 bar {\n  output HDMI-7\n}\n\
                 workspace Proofs gaps inner 12\n",
            )
            .file(
                SWAY,
                "focus output HDMI-7\nbindcode 80 move container to output HDMI-7\nbindsym F8 focus left\n",
            );
            let got = found(&t, &ForeignOutputNames);
            assert_eq!(got.len(), 2);
            for (index, (session, evidence, _)) in got.iter().enumerate() {
                assert_eq!(session, "sway");
                assert_eq!(*evidence, format!("{SWAY}:{} x11-name", index + 1));
            }
        }

        #[test]
        fn primary_words_depend_on_the_installed_sway_build() {
            let t = tree();
            t.file(
                SWAY,
                "workspace Advisories output primary nonprimary\nworkspace Operations output nonprimary\n",
            );
            // No sway binary: not judged.
            assert!(found(&t, &PrimaryOutputWords).is_empty());
            t.file(SWAY_BINARY, "unpatched sway build\n");
            let got = found(&t, &PrimaryOutputWords);
            let kinds: Vec<&str> = got.iter().map(|g| g.1.as_str()).collect();
            assert_eq!(
                kinds,
                [
                    format!("{SWAY}:1 no-primary"),
                    format!("{SWAY}:2 no-primary")
                ]
            );
            assert!(got[0].2.contains("`primary`, `nonprimary` resolve"));
            t.file(SWAY_BINARY, "Expected 'output <name> primary on|off'\n")
                .file(
                    "/usr/share/regolith/sway/config.d/39_primary_port",
                    "# Rejected wildcard\noutput * primary on\noutput DP-27 transform 90\n",
                );
            let kinds: Vec<String> = found(&t, &PrimaryOutputWords)
                .into_iter()
                .map(|g| g.1)
                .collect();
            assert_eq!(kinds, [format!("{SWAY}:1 primary-unset")]);
            let mut cx = Context::new(RootFs::new(t.root()).unwrap());
            cx.home = Some(HOME.into());
            let result = PrimaryOutputWords.run(&cx).unwrap();
            let evidence = &result[0].evidence;
            assert_eq!(evidence[1].path.as_deref(), Some(SWAY_BINARY));
            assert_eq!(
                evidence[2].path.as_deref(),
                Some("/usr/share/regolith/sway/config.d/39_primary_port")
            );
            assert_eq!(evidence[2].line, Some(2));
            t.file(
                "/usr/share/regolith/sway/config.d/39_primary_port",
                "output \"Some Panel 1\" primary on\n",
            );
            assert!(found(&t, &PrimaryOutputWords).is_empty());
        }

        #[test]
        fn the_first_exact_assignment_takes_precedence_over_a_case_match() {
            let t = tree();
            t.file(
                COMMON,
                "workspace Triage output DP-1\nworkspace triage output DP-2\nworkspace Triage output DP-3\nworkspace Attachments gaps inner 4\nworkspace Attachments output DP-1\n",
            );
            let mut got: Vec<(String, String)> = found(&t, &RepeatedAssignments)
                .into_iter()
                .map(|g| (g.0, g.1))
                .collect();
            got.sort();
            assert_eq!(
                got,
                [
                    ("i3".to_owned(), format!("{COMMON}:2 case")),
                    ("i3".to_owned(), format!("{COMMON}:3 ignored")),
                    ("sway".to_owned(), format!("{COMMON}:2 case")),
                    ("sway".to_owned(), format!("{COMMON}:3 fallback")),
                ]
            );
        }

        #[test]
        fn shipped_assignments_are_earlier_and_quoted_values_keep_their_quotes() {
            let t = tree();
            for wm in ["i3", "sway"] {
                t.file(
                    &format!("/usr/share/regolith/{wm}/config.d/34_docking"),
                    "workspace Dispatch output DP-3\nworkspace Ledger output DP-3\nworkspace Ledger output DP-4\n",
                );
            }
            t.file(
                COMMON,
                "workspace Dispatch output DP-4\nset $station \"Reading Room\"\nworkspace \"$station\" output DP-3\nworkspace \"Reading Room\" output DP-4\n",
            );
            let mut cx = Context::new(RootFs::new(t.root()).unwrap());
            cx.home = Some(HOME.into());
            let got = RepeatedAssignments.run(&cx).unwrap();
            assert_eq!(got.len(), 2, "{got:?}");
            for (finding, (wm, kind, severity)) in got.iter().zip([
                ("i3", "ignored", doctor_core::Severity::Warning),
                ("sway", "fallback", doctor_core::Severity::Info),
            ]) {
                assert_eq!(finding.sessions[0].to_string(), wm);
                assert_eq!(finding.severity, severity);
                assert_eq!(finding.evidence[0].path.as_deref(), Some(COMMON));
                assert_eq!(finding.evidence[0].line, Some(1));
                assert_eq!(finding.evidence[0].note.as_deref(), Some(kind));
                let earlier = format!("/usr/share/regolith/{wm}/config.d/34_docking");
                assert_eq!(finding.evidence[1].path.as_deref(), Some(earlier.as_str()));
                assert_eq!(finding.evidence[1].line, Some(1));
            }
        }
    }
}
