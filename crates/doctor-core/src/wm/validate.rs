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
//!   judged, the one with every resource at its default. A sway overwrite
//!   whose new command is the old one is left out when the same run printed
//!   a sway error: it comes from sway reading the file with the error again.
//!   An overwrite by a binding carrying `--no-warn` is left out too: sway
//!   logs it but shows no swaynag warning for it.
//! - i3 variable messages name no file: the file is the last one i3 said it
//!   was including, and the n-th such message of a file is the n-th line of
//!   that file i3's variable pass rejects.
//! - Directories and unreadable files name the path; the include line that
//!   reached it is the related place.
//!
//! An include line whose argument would run a command stops the run
//! ([`runs_commands`]), except two lines regolith-wm-config ships, which
//! the doctor expands itself and never lets the checker run:
//!
//! - The `regolith-wm-partials` line of the root configuration
//!   ([`helper_lines`]), as the [`super`] model does: the checker reads a
//!   copy of the root configuration in the private directory whose helper
//!   line includes the partials in force, rendered the way the helper
//!   renders them.
//! - Then the `regolith-terminal-alt` line of a partial in force
//!   ([`terminal_alt_line`]): in the rendered partials it includes the file
//!   the helper would write, which [`terminal_alt`](super::terminal_alt)
//!   works out from the desktop's settings.
//!
//! What the checker says about the copy and the rendered files is mapped
//! back to the root configuration, the partials and the include line.
//!
//! The exit statuses decide nothing: only the messages do. Whether a static
//! check already reports a message is decided by the checks crate, which
//! fills in [`Message::reported_by`].

use std::collections::HashMap;
use std::path::Path;

use serde::Serialize;

use super::bind::{self, BindKind, Identity};
use super::lines::{self, Line};
use super::terminal_alt;
use super::vars::Table;
use super::{Binding, Config, HELPER, Model, Origin, Role, VarKind, Wm, link_same_keys};
use crate::finding::{Session, Severity};
use crate::gsettings::{self, Settings};
use crate::id::CheckId;
use crate::rootfs::RootFs;
use crate::spawn::{self, Input, Output, Program, RunError};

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
    /// backquote, which both window managers would run, and the line is
    /// not one the doctor expands ([`helper_lines`],
    /// [`terminal_alt_line`]).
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
    /// i3 parse errors: the window criterion i3's parser stopped at, when
    /// it is one only sway knows ([`SWAY_ONLY_CRITERIA`]).
    #[serde(skip)]
    pub sway_criterion: Option<String>,
}

/// The window criteria only sway knows: sway(5) lists them besides the
/// ones i3 4.24's parser accepts (`class`, `instance`, `window_role`,
/// `con_id`, `id`, `window_type`, `con_mark`, `title`, `urgent`,
/// `workspace`, `machine`, `floating_from`, `tiling_from`, `tiling`,
/// `floating`, `all`).
pub const SWAY_ONLY_CRITERIA: [&str; 3] = ["app_id", "pid", "shell"];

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
    let refuse = |mut result: Validation, origin: Origin| {
        result.reason = Some(Reason {
            kind: "runs-commands",
            path: origin.path,
            line: origin.line,
        });
        Ok(result)
    };
    if let Some(origin) = runs_commands(config) {
        return refuse(result, origin);
    }
    let alt = match terminal_alt_line(config)
        .map(|index| TerminalAlt::new(fs, config, defaults, home, index))
        .transpose()
    {
        Ok(alt) => alt,
        Err(origin) => return refuse(result, origin),
    };
    // Duplicates and overwrites of the key the doctor binds for the helper
    // are matched against its binding too.
    let with_alt = alt.as_ref().and_then(|alt| alt.judged(defaults));
    let defaults = with_alt.as_ref().unwrap_or(defaults);
    let helpers = helper_lines(config);
    let staging = (!helpers.is_empty()).then(|| Staging::new(config, &helpers, alt));
    let stage = |private: &Path| {
        staging
            .as_ref()
            .map(|s| s.files(private))
            .unwrap_or_default()
    };
    let input = match staging {
        Some(_) => Input::Staged(&stage),
        None => Input::Root(&root),
    };
    let output = match wm {
        Wm::I3 => spawn::i3_check(input, home),
        Wm::Sway => spawn::sway_check(input, home),
    };
    let output = match output {
        // An executable file that cannot be started (not a program the
        // kernel can run) is a checker that failed: no messages.
        Err(RunError::Spawn { .. }) => {
            result.status = Status::Checked;
            return Ok(result);
        }
        other => other?,
    };
    if output.timed_out {
        result.status = Status::Timeout;
        return Ok(result);
    }
    result.status = Status::Checked;
    result.exit_status = output.status;
    let names = staging.as_ref().map(|s| s.names(&output.private));
    let read_root = names.as_ref().map_or(root.as_str(), |n| n.copy.as_str());
    let (files, raw) = match wm {
        Wm::I3 => parse_i3(&output, read_root),
        Wm::Sway => parse_sway(&output),
    };
    let mut sources = Sources {
        fs,
        wm,
        cache: HashMap::new(),
        staged: HashMap::new(),
    };
    result.files = match (&staging, &names) {
        (Some(staging), Some(names)) => {
            sources.staged = staging.contents(names);
            staging.files_read(names, files)
        }
        _ => files,
    };
    let mut rejected: HashMap<String, usize> = HashMap::new();
    // The part of each message's line the window manager read, when known.
    let mut parsed: Vec<Option<String>> = Vec::new();
    for raw in raw {
        if silenced_overwrite(&raw, defaults) {
            continue;
        }
        let read = raw.parsed.clone();
        let mut message = attribute(raw, defaults, &mut sources, &mut rejected);
        if let (Some(staging), Some(names)) = (&staging, &names) {
            staging.map_back(names, &mut message);
        }
        let repeat = result.messages.iter().any(|m| {
            m.kind == message.kind
                && m.text == message.text
                && m.path == message.path
                && m.line == message.line
                && m.wm_line == message.wm_line
        });
        if !repeat {
            result.messages.push(message);
            parsed.push(read);
        }
    }
    let changed = Changed::of(config);
    for (message, read) in result.messages.iter_mut().zip(&parsed) {
        let attributed = message
            .path
            .clone()
            .zip(message.line)
            .map(|(path, line)| (path, line, read.as_deref()));
        let places = attributed.into_iter().chain(
            message
                .related
                .iter()
                .map(|o| (o.path.clone(), o.line, None)),
        );
        message.resource_defaults = places
            .into_iter()
            .any(|(path, line, read)| changed.used_at(config, fs, &path, line, read));
    }
    Ok(result)
}

/// The first include line of the session's files whose argument holds `$(`
/// or a backquote, as written or once variables are replaced, leaving out
/// the lines the doctor expands ([`helper_lines`], [`terminal_alt_line`]).
pub fn runs_commands(config: &Config) -> Option<Origin> {
    let helpers = helper_lines(config);
    let alt = terminal_alt_line(config);
    config
        .statements
        .iter()
        .enumerate()
        .find(|(index, s)| {
            s.keyword == "include"
                && !(s.file == 0 && helpers.contains(&s.line))
                && alt != Some(*index)
                && would_run(config, s)
        })
        .map(|(_, s)| config.origin(s.file, s.line))
}

/// Whether an include line's argument, as written or after variables,
/// holds `$(` or a backquote.
fn would_run(config: &Config, statement: &super::Statement) -> bool {
    let raw = config.raw(statement.file, statement.line);
    [raw, statement.text.as_str()].iter().any(|text| {
        let arg = lines::first_word(text.trim()).1;
        arg.contains("$(") || arg.contains('`')
    })
}

/// The two include lines regolith-wm-config has shipped for a window
/// manager's partials: `include $(/usr/bin/regolith-wm-partials <wm>)`,
/// and the same with the argument in double quotes (sway's since sway
/// before 1.11 takes one argument only).
pub fn helper_forms(wm: Wm) -> [String; 2] {
    [
        format!("include $({HELPER} {})", wm.name()),
        format!("include \"$({HELPER} {})\"", wm.name()),
    ]
}

/// The helper lines the doctor expands instead of letting the checker run
/// them, as line indexes of the root configuration. A line qualifies when
/// the root configuration has the replacement model, the line sits outside
/// any block, and it is one physical line whose bytes are exactly one of
/// [`helper_forms`] for the session's window manager (no other blank, no
/// carriage return, no other command or argument). All of them qualify
/// only when every other include line of the root configuration that
/// would not run a command names an absolute place, because the checker
/// reads a copy of it from another directory: after variables, the
/// argument starts with `/`, `~/`, `$HOME/`, `${HOME}/`,
/// `$XDG_RUNTIME_DIR/` or `${XDG_RUNTIME_DIR}/`. Otherwise there are none.
pub fn helper_lines(config: &Config) -> Vec<usize> {
    let wm = Wm::of(config.session);
    let Some(root) = config.files.first().filter(|f| f.kind == Role::Root) else {
        return Vec::new();
    };
    if config.model != Some(Model::Replacement) {
        return Vec::new();
    }
    let forms = helper_forms(wm);
    let mut helpers = Vec::new();
    for statement in &config.statements {
        if statement.file != 0 || statement.keyword != "include" {
            continue;
        }
        let line = &root.lines[statement.line];
        let bytes = root.bytes.get(line.range.clone()).unwrap_or_default();
        if !statement.in_block
            && line.first == line.last
            && forms.iter().any(|form| form.as_bytes() == bytes)
        {
            helpers.push(statement.line);
        } else if !would_run(config, statement) && !names_absolute_place(wm, &statement.text) {
            return Vec::new();
        }
    }
    helpers
}

/// Whether an include line (after variables) names a place that does not
/// depend on the directory of the file holding it.
fn names_absolute_place(wm: Wm, text: &str) -> bool {
    let rest = lines::first_word(text).1;
    let arg = match wm {
        Wm::I3 => bind::i3_string(rest),
        Wm::Sway => rest.trim().to_owned(),
    };
    let arg = lines::strip_quotes(arg.trim());
    [
        "/",
        "~/",
        "$HOME/",
        "${HOME}/",
        "$XDG_RUNTIME_DIR/",
        "${XDG_RUNTIME_DIR}/",
    ]
    .iter()
    .any(|prefix| arg.starts_with(prefix))
}

/// The `regolith-terminal-alt` line the doctor expands, as an index into
/// the statements. Only the first include line qualifies that sits in a
/// partial the expanded helper line puts in force ([`helper_lines`]),
/// outside any block, and is one physical line whose bytes are exactly the
/// line regolith-wm-config ships for the session's window manager
/// ([`terminal_alt::form`](super::terminal_alt::form)); after variables, the
/// combination it passes must be one word the shell cannot leave
/// ([`terminal_alt::combination`](super::terminal_alt::combination)). Any
/// other such line still runs a command.
pub fn terminal_alt_line(config: &Config) -> Option<usize> {
    let wm = Wm::of(config.session);
    let first = config.origin(0, *helper_lines(config).first()?);
    let form = terminal_alt::form(wm);
    config.statements.iter().position(|s| {
        let file = &config.files[s.file];
        let line = &file.lines[s.line];
        s.keyword == "include"
            && !s.in_block
            && file.folder.is_some()
            && file.included_from.as_ref() == Some(&first)
            && line.first == line.last
            && file.bytes.get(line.range.clone()) == Some(form.as_bytes())
            && terminal_alt::combination(wm, &s.text).is_some()
    })
}

/// The expanded `regolith-terminal-alt` line: where it is, and the file
/// the helper would write for the checker's run.
struct TerminalAlt {
    /// The partial holding the line, as an index into `config.files`.
    file: usize,
    /// The line, as an index into the partial's lines.
    line: usize,
    origin: Origin,
    /// The helper's file.
    bytes: Vec<u8>,
    /// The binding in it, when the key is bound.
    binding: Option<String>,
}

impl TerminalAlt {
    /// The line at statement `index` of `config`. The checker reads every
    /// resource at its default, so the combination comes from the same
    /// line in `defaults`; the line's origin is the error when that one
    /// does not qualify.
    fn new(
        fs: &RootFs,
        config: &Config,
        defaults: &Config,
        home: Option<&str>,
        index: usize,
    ) -> Result<TerminalAlt, Origin> {
        let wm = Wm::of(config.session);
        let statement = &config.statements[index];
        let origin = config.origin(statement.file, statement.line);
        let Some(combination) = defaults
            .statements
            .iter()
            .find(|s| s.keyword == "include" && defaults.origin(s.file, s.line) == origin)
            .and_then(|s| terminal_alt::combination(wm, &s.text))
        else {
            return Err(origin);
        };
        let settings = Settings::load(fs, home).ok();
        let desktops = gsettings::sessions(fs)
            .ok()
            .and_then(|all| all.into_iter().find(|s| s.session == config.session))
            .map(|s| s.desktops)
            .unwrap_or_default();
        let bound = terminal_alt::bound(settings.as_ref(), &desktops, combination);
        Ok(TerminalAlt {
            file: statement.file,
            line: statement.line,
            origin,
            bytes: terminal_alt::render(wm, combination, bound),
            binding: terminal_alt::binding(wm, combination).filter(|_| bound),
        })
    }

    /// `defaults` with the helper's binding read where the include line
    /// is, and every binding's earlier binding of the same key found
    /// again; `None` when the key is not bound. The binding's variables
    /// take the values they have at the end of `defaults`.
    fn judged(&self, defaults: &Config) -> Option<Config> {
        let wm = Wm::of(defaults.session);
        let line = self.binding.as_deref()?;
        let mut table = Table::default();
        for variable in &defaults.variables {
            let name = format!("${}", variable.name);
            match wm {
                Wm::I3 => table.define_i3(&name, &variable.value),
                Wm::Sway => table.define_sway(&name, &variable.value),
            }
        }
        let parsed = match wm {
            Wm::I3 => bind::parse_i3(
                BindKind::Bindsym,
                lines::first_word(&table.expand_i3(line)).1,
            )?,
            Wm::Sway => bind::parse_sway(&lines::split_args(&table.expand_sway(line)))?,
        };
        let order: HashMap<Origin, usize> = defaults
            .statements
            .iter()
            .enumerate()
            .map(|(at, s)| (defaults.origin(s.file, s.line), at))
            .collect();
        let at = *order.get(&self.origin)?;
        let statement = &defaults.statements[at];
        let insert = defaults
            .bindings
            .iter()
            .position(|b| order.get(&b.origin).is_some_and(|&p| p > at))
            .unwrap_or(defaults.bindings.len());
        let mut judged = defaults.clone();
        judged.bindings.insert(
            insert,
            Binding {
                mode: "default".to_owned(),
                kind: parsed.kind,
                flags: parsed.flags,
                modifiers: parsed.modifiers,
                key: parsed.key,
                command: parsed.command,
                origin: self.origin.clone(),
                same_as: None,
                file: statement.file,
                line: statement.line,
                identity: parsed.identity,
                uses: Vec::new(),
            },
        );
        link_same_keys(&mut judged, wm);
        Some(judged)
    }
}

/// Where the rendered partials go in the private directory, which is the
/// checker's `XDG_RUNTIME_DIR`: where the helper writes them.
const RENDERED_DIR: &str = "regolith3/wm-partials";

/// The name of the root configuration's copy in the private directory.
const COPY_NAME: &str = "config";

/// The paths of the staged files once the private directory is known.
struct Names {
    private: String,
    copy: String,
    rendered: String,
    terminal_alt: String,
}

/// What the checker reads when the doctor expands the helper lines: a copy
/// of the root configuration whose helper lines include the rendered file,
/// and that file, the partials in force one after the other, each under a
/// comment naming its source, byte for byte what the helper writes. When a
/// `regolith-terminal-alt` line is expanded too, the rendered file includes
/// the helper's file in its place, and that file is staged where the helper
/// writes it.
struct Staging<'a> {
    config: &'a Config,
    helpers: Vec<usize>,
    /// The partials in force, as indexes into `config.files`, in order.
    partials: Vec<usize>,
    /// The rendered partials, the `regolith-terminal-alt` line as written.
    rendered: Vec<u8>,
    /// For each partial, the rendered file's physical line its first line
    /// lands on, and its number of lines there.
    spans: Vec<(u32, u32)>,
    /// The expanded `regolith-terminal-alt` line, and its bytes in
    /// `rendered`.
    alt: Option<(TerminalAlt, std::ops::Range<usize>)>,
}

impl<'a> Staging<'a> {
    fn new(config: &'a Config, helpers: &[usize], alt: Option<TerminalAlt>) -> Staging<'a> {
        let first = config.origin(0, helpers[0]);
        let partials: Vec<usize> = config
            .files
            .iter()
            .enumerate()
            .filter(|(_, f)| f.folder.is_some() && f.included_from.as_ref() == Some(&first))
            .map(|(i, _)| i)
            .collect();
        let mut rendered = Vec::new();
        let mut spans = Vec::new();
        let mut alt_range = None;
        let mut line = 1u32;
        for &index in &partials {
            let file = &config.files[index];
            let source = file
                .path
                .replace('\\', "\\\\")
                .replace('\n', "\\n")
                .replace('\r', "\\r");
            rendered.extend_from_slice(b"# ");
            rendered.extend_from_slice(source.as_bytes());
            rendered.push(b'\n');
            if let Some(alt) = alt.as_ref().filter(|a| a.file == index) {
                let range = &file.lines[alt.line].range;
                alt_range = Some(rendered.len() + range.start..rendered.len() + range.end);
            }
            rendered.extend_from_slice(&file.bytes);
            if !file.bytes.ends_with(b"\n") {
                rendered.push(b'\n');
            }
            let count = file.bytes.iter().filter(|&&b| b == b'\n').count() as u32
                + u32::from(!file.bytes.ends_with(b"\n"));
            spans.push((line + 1, count));
            line += 1 + count;
        }
        Staging {
            config,
            helpers: helpers.to_vec(),
            partials,
            rendered,
            spans,
            alt: alt.zip(alt_range),
        }
    }

    fn names(&self, private: &Path) -> Names {
        let private = private.to_string_lossy().into_owned();
        let wm = Wm::of(self.config.session).name();
        Names {
            copy: format!("{private}/{COPY_NAME}"),
            rendered: format!("{private}/{RENDERED_DIR}/{wm}"),
            terminal_alt: format!("{private}/{}/{wm}", terminal_alt::OUTPUT_DIR),
            private,
        }
    }

    /// The rendered partials with the `regolith-terminal-alt` line, if
    /// any, replaced by an include of the helper's file: the same lines,
    /// only those bytes changed.
    fn rendered_file(&self, names: &Names) -> Vec<u8> {
        let mut bytes = self.rendered.clone();
        if let Some((_, range)) = &self.alt {
            bytes.splice(
                range.clone(),
                format!("include {}", names.terminal_alt).into_bytes(),
            );
        }
        bytes
    }

    /// The root configuration with each helper line replaced by an include
    /// of the rendered file: the same lines, only those bytes changed.
    fn copy(&self, names: &Names) -> Vec<u8> {
        let root = &self.config.files[0];
        let mut bytes = root.bytes.clone();
        for &index in self.helpers.iter().rev() {
            let range = root.lines[index].range.clone();
            bytes.splice(range, format!("include {}", names.rendered).into_bytes());
        }
        bytes
    }

    /// The files to write, relative to the private directory, the copy
    /// first.
    fn files(&self, private: &Path) -> Vec<(String, Vec<u8>)> {
        let names = self.names(private);
        let wm = Wm::of(self.config.session).name();
        let mut files = vec![
            (COPY_NAME.to_owned(), self.copy(&names)),
            (format!("{RENDERED_DIR}/{wm}"), self.rendered_file(&names)),
        ];
        if let Some((alt, _)) = &self.alt {
            files.push((
                format!("{}/{wm}", terminal_alt::OUTPUT_DIR),
                alt.bytes.clone(),
            ));
        }
        files
    }

    /// The staged files' contents by path, for attribution.
    fn contents(&self, names: &Names) -> HashMap<String, Vec<u8>> {
        let mut contents = HashMap::from([
            (names.copy.clone(), self.copy(names)),
            (names.rendered.clone(), self.rendered_file(names)),
        ]);
        if let Some((alt, _)) = &self.alt {
            contents.insert(names.terminal_alt.clone(), alt.bytes.clone());
        }
        contents
    }

    /// The files the checker read, with the copy named as the root
    /// configuration, the rendered file as the partials in it and the
    /// helper's file under `$XDG_RUNTIME_DIR`.
    fn files_read(&self, names: &Names, files: Vec<String>) -> Vec<String> {
        let mut out = Vec::new();
        for file in files {
            if file == names.copy {
                out.push(self.config.files[0].path.clone());
            } else if file == names.terminal_alt {
                out.push(file.replace(&format!("{}/", names.private), "$XDG_RUNTIME_DIR/"));
            } else if file == names.rendered {
                out.extend(
                    self.partials
                        .iter()
                        .map(|&i| self.config.files[i].path.clone()),
                );
            } else {
                out.push(file);
            }
        }
        out
    }

    /// The partial and its line a physical line of the rendered file comes
    /// from; `None` for the comment lines naming the sources.
    fn place(&self, line: u32) -> Option<(String, u32)> {
        self.partials
            .iter()
            .zip(&self.spans)
            .find(|(_, (start, count))| *start <= line && line < start + count)
            .map(|(&index, (start, _))| (self.config.files[index].path.clone(), line - start + 1))
    }

    /// Names the root configuration for its copy, the partials for the
    /// rendered file and the include line for the helper's file, in the
    /// message's place and text; the private directory in the text becomes
    /// `$XDG_RUNTIME_DIR`, the helpers' output directory.
    fn map_back(&self, names: &Names, message: &mut Message) {
        if message.path.as_deref() == Some(names.copy.as_str()) {
            message.path = Some(self.config.files[0].path.clone());
        } else if let Some((alt, _)) = self
            .alt
            .as_ref()
            .filter(|_| message.path.as_deref() == Some(names.terminal_alt.as_str()))
        {
            message.path = Some(alt.origin.path.clone());
            message.line = Some(alt.origin.line);
        } else if message.path.as_deref() == Some(names.rendered.as_str()) {
            match message.line.and_then(|line| self.place(line)) {
                Some((path, line)) => {
                    message.path = Some(path);
                    message.line = Some(line);
                }
                None => {
                    message.path = None;
                    message.line = None;
                }
            }
        }
        message.text = message
            .text
            .replace(&names.copy, &self.config.files[0].path)
            .replace(&format!("{}/", names.private), "$XDG_RUNTIME_DIR/");
    }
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
    /// i3 parse errors: the line as i3 read it, variables replaced, up to
    /// the end of the word its parser stopped at.
    parsed: Option<String>,
    /// i3 parse errors: the sway-only criterion its parser stopped at.
    sway_criterion: Option<String>,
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
            parsed: None,
            sway_criterion: None,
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
            let mut above_text = "";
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
                    let (number, text) = context.split_once(':').unwrap_or((context, ""));
                    above = number.trim().parse::<u32>().ok();
                    above_text = text.strip_prefix(' ').unwrap_or(text);
                } else if raw.wm_line.is_none() && next.bytes().all(|b| b == b' ' || b == b'^') {
                    raw.wm_line = above;
                    raw.parsed = parsed_part(above_text, next);
                    raw.sway_criterion = sway_criterion(above_text, next);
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

/// The part of an i3 error line its parser read: up to the end of the word
/// at the first `^` of the marker line, which i3 prints after ten blanks
/// (the width of `Line %3d: `), one marker character per byte of the line.
fn parsed_part(line: &str, marker: &str) -> Option<String> {
    let at = marker.get(10..)?.find('^')?;
    let end = line
        .get(at..)?
        .find([' ', '\t'])
        .map_or(line.len(), |n| at + n);
    Some(line[..end].to_owned())
}

/// The criterion an i3 parse error stopped at, when it is one only sway
/// knows: the name at the marker's first `^`, inside the brackets of a
/// window criteria list, up to `=` or `]`.
fn sway_criterion(line: &str, marker: &str) -> Option<String> {
    let at = marker.get(10..)?.find('^')?;
    let rest = line.get(at..).filter(|_| line[..at].contains('['))?;
    let name = rest.split(['=', ']', ' ', '\t']).next()?;
    SWAY_ONLY_CRITERIA.contains(&name).then(|| name.to_owned())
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
    drop_reread_overwrites(&mut messages);
    (files, messages)
}

/// sway leaves a file it could not load cleanly out of its include-once
/// list, so a later include of the same file reads it again: after an error
/// in the partials, the root configuration's own `include
/// $XDG_RUNTIME_DIR/regolith3/wm-partials/sway` line binds every key of
/// them a second time, each overwriting itself. When the run printed any
/// message other than an overwrite (each of them a sway error), the
/// overwrites whose new command is the old one are that re-read and are
/// dropped; every other overwrite stays, and without an error all stay.
fn drop_reread_overwrites(messages: &mut Vec<Raw>) {
    if messages.iter().all(|m| m.kind == Kind::Overwrite) {
        return;
    }
    messages.retain(|m| !matches!(&m.detail, Detail::Overwrite { to, from, .. } if to == from));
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
    /// Files the doctor wrote into the private directory, gone by now.
    staged: HashMap<String, Vec<u8>>,
}

impl Sources<'_> {
    /// The window manager's logical lines of a file.
    fn lines(&mut self, path: &str) -> Option<&[Line]> {
        let (fs, wm, staged) = (self.fs, self.wm, &self.staged);
        self.cache
            .entry(path.to_owned())
            .or_insert_with(|| match staged.get(path) {
                Some(bytes) => Some(lines::logical(bytes, wm)),
                None => fs
                    .read(path)
                    .ok()
                    .flatten()
                    .map(|bytes| lines::logical(&bytes, wm)),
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
        sway_criterion: raw.sway_criterion.clone(),
    };
    match (raw.kind, &raw.detail) {
        (Kind::ParseError | Kind::BarId, _) => {
            if let (Some(path), Some(number)) = (&raw.file, raw.wm_line) {
                message.line = sources.physical(path, number);
            }
        }
        // A duplicate or overwrite whose detail could not be read matches
        // no binding.
        (Kind::Duplicate | Kind::Overwrite, _) => {
            let found = same_key_binding(defaults, &raw.detail);
            if let Some((origin, earlier)) = found {
                message.path = Some(origin.path);
                message.line = Some(origin.line);
                message.related.push(earlier);
            }
        }
        (Kind::Directory | Kind::Unreadable, _) => {
            let include = raw
                .file
                .as_deref()
                .and_then(|path| include_of(defaults, sources.fs, raw.kind, path));
            message.related.extend(include);
        }
        (Kind::Variable, _) => {
            message.line = raw.file.as_ref().and_then(|path| {
                let n = rejected.entry(path.clone()).or_default();
                let line = sources.rejected_variables(path).get(*n).copied();
                *n += 1;
                line
            });
        }
    }
    message
}

/// Whether a sway overwrite is by a binding carrying `--no-warn`: sway
/// still logs the overwrite, but shows no swaynag warning for it, so it
/// is no message.
fn silenced_overwrite(raw: &Raw, defaults: &Config) -> bool {
    raw.kind == Kind::Overwrite
        && same_key_binding(defaults, &raw.detail).is_some_and(|(origin, _)| {
            defaults
                .bindings
                .iter()
                .any(|b| b.origin == origin && b.has_flag("--no-warn"))
        })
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
                // i3 reads a command to the end of its line, blanks and
                // all; the model drops the trailing ones. A resource whose
                // default is empty, last on the line (`-t $ilia.stylesheet`
                // in every shipped ilia binding), leaves one in what i3
                // prints.
                seen.mode == "default"
                    && seen.command.trim_end_matches([' ', '\t'])
                        == command.trim_end_matches([' ', '\t'])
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
    /// changed variable. With `read`, the part of the line the window
    /// manager read with the default values (an i3 parse error stops at
    /// the end of it): when the line starts with that text, no variable
    /// changed it, and only a variable in it would count.
    fn used_at(
        &self,
        config: &Config,
        fs: &RootFs,
        path: &str,
        line: u32,
        read: Option<&str>,
    ) -> bool {
        if !self.names.iter().any(|(_, changed)| *changed) {
            return false;
        }
        let real = fs.canonical(path).ok().flatten();
        let Some(text) = config
            .files
            .iter()
            .find(|f| {
                f.path == path || (real.is_some() && fs.canonical(&f.path).ok().flatten() == real)
            })
            .and_then(|file| file.lines.iter().find(|l| l.first == line))
            .map(|l| l.text.as_str())
        else {
            return false;
        };
        let text = match read {
            Some(read) if text.starts_with(read) => read,
            _ => text,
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
            private: std::path::PathBuf::new(),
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
    fn the_sway_criterion_an_i3_error_line_stops_at() {
        // Markers as i3 4.24 prints them: the first `^` under the name.
        let marker = |at: usize| format!("{}^^^", " ".repeat(10 + at));
        let cases = [
            (
                "for_window [app_id=\"firefox\"] floating enable",
                12,
                Some("app_id"),
            ),
            ("assign [class=\"x\" pid=42] 2", 18, Some("pid")),
            ("no_focus [title=\"a b\" shell]", 22, Some("shell")),
            // A criterion i3 knows, and a word outside brackets.
            ("for_window [class=\"x\"] floating enable", 12, None),
            ("app_id x", 0, None),
        ];
        for (line, at, expected) in cases {
            assert_eq!(
                sway_criterion(line, &marker(at)).as_deref(),
                expected,
                "{line}"
            );
        }
        assert_eq!(sway_criterion("for_window [app_id]", "    "), None);
        assert_eq!(sway_criterion("ab", &marker(5)), None);
    }

    #[test]
    fn the_part_of_an_i3_error_line_its_parser_read() {
        let line = "for_window [app_id=\"x\"] move to workspace 9";
        let marker = format!("{}{}", " ".repeat(22), "^".repeat(33));
        assert_eq!(
            parsed_part(line, &marker).as_deref(),
            Some("for_window [app_id=\"x\"]")
        );
        // The last word runs to the end of the line; a tab ends a word.
        let marker = format!("{}^^", " ".repeat(13));
        assert_eq!(parsed_part("ab cd", &marker).as_deref(), Some("ab cd"));
        assert_eq!(
            parsed_part("a\tb", &format!("{}^", " ".repeat(10))).as_deref(),
            Some("a")
        );
        // No marker, or one past the line, tells nothing.
        assert_eq!(parsed_part("ab", "    "), None);
        assert_eq!(parsed_part("ab", &" ".repeat(12)), None);
        assert_eq!(parsed_part("ab", &format!("{}^", " ".repeat(15))), None);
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

    /// What sway 1.11 prints for the stock root configuration when a user
    /// partial has `frobnicate yes`, after `bindsym $mod+Return nop mine`
    /// when `override_line` (shortened): the error makes sway read the
    /// partials again from the root's second include line.
    fn sway_reread(override_line: bool) -> Output {
        let mut text = String::from(
            "00:00:00.005 [INFO] [sway/config.c:422] Loading config from /etc/regolith/sway/config\n\
             00:00:00.038 [INFO] [sway/config.c:422] Loading config from /p/regolith3/wm-partials/sway\n",
        );
        let user = "00:00:00.147 [INFO] [sway/commands/bind.c:286] Overwriting binding 'Mod4+Return' for device '*' to `nop mine` from `exec x-terminal-emulator`\n";
        let error = "00:00:00.147 [ERROR] [sway/config.c:820] Error on line 846 'frobnicate yes': Unknown/invalid command 'frobnicate' (/p/regolith3/wm-partials/sway)\n\
             00:00:00.147 [ERROR] [sway/config.c:440] Error(s) loading config!\n";
        if override_line {
            text.push_str(user);
        }
        text.push_str(error);
        text.push_str(
            "00:00:00.147 [INFO] [sway/config.c:422] Loading config from /p/regolith3/wm-partials/sway\n",
        );
        if override_line {
            text.push_str("00:00:00.148 [INFO] [sway/commands/bind.c:286] Overwriting binding 'Mod4+Return' for device '*' to `exec x-terminal-emulator` from `nop mine`\n");
        } else {
            text.push_str("00:00:00.148 [INFO] [sway/commands/bind.c:286] Overwriting binding 'Mod4+Return' for device '*' to `exec x-terminal-emulator` from `exec x-terminal-emulator`\n");
        }
        text.push_str(
            "00:00:00.148 [INFO] [sway/commands/bind.c:286] Overwriting binding 'Mod4+Shift+q' for device '*' to `kill` from `kill`\n\
             00:00:00.253 [INFO] [sway/commands/bind.c:218] Overwriting binding 'lid:on' to `exec regolith-sway-clamshell LID_CLOSE` from `exec regolith-sway-clamshell LID_CLOSE`\n",
        );
        if override_line {
            text.push_str(user);
        }
        text.push_str(error);
        output("", &text)
    }

    fn overwrites(raw: &[Raw]) -> Vec<(&str, &str)> {
        raw.iter()
            .filter_map(|r| match &r.detail {
                Detail::Overwrite { to, from, .. } => Some((to.as_str(), from.as_str())),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_sway_error_drops_the_overwrites_of_the_re_read() {
        let (_, raw) = parse_sway(&sway_reread(false));
        let kinds: Vec<Kind> = raw.iter().map(|r| r.kind).collect();
        assert_eq!(kinds, [Kind::ParseError, Kind::ParseError]);
        assert_eq!(raw[0].wm_line, Some(846));
    }

    #[test]
    fn a_sway_error_keeps_overwrites_with_another_command() {
        let (_, raw) = parse_sway(&sway_reread(true));
        assert_eq!(
            overwrites(&raw),
            [
                ("nop mine", "exec x-terminal-emulator"),
                ("exec x-terminal-emulator", "nop mine"),
                ("nop mine", "exec x-terminal-emulator"),
            ]
        );
        assert_eq!(raw.iter().filter(|r| r.kind == Kind::ParseError).count(), 2);
    }

    #[test]
    fn without_a_sway_error_every_overwrite_stays() {
        let out = output(
            "",
            "00:00:00.005 [INFO] [sway/config.c:422] Loading config from /etc/regolith/sway/config\n\
             00:00:00.028 [INFO] [sway/commands/bind.c:286] Overwriting binding 'Mod4+Return' for device '*' to `exec x` from `exec x`\n\
             00:00:00.028 [INFO] [sway/commands/bind.c:286] Overwriting binding 'Mod4+Shift+F8' for device '*' to `nop second` from `nop first`\n\
             00:00:00.029 [ERROR] [sway/config.c:440] Error(s) loading config!\n\
             00:00:00.030 [ERROR] [wlr] [backend/drm/drm.c:1] drmGetDevices2 failed\n",
        );
        let (_, raw) = parse_sway(&out);
        assert_eq!(
            overwrites(&raw),
            [("exec x", "exec x"), ("nop second", "nop first")]
        );
        // A clean run has no message at all.
        let (_, raw) = parse_sway(&output(
            "",
            "00:00:00.005 [INFO] [sway/config.c:422] Loading config from /etc/regolith/sway/config\n",
        ));
        assert!(raw.is_empty());
    }

    #[test]
    fn every_sway_error_kind_counts_and_i3_is_unchanged() {
        let same = "00:00:00.028 [INFO] [sway/commands/bind.c:286] Overwriting binding 'Mod4+Return' for device '*' to `exec x` from `exec x`\n";
        for error in [
            "00:00:00.028 [ERROR] [sway/config.c:820] Error on line 7 'id top': Id 'top' already defined for another bar. Id unchanged (bar-1). (/u/50_x)\n",
            "00:00:00.029 [ERROR] [sway/config.c:426] /u/sub is a directory not a config file\n",
            "00:00:00.029 [ERROR] [sway/config.c:432] Unable to open /u/locked for reading\n",
        ] {
            let (_, raw) = parse_sway(&output("", &format!("{same}{error}")));
            assert_eq!(raw.len(), 1, "{error}");
            assert_ne!(raw[0].kind, Kind::Overwrite);
        }
        // i3 keeps a duplicate next to a parse error.
        let (_, raw) = parse_i3(
            &output(
                "ERROR: CONFIG: Expected one of these tokens: <end>, '#'\n\
                 ERROR: CONFIG: (in file /u/50_x)\n\
                 ERROR: CONFIG: Line   1: frobnicate yes\n\
                 ERROR: CONFIG:           ^^^^^^^^^^^^^^\n\
                 ERROR: Duplicate keybinding in config file:\n  \
                 state mask 0x40 with keysym Return, command \"exec x\"\n",
                "",
            ),
            "/etc/regolith/i3/config",
        );
        let kinds: Vec<Kind> = raw.iter().map(|r| r.kind).collect();
        assert_eq!(kinds, [Kind::ParseError, Kind::Duplicate]);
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
            staged: HashMap::new(),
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
            staged: HashMap::new(),
        };
        // sway numbers a joined line by its last physical line.
        assert_eq!(sway.physical("/joined", 3), Some(2));
        assert_eq!(sway.physical("/joined", 4), Some(4));
    }

    #[test]
    fn a_duplicate_ending_in_an_empty_resource_is_attributed() {
        // A user copy of the shipped ilia partial, its first launcher
        // replaced. The bindings end in a resource without a default,
        // which i3 expands to nothing: the printed command keeps the blank
        // in front of it.
        let ilia = "set_from_resource $ilia.stylesheet ilia.stylesheet\n\
                    set_from_resource $wm.program.launcher.cmd wm.program.launcher.cmd ilia -p terminal\n\
                    bindsym $mod+Shift+space exec --no-startup-id $wm.program.launcher.cmd -t $ilia.stylesheet\n";
        let user = "/home/u/.config/regolith3/i3/config.d/20_ilia";
        let shipped = "/usr/share/regolith/i3/config.d/20_ilia";
        let t = tree();
        t.file(shipped, ilia)
            .file(user, format!("bindsym $mod+space exec launcher\n{ilia}"))
            .file(
                "/etc/regolith/i3/config",
                "set $mod Mod4\n\
                 include /usr/share/regolith/i3/config.d/*\n\
                 include /home/u/.config/regolith3/i3/config.d/*\n",
            );
        let fs = RootFs::new(t.root()).unwrap();
        let config = config_of(&t, Session::I3);
        let out = output(
            "ERROR: Duplicate keybinding in config file:\n  \
             state mask 0x41 with keysym space, command \"exec --no-startup-id ilia -p terminal -t \"\n",
            "",
        );
        let (_, raw) = parse_i3(&out, "/etc/regolith/i3/config");
        let mut sources = Sources {
            fs: &fs,
            wm: Wm::I3,
            cache: HashMap::new(),
            staged: HashMap::new(),
        };
        let raw = raw.into_iter().next().expect("one message");
        let m = attribute(raw, &config, &mut sources, &mut HashMap::new());
        assert_eq!(m.path.as_deref(), Some(user));
        assert_eq!(m.line, Some(4));
        assert_eq!(
            m.related,
            [Origin {
                path: shipped.into(),
                line: 3
            }]
        );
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

    const HOME: &str = "/home/u";
    const STATUS: &str = "\
Package: regolith-session-flashback
Status: install ok installed
Architecture: all
Version: 1

Package: regolith-session-sway
Status: install ok installed
Architecture: all
Version: 1
";
    const I3_LINE: &str = "include $(/usr/bin/regolith-wm-partials i3)";
    const SWAY_LINE: &str = "include \"$(/usr/bin/regolith-wm-partials sway)\"";

    /// A tree with both sessions installed and two shipped partials.
    fn tree() -> crate::testutil::TempTree {
        let t = crate::testutil::TempTree::new();
        t.file("/var/lib/dpkg/status", STATUS)
            .file("/usr/share/regolith/common/config.d/10_a", "set $a A\n")
            .file("/usr/share/regolith/i3/config.d/20_b", "bindsym $a nop b")
            .file("/usr/share/regolith/sway/config.d/20_b", "bindsym $a nop b");
        t
    }

    fn config_of(t: &crate::testutil::TempTree, session: Session) -> Config {
        let fs = RootFs::new(t.root()).unwrap();
        super::super::World::read(&fs, Some(HOME)).config(&fs, session)
    }

    fn root_of(session: Session) -> &'static str {
        match session {
            Session::Sway => "/etc/regolith/sway/config",
            _ => "/etc/regolith/i3/config",
        }
    }

    /// The line `runs_commands` stops at, for a root configuration.
    fn refusal(session: Session, root: &str) -> Option<u32> {
        let t = tree();
        t.file(root_of(session), root);
        runs_commands(&config_of(&t, session)).map(|o| o.line)
    }

    #[test]
    fn the_shipped_helper_lines_are_expanded() {
        for (session, line) in [
            (Session::I3, I3_LINE),
            (
                Session::I3,
                "include \"$(/usr/bin/regolith-wm-partials i3)\"",
            ),
            (Session::Sway, SWAY_LINE),
            (
                Session::Sway,
                "include $(/usr/bin/regolith-wm-partials sway)",
            ),
        ] {
            let wm = Wm::of(session).name();
            let root = format!(
                "set $mod Mod4\n{line}\ninclude $XDG_RUNTIME_DIR/regolith3/wm-partials/{wm}\n"
            );
            let t = tree();
            t.file(root_of(session), &root);
            let config = config_of(&t, session);
            assert_eq!(helper_lines(&config), [1], "{line}");
            assert_eq!(runs_commands(&config), None, "{line}");
        }
    }

    #[test]
    fn any_other_command_still_refuses() {
        let i3 = Session::I3;
        for line in [
            "include  $(/usr/bin/regolith-wm-partials i3)",
            " include $(/usr/bin/regolith-wm-partials i3)",
            "include $(/usr/bin/regolith-wm-partials i3) ",
            "include $(/usr/bin/regolith-wm-partials i3)\r",
            "INCLUDE $(/usr/bin/regolith-wm-partials i3)",
            "include '$(/usr/bin/regolith-wm-partials i3)'",
            "include $(/usr/bin/regolith-wm-partials  i3)",
            "include $(/usr/bin/regolith-wm-partials sway)",
            "include $(/usr/local/bin/regolith-wm-partials i3)",
            "include $(regolith-wm-partials i3)",
            "include $(/usr/bin/regolith-wm-partials i3 --all)",
            "include $(/usr/bin/regolith-wm-partials i3; touch /tmp/x)",
            "include $(/usr/bin/regolith-wm-partials i3)/../x",
            "include `/usr/bin/regolith-wm-partials i3`",
            "include $(echo /etc/regolith/i3/extra)",
            "include /etc/$(id -un)/*",
        ] {
            assert_eq!(
                refusal(i3, &format!("set $mod Mod4\n{line}\n")),
                Some(2),
                "{line:?}"
            );
        }
        // A command that comes in through a variable.
        assert_eq!(refusal(i3, "set $c $(touch /tmp/x)\ninclude $c\n"), Some(2));
        assert_eq!(
            refusal(Session::Sway, "set $c `touch /tmp/x`\ninclude $c\n"),
            Some(2)
        );
        // Continued over two physical lines.
        assert_eq!(
            refusal(i3, "include $(/usr/bin/regolith-wm-partials \\\ni3)\n"),
            Some(1)
        );
        // The sway line is not the i3 one, and the other way round.
        assert_eq!(refusal(Session::Sway, &format!("{I3_LINE}\n")), Some(1));
        // Inside a block.
        assert_eq!(
            refusal(i3, &format!("mode \"m\" {{\n{I3_LINE}\n}}\n")),
            Some(2)
        );
    }

    #[test]
    fn the_helper_line_does_not_excuse_other_lines() {
        let i3 = Session::I3;
        // Another command in the root configuration.
        assert_eq!(
            refusal(i3, &format!("{I3_LINE}\ninclude $(echo /x)\n")),
            Some(2)
        );
        // The copy is read from another directory: a relative include in
        // the root configuration keeps the helper line from being expanded.
        assert_eq!(
            refusal(i3, &format!("{I3_LINE}\ninclude config.d/*\n")),
            Some(1)
        );
        assert_eq!(
            refusal(i3, &format!("set $d config.d\n{I3_LINE}\ninclude $d/*\n")),
            Some(2)
        );
        for absolute in ["/x/*", "~/x", "$HOME/x", "${HOME}/x", "\"/x y\""] {
            assert_eq!(
                refusal(i3, &format!("{I3_LINE}\ninclude {absolute}\n")),
                None,
                "{absolute}"
            );
        }
        // The helper line anywhere but in the root configuration.
        let t = tree();
        t.file(
            "/etc/regolith/i3/config",
            format!("{I3_LINE}\ninclude /etc/regolith/i3/extra\n"),
        )
        .file("/etc/regolith/i3/extra", format!("# mine\n{I3_LINE}\n"));
        let config = config_of(&t, i3);
        assert_eq!(
            runs_commands(&config),
            Some(Origin {
                path: "/etc/regolith/i3/extra".into(),
                line: 2
            })
        );
    }

    #[test]
    fn the_copy_and_the_rendered_partials_are_what_the_helper_gives() {
        let t = tree();
        t.file("/usr/share/regolith/common/config.d/30_empty", "")
            .file(
                "/home/u/.config/regolith3/i3/config.d/20_b",
                "bindsym x nop mine\nbad line\n",
            )
            .file(
                "/etc/regolith/i3/config",
                format!("set $mod Mod4\r\n{I3_LINE}\n# end"),
            );
        let config = config_of(&t, Session::I3);
        let helpers = helper_lines(&config);
        assert_eq!(helpers, [1]);
        let staging = Staging::new(&config, &helpers, None);
        let names = staging.names(Path::new("/tmp/regolith-doctor-AbC123"));
        assert_eq!(names.copy, "/tmp/regolith-doctor-AbC123/config");
        assert_eq!(
            names.rendered,
            "/tmp/regolith-doctor-AbC123/regolith3/wm-partials/i3"
        );
        // Only the helper line changes.
        assert_eq!(
            String::from_utf8(staging.copy(&names)).unwrap(),
            "set $mod Mod4\r\ninclude /tmp/regolith-doctor-AbC123/regolith3/wm-partials/i3\n# end"
        );
        // The helper's rendering: a comment naming each source, a newline
        // added where a partial lacks the last one.
        let rendered = "\
# /usr/share/regolith/common/config.d/10_a
set $a A
# /usr/share/regolith/common/config.d/30_empty

# /home/u/.config/regolith3/i3/config.d/20_b
bindsym x nop mine
bad line
";
        assert_eq!(
            String::from_utf8(staging.rendered.clone()).unwrap(),
            rendered
        );
        let files = staging.files(Path::new("/tmp/regolith-doctor-AbC123"));
        assert_eq!(files[0].0, "config");
        assert_eq!(files[1].0, "regolith3/wm-partials/i3");
        assert_eq!(staging.place(1), None);
        assert_eq!(
            staging.place(2),
            Some(("/usr/share/regolith/common/config.d/10_a".into(), 1))
        );
        assert_eq!(staging.place(3), None);
        assert_eq!(
            staging.place(4),
            Some(("/usr/share/regolith/common/config.d/30_empty".into(), 1))
        );
        assert_eq!(staging.place(5), None);
        assert_eq!(
            staging.place(7),
            Some(("/home/u/.config/regolith3/i3/config.d/20_b".into(), 2))
        );
        assert_eq!(staging.place(8), None);
        assert_eq!(
            staging.files_read(
                &names,
                vec![names.copy.clone(), names.rendered.clone(), "/x".into()]
            ),
            [
                "/etc/regolith/i3/config",
                "/usr/share/regolith/common/config.d/10_a",
                "/usr/share/regolith/common/config.d/30_empty",
                "/home/u/.config/regolith3/i3/config.d/20_b",
                "/x"
            ]
        );
    }

    #[test]
    fn messages_about_the_staged_files_name_the_real_ones() {
        let t = tree();
        t.file(
            "/home/u/.config/regolith3/i3/config.d/20_b",
            "bindsym x nop mine\nbad line\n",
        )
        .file(
            "/etc/regolith/i3/config",
            format!("set $mod Mod4\nfrob\n{I3_LINE}\n"),
        );
        let fs = RootFs::new(t.root()).unwrap();
        let config = config_of(&t, Session::I3);
        let staging = Staging::new(&config, &helper_lines(&config), None);
        let names = staging.names(Path::new("/tmp/regolith-doctor-AbC123"));
        let out = output(
            &format!(
                "ERROR: CONFIG: Expected one of these tokens: <end>, '#'\n\
                 ERROR: CONFIG: (in file {copy})\n\
                 ERROR: CONFIG: Line   2: frob\n\
                 ERROR: CONFIG:           ^^^^\n\
                 Including config file {rendered}\n\
                 ERROR: CONFIG: Expected one of these tokens: <end>, '#'\n\
                 ERROR: CONFIG: (in file {rendered})\n\
                 ERROR: CONFIG: Line   5: bad line\n\
                 ERROR: CONFIG:           ^^^^^^^^\n",
                copy = names.copy,
                rendered = names.rendered
            ),
            "",
        );
        let (files, raw) = parse_i3(&out, &names.copy);
        assert_eq!(
            staging.files_read(&names, files),
            [
                "/etc/regolith/i3/config",
                "/usr/share/regolith/common/config.d/10_a",
                "/home/u/.config/regolith3/i3/config.d/20_b"
            ]
        );
        let mut sources = Sources {
            fs: &fs,
            wm: Wm::I3,
            cache: HashMap::new(),
            staged: staging.contents(&names),
        };
        let mut rejected = HashMap::new();
        let places: Vec<(Option<String>, Option<u32>, Option<u32>)> = raw
            .into_iter()
            .map(|raw| {
                let mut m = attribute(raw, &config, &mut sources, &mut rejected);
                staging.map_back(&names, &mut m);
                (m.path, m.line, m.wm_line)
            })
            .collect();
        assert_eq!(
            places,
            [
                (Some("/etc/regolith/i3/config".into()), Some(2), Some(2)),
                (
                    Some("/home/u/.config/regolith3/i3/config.d/20_b".into()),
                    Some(2),
                    Some(5)
                )
            ]
        );
        // The text names the root configuration and the helper's output
        // directory, never the private directory.
        let mut m = Message {
            kind: Kind::ParseError,
            severity: Severity::Error,
            text: format!(
                "Error on line 2 'frob': x ({}) and ({})",
                names.copy, names.rendered
            ),
            path: None,
            line: None,
            wm_line: None,
            related: Vec::new(),
            reported_by: None,
            resource_defaults: false,
            sway_criterion: None,
        };
        staging.map_back(&names, &mut m);
        assert_eq!(
            m.text,
            "Error on line 2 'frob': x (/etc/regolith/i3/config) and ($XDG_RUNTIME_DIR/regolith3/wm-partials/i3)"
        );
    }

    #[test]
    fn the_shipped_root_configurations_are_checked() {
        for (session, shipped, line) in [
            (
                Session::I3,
                include_str!("../../../../tests/fixtures/regolith-wm-config/i3/config"),
                155,
            ),
            (
                Session::Sway,
                include_str!("../../../../tests/fixtures/regolith-wm-config/sway/config"),
                179,
            ),
        ] {
            let t = tree();
            t.file(root_of(session), shipped);
            let config = config_of(&t, session);
            assert_eq!(config.model, Some(Model::Replacement));
            assert_eq!(runs_commands(&config), None);
            let helpers = helper_lines(&config);
            assert_eq!(helpers.len(), 1);
            assert_eq!(config.origin(0, helpers[0]).line, line);
            let staging = Staging::new(&config, &helpers, None);
            let names = staging.names(Path::new("/tmp/regolith-doctor-AbC123"));
            let copy = String::from_utf8(staging.copy(&names)).unwrap();
            let wm = Wm::of(session).name();
            let changed: Vec<(usize, &str, &str)> = shipped
                .split('\n')
                .zip(copy.split('\n'))
                .enumerate()
                .filter(|(_, (a, b))| a != b)
                .map(|(n, (a, b))| (n + 1, a, b))
                .collect();
            let replaced =
                format!("include /tmp/regolith-doctor-AbC123/regolith3/wm-partials/{wm}");
            assert_eq!(
                changed,
                [(
                    line as usize,
                    helper_forms(Wm::of(session))[usize::from(session == Session::Sway)].as_str(),
                    replaced.as_str()
                )]
            );
            assert_eq!(copy.split('\n').count(), shipped.split('\n').count());
            assert!(
                staging
                    .rendered
                    .starts_with(b"# /usr/share/regolith/common/config.d/10_a\n")
            );
        }
    }

    const ALT_I3: &str =
        "include $(/usr/bin/regolith-terminal-alt binding i3 '$wm.binding.terminal_alt')";
    const ALT_SWAY: &str =
        "include \"$(/usr/bin/regolith-terminal-alt binding sway '$wm.binding.terminal_alt')\"";

    fn alt_line(session: Session) -> &'static str {
        match session {
            Session::Sway => ALT_SWAY,
            _ => ALT_I3,
        }
    }

    /// [`tree`] with a root configuration of the replacement model, the
    /// common launcher partial defining the variables, and the session's
    /// launcher partial with `line` as its second line.
    fn alt_tree(session: Session, line: &str) -> crate::testutil::TempTree {
        let t = tree();
        let wm = Wm::of(session).name();
        let helper = match session {
            Session::Sway => SWAY_LINE,
            _ => I3_LINE,
        };
        t.file(root_of(session), format!("set $mod Mod4\n{helper}\n"))
            .file(
                "/usr/share/regolith/common/config.d/15_base_launchers",
                "set_from_resource $wm.binding.terminal_alt wm.binding.terminal_alt Ctrl+Alt+t\n\
                 set_from_resource $wm.program.terminal wm.program.terminal /usr/bin/x-terminal-emulator\n",
            )
            .file(
                &format!("/usr/share/regolith/{wm}/config.d/15_base_launchers"),
                format!("# alt\n{line}\nexec_always --no-startup-id /usr/bin/regolith-terminal-alt follow {wm}\n"),
            );
        t
    }

    fn alt_partial(session: Session) -> String {
        format!(
            "/usr/share/regolith/{}/config.d/15_base_launchers",
            Wm::of(session).name()
        )
    }

    #[test]
    fn the_shipped_terminal_alt_lines_are_expanded() {
        for session in [Session::I3, Session::Sway] {
            let t = alt_tree(session, alt_line(session));
            let config = config_of(&t, session);
            let index = terminal_alt_line(&config).expect("expanded");
            let s = &config.statements[index];
            assert_eq!(
                config.origin(s.file, s.line),
                Origin {
                    path: alt_partial(session),
                    line: 2
                }
            );
            assert_eq!(runs_commands(&config), None, "{session:?}");
        }
    }

    #[test]
    fn a_changed_or_unknown_terminal_alt_command_still_refuses() {
        let i3 = Session::I3;
        let refused = |session: Session, line: &str| {
            let t = alt_tree(session, line);
            runs_commands(&config_of(&t, session))
        };
        let at_line_2 = |session| {
            Some(Origin {
                path: alt_partial(session),
                line: 2,
            })
        };
        for line in [
            "include  $(/usr/bin/regolith-terminal-alt binding i3 '$wm.binding.terminal_alt')",
            "include $(/usr/bin/regolith-terminal-alt binding i3 '$wm.binding.terminal_alt') ",
            "include $(/usr/bin/regolith-terminal-alt binding i3 '$wm.binding.terminal_alt')\r",
            "include $(/usr/bin/regolith-terminal-alt binding i3 $wm.binding.terminal_alt)",
            "include $(/usr/bin/regolith-terminal-alt binding i3 \"$wm.binding.terminal_alt\")",
            "include $(/usr/bin/regolith-terminal-alt binding i3 'Ctrl+Alt+t')",
            "include $(/usr/bin/regolith-terminal-alt binding sway '$wm.binding.terminal_alt')",
            "include $(/usr/bin/regolith-terminal-alt follow i3 '$wm.binding.terminal_alt')",
            "include $(/usr/local/bin/regolith-terminal-alt binding i3 '$wm.binding.terminal_alt')",
            "include $(regolith-terminal-alt binding i3 '$wm.binding.terminal_alt')",
            "include $(/usr/bin/regolith-terminal-alt binding i3 '$wm.binding.terminal_alt'; touch /tmp/x)",
            "include $(/usr/bin/regolith-terminal-alt binding i3 '$wm.binding.terminal_alt')/../x",
            "include `/usr/bin/regolith-terminal-alt binding i3 '$wm.binding.terminal_alt'`",
            "include \"$(/usr/bin/regolith-terminal-alt binding i3 '$wm.binding.terminal_alt')\"",
            "include $(echo /etc/regolith/i3/extra)",
        ] {
            assert_eq!(refused(i3, line), at_line_2(i3), "{line:?}");
        }
        // The sway line is sway's alone, quoted.
        assert_eq!(refused(Session::Sway, ALT_I3), at_line_2(Session::Sway));
        assert_eq!(
            refused(
                Session::Sway,
                "include $(/usr/bin/regolith-terminal-alt binding sway '$wm.binding.terminal_alt')"
            ),
            at_line_2(Session::Sway)
        );
        // A combination that would leave the quoted word, through the
        // variable.
        let t = alt_tree(i3, ALT_I3);
        t.file(
            "/usr/share/regolith/common/config.d/15_base_launchers",
            "set $wm.binding.terminal_alt x'; touch /tmp/x; '\n",
        );
        assert_eq!(runs_commands(&config_of(&t, i3)), at_line_2(i3));
        // Inside a block.
        let t = alt_tree(i3, &format!("mode \"m\" {{\n{ALT_I3}\n}}"));
        assert_eq!(
            runs_commands(&config_of(&t, i3)),
            Some(Origin {
                path: alt_partial(i3),
                line: 3
            })
        );
        // In the root configuration rather than in a partial.
        let t = alt_tree(i3, "# none here");
        t.file(root_of(i3), format!("set $mod Mod4\n{I3_LINE}\n{ALT_I3}\n"));
        assert_eq!(
            runs_commands(&config_of(&t, i3)),
            Some(Origin {
                path: root_of(i3).into(),
                line: 3
            })
        );
        // Without the helper line expanded there is nothing to expand it in.
        let t = alt_tree(i3, ALT_I3);
        t.file(
            root_of(i3),
            "include /usr/share/regolith/common/config.d/*\ninclude /usr/share/regolith/i3/config.d/*\n",
        );
        assert_eq!(runs_commands(&config_of(&t, i3)), at_line_2(i3));
        // Only the first such line: a second one in another partial runs.
        let t = alt_tree(i3, ALT_I3);
        t.file(
            "/usr/share/regolith/i3/config.d/90_again",
            format!("{ALT_I3}\n"),
        );
        assert_eq!(
            runs_commands(&config_of(&t, i3)),
            Some(Origin {
                path: "/usr/share/regolith/i3/config.d/90_again".into(),
                line: 1
            })
        );
    }

    #[test]
    fn the_helpers_file_is_staged_where_the_line_includes_it() {
        let t = alt_tree(Session::I3, ALT_I3);
        t.file(
            "/home/u/.config/regolith3/i3/config.d/50_mine",
            "bindsym Ctrl+Mod1+t nop mine\n",
        );
        let fs = RootFs::new(t.root()).unwrap();
        let config = config_of(&t, Session::I3);
        let world = super::super::World::read(&fs, Some(HOME));
        let defaults = world.config_at_defaults(&fs, Session::I3);
        let index = terminal_alt_line(&config).unwrap();
        // No settings in the tree: the key is Regolith's.
        let alt = TerminalAlt::new(&fs, &config, &defaults, Some(HOME), index).unwrap();
        let file = "\
# regolith-terminal-alt: bound
# regolith-terminal-alt command: exec --no-startup-id systemd-run --user --scope $wm.program.terminal
bindsym Ctrl+Mod1+t exec --no-startup-id systemd-run --user --scope $wm.program.terminal
";
        assert_eq!(String::from_utf8(alt.bytes.clone()).unwrap(), file);
        // The user's binding of the same key is a duplicate of the helper's
        // binding, read at the include line.
        let judged = alt.judged(&defaults).unwrap();
        let mine = judged
            .bindings
            .iter()
            .find(|b| b.command == "nop mine")
            .unwrap();
        assert_eq!(
            mine.same_as,
            Some(Origin {
                path: alt_partial(Session::I3),
                line: 2
            })
        );
        let helper_binding = judged
            .bindings
            .iter()
            .find(|b| b.origin.path == alt_partial(Session::I3))
            .unwrap();
        assert_eq!(
            helper_binding.command,
            "exec --no-startup-id systemd-run --user --scope /usr/bin/x-terminal-emulator"
        );
        assert_eq!(helper_binding.same_as, None);
        let helpers = helper_lines(&config);
        let staging = Staging::new(&config, &helpers, Some(alt));
        let private = Path::new("/tmp/regolith-doctor-AbC123");
        let names = staging.names(private);
        assert_eq!(
            names.terminal_alt,
            "/tmp/regolith-doctor-AbC123/regolith3/terminal-alt/i3"
        );
        let files = staging.files(private);
        let staged: Vec<&str> = files.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(
            staged,
            [
                "config",
                "regolith3/wm-partials/i3",
                "regolith3/terminal-alt/i3"
            ]
        );
        assert_eq!(String::from_utf8(files[2].1.clone()).unwrap(), file);
        // In the rendered partials only the line changes.
        let rendered = String::from_utf8(files[1].1.clone()).unwrap();
        let template = String::from_utf8(staging.rendered.clone()).unwrap();
        let changed: Vec<(&str, &str)> = template
            .lines()
            .zip(rendered.lines())
            .filter(|(a, b)| a != b)
            .collect();
        assert_eq!(
            changed,
            [(
                ALT_I3,
                "include /tmp/regolith-doctor-AbC123/regolith3/terminal-alt/i3"
            )]
        );
        assert_eq!(template.lines().count(), rendered.lines().count());
        assert_eq!(
            staging.files_read(&names, vec![names.terminal_alt.clone()]),
            ["$XDG_RUNTIME_DIR/regolith3/terminal-alt/i3"]
        );
        // A message about the helper's file names the include line.
        let mut m = Message {
            kind: Kind::ParseError,
            severity: Severity::Error,
            text: format!("Error on line 3 'bindsym': x ({})", names.terminal_alt),
            path: Some(names.terminal_alt.clone()),
            line: Some(3),
            wm_line: Some(3),
            related: Vec::new(),
            reported_by: None,
            resource_defaults: false,
            sway_criterion: None,
        };
        staging.map_back(&names, &mut m);
        assert_eq!(m.path.as_deref(), Some(alt_partial(Session::I3).as_str()));
        assert_eq!(m.line, Some(2));
        assert_eq!(
            m.text,
            "Error on line 3 'bindsym': x ($XDG_RUNTIME_DIR/regolith3/terminal-alt/i3)"
        );
    }

    #[test]
    fn a_key_the_helper_leaves_unbound_has_no_binding() {
        let t = alt_tree(Session::Sway, ALT_SWAY);
        t.file(
            "/usr/share/regolith/common/config.d/15_base_launchers",
            "set $wm.binding.terminal_alt none\n",
        );
        let fs = RootFs::new(t.root()).unwrap();
        let config = config_of(&t, Session::Sway);
        let index = terminal_alt_line(&config).unwrap();
        let alt = TerminalAlt::new(&fs, &config, &config, Some(HOME), index).unwrap();
        assert_eq!(
            String::from_utf8(alt.bytes.clone()).unwrap(),
            "# regolith-terminal-alt: not bound\n"
        );
        assert!(alt.judged(&config).is_none());
    }

    #[test]
    fn the_shipped_launcher_partials_are_checked() {
        let fixtures = [
            (
                "/usr/share/regolith/common/config.d/15_base_launchers",
                include_str!(
                    "../../../../tests/fixtures/regolith-wm-config/common/config.d/15_base_launchers"
                ),
            ),
            (
                "/usr/share/regolith/i3/config.d/15_base_launchers",
                include_str!(
                    "../../../../tests/fixtures/regolith-wm-config/i3/config.d/15_base_launchers"
                ),
            ),
            (
                "/usr/share/regolith/sway/config.d/15_base_launchers",
                include_str!(
                    "../../../../tests/fixtures/regolith-wm-config/sway/config.d/15_base_launchers"
                ),
            ),
        ];
        for (session, shipped, line) in [
            (
                Session::I3,
                include_str!("../../../../tests/fixtures/regolith-wm-config/i3/config"),
                7,
            ),
            (
                Session::Sway,
                include_str!("../../../../tests/fixtures/regolith-wm-config/sway/config"),
                9,
            ),
        ] {
            let t = tree();
            t.file(root_of(session), shipped);
            for (path, bytes) in fixtures {
                t.file(path, bytes);
            }
            let config = config_of(&t, session);
            // Before this, the launcher partial's line stopped validate.
            assert_eq!(runs_commands(&config), None, "{session:?}");
            let index = terminal_alt_line(&config).unwrap();
            let s = &config.statements[index];
            assert_eq!(
                config.origin(s.file, s.line),
                Origin {
                    path: alt_partial(session),
                    line
                }
            );
            let fs = RootFs::new(t.root()).unwrap();
            let world = super::super::World::read(&fs, Some(HOME));
            let defaults = world.config_at_defaults(&fs, session);
            let alt = TerminalAlt::new(&fs, &config, &defaults, Some(HOME), index).unwrap();
            let binding = match session {
                Session::Sway => "bindsym Ctrl+Alt+t ",
                _ => "bindsym Ctrl+Mod1+t ",
            };
            assert!(
                String::from_utf8(alt.bytes.clone())
                    .unwrap()
                    .contains(&format!("{binding}{}\n", terminal_alt::COMMAND))
            );
            let helpers = helper_lines(&config);
            let staging = Staging::new(&config, &helpers, Some(alt));
            let names = staging.names(Path::new("/tmp/regolith-doctor-AbC123"));
            let rendered = String::from_utf8(staging.rendered_file(&names)).unwrap();
            assert!(rendered.contains(&format!("\ninclude {}\n", names.terminal_alt)));
            assert!(!rendered.contains("$(/usr/bin/regolith-terminal-alt"));
        }
    }

    use crate::spawn::tests::stand_in_script;
    use std::os::unix::fs::PermissionsExt;

    /// The checker of `session` installed in `t` (an executable file at its
    /// path), started as a script running `body`.
    fn checker(t: &crate::testutil::TempTree, session: Session, body: &str) {
        let program = match session {
            Session::Sway => Program::Sway,
            _ => Program::I3,
        };
        t.file(program.path(), "");
        std::fs::set_permissions(
            t.path(program.path()),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        stand_in_script(t, program, body);
    }

    /// `validate` of `session` in `t`, for the home [`HOME`].
    fn validated(t: &crate::testutil::TempTree, session: Session) -> Validation {
        let fs = RootFs::new(t.root()).unwrap();
        let world = super::super::World::read(&fs, Some(HOME));
        let config = world.config(&fs, session);
        let defaults = world.config_at_defaults(&fs, session);
        validate(&fs, &config, &defaults, Some(HOME)).unwrap()
    }

    /// A message as the tests compare it: kind, place, related places and
    /// text.
    type Seen = (
        Kind,
        Option<String>,
        Option<u32>,
        Vec<(String, u32)>,
        String,
    );

    fn seen(validation: &Validation) -> Vec<Seen> {
        validation
            .messages
            .iter()
            .map(|m| {
                (
                    m.kind,
                    m.path.clone(),
                    m.line,
                    m.related.iter().map(|o| (o.path.clone(), o.line)).collect(),
                    m.text.clone(),
                )
            })
            .collect()
    }

    fn at(path: &str, line: u32) -> (String, u32) {
        (path.to_owned(), line)
    }

    const I3_ROOT: &str = "/etc/regolith/i3/config";

    #[test]
    fn i3s_messages_are_attributed_to_the_lines_they_are_about() {
        let t = tree();
        t.file(
            I3_ROOT,
            "set $mod Mod4\n\
             bindsym $mod+Return nop one\n\
             frobnicate $gap\n\
             bindsym $mod+Return nop two\n\
             set foo bar\n\
             include /etc/x\n\
             include /etc/locked\n\
             set_from_resource $gap wm.gaps 4\n\
             set $mod Mod4\n\
             for_window [app_id=\"x\"] move to workspace $gap\n",
        )
        .file("/home/u/.Xresources", "wm.gaps: 9\n")
        .file("/etc/other", "y\n")
        .dir("/etc/x")
        .file("/etc/locked", "set $a b\n");
        std::fs::set_permissions(
            t.path("/etc/locked"),
            std::fs::Permissions::from_mode(0o000),
        )
        .unwrap();
        checker(
            &t,
            Session::I3,
            r#"cat <<'OUT'
12/04/26 01:07:46 - Parsing configfile /etc/regolith/i3/config
12/04/26 01:07:46 - ERROR: Malformed variable assignment, name has to start with $
12/04/26 01:07:46 - ERROR: CONFIG: a message i3 prints that is no parse error
12/04/26 01:07:46 - ERROR: CONFIG: Expected one of these tokens: <end>, '#'
12/04/26 01:07:46 - ERROR: CONFIG: (in file /etc/regolith/i3/config)
12/04/26 01:07:46 - ERROR: CONFIG: Line   3: frobnicate 9
12/04/26 01:07:46 - ERROR: CONFIG:                      ^
12/04/26 01:07:46 - ERROR: CONFIG:           ^^^^^^^^^^^^^^
12/04/26 01:07:46 - ERROR: CONFIG: Expected one of these tokens: <string>
12/04/26 01:07:46 - ERROR: CONFIG: Line   1: x
12/04/26 01:07:46 - ERROR: CONFIG:           ^
12/04/26 01:07:46 - ERROR: CONFIG: Expected one of these tokens: <end>
12/04/26 01:07:46 - ERROR: CONFIG: (in file /etc/other)
12/04/26 01:07:46 - ERROR: CONFIG: Line   1: y
12/04/26 01:07:46 - ERROR: CONFIG:           ^
12/04/26 01:07:46 - ERROR: CONFIG: Expected one of these tokens: 'class', ']'
12/04/26 01:07:46 - ERROR: CONFIG: (in file /etc/regolith/i3/config)
12/04/26 01:07:46 - ERROR: CONFIG: Line   9: set $mod Mod4
12/04/26 01:07:46 - ERROR: CONFIG: Line  10: for_window [app_id="x"] move to workspace 9
12/04/26 01:07:46 - ERROR: CONFIG:                       ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^
12/04/26 01:07:47 - ERROR: Duplicate keybinding in config file:
  state mask 0x40 with keysym Return, command "nop two"
12/04/26 01:07:47 - ERROR: Duplicate keybinding in config file:
  something i3 never prints
12/04/26 01:07:47 - ERROR: Duplicate keybinding in config file:
  state mask 0x40 with keycode 36, command "nop three"
12/04/26 01:07:47 - ERROR: including config file /etc/x: Is a directory
12/04/26 01:07:47 - ERROR: including config file /etc/x: Is a directory
12/04/26 01:07:47 - ERROR: including config file /etc/locked: Permission denied
OUT
exit 1"#,
        );
        let validation = validated(&t, Session::I3);
        std::fs::set_permissions(
            t.path("/etc/locked"),
            std::fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        assert_eq!(validation.status, Status::Checked);
        assert_eq!(validation.exit_status, Some(1));
        assert_eq!(validation.files, [I3_ROOT]);
        assert_eq!(validation.program, "/usr/bin/i3");
        let root = || Some(I3_ROOT.to_owned());
        let duplicate = "Duplicate keybinding in config file:";
        assert_eq!(
            seen(&validation),
            [
                (
                    Kind::Variable,
                    root(),
                    Some(5),
                    vec![],
                    "Malformed variable assignment, name has to start with $".to_owned()
                ),
                (
                    Kind::ParseError,
                    root(),
                    Some(3),
                    vec![],
                    "CONFIG: Expected one of these tokens: <end>, '#'".to_owned()
                ),
                // No file named: no place.
                (
                    Kind::ParseError,
                    None,
                    None,
                    vec![],
                    "CONFIG: Expected one of these tokens: <string>".to_owned()
                ),
                (
                    Kind::ParseError,
                    Some("/etc/other".to_owned()),
                    Some(1),
                    vec![],
                    "CONFIG: Expected one of these tokens: <end>".to_owned()
                ),
                (
                    Kind::ParseError,
                    root(),
                    Some(10),
                    vec![],
                    "CONFIG: Expected one of these tokens: 'class', ']'".to_owned()
                ),
                (
                    Kind::Duplicate,
                    root(),
                    Some(4),
                    vec![at(I3_ROOT, 2)],
                    format!("{duplicate} state mask 0x40 with keysym Return, command \"nop two\"")
                ),
                // A detail that cannot be read, and a key no binding has,
                // match no binding.
                (
                    Kind::Duplicate,
                    None,
                    None,
                    vec![],
                    format!("{duplicate} something i3 never prints")
                ),
                (
                    Kind::Duplicate,
                    None,
                    None,
                    vec![],
                    format!("{duplicate} state mask 0x40 with keycode 36, command \"nop three\"")
                ),
                (
                    Kind::Directory,
                    Some("/etc/x".to_owned()),
                    None,
                    vec![at(I3_ROOT, 6)],
                    "including config file /etc/x: Is a directory".to_owned()
                ),
                (
                    Kind::Unreadable,
                    Some("/etc/locked".to_owned()),
                    None,
                    vec![at(I3_ROOT, 7)],
                    "including config file /etc/locked: Permission denied".to_owned()
                ),
            ]
        );
        // Only the line using the resource the user changed is marked,
        // and of a parse error only when i3 stopped at or after the
        // variable: line 10 uses it too, but i3 rejects `app_id` before it.
        let noted: Vec<bool> = validation
            .messages
            .iter()
            .map(|m| m.resource_defaults)
            .collect();
        assert_eq!(
            noted,
            [
                false, true, false, false, false, false, false, false, false, false
            ]
        );
        // Line 10's error stops at `app_id`, which only sway knows.
        let criteria: Vec<Option<&str>> = validation
            .messages
            .iter()
            .map(|m| m.sway_criterion.as_deref())
            .collect();
        assert_eq!(
            criteria,
            [
                None,
                None,
                None,
                None,
                Some("app_id"),
                None,
                None,
                None,
                None,
                None
            ]
        );
    }

    #[test]
    fn lines_without_a_root_a_variable_or_a_match() {
        // No root configuration: no helper line.
        let t = tree();
        assert!(helper_lines(&config_of(&t, Session::I3)).is_empty());
        assert!(!i3_rejects_variable(""));
        let fs = RootFs::new(t.root()).unwrap();
        assert_eq!(
            include_of(
                &config_of(&t, Session::I3),
                &fs,
                Kind::Directory,
                "/etc/gone"
            ),
            None
        );
        // A printed combination with no key, and a binding of another kind,
        // are not the same combination.
        let sway = bind::parse_sway(&lines::split_args("bindsym Mod4+a nop")).unwrap();
        assert!(!same_combo(BindKind::Bindsym, &sway.identity, "Mod4", None));
        assert!(!same_combo(
            BindKind::Bindswitch,
            &sway.identity,
            "lid:on",
            None
        ));
        assert!(same_combo(
            BindKind::Bindsym,
            &sway.identity,
            "Mod4+a",
            Some("*")
        ));
    }

    #[test]
    fn statuses_before_the_checker_runs() {
        // Not installed: nothing is looked at.
        let t = crate::testutil::TempTree::new();
        t.file(I3_ROOT, "set $mod Mod4\n");
        let validation = validated(&t, Session::I3);
        assert!(!validation.installed);
        assert_eq!(
            (validation.status, validation.root.as_deref()),
            (Status::NotRun, Some(I3_ROOT))
        );
        // Installed without a root configuration.
        let t = tree();
        assert_eq!(validated(&t, Session::I3).status, Status::NoConfig);
        // A root configuration, but no checker.
        t.file(I3_ROOT, "set $mod Mod4\n");
        assert_eq!(validated(&t, Session::I3).status, Status::Unavailable);
        // An include line that would run a command.
        t.file(I3_ROOT, "include $(echo /tmp/x)\n");
        checker(&t, Session::I3, "exit 0");
        let validation = validated(&t, Session::I3);
        assert_eq!(validation.status, Status::NotRun);
        assert_eq!(
            validation.reason,
            Some(Reason {
                kind: "runs-commands",
                path: I3_ROOT.to_owned(),
                line: 1
            })
        );
        let words: Vec<String> = [
            Status::Checked,
            Status::NotRun,
            Status::Unavailable,
            Status::Timeout,
            Status::NoConfig,
        ]
        .iter()
        .map(ToString::to_string)
        .collect();
        assert_eq!(
            words,
            ["checked", "not-run", "unavailable", "timeout", "no-config"]
        );
    }

    #[test]
    fn a_checker_that_cannot_start_or_runs_too_long() {
        let t = tree();
        t.file(I3_ROOT, "set $mod Mod4\n");
        checker(&t, Session::I3, "exit 0");
        std::fs::remove_file(t.path("I3")).unwrap();
        let validation = validated(&t, Session::I3);
        assert_eq!(
            (validation.status, validation.exit_status),
            (Status::Checked, None)
        );
        assert!(validation.messages.is_empty());
        checker(&t, Session::I3, "exec sleep 30");
        let started = std::time::Instant::now();
        let validation = validated(&t, Session::I3);
        assert_eq!(validation.status, Status::Timeout);
        assert!(started.elapsed() >= spawn::TIMEOUT);
    }

    const SWAY_ROOT: &str = "/etc/regolith/sway/config";

    #[test]
    fn sways_messages_are_attributed_and_changed_resources_noted() {
        let t = tree();
        t.file(
            SWAY_ROOT,
            "set $mod Mod4\n\
             set_from_resource $gap wm.gaps 4\n\
             bindsym $mod+Return exec a\n\
             bindsym $mod+Return exec b\n\
             bindswitch lid:on exec x\n\
             bindswitch lid:on exec y\n\
             gaps inner $gap \\\n\
             \x20 frob\n\
             include /etc/x\n\
             include /etc/locked\n\
             bar {\n\
             \x20 id main\n\
             }\n",
        )
        .file("/home/u/.Xresources", "wm.gaps: 9\n")
        .dir("/etc/x")
        .file("/etc/locked", "set $a b\n");
        std::fs::set_permissions(
            t.path("/etc/locked"),
            std::fs::Permissions::from_mode(0o000),
        )
        .unwrap();
        checker(
            &t,
            Session::Sway,
            r#"cat >&2 <<'OUT'
00:00:00.005 [INFO] [sway/config.c:422] Loading config from /etc/regolith/sway/config
00:00:00.010 [ERROR] [sway/config.c:900] Error on line 8 'gaps inner 9   frob': Invalid gaps command (/etc/regolith/sway/config)
00:00:00.011 [INFO] [sway/commands/bind.c:470] Overwriting binding 'Mod4+Return' for device '*' to `exec b` from `exec a`
00:00:00.012 [INFO] [sway/commands/bind.c:470] Overwriting binding 'lid:on' to `exec y` from `exec x`
00:00:00.013 [ERROR] [sway/config.c:600] /etc/x is a directory not a config file
00:00:00.014 [ERROR] [sway/config.c:610] Unable to open /etc/locked for reading
00:00:00.015 [ERROR] [sway/config.c:900] Error on line 12 'id main': Id 'main' already defined for another bar. Id unchanged (main) (/etc/regolith/sway/config)
sway: not a log line
OUT
exit 0"#,
        );
        let validation = validated(&t, Session::Sway);
        std::fs::set_permissions(
            t.path("/etc/locked"),
            std::fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        assert_eq!(
            (
                validation.status,
                validation.exit_status,
                validation.program
            ),
            (Status::Checked, Some(0), "/usr/bin/sway")
        );
        assert_eq!(validation.files, [SWAY_ROOT]);
        let root = || Some(SWAY_ROOT.to_owned());
        assert_eq!(
            seen(&validation),
            [
                (
                    Kind::ParseError,
                    root(),
                    Some(7),
                    vec![],
                    "Error on line 8 'gaps inner 9   frob': Invalid gaps command (/etc/regolith/sway/config)".to_owned()
                ),
                (
                    Kind::Overwrite,
                    root(),
                    Some(4),
                    vec![at(SWAY_ROOT, 3)],
                    "Overwriting binding 'Mod4+Return' for device '*' to `exec b` from `exec a`".to_owned()
                ),
                (
                    Kind::Overwrite,
                    root(),
                    Some(6),
                    vec![at(SWAY_ROOT, 5)],
                    "Overwriting binding 'lid:on' to `exec y` from `exec x`".to_owned()
                ),
                (
                    Kind::Directory,
                    Some("/etc/x".to_owned()),
                    None,
                    vec![at(SWAY_ROOT, 9)],
                    "/etc/x is a directory not a config file".to_owned()
                ),
                (
                    Kind::Unreadable,
                    Some("/etc/locked".to_owned()),
                    None,
                    vec![at(SWAY_ROOT, 10)],
                    "Unable to open /etc/locked for reading".to_owned()
                ),
                (
                    Kind::BarId,
                    root(),
                    Some(12),
                    vec![],
                    "Error on line 12 'id main': Id 'main' already defined for another bar. Id unchanged (main) (/etc/regolith/sway/config)".to_owned()
                ),
            ]
        );
        // Only the gaps line uses the resource the user changed.
        let noted: Vec<bool> = validation
            .messages
            .iter()
            .map(|m| m.resource_defaults)
            .collect();
        assert_eq!(noted, [true, false, false, false, false, false]);
    }

    #[test]
    fn a_sway_overwrite_by_a_no_warn_binding_is_no_message() {
        // A user partial overriding the shipped gaps keys, as seen live: the
        // `--no-warn` binding silences the swaynag warning, yet `sway -C -d`
        // still logs its overwrite.
        let t = tree();
        let user = "/home/u/.config/regolith3/sway/config.d/90_user-keybindings";
        t.file(
            SWAY_ROOT,
            "set $mod Mod4\n\
             bindsym $mod+equal gaps inner current plus 6\n\
             bindsym $mod+minus gaps inner current minus 6\n\
             include /home/u/.config/regolith3/sway/config.d/*\n",
        )
        .file(
            user,
            "bindsym --no-warn $mod+equal exec volumectl -u + 5\n\
             bindsym $mod+minus exec volumectl -u - 5\n",
        );
        checker(
            &t,
            Session::Sway,
            r#"cat >&2 <<'OUT'
00:00:00.005 [INFO] [sway/config.c:422] Loading config from /etc/regolith/sway/config
00:00:00.009 [INFO] [sway/config.c:422] Loading config from /home/u/.config/regolith3/sway/config.d/90_user-keybindings
00:00:00.010 [INFO] [sway/commands/bind.c:470] Overwriting binding 'Mod4+equal' for device '*' to `exec volumectl -u + 5` from `gaps inner current plus 6`
00:00:00.011 [INFO] [sway/commands/bind.c:470] Overwriting binding 'Mod4+minus' for device '*' to `exec volumectl -u - 5` from `gaps inner current minus 6`
OUT
exit 0"#,
        );
        let validation = validated(&t, Session::Sway);
        assert_eq!(validation.status, Status::Checked);
        assert_eq!(
            seen(&validation),
            [(
                Kind::Overwrite,
                Some(user.to_owned()),
                Some(2),
                vec![at(SWAY_ROOT, 3)],
                "Overwriting binding 'Mod4+minus' for device '*' to `exec volumectl -u - 5` from `gaps inner current minus 6`".to_owned()
            )]
        );
    }

    #[test]
    fn messages_about_the_staged_files_of_a_run_name_the_real_ones() {
        let t = alt_tree(Session::Sway, ALT_SWAY);
        t.file(
            "/home/u/.config/regolith3/sway/config.d/50_mine",
            "bindsym Ctrl+Alt+t exec mine\n",
        );
        checker(
            &t,
            Session::Sway,
            r#"P=$(dirname "$4")
cat >&2 <<OUT
00:00:00.001 [INFO] [sway/config.c:422] Loading config from $P/config
00:00:00.002 [INFO] [sway/config.c:422] Loading config from $P/regolith3/wm-partials/sway
00:00:00.003 [INFO] [sway/config.c:422] Loading config from $P/regolith3/terminal-alt/sway
00:00:00.004 [INFO] [sway/commands/bind.c:470] Overwriting binding 'Ctrl+Alt+t' for device '*' to \`exec mine\` from \`exec --no-startup-id systemd-run --user --scope /usr/bin/x-terminal-emulator\`
00:00:00.005 [ERROR] [sway/config.c:900] Error on line 1 '# a source': x ($P/regolith3/wm-partials/sway)
OUT
exit 1"#,
        );
        let validation = validated(&t, Session::Sway);
        assert_eq!(validation.status, Status::Checked);
        assert_eq!(
            validation.files.first().map(String::as_str),
            Some(SWAY_ROOT)
        );
        assert_eq!(
            validation.files.last().map(String::as_str),
            Some("$XDG_RUNTIME_DIR/regolith3/terminal-alt/sway")
        );
        assert!(
            validation
                .files
                .contains(&"/home/u/.config/regolith3/sway/config.d/50_mine".to_owned()),
            "{:?}",
            validation.files
        );
        assert_eq!(
            seen(&validation),
            [
                (
                    Kind::Overwrite,
                    Some("/home/u/.config/regolith3/sway/config.d/50_mine".to_owned()),
                    Some(1),
                    vec![at(&alt_partial(Session::Sway), 2)],
                    "Overwriting binding 'Ctrl+Alt+t' for device '*' to `exec mine` from `exec --no-startup-id systemd-run --user --scope /usr/bin/x-terminal-emulator`".to_owned()
                ),
                // The comment line naming a source belongs to no partial.
                (
                    Kind::ParseError,
                    None,
                    None,
                    vec![],
                    "Error on line 1 '# a source': x ($XDG_RUNTIME_DIR/regolith3/wm-partials/sway)".to_owned()
                ),
            ]
        );
    }

    #[test]
    fn a_terminal_alt_line_whose_default_does_not_qualify_refuses() {
        let t = alt_tree(Session::I3, ALT_I3);
        // The user's resource makes the combination one word; the default
        // the checker reads does not.
        t.file(
            "/usr/share/regolith/common/config.d/15_base_launchers",
            "set_from_resource $wm.binding.terminal_alt wm.binding.terminal_alt Ctrl+Alt+t'x\n",
        )
        .file(
            "/home/u/.Xresources",
            "wm.binding.terminal_alt: Ctrl+Alt+t\n",
        );
        checker(&t, Session::I3, "exit 0");
        let validation = validated(&t, Session::I3);
        assert_eq!(validation.status, Status::NotRun);
        assert_eq!(
            validation.reason,
            Some(Reason {
                kind: "runs-commands",
                path: alt_partial(Session::I3),
                line: 2
            })
        );
    }
}
