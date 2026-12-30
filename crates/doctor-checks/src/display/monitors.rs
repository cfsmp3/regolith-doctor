//! DISP-011: a `monitors.xml` that GNOME Flashback refuses as a whole in
//! the i3 session (error).
//!
//! GNOME Flashback reads `monitors.xml` from each entry of the X11
//! session's `XDG_CONFIG_DIRS`, then from its `XDG_CONFIG_HOME`; the first
//! problem in a file refuses the whole file, which then contributes no
//! layout. The modelled refusals follow the store and the verifiers of the
//! installed release: 3.58 (and newer, or unknown) or 3.52 (anything
//! older). A refusal outside the model stops the file silently, as it
//! stops GNOME Flashback's reading: nothing after it is reported.

use doctor_core::fix::Proposal;
use doctor_core::installed::PackageSystem;
use doctor_core::kanshi::KanshiVersion;
use doctor_core::markup::{self, Element, Node};
use doctor_core::session::env::Scope;
use doctor_core::session::{DEFAULT_CONFIG_DIRS, Inputs, SessionModel, join};
use doctor_core::version::Version;
use doctor_core::{CheckError, Evidence, FileKind, FixClass, FsError, RootFs, Session, Severity};

use super::MonitorsRefused;
use super::layouts::{config_home, session_model};
use crate::desktop::{Desktop, at, finding};

const I3: &[Session] = &[Session::I3];

/// The first release whose store and verifiers the 3.58 rules follow.
const CURRENT: &str = "3.58.0";

const INCOMPLETE: &str = "Monitors config incomplete";
const FRACTIONAL_LOGICAL: &str = "Scaled logical monitor size is fractional";
const FRACTIONAL_PHYSICAL: &str = "A fractional scale with physical layout mode not allowed";
const SCALES: &str = "Logical monitor scales must be identical";
const OVERLAP: &str = "Logical monitors overlap";
const PRIMARY: &str = "Config contains multiple primary logical monitors";
const ADJACENT: &str = "Logical monitors not adjacent";
const OFFSET: &str = "Logical monitors positions are offset";
const MISSING_PRIMARY: &str = "Config is missing primary logical";

/// The rule set of a GNOME Flashback release.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Rules {
    /// 3.58 and newer: `<layoutmode>`, the fractional-scale checks and the
    /// connected-group adjacency.
    V358,
    /// Before 3.58: always physical, adjacency to one neighbour.
    V352,
}

/// How a file stops being read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Stop {
    /// A modelled refusal: the line of the deciding element and the reason.
    Refused(u32, String),
    /// A refusal outside the model (or a file the model cannot follow).
    Unmodelled,
}

type Judged = Result<(), Stop>;

/// The layout mode of a configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Physical,
    Logical,
}

/// A monitor's identity, as `<monitorspec>` or `<disabled>` gives it.
#[derive(Debug, Clone, Default)]
struct Spec {
    connector: String,
    connector_line: u32,
    vendor: String,
    product: String,
    serial: String,
}

impl Spec {
    fn same_monitor(&self, other: &Self) -> bool {
        (&self.connector, &self.vendor, &self.product, &self.serial)
            == (
                &other.connector,
                &other.vendor,
                &other.product,
                &other.serial,
            )
    }
}

/// One `<monitor>`: its identity and mode size.
#[derive(Debug, Clone)]
struct Monitor {
    spec: Spec,
    width: i32,
    height: i32,
}

/// One `<logicalmonitor>`.
#[derive(Debug, Clone)]
struct Logical {
    line: u32,
    x: i32,
    y: i32,
    scale: f32,
    primary: bool,
    primary_line: u32,
    rotated: bool,
    monitors: Vec<Monitor>,
}

/// A rectangle: x, y, width, height.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Rect {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

impl Rect {
    fn overlaps(&self, other: &Rect) -> bool {
        !(self.x + self.w <= other.x
            || other.x + other.w <= self.x
            || self.y + self.h <= other.y
            || other.y + other.h <= self.y)
    }

    /// Whether the two share a stretch of edge of nonzero length.
    fn adjacent(&self, other: &Rect) -> bool {
        let (x1, y1, x2, y2) = (self.x, self.y, self.x + self.w, self.y + self.h);
        let (ox1, oy1, ox2, oy2) = (other.x, other.y, other.x + other.w, other.y + other.h);
        ((x1 == ox2 || x2 == ox1) && !(y2 <= oy1 || y1 >= oy2))
            || ((y1 == oy2 || y2 == oy1) && !(x2 <= ox1 || x1 >= ox2))
    }
}

/// GLib's ASCII blanks.
fn blank(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0b' | '\x0c')
}

/// Text in an element that holds only elements: blanks only, or the store
/// refuses it ("Unexpected content").
fn only_elements(element: &Element) -> Judged {
    let stray = element
        .children
        .iter()
        .any(|n| matches!(n, Node::Text(t) if !t.chars().all(blank)));
    if stray { Err(Stop::Unmodelled) } else { Ok(()) }
}

/// An element that must hold text only.
fn leaf(element: &Element) -> Result<String, Stop> {
    if element.elements().next().is_some() {
        return Err(Stop::Unmodelled);
    }
    Ok(element.text())
}

/// The store's integer reading of `<x>`, `<y>`, `<width>` and `<height>`:
/// `g_ascii_strtoll` in base 10 over at most 63 bytes, the whole text
/// consumed, from 0 to 32767. The error carries the text read.
fn read_int(text: &str) -> Result<i32, String> {
    let mut end = text.len().min(63);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let buf = &text[..end];
    let bytes = buf.as_bytes();
    let mut i = 0;
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c) {
        i += 1;
    }
    let negative = bytes.get(i) == Some(&b'-');
    if matches!(bytes.get(i), Some(b'-' | b'+')) {
        i += 1;
    }
    let digits = i;
    let mut value: i64 = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        value = value
            .saturating_mul(10)
            .saturating_add(i64::from(bytes[i] - b'0'));
        i += 1;
    }
    // Without digits nothing is consumed.
    let consumed = if i == digits { 0 } else { i };
    let value = if negative { -value } else { value };
    if consumed != bytes.len() || !(0..=i64::from(i16::MAX)).contains(&value) {
        return Err(format!("Expected a number, got {buf}"));
    }
    Ok(value as i32)
}

/// A coordinate: the graded refusal for a whole number written as one
/// (an optional `-` and digits) below 0 or above 32767; any other text
/// the store refuses stops the file outside the model.
fn coordinate(element: &Element) -> Result<Option<i32>, Stop> {
    let text = leaf(element)?;
    if text.is_empty() {
        return Ok(None);
    }
    match read_int(&text) {
        Ok(value) => Ok(Some(value)),
        Err(reason) => {
            let digits = text.strip_prefix('-').unwrap_or(&text);
            let whole = !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit());
            if whole {
                Err(Stop::Refused(element.line, reason))
            } else {
                Err(Stop::Unmodelled)
            }
        }
    }
}

/// `yes` or `no`; any other value stops the file outside the model.
fn boolean(element: &Element) -> Result<Option<bool>, Stop> {
    match leaf(element)?.as_str() {
        "" => Ok(None),
        "yes" => Ok(Some(true)),
        "no" => Ok(Some(false)),
        _ => Err(Stop::Unmodelled),
    }
}

fn spec(element: &Element) -> Result<Spec, Stop> {
    only_elements(element)?;
    let mut spec = Spec::default();
    for child in element.elements() {
        let field = match child.name.as_str() {
            "connector" => {
                spec.connector_line = child.line;
                &mut spec.connector
            }
            "vendor" => &mut spec.vendor,
            "product" => &mut spec.product,
            "serial" => &mut spec.serial,
            _ => return Err(Stop::Unmodelled),
        };
        *field = leaf(child)?;
    }
    Ok(spec)
}

fn monitor(element: &Element) -> Result<Monitor, Stop> {
    only_elements(element)?;
    let mut spec_seen = None;
    let mut size = None;
    for child in element.elements() {
        match child.name.as_str() {
            "monitorspec" => spec_seen = Some(spec(child)?),
            "mode" => {
                let (mut width, mut height) = (0, 0);
                for part in child.elements() {
                    let text = leaf(part)?;
                    match part.name.as_str() {
                        "width" if !text.is_empty() => {
                            width = read_int(&text).map_err(|_| Stop::Unmodelled)?;
                        }
                        "height" if !text.is_empty() => {
                            height = read_int(&text).map_err(|_| Stop::Unmodelled)?;
                        }
                        _ => {}
                    }
                }
                if width <= 0 || height <= 0 {
                    return Err(Stop::Unmodelled);
                }
                size = Some((width, height));
            }
            _ => {}
        }
    }
    match (spec_seen, size) {
        (Some(spec), Some((width, height))) => Ok(Monitor {
            spec,
            width,
            height,
        }),
        _ => Err(Stop::Unmodelled),
    }
}

/// A `<logicalmonitor>`, its coordinates read as the store reads them.
fn logical(element: &Element) -> Result<Logical, Stop> {
    only_elements(element)?;
    let mut lm = Logical {
        line: element.line,
        x: 0,
        y: 0,
        scale: 0.0,
        primary: false,
        primary_line: 0,
        rotated: false,
        monitors: Vec::new(),
    };
    for child in element.elements() {
        match child.name.as_str() {
            "x" => lm.x = coordinate(child)?.unwrap_or(lm.x),
            "y" => lm.y = coordinate(child)?.unwrap_or(lm.y),
            "scale" => {
                let text = leaf(child)?;
                if !text.is_empty() {
                    let value: f64 = text.parse().map_err(|_| Stop::Unmodelled)?;
                    let value = value as f32;
                    if value.is_nan() || value <= 0.0 {
                        return Err(Stop::Unmodelled);
                    }
                    lm.scale = value;
                }
            }
            "primary" => {
                if let Some(primary) = boolean(child)? {
                    lm.primary = primary;
                    lm.primary_line = child.line;
                }
            }
            "presentation" => {
                boolean(child)?;
            }
            "transform" => {
                only_elements(child)?;
                for part in child.elements() {
                    match part.name.as_str() {
                        "rotation" => match leaf(part)?.as_str() {
                            "" => {}
                            "normal" | "upside_down" => lm.rotated = false,
                            "left" | "right" => lm.rotated = true,
                            _ => return Err(Stop::Unmodelled),
                        },
                        "flipped" => {
                            boolean(part)?;
                        }
                        _ => return Err(Stop::Unmodelled),
                    }
                }
            }
            "monitor" => lm.monitors.push(monitor(child)?),
            // Anything else under a logical monitor is skipped.
            _ => {}
        }
    }
    if lm.scale == 0.0 {
        lm.scale = 1.0;
    }
    // A logical monitor without a monitor is outside the model.
    if lm.monitors.is_empty() {
        return Err(Stop::Unmodelled);
    }
    Ok(lm)
}

/// A configuration as read, before it is verified.
struct Configuration {
    line: u32,
    mode: Option<Mode>,
    logical: Vec<Logical>,
    disabled: Vec<Spec>,
}

/// The size of a logical monitor's first monitor, turned with it.
fn turned(lm: &Logical) -> (i32, i32) {
    let first = &lm.monitors[0];
    if lm.rotated {
        (first.height, first.width)
    } else {
        (first.width, first.height)
    }
}

/// The rectangles of the logical monitors in a layout mode.
fn rects(logical: &[Logical], mode: Mode) -> Vec<Rect> {
    logical
        .iter()
        .map(|lm| {
            let (w, h) = turned(lm);
            let (w, h) = match mode {
                Mode::Physical => (w, h),
                Mode::Logical => (
                    (w as f32 / lm.scale).round() as i32,
                    (h as f32 / lm.scale).round() as i32,
                ),
            };
            Rect {
                x: lm.x,
                y: lm.y,
                w,
                h,
            }
        })
        .collect()
}

/// Whether every rectangle is reached from `start` over shared edges.
fn connected(rects: &[Rect], start: usize) -> bool {
    let mut seen = vec![false; rects.len()];
    let mut stack = vec![start];
    seen[start] = true;
    while let Some(at) = stack.pop() {
        for (other, rect) in rects.iter().enumerate() {
            if !seen[other] && other != at && rects[at].adjacent(rect) {
                seen[other] = true;
                stack.push(other);
            }
        }
    }
    seen.iter().all(|s| *s)
}

/// One logical monitor's own checks (3.58): equal modes, then the
/// fractional rules of the mode.
fn own_checks_358(lm: &Logical, rect: &Rect, mode: Mode) -> Judged {
    let first = &lm.monitors[0];
    if lm
        .monitors
        .iter()
        .any(|m| m.width != first.width || m.height != first.height)
    {
        return Err(Stop::Unmodelled);
    }
    let scale = lm.scale;
    let expected = match mode {
        Mode::Logical => {
            let (sw, sh) = (first.width as f32 / scale, first.height as f32 / scale);
            if sw.floor() != sw || sh.floor() != sh {
                return Err(Stop::Refused(lm.line, FRACTIONAL_LOGICAL.to_owned()));
            }
            let (w, h) = if lm.rotated {
                (rect.h, rect.w)
            } else {
                (rect.w, rect.h)
            };
            (
                (w as f32 * scale).round() as i32,
                (h as f32 * scale).round() as i32,
            )
        }
        Mode::Physical => {
            let distance = (scale - scale.round()).abs();
            if distance >= f32::EPSILON {
                return Err(if distance >= 0.01 {
                    Stop::Refused(lm.line, FRACTIONAL_PHYSICAL.to_owned())
                } else {
                    Stop::Unmodelled
                });
            }
            if lm.rotated {
                (rect.h, rect.w)
            } else {
                (rect.w, rect.h)
            }
        }
    };
    if expected != (first.width, first.height) {
        return Err(Stop::Unmodelled);
    }
    Ok(())
}

/// GNOME Flashback 3.58's verification of a configuration in one mode.
fn verify_358(config: &Configuration, mode: Mode) -> Judged {
    let at = |reason: &str| Err(Stop::Refused(config.line, reason.to_owned()));
    if config.logical.is_empty() {
        return at(INCOMPLETE);
    }
    let rects = rects(&config.logical, mode);
    let (mut min_x, mut min_y) = (i32::MAX, i32::MAX);
    let mut primary = false;
    for (i, lm) in config.logical.iter().enumerate() {
        own_checks_358(lm, &rects[i], mode)?;
        if i > 0 && config.logical[i - 1].scale != lm.scale {
            return at(SCALES);
        }
        if rects[..i].iter().any(|r| r.overlaps(&rects[i])) {
            return at(OVERLAP);
        }
        if primary && lm.primary {
            return at(PRIMARY);
        }
        primary |= lm.primary;
        if !connected(&rects, i) {
            return at(ADJACENT);
        }
        min_x = min_x.min(lm.x);
        min_y = min_y.min(lm.y);
    }
    if min_x != 0 || min_y != 0 {
        return at(OFFSET);
    }
    if !primary {
        return at(MISSING_PRIMARY);
    }
    disabled_assigned(config)
}

/// A monitor both enabled and listed as disabled: refused, outside the
/// model.
fn disabled_assigned(config: &Configuration) -> Judged {
    let enabled = |spec: &Spec| {
        config
            .logical
            .iter()
            .any(|lm| lm.monitors.iter().any(|m| m.spec.same_monitor(spec)))
    };
    if config.disabled.iter().any(enabled) {
        Err(Stop::Unmodelled)
    } else {
        Ok(())
    }
}

/// GNOME Flashback 3.52's verification of a configuration (physical).
fn verify_352(config: &Configuration) -> Judged {
    let at = |reason: &str| Err(Stop::Refused(config.line, reason.to_owned()));
    // Deriving the layout refuses unequal modes in a logical monitor.
    for lm in &config.logical {
        let first = &lm.monitors[0];
        if lm
            .monitors
            .iter()
            .any(|m| m.width != first.width || m.height != first.height)
        {
            return Err(Stop::Unmodelled);
        }
    }
    if config.logical.is_empty() {
        return at(INCOMPLETE);
    }
    let rects = rects(&config.logical, Mode::Physical);
    let (mut min_x, mut min_y) = (i32::MAX, i32::MAX);
    let mut primary = false;
    for (i, lm) in config.logical.iter().enumerate() {
        if i > 0 && config.logical[i - 1].scale != lm.scale {
            return at(SCALES);
        }
        if rects[..i].iter().any(|r| r.overlaps(&rects[i])) {
            return at(OVERLAP);
        }
        if primary && lm.primary {
            return at(PRIMARY);
        }
        primary |= lm.primary;
        let neighbour = rects.len() == 1
            || rects
                .iter()
                .enumerate()
                .any(|(j, r)| j != i && rects[i].adjacent(r));
        if !neighbour {
            return at(ADJACENT);
        }
        min_x = min_x.min(lm.x);
        min_y = min_y.min(lm.y);
    }
    disabled_assigned(config)?;
    if min_x != 0 || min_y != 0 {
        return at(OFFSET);
    }
    if !primary {
        return at(MISSING_PRIMARY);
    }
    Ok(())
}

/// Reads one `<configuration>`.
fn configuration(element: &Element, rules: Rules) -> Result<Configuration, Stop> {
    only_elements(element)?;
    let mut config = Configuration {
        line: element.line,
        mode: None,
        logical: Vec::new(),
        disabled: Vec::new(),
    };
    for child in element.elements() {
        match child.name.as_str() {
            "logicalmonitor" => config.logical.push(logical(child)?),
            "layoutmode" if rules == Rules::V358 => {
                let text = leaf(child)?;
                match text.as_str() {
                    // `<layoutmode/>` reaches no text handler and leaves the
                    // mode to be detected; `<layoutmode></layoutmode>` hands
                    // the handler an empty value, which it refuses below.
                    _ if child.empty_tag => {}
                    "logical" => config.mode = Some(Mode::Logical),
                    "physical" => config.mode = Some(Mode::Physical),
                    _ => {
                        return Err(Stop::Refused(
                            child.line,
                            format!("Invalid layout mode {text}"),
                        ));
                    }
                }
            }
            "disabled" => {
                only_elements(child)?;
                for part in child.elements() {
                    if part.name != "monitorspec" {
                        return Err(Stop::Unmodelled);
                    }
                    config.disabled.push(spec(part)?);
                }
            }
            // Anything else under a configuration is skipped (under 3.52,
            // `<layoutmode>` too).
            _ => {}
        }
    }
    Ok(config)
}

fn verify(config: &Configuration, rules: Rules) -> Judged {
    match rules {
        Rules::V352 => verify_352(config),
        Rules::V358 => match config.mode {
            Some(mode) => verify_358(config, mode),
            None => match (
                verify_358(config, Mode::Physical),
                verify_358(config, Mode::Logical),
            ) {
                (Ok(()), _) | (_, Ok(())) => Ok(()),
                (Err(Stop::Refused(_, physical)), Err(Stop::Refused(_, logical))) => {
                    Err(Stop::Refused(
                        config.line,
                        format!(
                            "Detected neither physical ({physical}) nor logical ({logical}) layout mode"
                        ),
                    ))
                }
                _ => Err(Stop::Unmodelled),
            },
        },
    }
}

/// Judges a `monitors.xml` the way the release reads it: `Some` with the
/// line and reason of the first refusal, when it is a modelled one.
pub(super) fn judge(text: &str, rules: Rules) -> Option<(u32, String)> {
    let root = markup::parse(text).ok()?;
    match read(&root, rules, |_, _| {}) {
        Err(Stop::Refused(line, reason)) => Some((line, reason)),
        _ => None,
    }
}

fn read(root: &Element, rules: Rules, mut visit: impl FnMut(&Configuration, bool)) -> Judged {
    if root.name != "monitors" {
        return Err(Stop::Refused(
            root.line,
            format!("Invalid document element '{}'", root.name),
        ));
    }
    // The version attribute, alone: anything else is outside the model.
    let [(name, version)] = root.attributes.as_slice() else {
        return Err(Stop::Unmodelled);
    };
    if name != "version" {
        return Err(Stop::Unmodelled);
    }
    if rules == Rules::V352 && version == "1" {
        // The user's file is migrated; a system file is refused with a
        // warning to the administrator. Both are outside the model.
        return Err(Stop::Unmodelled);
    }
    if version != "2" {
        return Err(Stop::Refused(
            root.line,
            format!("Invalid or unsupported version '{version}'"),
        ));
    }
    only_elements(root)?;
    for child in root.elements() {
        if child.name == "configuration" {
            let config = configuration(child, rules)?;
            let verified = verify(&config, rules);
            visit(&config, verified.is_ok());
            verified?;
        }
        // `<policy>` and `<stores>` are outside the model; anything else
        // is skipped.
    }
    Ok(())
}

/// The user's saved X11 monitor configuration, for the monitor checks.
#[derive(Default)]
pub(crate) struct UserMonitors {
    pub panels: Vec<Evidence>,
    pub primary: Option<Evidence>,
}

pub(crate) fn user_monitors(
    inputs: &Inputs,
    model: &SessionModel,
) -> Result<UserMonitors, FsError> {
    let mut saved = UserMonitors::default();
    let Some(dir) = config_home(model, Scope::Session, inputs.home.as_deref()) else {
        return Ok(saved);
    };
    let path = join(&dir, "monitors.xml");
    let Some(text) = file_text(&inputs.fs, &path)? else {
        return Ok(saved);
    };
    let Ok(root) = markup::parse(&text) else {
        return Ok(saved);
    };
    let rules = rules_of(
        inputs.installed.get("gnome-flashback").map(String::as_str),
        inputs.system,
    );
    let result = read(&root, rules, |config, valid| {
        if valid && saved.primary.is_none() && config.logical.len() >= 2 {
            saved.primary = config
                .logical
                .iter()
                .find(|logical| logical.primary)
                .map(|logical| Evidence::file(&path).at_line(logical.primary_line));
        }
        for spec in config
            .logical
            .iter()
            .flat_map(|logical| logical.monitors.iter().map(|m| &m.spec))
            .chain(&config.disabled)
        {
            if crate::wm::lid::built_in_panel(&spec.connector) {
                saved
                    .panels
                    .push(at(&path, Some(spec.connector_line), &spec.connector));
            }
        }
    });
    if result.is_err() {
        saved.primary = None;
    }
    Ok(saved)
}

fn file_text(fs: &RootFs, path: &str) -> Result<Option<String>, FsError> {
    match fs.kind(path) {
        Ok(FileKind::File) => {}
        Ok(_) | Err(FsError::TooManyLinks(_)) => return Ok(None),
        Err(e) => return Err(e),
    }
    match fs.read(path) {
        Ok(Some(bytes)) => Ok(String::from_utf8(bytes).ok()),
        Ok(None) | Err(FsError::Io { .. }) => Ok(None),
        Err(e) => Err(e),
    }
}

/// The rule set of the installed gnome-flashback: 3.52 for an upstream
/// version older than 3.58.0, else (or when unknown) 3.58.
fn rules_of(recorded: Option<&str>, system: PackageSystem) -> Rules {
    let Some(recorded) = recorded else {
        return Rules::V358;
    };
    let upstream = KanshiVersion::upstream(recorded);
    let older = match system {
        PackageSystem::Dpkg => {
            Version::parse(recorded).is_ok()
                && match (Version::parse(upstream), Version::parse(CURRENT)) {
                    (Ok(upstream), Ok(current)) => upstream < current,
                    _ => false,
                }
        }
        PackageSystem::Rpm => {
            !upstream.is_empty()
                && doctor_core::rpmdb::vercmp(upstream, CURRENT) == std::cmp::Ordering::Less
        }
    };
    if older { Rules::V352 } else { Rules::V358 }
}

/// A logical monitor's `<scale>` for one connector, as GNOME Flashback
/// reads a configuration of a `monitors.xml`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ConnectorScale {
    /// The file.
    pub path: String,
    /// The line of the `<logicalmonitor>`.
    pub line: u32,
    /// The connector of one of its monitors.
    pub connector: String,
    /// Its scale (1 when it names none).
    pub scale: f32,
}

/// The X11 session's saved monitor configurations: every `monitors.xml`
/// that exists, in DISP-011's stores (the user's file first, then each
/// `XDG_CONFIG_DIRS` entry's), with each logical monitor's scale per
/// connector, read by DISP-011's parser under the installed GNOME
/// Flashback's rules. Empty without an i3 session.
pub(crate) struct SavedScales {
    /// The files that exist, in store order.
    pub files: Vec<String>,
    /// The scales, in store and file order.
    pub scales: Vec<ConnectorScale>,
}

pub(crate) fn saved_scales(desktop: &Desktop<'_>) -> Result<SavedScales, CheckError> {
    let mut saved = SavedScales {
        files: Vec::new(),
        scales: Vec::new(),
    };
    if !desktop.installed(Session::I3) {
        return Ok(saved);
    }
    let fs = &desktop.cx.fs;
    let recorded = desktop
        .set()?
        .packages()
        .iter()
        .find(|p| !p.foreign && p.name() == "gnome-flashback" && p.stanza.is_installed())
        .and_then(|package| package.stanza.version.clone());
    let rules = rules_of(recorded.as_deref(), PackageSystem::of(fs)?);
    let inputs = Inputs::read(desktop.cx)?;
    let Some(model) = session_model(&inputs, Session::I3)? else {
        return Ok(saved);
    };
    let mut paths: Vec<String> = Vec::new();
    if let Some(dir) = config_home(&model, Scope::Session, desktop.home()) {
        paths.push(join(&dir, "monitors.xml"));
    }
    paths.extend(
        model
            .session_dirs("XDG_CONFIG_DIRS", DEFAULT_CONFIG_DIRS)
            .iter()
            .map(|dir| join(dir, "monitors.xml")),
    );
    for path in paths {
        if saved.files.contains(&path) {
            continue;
        }
        let Some(text) = file_text(fs, &path)? else {
            continue;
        };
        saved.files.push(path.clone());
        let Ok(root) = markup::parse(&text) else {
            continue;
        };
        let _ = read(&root, rules, |config, _| {
            for logical in &config.logical {
                for monitor in &logical.monitors {
                    saved.scales.push(ConnectorScale {
                        path: path.clone(),
                        line: logical.line,
                        connector: monitor.spec.connector.clone(),
                        scale: logical.scale,
                    });
                }
            }
        });
    }
    Ok(saved)
}

/// DISP-011.
pub(super) fn refused(desktop: &mut Desktop<'_>) -> Result<Vec<Proposal>, CheckError> {
    if !desktop.installed(Session::I3) {
        return Ok(Vec::new());
    }
    let fs = &desktop.cx.fs;
    let recorded = {
        let set = desktop.set()?;
        let Some(package) = set
            .packages()
            .iter()
            .find(|p| !p.foreign && p.name() == "gnome-flashback" && p.stanza.is_installed())
        else {
            return Ok(Vec::new());
        };
        package.stanza.version.clone()
    };
    let rules = rules_of(recorded.as_deref(), PackageSystem::of(fs)?);
    let inputs = Inputs::read(desktop.cx)?;
    let Some(model) = session_model(&inputs, Session::I3)? else {
        return Ok(Vec::new());
    };
    let mut paths: Vec<String> = model
        .session_dirs("XDG_CONFIG_DIRS", DEFAULT_CONFIG_DIRS)
        .iter()
        .map(|dir| join(dir, "monitors.xml"))
        .collect();
    // GNOME Flashback is a component of the session: the session scope.
    if let Some(dir) = config_home(&model, Scope::Session, desktop.home()) {
        paths.push(join(&dir, "monitors.xml"));
    }
    let mut out = Vec::new();
    let mut judged: Vec<String> = Vec::new();
    for path in paths {
        if judged.contains(&path) {
            continue;
        }
        judged.push(path.clone());
        let Some(text) = file_text(fs, &path)? else {
            continue;
        };
        let Some((line, reason)) = judge(&text, rules) else {
            continue;
        };
        out.push(Proposal::manual(finding(
            MonitorsRefused::ID,
            Severity::Error,
            FixClass::ReportOnly,
            I3,
            format!("GNOME Flashback refuses {path} as a whole: {reason}"),
            vec![at(&path, Some(line), reason.clone())],
            "Fix or remove the file and save the layout again in Settings ▸ Displays; a home shared with a GNOME on Wayland session is the usual cause, as that session writes logical-mode configurations with mixed scales that X11 cannot use.",
        )));
    }
    Ok(out)
}

#[cfg(test)]
mod tests;
