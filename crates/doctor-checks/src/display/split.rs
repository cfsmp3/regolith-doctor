//! DISP-017 to DISP-020: one monitor divided into areas, per session.
//!
//! The i3 session divides a monitor with RandR 1.5 monitors, defined by
//! `xrandr --setmonitor` and removed by `xrandr --delmonitor` ([`x11_areas`],
//! from the commands DISP-012 reads). The sway session divides an output
//! with `output <name> split <part> <WxH+X+Y> …` ([`Splits`]), which only
//! builds with sway-regolith's patch 50 accept: the installed
//! `/usr/bin/sway` holds `Cannot split all outputs.` (the eighth sway
//! capability marker). Only home files are judged, once per session that
//! reads them.
//!
//! - DISP-017 compares the two sessions' divisions (both sessions
//!   installed);
//! - DISP-018 reports the split, mirror and part lines sway refuses, the
//!   kind being the first check that fails in sway's own order;
//! - DISP-019 reports accepted splits that never apply: a part past the
//!   output's picture, or a part named like another output;
//! - DISP-020 reports kanshi criteria and output commands that name a part.

use doctor_core::fix::Proposal;
use doctor_core::wm::commands::sway::command_parts;
use doctor_core::wm::lines::{split_args, strip_quotes};
use doctor_core::wm::{self, Config, Statement};
use doctor_core::{CheckError, Evidence, Finding, FixClass, FsError, RootFs, Session, Severity};

use super::commands::{CommandLine, Source, command_lines};
use super::layouts::{Candidates, kanshi_candidates, split_index, sway_subcommands};
use super::{DivisionParity, Setup, SplitClients, SplitDormant, SplitRefused};
use crate::desktop::{Desktop, at, finding};
use crate::wm::outputs::{OutputLine, bar_output_lines, connector_entries, output_lines};
use crate::wm::{Marker, SWAY_BINARY, SwayBuild, SwayCapability, is_home, statement_arguments};

const I3: &[Session] = &[Session::I3];
const SWAY: &[Session] = &[Session::Sway];

/// The words of sway's `output` subcommands: a part named so is the
/// leftover of a setting written after `split`, which takes the rest of
/// the command.
const SUBCOMMANDS: [&str; 22] = [
    "mode",
    "res",
    "resolution",
    "pos",
    "position",
    "scale",
    "scale_filter",
    "transform",
    "bg",
    "background",
    "enable",
    "disable",
    "dpms",
    "power",
    "subpixel",
    "adaptive_sync",
    "max_render_time",
    "render_bit_depth",
    "allow_tearing",
    "mirror",
    "primary",
    "color_profile",
];

/// The largest number sway takes in a part's rectangle (`INT_MAX / 4`).
const MAX_NUMBER: u64 = (i32::MAX / 4) as u64;

/// The build marker's state as evidence: the binary and a note saying
/// whether the split command is there, in the shape the other sway
/// capability checks use.
fn build_evidence(marker: Marker) -> Evidence {
    marker.absence().unwrap_or_else(|| {
        Evidence::file(SWAY_BINARY).with_note(format!(
            "The capability marker is present in {SWAY_BINARY}."
        ))
    })
}

/// The split marker of the installed sway.
fn split_marker(fs: &RootFs) -> Marker {
    SwayBuild::read(fs).marker(SwayCapability::Split)
}

/// A decimal number as `%d` reads it (an optional sign, then digits) and
/// the text after it.
fn signed(text: &str) -> Option<(i64, &str)> {
    let sign = usize::from(text.starts_with(['-', '+']));
    let digits = text[sign..].bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return None;
    }
    let end = sign + digits;
    Some((text[..end].parse().ok()?, &text[end..]))
}

/// An explicit `--setmonitor` geometry, `W/mmWxH/mmH+X+Y`, in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Geometry {
    pub(crate) width: i64,
    pub(crate) height: i64,
    pub(crate) x: i64,
    pub(crate) y: i64,
}

impl Geometry {
    /// The six fields, nothing before or after them.
    pub(crate) fn parse(text: &str) -> Option<Geometry> {
        let (width, rest) = signed(text)?;
        let (_, rest) = signed(rest.strip_prefix('/')?)?;
        let (height, rest) = signed(rest.strip_prefix('x')?)?;
        let (_, rest) = signed(rest.strip_prefix('/')?)?;
        let (x, rest) = signed(rest.strip_prefix('+')?)?;
        let (y, rest) = signed(rest.strip_prefix('+')?)?;
        rest.is_empty().then_some(Geometry {
            width,
            height,
            x,
            y,
        })
    }

    /// The same rectangle as a split part writes it, when sway would take
    /// it (no sign, no empty side).
    fn rectangle(self) -> Option<String> {
        let Geometry {
            width,
            height,
            x,
            y,
        } = self;
        (width > 0 && height > 0 && x >= 0 && y >= 0).then(|| format!("{width}x{height}+{x}+{y}"))
    }
}

/// An X11 area of the i3 session, from a `--setmonitor` that survives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Area {
    /// The name, a leading `*` dropped.
    pub(crate) name: String,
    /// The geometry; `None` for `auto`.
    pub(crate) geometry: Option<Geometry>,
    /// The outputs it lists; empty for `none`.
    pub(crate) outputs: Vec<String>,
    /// The line defining it.
    pub(crate) path: String,
    pub(crate) line: u32,
}

/// One monitor operation of an xrandr command.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Operation {
    /// `--setmonitor <name> <geometry> <outputs>`.
    Set {
        name: String,
        geometry: Option<Geometry>,
        outputs: Vec<String>,
    },
    /// `--delmonitor <name>`.
    Delete(String),
}

/// The monitor operations of a command, in order; `None` when it is no
/// xrandr command. xrandr reads all of its arguments before it acts, so a
/// `--setmonitor` or `--delmonitor` with missing or malformed arguments
/// makes the whole command do nothing.
fn monitor_operations(words: &[String]) -> Option<Vec<Operation>> {
    let (first, args) = words.split_first()?;
    if wm::base_name(first) != "xrandr" {
        return None;
    }
    let mut out = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--setmonitor" => {
                let Some([name, geometry, outputs]) = args.get(i + 1..i + 4) else {
                    return Some(Vec::new());
                };
                let geometry = match geometry.as_str() {
                    "auto" => None,
                    text => match Geometry::parse(text) {
                        Some(geometry) => Some(geometry),
                        None => return Some(Vec::new()),
                    },
                };
                let outputs = match outputs.as_str() {
                    "none" => Vec::new(),
                    list => list.split(',').map(str::to_owned).collect(),
                };
                out.push(Operation::Set {
                    name: name.strip_prefix('*').unwrap_or(name).to_owned(),
                    geometry,
                    outputs,
                });
                i += 4;
            }
            "--delmonitor" => {
                let Some(name) = args.get(i + 1) else {
                    return Some(Vec::new());
                };
                out.push(Operation::Delete(name.clone()));
                i += 2;
            }
            _ => i += 1,
        }
    }
    Some(out)
}

/// Whether a command is an xrandr command with a monitor operation.
fn touches_monitors(words: &[String]) -> bool {
    let Some((first, args)) = words.split_first() else {
        return false;
    };
    wm::base_name(first) == "xrandr"
        && args
            .iter()
            .any(|a| a == "--setmonitor" || a == "--delmonitor")
}

/// The X11 areas the commands leave, in the order they survive: commands
/// in the order given, operations in the order written; deleting removes
/// the area of exactly that name, and defining a name again replaces the
/// earlier area (the new one comes last).
pub(crate) fn x11_areas(lines: &[CommandLine]) -> Vec<Area> {
    let mut areas: Vec<Area> = Vec::new();
    for line in lines {
        for operation in monitor_operations(&line.words).unwrap_or_default() {
            match operation {
                Operation::Set {
                    name,
                    geometry,
                    outputs,
                } => {
                    areas.retain(|a| a.name != name);
                    areas.push(Area {
                        name,
                        geometry,
                        outputs,
                        path: line.path.clone(),
                        line: line.line,
                    });
                }
                Operation::Delete(name) => areas.retain(|a| a.name != name),
            }
        }
    }
    areas
}

/// A part's rectangle, `<w>x<h>+<x>+<y>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Rect {
    pub(crate) width: u64,
    pub(crate) height: u64,
    pub(crate) x: u64,
    pub(crate) y: u64,
}

impl Rect {
    /// Digits only, no sign, nothing after the last digit, each number at
    /// most `INT_MAX / 4`.
    pub(crate) fn parse(text: &str) -> Option<Rect> {
        fn number(text: &str) -> Option<(u64, &str)> {
            let digits = text.bytes().take_while(u8::is_ascii_digit).count();
            if digits == 0 {
                return None;
            }
            let value: u64 = text[..digits].parse().ok()?;
            (value <= MAX_NUMBER).then_some((value, &text[digits..]))
        }
        let (width, rest) = number(text)?;
        let (height, rest) = number(rest.strip_prefix('x')?)?;
        let (x, rest) = number(rest.strip_prefix('+')?)?;
        let (y, rest) = number(rest.strip_prefix('+')?)?;
        rest.is_empty().then_some(Rect {
            width,
            height,
            x,
            y,
        })
    }

    /// Whether two rectangles share more than an edge.
    fn overlaps(self, other: Rect) -> bool {
        self.x < other.x + other.width
            && other.x < self.x + self.width
            && self.y < other.y + other.height
            && other.y < self.y + self.height
    }
}

/// A part of a split sway accepts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Part {
    pub(crate) name: String,
    pub(crate) rect: Rect,
}

/// Why sway refuses a line (DISP-018's kinds).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refusal {
    AllOutputs,
    Rectangle,
    Mirror,
    Trailing,
    Empty,
    PartName,
    SelfName,
    Duplicate,
    Overlap,
    PartSetting,
}

impl Refusal {
    pub(crate) fn word(self) -> &'static str {
        match self {
            Refusal::AllOutputs => "all-outputs",
            Refusal::Rectangle => "rectangle",
            Refusal::Mirror => "mirror",
            Refusal::Trailing => "trailing",
            Refusal::Empty => "empty",
            Refusal::PartName => "part-name",
            Refusal::SelfName => "self-name",
            Refusal::Duplicate => "duplicate",
            Refusal::Overlap => "overlap",
            Refusal::PartSetting => "part-setting",
        }
    }
}

/// A line as evidence: its place and a note.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Place {
    path: String,
    line: u32,
}

impl Place {
    fn evidence(&self, note: impl Into<String>) -> Evidence {
        at(&self.path, Some(self.line), note)
    }

    fn here(&self) -> String {
        format!("{}:{}", self.path, self.line)
    }
}

/// A refused line: the kind, what fails, and the other line that decides.
#[derive(Debug, Clone)]
struct Refused {
    kind: Refusal,
    detail: String,
    settling: Option<(Place, String)>,
}

/// An `output <name> … split …` line of the home files.
#[derive(Debug, Clone)]
pub(crate) struct SplitLine {
    place: Place,
    /// The statement as written, variables replaced.
    text: String,
    /// The output as written.
    pub(crate) output: String,
    /// The words after `split`.
    pub(crate) args: Vec<String>,
    /// sway's verdict: the parts, or the refusal.
    verdict: Result<Vec<Part>, Refused>,
}

impl SplitLine {
    /// Whether it is `output <name> split off`.
    fn off(&self) -> bool {
        self.args.len() == 1 && self.args[0].eq_ignore_ascii_case("off")
    }

    /// The part words as written, accepted or not.
    pub(crate) fn part_words(&self) -> Vec<&str> {
        if self.off() {
            return Vec::new();
        }
        self.args.iter().step_by(2).map(String::as_str).collect()
    }

    /// The parts, when sway accepts the line (none for `split off`).
    fn parts(&self) -> Option<&[Part]> {
        self.verdict.as_ref().ok().map(Vec::as_slice)
    }
}

/// An `output` line of the effective sway configuration, read as sway
/// reads its words.
struct OutputStatement {
    place: Place,
    home: bool,
    text: String,
    name: String,
    /// The words after the name.
    rest: Vec<String>,
}

impl OutputStatement {
    /// A top-level `output` line, or the header of an `output <name> {`
    /// block (its brace dropped).
    fn read(config: &Config, statement: &Statement) -> Option<OutputStatement> {
        if statement.keyword != "output" || statement.in_block {
            return None;
        }
        let mut words: Vec<String> = statement_arguments(statement)
            .into_iter()
            .map(str::to_owned)
            .collect();
        if statement.opens && words.last().is_some_and(|w| w == "{") {
            words.pop();
        }
        let (name, rest) = words.split_first()?;
        let origin = config.origin(statement.file, statement.line);
        Some(OutputStatement {
            place: Place {
                path: origin.path,
                line: origin.line,
            },
            home: is_home(config, &config.files[statement.file]),
            text: statement.text.trim().to_owned(),
            name: name.clone(),
            rest: rest.to_vec(),
        })
    }

    /// The subcommand words, in lower case, with the words they take.
    fn subcommands(&self) -> Vec<(String, &[String])> {
        sway_subcommands(&self.rest, false)
            .into_iter()
            .map(|(i, taken)| {
                let end = (i + 1 + taken).min(self.rest.len());
                (self.rest[i].to_ascii_lowercase(), &self.rest[i + 1..end])
            })
            .collect()
    }

    /// The source of each `mirror` subcommand before `limit`.
    fn mirrors(&self, limit: usize) -> Vec<&str> {
        sway_subcommands(&self.rest, false)
            .into_iter()
            .map(|(i, _)| i)
            .filter(|&i| i < limit && self.rest[i].eq_ignore_ascii_case("mirror"))
            .filter_map(|i| self.rest.get(i + 1).map(String::as_str))
            .collect()
    }
}

/// The first check of sway's that a split line fails, in sway's order:
/// the output name, `off`, the number of words, mirroring (in the same
/// command, then earlier lines), then each part in turn (a leftover
/// setting word, the rectangle, an empty side, the part name, the output's
/// own name, a name given twice, an overlap with an earlier part).
fn judge_split(
    output: &str,
    args: &[String],
    inline_mirror: bool,
    mirrored: Option<&(Place, String)>,
) -> Result<Vec<Part>, Refused> {
    let refuse = |kind: Refusal, detail: String| Refused {
        kind,
        detail,
        settling: None,
    };
    if output == "*" {
        return Err(refuse(
            Refusal::AllOutputs,
            "the output `*` cannot be split".into(),
        ));
    }
    if args.len() == 1 && args[0].eq_ignore_ascii_case("off") {
        return Ok(Vec::new());
    }
    if args.is_empty() {
        return Err(refuse(Refusal::Rectangle, "nothing follows `split`".into()));
    }
    if args.len() % 2 == 1 {
        return Err(refuse(
            Refusal::Rectangle,
            format!("the part `{}` has no rectangle", args[args.len() - 1]),
        ));
    }
    if inline_mirror {
        return Err(refuse(
            Refusal::Mirror,
            format!("the same command makes {output} mirror an output"),
        ));
    }
    if let Some((place, note)) = mirrored {
        return Err(Refused {
            kind: Refusal::Mirror,
            detail: format!("{output} mirrors or is mirrored ({})", place.here()),
            settling: Some((place.clone(), note.clone())),
        });
    }
    let mut parts: Vec<Part> = Vec::new();
    for pair in args.chunks(2) {
        let (name, rect) = (&pair[0], &pair[1]);
        if SUBCOMMANDS.iter().any(|w| w.eq_ignore_ascii_case(name)) {
            return Err(refuse(
                Refusal::Trailing,
                format!(
                    "`{name}` is an output setting, but `split` takes the rest of the command, so it is read as a part"
                ),
            ));
        }
        let Some(rect) = Rect::parse(rect) else {
            return Err(refuse(
                Refusal::Rectangle,
                format!("the rectangle `{rect}` of part `{name}` is not <width>x<height>+<x>+<y>"),
            ));
        };
        if rect.width == 0 || rect.height == 0 {
            return Err(refuse(
                Refusal::Empty,
                format!("the rectangle of part `{name}` is empty"),
            ));
        }
        if name.is_empty()
            || ["*", "-", "--"].contains(&name.as_str())
            || name.eq_ignore_ascii_case("off")
        {
            return Err(refuse(
                Refusal::PartName,
                format!("`{name}` cannot name a part"),
            ));
        }
        if name.eq_ignore_ascii_case(output) {
            return Err(refuse(
                Refusal::SelfName,
                format!("the part `{name}` is named after the output it splits"),
            ));
        }
        if let Some(earlier) = parts.iter().find(|p| p.name.eq_ignore_ascii_case(name)) {
            return Err(refuse(
                Refusal::Duplicate,
                format!("the parts `{}` and `{name}` have one name", earlier.name),
            ));
        }
        if let Some(earlier) = parts.iter().find(|p| p.rect.overlaps(rect)) {
            return Err(refuse(
                Refusal::Overlap,
                format!("the parts `{}` and `{name}` overlap", earlier.name),
            ));
        }
        parts.push(Part {
            name: name.clone(),
            rect,
        });
    }
    Ok(parts)
}

/// A line DISP-018 reports: the line, what refuses it, and the deciding
/// other line.
struct Rejection {
    place: Place,
    text: String,
    refused: Refused,
}

/// The sway session's split lines, with sway's verdict on each line and
/// on the mirror and part lines that collide with them.
pub(crate) struct Splits {
    /// The home split lines, in reading order.
    pub(crate) lines: Vec<SplitLine>,
    /// The home mirror lines refused because an output they involve is
    /// split.
    mirror_rejections: Vec<Rejection>,
    /// The home lines setting a part (other than its background).
    part_settings: Vec<Rejection>,
    /// Every `output` line of the effective configuration, in reading
    /// order.
    statements: Vec<OutputStatement>,
}

impl Splits {
    /// Reads the sway configuration's `output` lines in order, keeping the
    /// mirror state sway keeps: `output A mirror B` makes A mirror B until
    /// a later `output A mirror off`; mirror names are compared exactly.
    pub(crate) fn read(config: &Config) -> Splits {
        let statements: Vec<OutputStatement> = config
            .statements
            .iter()
            .filter_map(|s| OutputStatement::read(config, s))
            .collect();
        let mut lines: Vec<SplitLine> = Vec::new();
        let mut mirror_rejections = Vec::new();
        // Destination, source, and the line that set it.
        let mut mirrors: Vec<(String, String, Place)> = Vec::new();
        for statement in &statements {
            let split = split_index(&statement.rest);
            if let (Some(index), true) = (split, statement.home) {
                let args = statement.rest[index + 1..].to_vec();
                let inline_mirror = statement
                    .mirrors(index)
                    .iter()
                    .any(|source| !source.eq_ignore_ascii_case("off"));
                let name = &statement.name;
                let mirrored = mirrors
                    .iter()
                    .find(|(destination, source, _)| destination == name || source == name)
                    .map(|(destination, source, place)| {
                        (
                            place.clone(),
                            format!("output {destination} mirror {source}"),
                        )
                    });
                lines.push(SplitLine {
                    place: statement.place.clone(),
                    text: statement.text.clone(),
                    output: name.clone(),
                    verdict: judge_split(name, &args, inline_mirror, mirrored.as_ref()),
                    args,
                });
                continue;
            }
            if split.is_some() {
                continue;
            }
            for source in statement.mirrors(statement.rest.len()) {
                let destination = &statement.name;
                if source.eq_ignore_ascii_case("off") {
                    mirrors.retain(|(d, _, _)| d != destination);
                    continue;
                }
                // The latest split of an output named exactly so decides.
                let divided = [destination.as_str(), source].into_iter().find_map(|name| {
                    lines
                        .iter()
                        .rev()
                        .filter(|l| l.verdict.is_ok())
                        .find(|l| l.output.eq_ignore_ascii_case(name))
                        .filter(|l| l.output == name && !l.off())
                });
                if let Some(split) = divided {
                    if statement.home {
                        mirror_rejections.push(Rejection {
                            place: statement.place.clone(),
                            text: statement.text.clone(),
                            refused: Refused {
                                kind: Refusal::Mirror,
                                detail: format!(
                                    "{} is split ({}) and cannot take part in mirroring",
                                    split.output,
                                    split.place.here()
                                ),
                                settling: Some((split.place.clone(), split.text.clone())),
                            },
                        });
                    }
                    continue;
                }
                mirrors.retain(|(d, _, _)| d != destination);
                mirrors.push((
                    destination.clone(),
                    source.to_owned(),
                    statement.place.clone(),
                ));
            }
        }
        let mut splits = Splits {
            lines,
            mirror_rejections,
            part_settings: Vec::new(),
            statements,
        };
        splits.part_settings = splits.find_part_settings();
        splits
    }

    /// The divisions in force: for each output (names compared without
    /// case), its last accepted split line, unless that line is
    /// `split off`. In the order of those lines.
    pub(crate) fn divisions(&self) -> Vec<&SplitLine> {
        let mut last: Vec<&SplitLine> = Vec::new();
        for line in self.lines.iter().filter(|l| l.verdict.is_ok()) {
            last.retain(|l| !l.output.eq_ignore_ascii_case(&line.output));
            last.push(line);
        }
        last.retain(|l| !l.off());
        last
    }

    /// The division a part belongs to, the part named in any case.
    fn division_of(&self, name: &str) -> Option<(&SplitLine, &Part)> {
        self.divisions().into_iter().find_map(|line| {
            line.parts()?
                .iter()
                .find(|p| p.name.eq_ignore_ascii_case(name))
                .map(|p| (line, p))
        })
    }

    /// Home `output <part> …` lines setting anything but the background
    /// of a part in force: sway refuses them on a reload and never applies
    /// them at start.
    fn find_part_settings(&self) -> Vec<Rejection> {
        let mut out = Vec::new();
        for statement in self.statements.iter().filter(|s| s.home) {
            if split_index(&statement.rest).is_some()
                || self
                    .mirror_rejections
                    .iter()
                    .any(|r| r.place == statement.place)
            {
                continue;
            }
            let Some((line, part)) = self.division_of(&statement.name) else {
                continue;
            };
            let settings: Vec<String> = statement
                .subcommands()
                .into_iter()
                .map(|(word, _)| word)
                .filter(|word| word != "bg" && word != "background")
                .collect();
            let Some(first) = settings.first() else {
                continue;
            };
            out.push(Rejection {
                place: statement.place.clone(),
                text: statement.text.clone(),
                refused: Refused {
                    kind: Refusal::PartSetting,
                    detail: format!(
                        "`{}` is a part of {} and only its background can be set, but the line sets `{first}`",
                        part.name, line.output
                    ),
                    settling: Some((line.place.clone(), format!("part {} of output {}", part.name, line.output))),
                },
            });
        }
        out
    }
}

/// The area names a session gives itself: the surviving X11 areas of i3,
/// the part words of every sway split line.
pub(crate) fn own_area_names(
    fs: &RootFs,
    home: Option<&str>,
    config: &Config,
    session: Session,
) -> Result<Vec<String>, FsError> {
    Ok(match session {
        Session::Sway => Splits::read(config)
            .lines
            .iter()
            .flat_map(|l| l.part_words())
            .map(str::to_owned)
            .collect(),
        _ => x11_areas(&command_lines(fs, home, config, session)?)
            .into_iter()
            .map(|a| a.name)
            .collect(),
    })
}

/// Words for a message: each in backticks, joined with commas.
fn quoted<S: AsRef<str>>(words: &[S]) -> String {
    words
        .iter()
        .map(|w| format!("`{}`", w.as_ref()))
        .collect::<Vec<_>>()
        .join(", ")
}

fn rect_text(rect: Rect) -> String {
    format!("{}x{}+{}+{}", rect.width, rect.height, rect.x, rect.y)
}

/// The sway session's configuration when DISP-018 to DISP-020 judge it:
/// sway installed, the build marker present, a root configuration.
fn judged_sway(desktop: &Desktop<'_>) -> Option<Config> {
    if !desktop.installed(Session::Sway) || split_marker(&desktop.cx.fs) != Marker::Present {
        return None;
    }
    let config = desktop.wm_config(Session::Sway);
    config.root.is_some().then_some(config)
}

// DISP-017.

/// Whether i3 reads a boolean directive's value as true.
fn i3_true(value: &str) -> bool {
    ["yes", "true", "on", "enable", "active", "1"]
        .iter()
        .any(|t| value.eq_ignore_ascii_case(t))
}

/// The lines that defeat the i3 session's areas: `force_xinerama` and
/// `disable_randr15` switched on in the home files, and i3 started with
/// `--force-xinerama`, `--force_xinerama` or `--disable-randr15`. One entry
/// per line and setting, in reading order.
fn defeating_lines(config: &Config, lines: &[CommandLine]) -> Vec<(Place, &'static str)> {
    let mut out = Vec::new();
    for statement in &config.statements {
        if statement.in_block || statement.opens || !is_home(config, &config.files[statement.file])
        {
            continue;
        }
        let kind = match statement.keyword.as_str() {
            "force_xinerama" => "xinerama",
            "disable_randr15" => "randr15-off",
            _ => continue,
        };
        if statement_arguments(statement)
            .first()
            .is_some_and(|v| i3_true(v))
        {
            let origin = config.origin(statement.file, statement.line);
            out.push((
                Place {
                    path: origin.path,
                    line: origin.line,
                },
                kind,
            ));
        }
    }
    for line in lines.iter().filter(|l| l.source != Source::StartFile) {
        let Some((first, args)) = line.words.split_first() else {
            continue;
        };
        if wm::base_name(first) != "i3" {
            continue;
        }
        let place = Place {
            path: line.path.clone(),
            line: line.line,
        };
        if args
            .iter()
            .any(|a| a == "--force-xinerama" || a == "--force_xinerama")
        {
            out.push((place.clone(), "xinerama"));
        }
        if args.iter().any(|a| a == "--disable-randr15") {
            out.push((place, "randr15-off"));
        }
    }
    out
}

/// DISP-017.
pub(super) fn parity(desktop: &mut Desktop<'_>) -> Result<Vec<Proposal>, CheckError> {
    if !desktop.installed(Session::I3) || !desktop.installed(Session::Sway) {
        return Ok(Vec::new());
    }
    let fs = &desktop.cx.fs;
    let home = desktop.home();
    let i3 = desktop.wm_config(Session::I3);
    let sway = desktop.wm_config(Session::Sway);
    let i3_lines = command_lines(fs, home, &i3, Session::I3)?;
    let sway_lines = command_lines(fs, home, &sway, Session::Sway)?;
    let areas = x11_areas(&i3_lines);
    let splits = Splits::read(&sway);
    let marker = split_marker(fs);
    let present = marker == Marker::Present;
    // Without the command, sway refuses every split line.
    let divisions = if present {
        splits.divisions()
    } else {
        Vec::new()
    };
    let mut out = Vec::new();

    // x11-only: the areas naming one output, grouped by that output.
    let mut groups: Vec<Vec<&Area>> = Vec::new();
    for area in areas.iter().filter(|a| a.outputs.len() == 1) {
        let output = &area.outputs[0];
        match groups
            .iter_mut()
            .find(|g| g[0].outputs[0].eq_ignore_ascii_case(output))
        {
            Some(group) => group.push(area),
            None => groups.push(vec![area]),
        }
    }
    for group in &groups {
        let output = &group[0].outputs[0];
        if !divisions
            .iter()
            .any(|d| d.output.eq_ignore_ascii_case(output))
        {
            out.push(x11_only(group, marker));
        }
    }

    // sway-only.
    for division in &divisions {
        let mirrored = areas
            .iter()
            .any(|a| a.outputs.len() == 1 && a.outputs[0].eq_ignore_ascii_case(&division.output));
        if !mirrored {
            out.push(sway_only(division, marker));
        }
    }

    // xwayland-only.
    for line in sway_lines.iter().filter(|l| touches_monitors(&l.words)) {
        out.push(finding(
            DivisionParity::ID,
            Severity::Warning,
            FixClass::ReportOnly,
            SWAY,
            format!(
                "{}:{}: `{}` defines or removes RandR monitors, which in the sway session reach only Xwayland's outputs: sway's own outputs are never divided by it (xwayland-only)",
                line.path, line.line, line.written
            ),
            vec![at(&line.path, Some(line.line), "xwayland-only")],
            "Keep the xrandr monitor command in the i3 session's own folder (~/.config/regolith3/i3/config.d) and divide sway's output with sway's split subcommand in ~/.config/regolith3/sway/config.d.",
        ));
    }

    // xinerama and randr15-off, only while an area survives.
    if let Some(first) = areas.first() {
        let names: Vec<&str> = areas.iter().map(|a| a.name.as_str()).collect();
        for (place, kind) in defeating_lines(&i3, &i3_lines) {
            let why = if kind == "xinerama" {
                format!(
                    "i3 runs with Xinerama forced: the division stands, but i3 names its outputs xinerama-0, xinerama-1, … from a list taken once at start and never refreshed, so no workspace, move, focus or bar line can name the areas ({})",
                    quoted(&names)
                )
            } else {
                format!(
                    "i3 ignores RandR 1.5 monitors and uses the plain CRTC outputs, so the areas ({}) never apply",
                    quoted(&names)
                )
            };
            out.push(finding(
                DivisionParity::ID,
                Severity::Warning,
                FixClass::ReportOnly,
                I3,
                format!("{}: {why} ({kind})", place.here()),
                vec![
                    place.evidence(kind),
                    at(
                        &first.path,
                        Some(first.line),
                        format!("the X11 area {} is defined here", first.name),
                    ),
                ],
                "Remove the setting, or the flag from the command that starts i3, so that i3 reads the RandR 1.5 monitors.",
            ));
        }
    }

    // names.
    let parts: Vec<(&str, &SplitLine)> = splits
        .lines
        .iter()
        .flat_map(|l| l.part_words().into_iter().map(move |w| (w, l)))
        .collect();
    for (session, config) in [(Session::I3, &i3), (Session::Sway, &sway)] {
        let mut lines: Vec<OutputLine> = output_lines(config);
        lines.extend(bar_output_lines(config));
        for line in &lines {
            let mut words: Vec<&str> = Vec::new();
            // The other session's defining lines, each with its names.
            let mut defining: Vec<(Place, Vec<String>)> = Vec::new();
            for word in line.names() {
                let (own, other): (bool, Vec<(Place, String)>) = match session {
                    Session::Sway => (
                        parts.iter().any(|(p, _)| p.eq_ignore_ascii_case(word)),
                        areas
                            .iter()
                            .filter(|a| a.name.eq_ignore_ascii_case(word))
                            .map(|a| {
                                (
                                    Place {
                                        path: a.path.clone(),
                                        line: a.line,
                                    },
                                    a.name.clone(),
                                )
                            })
                            .collect(),
                    ),
                    _ => (
                        areas.iter().any(|a| a.name.eq_ignore_ascii_case(word)),
                        parts
                            .iter()
                            .filter(|(p, _)| p.eq_ignore_ascii_case(word))
                            .map(|(p, l)| (l.place.clone(), (*p).to_owned()))
                            .collect(),
                    ),
                };
                if own || other.is_empty() {
                    continue;
                }
                words.push(word);
                for (place, name) in other {
                    match defining.iter_mut().find(|(p, _)| *p == place) {
                        Some((_, names)) if !names.contains(&name) => names.push(name),
                        Some(_) => {}
                        None => defining.push((place, vec![name])),
                    }
                }
            }
            if words.is_empty() {
                continue;
            }
            out.push(names_finding(session, line, &words, &defining));
        }
    }

    Ok(out.into_iter().map(Proposal::manual).collect())
}

fn x11_only(group: &[&Area], marker: Marker) -> Finding {
    let first = group[0];
    let output = &first.outputs[0];
    let names: Vec<&str> = group.iter().map(|a| a.name.as_str()).collect();
    let mut evidence = vec![
        at(&first.path, Some(first.line), "x11-only"),
        build_evidence(marker),
    ];
    let mut seen = vec![(first.path.as_str(), first.line)];
    for area in &group[1..] {
        if seen.contains(&(area.path.as_str(), area.line)) {
            continue;
        }
        seen.push((area.path.as_str(), area.line));
        evidence.push(at(
            &area.path,
            Some(area.line),
            format!("the X11 area {} on {output}", area.name),
        ));
    }
    let here = format!("{}:{}", first.path, first.line);
    let areas = format!(
        "the i3 session divides {output} into {} ({})",
        if group.len() == 1 {
            "one area".to_owned()
        } else {
            format!("{} areas", group.len())
        },
        quoted(&names)
    );
    if marker != Marker::Present {
        return finding(
            DivisionParity::ID,
            Severity::Info,
            FixClass::ReportOnly,
            SWAY,
            format!(
                "{here}: {areas}, and this sway build has no counterpart command (no `split` output subcommand), so in the sway session the monitor stays one output with one bar across it (x11-only)"
            ),
            evidence,
            "Nothing divides an output in this sway build; a sway build with sway-regolith's split subcommand (patch 50) can divide it to match, in ~/.config/regolith3/sway/config.d.",
        );
    }
    let rectangles: Option<Vec<String>> = group
        .iter()
        .map(|a| {
            a.geometry
                .and_then(Geometry::rectangle)
                .map(|r| format!("{} {r}", a.name))
        })
        .collect();
    let fix = match rectangles {
        Some(parts) => format!(
            "Divide the output the same way in the sway session's own folder (~/.config/regolith3/sway/config.d): `output {output} split {}`.",
            parts.join(" ")
        ),
        None => format!(
            "Give every area of {output} an explicit geometry, then divide the monitor the same way in ~/.config/regolith3/sway/config.d with sway's split subcommand, one part and pixel rectangle per area."
        ),
    };
    finding(
        DivisionParity::ID,
        Severity::Warning,
        FixClass::ReportOnly,
        SWAY,
        format!(
            "{here}: {areas}, but the sway session has no division of {output}, so there the monitor stays one output with one bar across it and the areas' workspaces open elsewhere (x11-only)"
        ),
        evidence,
        fix,
    )
}

fn sway_only(division: &SplitLine, marker: Marker) -> Finding {
    let parts: Vec<&str> = division.part_words();
    finding(
        DivisionParity::ID,
        Severity::Info,
        FixClass::ReportOnly,
        I3,
        format!(
            "{}: the sway session divides {} into {}, but no X11 area of the i3 session names {} alone, so in the i3 session the monitor stays undivided (sway-only)",
            division.place.here(),
            division.output,
            quoted(&parts),
            division.output
        ),
        vec![division.place.evidence("sway-only"), build_evidence(marker)],
        "To divide the monitor in the i3 session too, define one RandR monitor per part with `xrandr --setmonitor` in ~/.config/regolith3/i3/config.d, each naming the physical output.",
    )
}

fn names_finding(
    session: Session,
    line: &OutputLine,
    words: &[&str],
    defining: &[(Place, Vec<String>)],
) -> Finding {
    let (other, what) = match session {
        Session::Sway => ("i3", "X11 areas"),
        _ => ("sway", "split parts"),
    };
    let mut evidence = vec![line.evidence("names")];
    for (place, names) in defining {
        evidence.push(place.evidence(format!(
            "the {other} session's {what}: {}",
            names.join(", ")
        )));
    }
    finding(
        DivisionParity::ID,
        Severity::Warning,
        FixClass::ReportOnly,
        &[session],
        format!(
            "{}: {} {} only the {other} session's name for an area of a divided monitor ({what}), so in the {session} session the word names no output and the line falls back to its other outputs, or does nothing (names)",
            line.here(),
            quoted(words),
            if words.len() == 1 { "is" } else { "are" },
        ),
        evidence,
        "Name each area in each session's own folder by the name that session gives it: the RandR monitor name in ~/.config/regolith3/i3/config.d, the split part name in ~/.config/regolith3/sway/config.d.",
    )
}

// DISP-018.

fn refusal_fix(kind: Refusal) -> &'static str {
    match kind {
        Refusal::AllOutputs => "Divide each output by its own name; `*` cannot be divided.",
        Refusal::Rectangle => {
            "Give every part a pixel rectangle written <width>x<height>+<x>+<y>, digits only."
        }
        Refusal::Mirror => {
            "Keep an output either mirrored or divided: remove the mirror line or the division."
        }
        Refusal::Trailing => {
            "Move the other settings to an output line of their own before the division; the division takes the rest of its line."
        }
        Refusal::Empty => "Give every part a width and a height above zero.",
        Refusal::PartName => "Name each part with a word other than `*`, `-`, `--` or `off`.",
        Refusal::SelfName => "Name the parts differently from the output they divide.",
        Refusal::Duplicate => "Give each part of a division its own name.",
        Refusal::Overlap => {
            "Place the parts side by side: their rectangles may share an edge, never an area."
        }
        Refusal::PartSetting => {
            "Set the mode, scale, transform and other settings on the divided output itself; a part takes only a background."
        }
    }
}

/// DISP-018.
pub(super) fn refused(desktop: &mut Desktop<'_>) -> Result<Vec<Proposal>, CheckError> {
    let Some(config) = judged_sway(desktop) else {
        return Ok(Vec::new());
    };
    let marker = split_marker(&desktop.cx.fs);
    let splits = Splits::read(&config);
    let mut lines: Vec<(&Place, &str, &Refused)> = splits
        .lines
        .iter()
        .filter_map(|l| {
            l.verdict
                .as_ref()
                .err()
                .map(|r| (&l.place, l.text.as_str(), r))
        })
        .collect();
    for rejection in splits.mirror_rejections.iter().chain(&splits.part_settings) {
        lines.push((
            &rejection.place,
            rejection.text.as_str(),
            &rejection.refused,
        ));
    }
    let mut seen: Vec<&Place> = Vec::new();
    let mut out = Vec::new();
    for (place, text, refused) in lines {
        if seen.contains(&place) {
            continue;
        }
        seen.push(place);
        let kind = refused.kind.word();
        let mut evidence = vec![place.evidence(kind), build_evidence(marker)];
        if let Some((settling, note)) = &refused.settling {
            evidence.push(settling.evidence(note.clone()));
        }
        out.push(Proposal::manual(finding(
            SplitRefused::ID,
            Severity::Error,
            FixClass::ReportOnly,
            SWAY,
            format!(
                "{}: the installed sway refuses `{text}`: {} ({kind})",
                place.here(),
                refused.detail
            ),
            evidence,
            refusal_fix(refused.kind),
        )));
    }
    Ok(out)
}

// DISP-019.

/// The size of an output mode, from the words of a `mode` setting (an
/// optional `--custom`, then `WxH[@R[Hz]]` or `W H`) or kanshi's mode.
pub(crate) fn mode_size<S: AsRef<str>>(words: &[S]) -> Option<(u64, u64)> {
    let words: Vec<&str> = words.iter().map(AsRef::as_ref).collect();
    let words = match words.split_first() {
        Some((first, rest)) if *first == "--custom" => rest,
        _ => &words[..],
    };
    let digits = |text: &str| -> Option<u64> {
        (!text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()))
            .then(|| text.parse().ok())
            .flatten()
    };
    match words {
        [size] => {
            let (size, rate) = match size.split_once('@') {
                Some((size, rate)) => (size, Some(rate)),
                None => (*size, None),
            };
            if let Some(rate) = rate {
                let number = rate
                    .strip_suffix("Hz")
                    .or_else(|| rate.strip_suffix("hz"))
                    .unwrap_or(rate);
                let valid = !number.is_empty()
                    && number.bytes().all(|b| b.is_ascii_digit() || b == b'.')
                    && number.bytes().any(|b| b.is_ascii_digit());
                if !valid {
                    return None;
                }
            }
            let (width, height) = size.split_once('x')?;
            Some((digits(width)?, digits(height)?))
        }
        [width, height] => Some((digits(width)?, digits(height)?)),
        _ => None,
    }
}

/// A setting of an output that decides its picture, with its line.
#[derive(Debug, Clone)]
struct Setting {
    place: Place,
    words: Vec<String>,
}

/// The last `mode` (or `res`, `resolution`) and the last `transform` the
/// effective sway configuration gives an output (named in any case): its
/// `output` lines and the lines of its `output … {` blocks, in reading
/// order. The words of a split are its own.
fn last_settings(config: &Config, output: &str) -> (Option<Setting>, Option<Setting>) {
    let mut mode = None;
    let mut transform = None;
    for statement in &config.statements {
        let words = if statement.in_block {
            let header = statement
                .block_header
                .and_then(|h| config.statements.get(h))
                .and_then(|h| OutputStatement::read(config, h));
            if !header.is_some_and(|h| h.name.eq_ignore_ascii_case(output)) {
                continue;
            }
            let mut words = vec![statement.keyword.clone()];
            words.extend(
                statement_arguments(statement)
                    .into_iter()
                    .map(str::to_owned),
            );
            words
        } else {
            let Some(line) = OutputStatement::read(config, statement) else {
                continue;
            };
            if !line.name.eq_ignore_ascii_case(output) {
                continue;
            }
            line.rest
        };
        let words = match split_index(&words) {
            Some(index) => words[..index].to_vec(),
            None => words,
        };
        let origin = config.origin(statement.file, statement.line);
        let place = Place {
            path: origin.path,
            line: origin.line,
        };
        for (i, taken) in sway_subcommands(&words, false) {
            let end = (i + 1 + taken).min(words.len());
            let setting = Setting {
                place: place.clone(),
                words: words[i + 1..end].to_vec(),
            };
            match words[i].to_ascii_lowercase().as_str() {
                "mode" | "res" | "resolution" => mode = Some(setting),
                "transform" => transform = Some(setting),
                _ => {}
            }
        }
    }
    (mode, transform)
}

/// What the output shows: its size before scale, turned by its transform,
/// and the lines that decide it. `None` when the files cannot tell.
struct Picture {
    width: u64,
    height: u64,
    mode: (Place, String),
    transform: Option<(Place, String)>,
}

fn picture(config: &Config, kanshi: Option<&Candidates>, output: &str) -> Option<Picture> {
    let chosen = kanshi.map(|c| c.setting_mode(output)).unwrap_or_default();
    let (sway_mode, sway_transform) = last_settings(config, output);
    let sway_transform = sway_transform.map(|s| (s.place, s.words));
    let ((width, height), mode, transform) = match chosen.as_slice() {
        [one] => {
            let text = one.mode.clone()?;
            let size = mode_size(&[text.as_str()])?;
            let place = Place {
                path: one.path.clone(),
                line: one.line,
            };
            let transform = match &one.transform {
                Some(t) => Some((place.clone(), vec![t.clone()])),
                None => sway_transform,
            };
            (
                size,
                (
                    place,
                    format!(
                        "the kanshi profile output {} sets mode {text}",
                        one.criterion
                    ),
                ),
                transform,
            )
        }
        [first, rest @ ..] if rest.iter().any(|o| o.mode != first.mode) => return None,
        _ => {
            let setting = sway_mode?;
            let size = mode_size(&setting.words)?;
            (
                size,
                (
                    setting.place,
                    format!("mode {} of {output}", setting.words.join(" ")),
                ),
                sway_transform,
            )
        }
    };
    let (turned, transform) = match transform {
        Some((place, words)) => {
            // `clockwise` and `anticlockwise` depend on the panel's natural
            // orientation, which no file records.
            let [value] = words.as_slice() else {
                return None;
            };
            let value = value.to_ascii_lowercase();
            let turned = matches!(value.as_str(), "90" | "270" | "flipped-90" | "flipped-270");
            (
                turned,
                Some((place, format!("transform {value} of {output}"))),
            )
        }
        None => (false, None),
    };
    let (width, height) = if turned {
        (height, width)
    } else {
        (width, height)
    };
    Some(Picture {
        width,
        height,
        mode,
        transform,
    })
}

/// DISP-019.
pub(super) fn dormant(desktop: &mut Desktop<'_>) -> Result<Vec<Proposal>, CheckError> {
    let Some(config) = judged_sway(desktop) else {
        return Ok(Vec::new());
    };
    let fs = &desktop.cx.fs;
    let marker = split_marker(fs);
    let splits = Splits::read(&config);
    let divisions = splits.divisions();
    if divisions.is_empty() {
        return Ok(Vec::new());
    }
    let kanshi = kanshi_candidates(desktop)?;
    let drm = connector_entries(fs);
    let mut out = Vec::new();
    for (index, line) in divisions.iter().enumerate() {
        let parts = line.parts().unwrap_or_default();
        let here = line.place.here();
        let output = &line.output;
        if let Some(picture) = picture(&config, kanshi.as_ref(), output) {
            let outside = parts.iter().find(|p| {
                p.rect.x + p.rect.width > picture.width || p.rect.y + p.rect.height > picture.height
            });
            if let Some(part) = outside {
                let size = format!("{}x{}", picture.width, picture.height);
                let (mode_place, mode_note) = &picture.mode;
                let mut evidence = vec![
                    line.place.evidence("does-not-fit"),
                    build_evidence(marker),
                    mode_place.evidence(format!(
                        "{mode_note}; the part {} ({}) reaches past its {size} picture",
                        part.name,
                        rect_text(part.rect)
                    )),
                ];
                if let Some((place, note)) = &picture.transform {
                    evidence.push(place.evidence(note.clone()));
                }
                out.push(finding(
                    SplitDormant::ID,
                    Severity::Warning,
                    FixClass::ReportOnly,
                    SWAY,
                    format!(
                        "{here}: a part reaches past the picture of {output}: `{}` ({}) does not fit in {size}, the mode before scale as the transform turns it, so sway keeps {output} whole and the division never applies (does-not-fit)",
                        part.name,
                        rect_text(part.rect)
                    ),
                    evidence,
                    "Fit every part inside the output's mode (width and height exchanged under a 90 or 270 degree transform), or change the mode.",
                ));
            }
        }
        if let Some((part, taken, evidence)) =
            name_taken(&splits, line, parts, &divisions[..index], &drm)
        {
            out.push(finding(
                SplitDormant::ID,
                Severity::Warning,
                FixClass::ReportOnly,
                SWAY,
                format!(
                    "{here}: the part `{part}` is named like {taken}, and sway does not apply a division whose part takes a name already in use (name-taken)"
                ),
                [line.place.evidence("name-taken"), build_evidence(marker), evidence].into(),
                "Rename the part to a name no output, connector or other part uses.",
            ));
        }
    }
    Ok(out.into_iter().map(Proposal::manual).collect())
}

/// The first part of `line` named like another output, an earlier part or
/// a connector: the part, what takes its name, and the deciding evidence.
/// An `output` line setting nothing but a background addresses a part, not
/// another output.
fn name_taken(
    splits: &Splits,
    line: &SplitLine,
    parts: &[Part],
    earlier: &[&SplitLine],
    drm: &[(String, String)],
) -> Option<(String, String, Evidence)> {
    for part in parts {
        let name = &part.name;
        let other = splits.statements.iter().find(|s| {
            s.name != "*"
                && s.name.eq_ignore_ascii_case(name)
                && !s.name.eq_ignore_ascii_case(&line.output)
                && s.subcommands()
                    .iter()
                    .any(|(word, _)| word != "bg" && word != "background")
        });
        if let Some(other) = other {
            return Some((
                name.clone(),
                format!("the output {} ({})", other.name, other.place.here()),
                other
                    .place
                    .evidence(format!("an output line for {}", other.name)),
            ));
        }
        let before = earlier.iter().find_map(|l| {
            l.parts()?
                .iter()
                .find(|p| p.name.eq_ignore_ascii_case(name))
                .map(|p| (l, p))
        });
        if let Some((l, p)) = before {
            return Some((
                name.clone(),
                format!("the part {} of {} ({})", p.name, l.output, l.place.here()),
                l.place
                    .evidence(format!("the part {} of output {}", p.name, l.output)),
            ));
        }
        if let Some((path, connector)) = drm.iter().find(|(_, c)| c.eq_ignore_ascii_case(name)) {
            return Some((
                name.clone(),
                format!("the connector {connector} ({path})"),
                at(path, None, format!("the connector {connector}")),
            ));
        }
    }
    None
}

// DISP-020.

/// The parts a command of the sway session addresses: `swaymsg` (plain,
/// `-t command`, or one quoted command list) running `output <part>` with
/// a setting other than a background, or `wlr-randr --output <part>`.
fn addressed_parts<'s>(words: &[String], splits: &'s Splits) -> Vec<(&'s SplitLine, &'s Part)> {
    let mut out: Vec<(&SplitLine, &Part)> = Vec::new();
    let mut add = |name: &str| {
        if let Some(found) = splits.division_of(name) {
            if !out.iter().any(|(_, p)| p.name == found.1.name) {
                out.push(found);
            }
        }
    };
    let Some((first, args)) = words.split_first() else {
        return Vec::new();
    };
    match wm::base_name(first) {
        "swaymsg" => {
            let mut i = 0;
            while i < args.len() {
                match args[i].as_str() {
                    "-t" | "--type" => {
                        let kind = args.get(i + 1).map(String::as_str);
                        if !matches!(kind, Some("command" | "run_command")) {
                            return Vec::new();
                        }
                        i += 2;
                    }
                    "-s" | "--socket" => i += 2,
                    "--" => {
                        i += 1;
                        break;
                    }
                    flag if flag.starts_with('-') => i += 1,
                    _ => break,
                }
            }
            let command = args.get(i..).unwrap_or_default().join(" ");
            for part in command_parts(&command) {
                let words: Vec<String> = split_args(part)
                    .iter()
                    .map(|w| strip_quotes(w).to_owned())
                    .collect();
                let [keyword, name, settings @ ..] = words.as_slice() else {
                    continue;
                };
                let sets = sway_subcommands(settings, false).into_iter().any(|(i, _)| {
                    let word = settings[i].to_ascii_lowercase();
                    word != "bg" && word != "background"
                });
                if keyword.eq_ignore_ascii_case("output") && sets {
                    add(name);
                }
            }
        }
        "wlr-randr" => {
            for pair in args.windows(2) {
                if pair[0] == "--output" {
                    add(&pair[1]);
                }
            }
        }
        _ => {}
    }
    out
}

/// The split line of each part, once per line, as evidence.
fn part_evidence(found: &[(&SplitLine, &Part)]) -> Vec<Evidence> {
    let mut out: Vec<(&Place, Vec<&str>, &str)> = Vec::new();
    for (line, part) in found {
        match out.iter_mut().find(|(p, _, _)| **p == line.place) {
            Some((_, names, _)) => names.push(&part.name),
            None => out.push((&line.place, vec![&part.name], &line.output)),
        }
    }
    out.into_iter()
        .map(|(place, names, output)| {
            place.evidence(format!("the part {} of output {output}", names.join(", ")))
        })
        .collect()
}

/// DISP-020.
pub(super) fn clients(desktop: &mut Desktop<'_>) -> Result<Vec<Proposal>, CheckError> {
    let Some(config) = judged_sway(desktop) else {
        return Ok(Vec::new());
    };
    let fs = &desktop.cx.fs;
    let marker = split_marker(fs);
    let splits = Splits::read(&config);
    if splits.divisions().is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    if let Some(setup) = Setup::of(desktop)? {
        if let Some(kanshi) = setup.read_installed(fs)? {
            for criterion in kanshi.criteria.iter().filter(|c| c.profile.is_some()) {
                let Some((line, part)) = splits.division_of(&criterion.name) else {
                    continue;
                };
                let mut evidence = vec![
                    at(&criterion.path, Some(criterion.line), "kanshi"),
                    build_evidence(marker),
                ];
                evidence.extend(part_evidence(&[(line, part)]));
                out.push(finding(
                    SplitClients::ID,
                    Severity::Warning,
                    FixClass::ReportOnly,
                    SWAY,
                    format!(
                        "{}:{}: the kanshi output criterion `{}` names the part `{}` of {}; output-management clients see {} as one output and never list its parts, so the profile can never match (kanshi)",
                        criterion.path, criterion.line, criterion.name, part.name, line.output, line.output
                    ),
                    evidence,
                    format!(
                        "Match the profile on the physical output ({}) and keep the division in the sway configuration.",
                        line.output
                    ),
                ));
            }
        }
    }
    for command in command_lines(fs, desktop.home(), &config, Session::Sway)? {
        let found = addressed_parts(&command.words, &splits);
        if found.is_empty() {
            continue;
        }
        let names: Vec<&str> = found.iter().map(|(_, p)| p.name.as_str()).collect();
        let mut evidence = vec![
            at(&command.path, Some(command.line), "command"),
            build_evidence(marker),
        ];
        evidence.extend(part_evidence(&found));
        out.push(finding(
            SplitClients::ID,
            Severity::Warning,
            FixClass::ReportOnly,
            SWAY,
            format!(
                "{}:{}: `{}` addresses {} {}, which display tools never see and which takes no setting but a background: the command fails while the part exists (command)",
                command.path,
                command.line,
                command.written,
                if names.len() == 1 { "the part" } else { "the parts" },
                quoted(&names)
            ),
            evidence,
            "Address the physical output instead, or set the part's background only.",
        ));
    }
    Ok(out.into_iter().map(Proposal::manual).collect())
}

#[cfg(test)]
mod tests;
