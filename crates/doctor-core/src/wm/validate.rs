//! What i3 and sway themselves say about a session's configuration.
//!
//! [`validate`] runs the session's checker ([`spawn::i3_check`] or
//! [`spawn::sway_check`]) on its root configuration and keeps only the
//! messages (parse errors, duplicate and overwritten bindings, includes
//! that are directories or unreadable, malformed variables and sway bar id
//! collisions), each mapped to the file and first physical line it
//! concerns:
//!
//! - i3 parse errors name their file; the line comes from the context line
//!   above the `^^^` marker, counted in i3's logical lines (a continued
//!   line counts once, a carriage return counts as a line end).
//! - sway parse errors and bar id collisions name their file and number a
//!   continued line by its last physical line.
//! - i3 duplicates and sway overwrites name no file: they are matched
//!   against the bindings that have `same_as` in the model the checker
//!   judged, the one with every resource at its default.
//! - i3 variable messages name no file: the file is the last one i3 said it
//!   was including, and the n-th such message of a file is the n-th line of
//!   that file i3's variable pass rejects.
//! - Directories and unreadable files name the path; the include line that
//!   reached it is the related place.
//!
//! The exit statuses decide nothing: only the messages do. Whether a static
//! check already reports a message is decided by the checks crate, which
//! fills in [`Message::reported_by`].

use std::collections::HashMap;

use serde::Serialize;

use super::bind::{self, BindKind, Identity};
use super::lines::{self, Line};
use super::{Config, Origin, VarKind, Wm};
use crate::finding::{Session, Severity};
use crate::id::CheckId;
use crate::rootfs::RootFs;
use crate::spawn::{self, Output, Program, RunError};

/// How a session's validation came out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Status {
    /// The checker ran and its messages were read.
    Checked,
    /// The checker was not started: the session is not installed, or an
    /// include line would run a command.
    NotRun,
    /// The checker is not an executable regular file, or could not start.
    Unavailable,
    /// The checker ran longer than the timeout and was killed.
    Timeout,
    /// The session has no root configuration.
    NoConfig,
}

impl std::fmt::Display for Status {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Status::Checked => "checked",
            Status::NotRun => "not-run",
            Status::Unavailable => "unavailable",
            Status::Timeout => "timeout",
            Status::NoConfig => "no-config",
        })
    }
}

/// Why the checker was not started although the session is installed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Reason {
    /// Always `runs-commands`: an include argument holds `$(` or a
    /// backquote, which both window managers would run.
    pub kind: &'static str,
    /// The include line's file.
    pub path: String,
    /// Its first physical line.
    pub line: u32,
}

/// The kind of a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    /// A line the window manager cannot parse.
    ParseError,
    /// i3: two bindings of one key outside modes.
    Duplicate,
    /// sway: a binding replaces an earlier one of the same key.
    Overwrite,
    /// An include reached a directory.
    Directory,
    /// An include reached a file that cannot be read.
    Unreadable,
    /// i3: a malformed `set` or `set_from_resource` line.
    Variable,
    /// sway: a bar id another bar already has.
    BarId,
}

impl Kind {
    /// The severity of the kind.
    pub fn severity(self) -> Severity {
        match self {
            Kind::ParseError | Kind::Duplicate => Severity::Error,
            Kind::Overwrite | Kind::Directory | Kind::Unreadable | Kind::Variable | Kind::BarId => {
                Severity::Warning
            }
        }
    }
}

/// One message of a checker, attributed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Message {
    /// The kind.
    pub kind: Kind,
    /// The kind's severity.
    pub severity: Severity,
    /// The program's text without its timestamp and log prefix.
    pub text: String,
    /// The file the message concerns, when it can be told.
    pub path: Option<String>,
    /// The first physical line of the construct, when it can be told.
    pub line: Option<u32>,
    /// The line number the program printed.
    pub wm_line: Option<u32>,
    /// Other places the message concerns: the earlier binding, the include
    /// line.
    pub related: Vec<Origin>,
    /// The static check that already reports this, if any.
    pub reported_by: Option<CheckId>,
    /// Whether the attributed line or a related one uses a resource
    /// variable whose value for the session differs from its default.
    pub resource_defaults: bool,
}

/// The validation of one session.
#[derive(Debug, Clone, Serialize)]
pub struct Validation {
    /// The session.
    #[serde(skip)]
    pub session: Session,
    /// Whether the session is installed.
    pub installed: bool,
    /// The root configuration.
    pub root: Option<String>,
    /// The checker.
    pub program: &'static str,
    /// How it came out.
    pub status: Status,
    /// Why the checker was not started, for `runs-commands`.
    pub reason: Option<Reason>,
    /// The checker's exit status.
    pub exit_status: Option<i32>,
    /// The files the checker read, in order.
    pub files: Vec<String>,
    /// The messages, in the checker's order, repeats collapsed.
    pub messages: Vec<Message>,
}

impl Validation {
    fn new(config: &Config, program: Program) -> Validation {
        Validation {
            session: config.session,
            installed: config.installed,
            root: config.root.as_ref().map(|r| r.path.clone()),
            program: program.path(),
            status: Status::NotRun,
            reason: None,
            exit_status: None,
            files: Vec::new(),
            messages: Vec::new(),
        }
    }
}

/// Validates one session. `config` is the session's model, `defaults` the
/// same model with every resource at its default (see
/// [`super::World::config_at_defaults`]); `home` is the user's home. Only
/// an unusable `/tmp` is an error.
pub fn validate(
    fs: &RootFs,
    config: &Config,
    defaults: &Config,
    home: Option<&str>,
) -> Result<Validation, RunError> {
    let wm = Wm::of(config.session);
    let program = match wm {
        Wm::I3 => Program::I3,
        Wm::Sway => Program::Sway,
    };
    let mut result = Validation::new(config, program);
    if !config.installed {
        return Ok(result);
    }
    let Some(root) = config.root.as_ref().map(|r| r.path.clone()) else {
        result.status = Status::NoConfig;
        return Ok(result);
    };
    let executable = fs
        .stat(program.path())
        .ok()
        .flatten()
        .is_some_and(|s| s.is_executable_file());
    if !executable {
        result.status = Status::Unavailable;
        return Ok(result);
    }
    if let Some(origin) = runs_commands(config) {
        result.reason = Some(Reason {
            kind: "runs-commands",
            path: origin.path,
            line: origin.line,
        });
        return Ok(result);
    }
    let output = match wm {
        Wm::I3 => spawn::i3_check(&root, home),
        Wm::Sway => spawn::sway_check(&root, home),
    };
    let output = match output {
        Ok(output) => output,
        // An executable file that cannot be started (not a program the
        // kernel can run) is a checker that failed: no messages.
        Err(RunError::Spawn { .. }) => {
            result.status = Status::Checked;
            return Ok(result);
        }
        Err(e) => return Err(e),
    };
    if output.timed_out {
        result.status = Status::Timeout;
        return Ok(result);
    }
    result.status = Status::Checked;
    result.exit_status = output.status;
    let (files, raw) = match wm {
        Wm::I3 => parse_i3(&output, &root),
        Wm::Sway => parse_sway(&output),
    };
    result.files = files;
    let mut sources = Sources {
        fs,
        wm,
        cache: HashMap::new(),
    };
    let mut rejected: HashMap<String, usize> = HashMap::new();
    for raw in raw {
        let message = attribute(raw, defaults, &mut sources, &mut rejected);
        let repeat = result.messages.iter().any(|m| {
            m.kind == message.kind
                && m.text == message.text
                && m.path == message.path
                && m.line == message.line
                && m.wm_line == message.wm_line
        });
        if !repeat {
            result.messages.push(message);
        }
    }
    let changed = Changed::of(config);
    for message in &mut result.messages {
        let places = message
            .path
            .clone()
            .zip(message.line)
            .into_iter()
            .chain(message.related.iter().map(|o| (o.path.clone(), o.line)));
        message.resource_defaults = places
            .into_iter()
            .any(|(path, line)| changed.used_at(config, fs, &path, line));
    }
    Ok(result)
}

/// The first include line of the session's files whose argument holds `$(`
/// or a backquote.
pub fn runs_commands(config: &Config) -> Option<Origin> {
    config
        .statements
        .iter()
        .find(|s| {
            s.keyword == "include" && {
                let raw = config.raw(s.file, s.line);
                let arg = lines::first_word(raw.trim()).1;
                arg.contains("$(") || arg.contains('`')
            }
        })
        .map(|s| config.origin(s.file, s.line))
}

/// A message as printed, before attribution.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Raw {
    kind: Kind,
    text: String,
    /// The file the program named.
    file: Option<String>,
    /// The line number the program printed.
    wm_line: Option<u32>,
    detail: Detail,
}

/// What attribution needs beyond the file and line.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Detail {
    None,
    /// i3: the state mask, the keysym (or keycode) and the command.
    Duplicate {
        mask: u32,
        code: bool,
        key: String,
        command: String,
    },
    /// sway: the key combination, the device (none for a switch), the new
    /// command and the replaced one.
    Overwrite {
        combo: String,
        device: Option<String>,
        to: String,
        from: String,
    },
}

impl Raw {
    fn new(kind: Kind, text: impl Into<String>) -> Raw {
        Raw {
            kind,
            text: text.into(),
            file: None,
            wm_line: None,
            detail: Detail::None,
        }
    }
}

/// The lines of standard output, then of standard error.
fn output_lines(output: &Output) -> Vec<String> {
    [&output.stdout, &output.stderr]
        .iter()
        .flat_map(|bytes| {
            String::from_utf8_lossy(bytes)
                .lines()
                .map(|l| l.trim_end_matches('\r').to_owned())
                .collect::<Vec<_>>()
        })
        .collect()
}

/// i3's log line without its `MM/DD/YY HH:MM:SS - ` timestamp.
fn i3_body(line: &str) -> &str {
    match line.find(" - ") {
        Some(at)
            if at > 0
                && line[..at]
                    .bytes()
                    .all(|b| b.is_ascii_digit() || b"/: ".contains(&b)) =>
        {
            &line[at + 3..]
        }
        _ => line,
    }
}

/// The files and messages of `i3 -C -V`.
fn parse_i3(output: &Output, root: &str) -> (Vec<String>, Vec<Raw>) {
    let lines = output_lines(output);
    let mut files = vec![root.to_owned()];
    let mut messages = Vec::new();
    let mut current = root.to_owned();
    let mut at = 0;
    while at < lines.len() {
        let body = i3_body(&lines[at]);
        at += 1;
        if let Some(path) = body.strip_prefix("Including config file ") {
            files.push(path.to_owned());
            current = path.to_owned();
            continue;
        }
        let Some(error) = body.strip_prefix("ERROR: ") else {
            continue;
        };
        if let Some(parse) = error.strip_prefix("CONFIG: ") {
            if !parse.starts_with("Expected one of these tokens") {
                continue;
            }
            let mut raw = Raw::new(Kind::ParseError, error);
            let mut above = None;
            while at < lines.len() {
                let Some(next) = i3_body(&lines[at]).strip_prefix("ERROR: CONFIG: ") else {
                    break;
                };
                if next.starts_with("Expected one of these tokens") {
                    break;
                }
                at += 1;
                if let Some(file) = next.strip_prefix("(in file ") {
                    raw.file = Some(file.strip_suffix(')').unwrap_or(file).to_owned());
                } else if let Some(context) = next.strip_prefix("Line ") {
                    above = context
                        .split_once(':')
                        .and_then(|(n, _)| n.trim().parse::<u32>().ok());
                } else if raw.wm_line.is_none() && next.bytes().all(|b| b == b' ' || b == b'^') {
                    raw.wm_line = above;
                }
            }
            messages.push(raw);
        } else if error == "Duplicate keybinding in config file:" {
            let detail = lines
                .get(at)
                .map(|l| l.trim().to_owned())
                .unwrap_or_default();
            at += 1;
            let mut raw = Raw::new(Kind::Duplicate, format!("{error} {detail}"));
            if let Some(parsed) = duplicate_detail(&detail) {
                raw.detail = parsed;
            }
            messages.push(raw);
        } else if let Some(rest) = error.strip_prefix("including config file ") {
            let (kind, path) = if let Some(path) = rest.strip_suffix(": Is a directory") {
                (Kind::Directory, path)
            } else if let Some(path) = rest.strip_suffix(": Permission denied") {
                (Kind::Unreadable, path)
            } else {
                continue;
            };
            let mut raw = Raw::new(kind, error);
            raw.file = Some(path.to_owned());
            messages.push(raw);
        } else if error == "Malformed variable assignment, name has to start with $"
            || error.starts_with("Failed to parse resource specification '")
        {
            let mut raw = Raw::new(Kind::Variable, error);
            raw.file = Some(current.clone());
            messages.push(raw);
        }
    }
    (files, messages)
}

/// `state mask 0xM with keysym K, command "C"` (or `with keycode K`).
fn duplicate_detail(detail: &str) -> Option<Detail> {
    let rest = detail.strip_prefix("state mask 0x")?;
    let (mask, rest) = rest.split_once(' ')?;
    let mask = u32::from_str_radix(mask, 16).ok()?;
    let (code, rest) = if let Some(rest) = rest.strip_prefix("with keysym ") {
        (false, rest)
    } else {
        (true, rest.strip_prefix("with keycode ")?)
    };
    let (key, rest) = rest.split_once(", command \"")?;
    let command = rest.strip_suffix('"')?;
    Some(Detail::Duplicate {
        mask,
        code,
        key: key.to_owned(),
        command: command.to_owned(),
    })
}

/// sway's log line without its `HH:MM:SS.mmm [LEVEL] [file:line] ` prefix.
fn sway_body(line: &str) -> Option<&str> {
    let (stamp, rest) = line.split_once(' ')?;
    if stamp.is_empty()
        || !stamp
            .bytes()
            .all(|b| b.is_ascii_digit() || b == b':' || b == b'.')
    {
        return None;
    }
    let rest = rest.strip_prefix('[')?.split_once("] ")?.1;
    Some(rest.strip_prefix('[')?.split_once("] ")?.1)
}

/// The files and messages of `sway -C -d`.
fn parse_sway(output: &Output) -> (Vec<String>, Vec<Raw>) {
    let mut files = Vec::new();
    let mut messages = Vec::new();
    for line in output_lines(output) {
        let Some(body) = sway_body(&line) else {
            continue;
        };
        if let Some(path) = body.strip_prefix("Loading config from ") {
            files.push(path.to_owned());
        } else if let Some(raw) = sway_error_on_line(body) {
            messages.push(raw);
        } else if let Some(raw) = sway_overwrite(body) {
            messages.push(raw);
        } else if let Some(path) = body.strip_suffix(" is a directory not a config file") {
            let mut raw = Raw::new(Kind::Directory, body);
            raw.file = Some(path.to_owned());
            messages.push(raw);
        } else if let Some(path) = body
            .strip_prefix("Unable to open ")
            .and_then(|r| r.strip_suffix(" for reading"))
        {
            let mut raw = Raw::new(Kind::Unreadable, body);
            raw.file = Some(path.to_owned());
            messages.push(raw);
        }
    }
    (files, messages)
}

/// `Error on line N 'text': message (P)`; a bar id collision when the
/// message is sway's "already defined for another bar".
fn sway_error_on_line(body: &str) -> Option<Raw> {
    let rest = body.strip_prefix("Error on line ")?;
    let (number, rest) = rest.split_once(' ')?;
    let number: u32 = number.parse().ok()?;
    let inner = rest.strip_suffix(')')?;
    let (before, path) = inner.rsplit_once(" (")?;
    let message = before.split_once("': ").map_or(before, |(_, m)| m);
    let bar_id = message.starts_with("Id '")
        && message.contains("' already defined for another bar. Id unchanged (");
    let mut raw = Raw::new(
        if bar_id {
            Kind::BarId
        } else {
            Kind::ParseError
        },
        body,
    );
    raw.file = Some(path.to_owned());
    raw.wm_line = Some(number);
    Some(raw)
}

/// ``Overwriting binding 'K' for device 'D' to `C2` from `C1` ``, or the
/// switch form without the device.
fn sway_overwrite(body: &str) -> Option<Raw> {
    let rest = body.strip_prefix("Overwriting binding '")?;
    let (combo, rest) = rest.split_once('\'')?;
    let (device, rest) = match rest.strip_prefix(" for device '") {
        Some(rest) => {
            let (device, rest) = rest.split_once('\'')?;
            (Some(device.to_owned()), rest)
        }
        None => (None, rest),
    };
    let rest = rest.strip_prefix(" to `")?.strip_suffix('`')?;
    let (to, from) = rest.split_once("` from `")?;
    let mut raw = Raw::new(Kind::Overwrite, body);
    raw.detail = Detail::Overwrite {
        combo: combo.to_owned(),
        device,
        to: to.to_owned(),
        from: from.to_owned(),
    };
    Some(raw)
}

/// The files messages name, read once each.
struct Sources<'a> {
    fs: &'a RootFs,
    wm: Wm,
    cache: HashMap<String, Option<Vec<Line>>>,
}

impl Sources<'_> {
    /// The window manager's logical lines of a file.
    fn lines(&mut self, path: &str) -> Option<&[Line]> {
        let (fs, wm) = (self.fs, self.wm);
        self.cache
            .entry(path.to_owned())
            .or_insert_with(|| {
                fs.read(path)
                    .ok()
                    .flatten()
                    .map(|bytes| lines::logical(&bytes, wm))
            })
            .as_deref()
    }

    /// The first physical line of the logical line the program numbered
    /// `number`; past the end, the last line.
    fn physical(&mut self, path: &str, number: u32) -> Option<u32> {
        let wm = self.wm;
        let lines = self.lines(path)?;
        let found = match wm {
            Wm::I3 => {
                // i3 counts a logical line once, plus once for every
                // carriage return in it.
                let mut count = 1;
                lines.iter().find_map(|line| {
                    let span = 1 + line.text.matches('\r').count() as u32;
                    let hit = number < count + span;
                    count += span;
                    hit.then_some(line.first)
                })
            }
            Wm::Sway => lines
                .iter()
                .find(|line| line.first <= number && number <= line.last)
                .map(|line| line.first),
        };
        found.or_else(|| lines.last().map(|line| line.first))
    }

    /// The lines of an i3 file its variable pass rejects, in order.
    fn rejected_variables(&mut self, path: &str) -> Vec<u32> {
        self.lines(path)
            .map(|lines| {
                lines
                    .iter()
                    .filter(|line| !line.comment && i3_rejects_variable(&line.text))
                    .map(|line| line.first)
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// Whether i3's variable pass rejects a line: a `set` whose name does not
/// start with `$`, or a `set_from_resource` with no arguments or such a
/// name. Keywords match without case.
pub fn i3_rejects_variable(text: &str) -> bool {
    let mut words = text.split_ascii_whitespace();
    let Some(keyword) = words.next() else {
        return false;
    };
    let name = words.next();
    if keyword.eq_ignore_ascii_case("set") {
        name.is_some_and(|n| !n.starts_with('$'))
    } else if keyword.eq_ignore_ascii_case("set_from_resource") {
        name.is_none_or(|n| !n.starts_with('$'))
    } else {
        false
    }
}

/// Attributes one message.
fn attribute(
    raw: Raw,
    defaults: &Config,
    sources: &mut Sources<'_>,
    rejected: &mut HashMap<String, usize>,
) -> Message {
    let mut message = Message {
        kind: raw.kind,
        severity: raw.kind.severity(),
        text: raw.text,
        path: raw.file.clone(),
        line: None,
        wm_line: raw.wm_line,
        related: Vec::new(),
        reported_by: None,
        resource_defaults: false,
    };
    match (raw.kind, &raw.detail) {
        (Kind::ParseError | Kind::BarId, _) => {
            if let (Some(path), Some(number)) = (&raw.file, raw.wm_line) {
                message.line = sources.physical(path, number);
            }
        }
        (Kind::Duplicate, Detail::Duplicate { .. })
        | (Kind::Overwrite, Detail::Overwrite { .. }) => {
            let found = same_key_binding(defaults, &raw.detail);
            if let Some((origin, earlier)) = found {
                message.path = Some(origin.path);
                message.line = Some(origin.line);
                message.related.push(earlier);
            }
        }
        (Kind::Duplicate | Kind::Overwrite, _) => {}
        (Kind::Directory | Kind::Unreadable, _) => {
            if let Some(path) = &raw.file {
                message
                    .related
                    .extend(include_of(defaults, sources.fs, raw.kind, path));
            }
        }
        (Kind::Variable, _) => {
            if let Some(path) = &raw.file {
                let n = rejected.entry(path.clone()).or_default();
                message.line = sources.rejected_variables(path).get(*n).copied();
                *n += 1;
            }
        }
    }
    message
}

/// The binding a duplicate or overwrite message is about, and the earlier
/// binding of the same key: the one binding with `same_as` that matches the
/// message in the model the checker judged, `defaults` (every resource at
/// its default), whatever the user's resources make of the same lines.
fn same_key_binding(defaults: &Config, detail: &Detail) -> Option<(Origin, Origin)> {
    let at = |origin: &Origin| defaults.bindings.iter().find(|b| &b.origin == origin);
    let mut found = defaults.bindings.iter().filter_map(|seen| {
        let earlier = seen.same_as.as_ref()?;
        let matches = match detail {
            Detail::Duplicate {
                mask,
                code,
                key,
                command,
            } => {
                seen.mode == "default"
                    && seen.command == *command
                    && matches!(&seen.identity, Identity::I3 { code: c, key: k, mask: m, .. }
                        if c == code && m == mask && k.eq_ignore_ascii_case(key))
            }
            Detail::Overwrite {
                combo,
                device,
                to,
                from,
            } => {
                seen.command == *to
                    && at(earlier).is_some_and(|e| e.command == *from)
                    && same_combo(seen.kind, &seen.identity, combo, device.as_deref())
            }
            Detail::None => false,
        };
        matches.then(|| (seen.origin.clone(), earlier.clone()))
    });
    let first = found.next()?;
    found.next().is_none().then_some(first)
}

/// Whether a sway binding has the key combination (and device) an
/// overwrite message prints.
fn same_combo(kind: BindKind, identity: &Identity, combo: &str, device: Option<&str>) -> bool {
    let args = [kind.as_str().to_owned(), combo.to_owned(), "nop".to_owned()];
    let Some(printed) = bind::parse_sway(&args) else {
        return false;
    };
    match (identity, &printed.identity) {
        (
            Identity::Sway {
                input,
                modifiers,
                keys,
                ..
            },
            Identity::Sway {
                modifiers: m,
                keys: k,
                ..
            },
        ) => modifiers == m && keys == k && device.is_none_or(|d| d == input),
        (Identity::Switch { trigger, .. }, Identity::Switch { trigger: t, .. }) => {
            device.is_none() && trigger.eq_ignore_ascii_case(t)
        }
        _ => false,
    }
}

/// The include line that reached a directory or an unreadable file.
fn include_of(config: &Config, fs: &RootFs, kind: Kind, path: &str) -> Option<Origin> {
    let real = fs
        .canonical(path)
        .ok()
        .flatten()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_owned());
    let same = |p: &str| p == path || p == real;
    match kind {
        Kind::Directory => config
            .skipped
            .iter()
            .find(|s| s.reason == super::SkipReason::Directory && same(&s.path))
            .map(|s| s.included_from.clone()),
        _ => config
            .unreadable
            .iter()
            .find(|u| same(&u.path))
            .map(|u| u.included_from.clone()),
    }
}

/// The resource variables whose value for the session differs from their
/// default, and every variable name, longest first.
struct Changed {
    wm: Wm,
    names: Vec<(String, bool)>,
}

impl Changed {
    fn of(config: &Config) -> Changed {
        let wm = Wm::of(config.session);
        let mut names: Vec<(String, bool)> = Vec::new();
        for v in &config.variables {
            let changed = v.kind == VarKind::SetFromResource
                && v.resource.as_ref().is_some_and(|r| !r.uses_default)
                && v.default.as_deref() != Some(v.value.as_str());
            match names.iter_mut().find(|(n, _)| same_name(wm, n, &v.name)) {
                Some(entry) => entry.1 |= changed,
                None => names.push((v.name.clone(), changed)),
            }
        }
        names.sort_by_key(|(name, _)| std::cmp::Reverse(name.len()));
        Changed { wm, names }
    }

    /// Whether the line of `path` starting at physical line `line` uses a
    /// changed variable.
    fn used_at(&self, config: &Config, fs: &RootFs, path: &str, line: u32) -> bool {
        if !self.names.iter().any(|(_, changed)| *changed) {
            return false;
        }
        let real = fs.canonical(path).ok().flatten();
        let Some(file) = config.files.iter().find(|f| {
            f.path == path || (real.is_some() && fs.canonical(&f.path).ok().flatten() == real)
        }) else {
            return false;
        };
        let Some(text) = file.lines.iter().find(|l| l.first == line).map(|l| &l.text) else {
            return false;
        };
        text.match_indices('$').any(|(at, _)| {
            let after = &text[at + 1..];
            self.names
                .iter()
                .find(|(name, _)| starts_with_name(self.wm, after, name))
                .is_some_and(|(_, changed)| *changed)
        })
    }
}

fn same_name(wm: Wm, a: &str, b: &str) -> bool {
    match wm {
        Wm::I3 => a.eq_ignore_ascii_case(b),
        Wm::Sway => a == b,
    }
}

fn starts_with_name(wm: Wm, text: &str, name: &str) -> bool {
    text.get(..name.len())
        .is_some_and(|head| same_name(wm, head, name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn output(stdout: &str, stderr: &str) -> Output {
        Output {
            status: Some(1),
            timed_out: false,
            stdout: stdout.as_bytes().to_vec(),
            stderr: stderr.as_bytes().to_vec(),
        }
    }

    #[test]
    fn i3_messages_are_read_and_noise_is_not() {
        let out = output(
            "12/04/26 01:07:46 - Parsing configfile /etc/regolith/i3/config\n\
             12/04/26 01:07:46 - Including config file /u/50_x\n\
             12/04/26 01:07:46 - ERROR: Malformed variable assignment, name has to start with $\n\
             12/04/26 01:07:46 - ERROR: CONFIG: Expected one of these tokens: <end>, '#'\n\
             12/04/26 01:07:46 - ERROR: CONFIG: (in file /u/50_x)\n\
             12/04/26 01:07:46 - ERROR: CONFIG: Line   1: set 1 1\n\
             12/04/26 01:07:46 - ERROR: CONFIG: Line   2: frobnicate yes\n\
             12/04/26 01:07:46 - ERROR: CONFIG:           ^^^^^^^^^^^^^^\n\
             12/04/26 01:07:46 - ERROR: CONFIG: Line   3: bindsym Mod4+F11 nop ok\n\
             12/04/26 01:07:47 - ERROR: Duplicate keybinding in config file:\n  \
             state mask 0x40 with keysym Return, command \"nop mine\"\n\
             12/04/26 01:07:47 - ERROR: including config file /u/sub: Is a directory\n\
             12/04/26 01:07:47 - ERROR: including config file /u/locked: Permission denied\n\
             12/04/26 01:07:47 - ERROR: including config file /u/gone: No such file or directory\n\
             12/04/26 01:07:47 - Skipping /u/none: No such file or directory\n\
             12/04/26 01:07:47 - ERROR: Error(s) loading config!\n",
            "",
        );
        let (files, raw) = parse_i3(&out, "/etc/regolith/i3/config");
        assert_eq!(files, ["/etc/regolith/i3/config", "/u/50_x"]);
        let kinds: Vec<Kind> = raw.iter().map(|r| r.kind).collect();
        assert_eq!(
            kinds,
            [
                Kind::Variable,
                Kind::ParseError,
                Kind::Duplicate,
                Kind::Directory,
                Kind::Unreadable
            ]
        );
        assert_eq!(raw[0].file.as_deref(), Some("/u/50_x"));
        assert_eq!(raw[1].file.as_deref(), Some("/u/50_x"));
        assert_eq!(raw[1].wm_line, Some(2));
        assert_eq!(
            raw[2].detail,
            Detail::Duplicate {
                mask: 0x40,
                code: false,
                key: "Return".into(),
                command: "nop mine".into()
            }
        );
        assert_eq!(
            raw[2].text,
            "Duplicate keybinding in config file: state mask 0x40 with keysym Return, command \"nop mine\""
        );
        assert_eq!(raw[3].file.as_deref(), Some("/u/sub"));
    }

    #[test]
    fn i3_marker_without_carets_takes_the_line_above() {
        let out = output(
            "ERROR: CONFIG: Expected one of these tokens: '--release', <string>\n\
             ERROR: CONFIG: (in file /u/x)\n\
             ERROR: CONFIG: Line   1: \n\
             ERROR: CONFIG:           \n",
            "",
        );
        let (_, raw) = parse_i3(&out, "/r");
        assert_eq!(raw[0].wm_line, Some(1));
    }

    #[test]
    fn sway_messages_are_read() {
        let out = output(
            "",
            "00:00:00.005 [INFO] [sway/config.c:422] Loading config from /etc/regolith/sway/config\n\
             00:00:00.014 [INFO] [sway/config.c:422] Loading config from /u/50_x\n\
             00:00:00.028 [ERROR] [sway/config.c:820] Error on line 2 'set_from_resource': Invalid set_from_resource command (expected at least 2 arguments, got 0) (/u/50_x)\n\
             00:00:00.028 [ERROR] [sway/config.c:820] Error on line 7 'id top': Id 'top' already defined for another bar. Id unchanged (bar-1). (/u/50_x)\n\
             00:00:00.028 [INFO] [sway/commands/bind.c:286] Overwriting binding 'Mod4+Shift+F8' for device '*' to `nop second` from `nop first`\n\
             00:00:00.028 [INFO] [sway/commands/bind.c:218] Overwriting binding 'lid:on' to `nop b` from `nop a`\n\
             00:00:00.029 [ERROR] [sway/config.c:426] /u/sub is a directory not a config file\n\
             00:00:00.029 [ERROR] [sway/config.c:432] Unable to open /u/locked for reading\n\
             00:00:00.029 [ERROR] [sway/config.c:440] Error(s) loading config!\n\
             00:00:00.030 [ERROR] [wlr] [backend/drm/drm.c:1] drmGetDevices2 failed\n",
        );
        let (files, raw) = parse_sway(&out);
        assert_eq!(files, ["/etc/regolith/sway/config", "/u/50_x"]);
        let kinds: Vec<Kind> = raw.iter().map(|r| r.kind).collect();
        assert_eq!(
            kinds,
            [
                Kind::ParseError,
                Kind::BarId,
                Kind::Overwrite,
                Kind::Overwrite,
                Kind::Directory,
                Kind::Unreadable
            ]
        );
        assert_eq!(raw[0].wm_line, Some(2));
        assert_eq!(raw[0].file.as_deref(), Some("/u/50_x"));
        assert!(
            raw[0]
                .text
                .starts_with("Error on line 2 'set_from_resource'")
        );
        assert_eq!(raw[1].wm_line, Some(7));
        assert_eq!(
            raw[3].detail,
            Detail::Overwrite {
                combo: "lid:on".into(),
                device: None,
                to: "nop b".into(),
                from: "nop a".into()
            }
        );
    }

    #[test]
    fn printed_line_numbers_map_to_first_physical_lines() {
        let tree = crate::testutil::TempTree::new();
        tree.file("/joined", "a\nb \\\nc\nd\n")
            .file("/crlf", "a\r\nb\n");
        let fs = RootFs::new(tree.root()).unwrap();
        let mut i3 = Sources {
            fs: &fs,
            wm: Wm::I3,
            cache: HashMap::new(),
        };
        // i3 counts the joined line once: `d` is its line 3.
        assert_eq!(i3.physical("/joined", 2), Some(2));
        assert_eq!(i3.physical("/joined", 3), Some(4));
        // A carriage return before the newline counts one more line.
        assert_eq!(i3.physical("/crlf", 3), Some(2));
        // Past the end: the last line.
        assert_eq!(i3.physical("/joined", 9), Some(4));
        assert_eq!(i3.physical("/missing", 1), None);
        let mut sway = Sources {
            fs: &fs,
            wm: Wm::Sway,
            cache: HashMap::new(),
        };
        // sway numbers a joined line by its last physical line.
        assert_eq!(sway.physical("/joined", 3), Some(2));
        assert_eq!(sway.physical("/joined", 4), Some(4));
    }

    #[test]
    fn i3_variable_rule() {
        assert!(i3_rejects_variable("set foo bar"));
        assert!(i3_rejects_variable("SET foo"));
        assert!(!i3_rejects_variable("set $foo bar"));
        assert!(!i3_rejects_variable("set"));
        assert!(i3_rejects_variable("set_from_resource"));
        assert!(i3_rejects_variable("set_from_resource x y z"));
        assert!(!i3_rejects_variable("set_from_resource $x y z"));
        assert!(!i3_rejects_variable("bindsym x nop"));
    }

    #[test]
    fn severities_follow_the_kind_table() {
        assert_eq!(Kind::ParseError.severity(), Severity::Error);
        assert_eq!(Kind::Duplicate.severity(), Severity::Error);
        for kind in [
            Kind::Overwrite,
            Kind::Directory,
            Kind::Unreadable,
            Kind::Variable,
            Kind::BarId,
        ] {
            assert_eq!(kind.severity(), Severity::Warning);
        }
    }
}
