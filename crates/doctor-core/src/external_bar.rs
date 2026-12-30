//! Third-party bars a session starts itself: which of the six bar
//! programs each session starts, from where and with which arguments,
//! and the configuration each start loads.
//!
//! The start records come from three sources the checks gather: the wm
//! model's `exec` lines (split like a shell line), the autostart entries
//! that start and the user units enabled for `graphical-session.target`
//! (one command each). A program word that names a shell script in the
//! home is followed one level. polybar's INI configuration ([`polybar`])
//! and Waybar's JSON configuration ([`waybar`]) are found and read as the
//! programs find and read them.

pub mod polybar;
pub mod waybar;

use crate::program::{self, Program};
use crate::session::programs;
use crate::wm::xwayland::simple_commands_without_descriptors;
use crate::wm::{base_name, without_exec_prefixes};
use crate::{FsError, RootFs};

/// The bar programs, as the package area lists them.
pub const BARS: [&str; 6] = ["waybar", "polybar", "yambar", "lemonbar", "eww", "ironbar"];

/// The sessions a bar can run in, from the builds every target ships.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    /// Wayland only: `waybar`, `ironbar`.
    Wayland,
    /// X11 only: `polybar`, `lemonbar`.
    X11,
    /// Either backend: `yambar`.
    Both,
    /// Not packaged anywhere: `eww`.
    Unknown,
}

/// The session class of a bar program.
pub fn class(bar: &str) -> Class {
    match bar {
        "waybar" | "ironbar" => Class::Wayland,
        "polybar" | "lemonbar" => Class::X11,
        "yambar" => Class::Both,
        _ => Class::Unknown,
    }
}

/// Where a start comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// An `exec` line.
    Exec,
    /// An `exec_always` line.
    ExecAlways,
    /// A started autostart entry.
    Autostart,
    /// An enabled user unit.
    Unit,
}

/// A place a start record names: a file, its line when there is one, and
/// what it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    /// The file inside the root.
    pub path: String,
    /// The line.
    pub line: Option<u32>,
    /// What the place is.
    pub note: String,
}

/// The command of a source.
#[derive(Debug, Clone)]
pub enum Command {
    /// A wm exec line, which `sh -c` breaks into commands.
    Line(String),
    /// An autostart `Exec` line: one command.
    One(String),
    /// A unit's `ExecStart` words, prefixes removed: one command.
    Words(Vec<String>),
}

/// One launch a session performs.
#[derive(Debug, Clone)]
pub struct Source {
    /// Its kind.
    pub kind: Kind,
    /// Its command.
    pub command: Command,
    /// Its origin: wm file and line, desktop entry or `.wants` link.
    pub origin: Vec<Place>,
    /// The `PATH` the launch uses; `None` when unknown.
    pub search: Option<Vec<String>>,
}

/// One start record: a bar a source starts.
#[derive(Debug, Clone)]
pub struct Start {
    /// The bar program.
    pub bar: &'static str,
    /// The arguments after the program word, of the first start.
    pub args: Vec<String>,
    /// The kind of the source.
    pub kind: Kind,
    /// The source's origin, then the script's file and line for a start
    /// found in a script.
    pub origin: Vec<Place>,
    /// The script the start was found in.
    pub script: Option<Place>,
    /// Whether something kills the bar earlier.
    pub self_replacing: bool,
}

impl Start {
    /// Every place the record names: the origin and the script line.
    pub fn places(&self) -> Vec<Place> {
        self.origin
            .iter()
            .cloned()
            .chain(self.script.clone())
            .collect()
    }
}

/// The program word and arguments of one command: the words after any
/// leading shell keyword, `env` with its assignments, bare assignments,
/// `nohup`, `setsid`, `exec` and the wm model's launch prefixes.
pub fn program_words(words: &[String]) -> &[String] {
    let mut rest = words;
    while let Some(first) = rest.first() {
        if matches!(
            first.as_str(),
            "if" | "then" | "else" | "elif" | "do" | "while" | "until" | "!" | "{"
        ) || assignment(first)
            || matches!(
                base_name(first),
                "nohup" | "setsid" | "exec" | "--no-startup-id"
            )
        {
            rest = &rest[1..];
            continue;
        }
        let stripped = without_exec_prefixes(rest);
        if stripped.len() == rest.len() {
            break;
        }
        rest = stripped;
    }
    rest
}

fn assignment(word: &str) -> bool {
    let Some((name, _)) = word.split_once('=') else {
        return false;
    };
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
        && bytes.all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

/// The commands of one shell line, each as words: broken at `;`, `&`,
/// `&&`, `||` and `|`, the descriptor numbers of redirects left out.
pub fn line_commands(line: &str) -> Vec<Vec<String>> {
    simple_commands_without_descriptors(line)
        .into_iter()
        .map(|words| words.into_iter().map(str::to_owned).collect())
        .collect()
}

/// The launch existence check used by XWayland and the external bars.
pub fn launch_may_exist(
    fs: &RootFs,
    word: String,
    home: Option<&str>,
    search: Option<&[String]>,
) -> Result<bool, FsError> {
    match program::resolve_word(fs, word, home)? {
        Program::Missing(name) if !name.contains('/') && search.is_some() => {
            Ok(programs::resolve(fs, &name, search)?.may_exist())
        }
        Program::Missing(_) => Ok(false),
        _ => Ok(true),
    }
}

/// The bar a command starts, from its program word and arguments; `None`
/// for any other program and for the print-and-exit options.
pub fn started_bar(word: &str, args: &[String]) -> Option<&'static str> {
    if word.contains('$') {
        return None;
    }
    let bar = BARS.iter().copied().find(|bar| *bar == base_name(word))?;
    let prints = |arg: &String| match bar {
        "polybar" => {
            matches!(
                arg.as_str(),
                "-h" | "--help"
                    | "-v"
                    | "--version"
                    | "-m"
                    | "-M"
                    | "--list-monitors"
                    | "--list-all-monitors"
                    | "-d"
                    | "--dump"
            ) || arg.starts_with("--dump=")
                || arg.starts_with("-d=")
        }
        "waybar" => matches!(arg.as_str(), "-h" | "-v" | "--help" | "--version"),
        _ => false,
    };
    (!args.iter().any(prints)).then_some(bar)
}

/// The bars a command kills: `killall` or `pkill` naming them among its
/// arguments, and `polybar-msg cmd quit` for polybar.
pub fn killed_bars(words: &[String]) -> Vec<&'static str> {
    let Some((word, args)) = words.split_first() else {
        return Vec::new();
    };
    match base_name(word) {
        "killall" | "pkill" => BARS
            .iter()
            .copied()
            .filter(|bar| args.iter().any(|arg| arg == bar))
            .collect(),
        "polybar-msg" if args.len() >= 2 && args[0] == "cmd" && args[1] == "quit" => {
            vec!["polybar"]
        }
        _ => Vec::new(),
    }
}

/// Whether a file's first line makes it a shell script: `#!` naming sh,
/// bash or dash, directly or through `env`.
pub fn is_shell_script(text: &str) -> bool {
    let Some(first) = text.lines().next() else {
        return false;
    };
    let Some(rest) = first.strip_prefix("#!") else {
        return false;
    };
    let mut words = rest.split_whitespace();
    let Some(interpreter) = words.next() else {
        return false;
    };
    let shell = |word: &str| matches!(base_name(word), "sh" | "bash" | "dash");
    if base_name(interpreter) == "env" {
        words.find(|w| !w.starts_with('-')).is_some_and(shell)
    } else {
        shell(interpreter)
    }
}

/// What a session's launch environment needs to judge commands.
pub struct Launch<'a> {
    /// The root.
    pub fs: &'a RootFs,
    /// The home inside the root.
    pub home: Option<&'a str>,
}

struct ScriptStart {
    bar: &'static str,
    args: Vec<String>,
    line: u32,
    self_replacing: bool,
}

impl Launch<'_> {
    /// The existence test the XWayland check applies: `false` for an
    /// absolute path that does not exist or a bare name on no directory of
    /// the search path.
    fn may_exist(&self, word: &str, search: Option<&[String]>) -> Result<bool, FsError> {
        launch_may_exist(self.fs, word.to_owned(), self.home, search)
    }

    /// The file a program word resolves to, when found.
    fn resolved(&self, word: &str, search: Option<&[String]>) -> Result<Option<String>, FsError> {
        Ok(
            match program::resolve_word(self.fs, word.to_owned(), self.home)? {
                Program::Found(path) => Some(path),
                Program::Missing(name) if !name.contains('/') => {
                    match programs::resolve(self.fs, &name, search)? {
                        programs::Resolution::Found(path) => Some(path),
                        _ => None,
                    }
                }
                _ => None,
            },
        )
    }

    fn in_home(&self, path: &str) -> bool {
        self.home.is_some_and(|home| {
            path.strip_prefix(home.trim_end_matches('/'))
                .is_some_and(|rest| rest.starts_with('/'))
        })
    }

    /// The home shell script a command runs, with its text: the program
    /// word itself, or the first argument of `sh`, `bash` or `dash`.
    fn script(
        &self,
        word: &str,
        args: &[String],
        search: Option<&[String]>,
    ) -> Result<Option<(String, String)>, FsError> {
        let interpreter = matches!(base_name(word), "sh" | "bash" | "dash");
        let target = if interpreter {
            match args.first() {
                Some(first) if !first.starts_with('-') => first.as_str(),
                _ => return Ok(None),
            }
        } else {
            word
        };
        if target.contains('$') {
            return Ok(None);
        }
        let expanded = expand_home(self.home, target);
        let path = if interpreter && expanded.starts_with('/') {
            Some(expanded)
        } else {
            self.resolved(target, search)?
        };
        let Some(path) = path else {
            return Ok(None);
        };
        if !self.in_home(&path) {
            return Ok(None);
        }
        let Some(text) = readable_text(self.fs, &path)? else {
            return Ok(None);
        };
        Ok(is_shell_script(&text).then_some((path, text)))
    }

    /// The start records of one source.
    pub fn starts(&self, source: &Source) -> Result<Vec<Start>, FsError> {
        let search = source.search.as_deref();
        let commands = match &source.command {
            Command::Line(line) => line_commands(line),
            Command::One(command) => vec![crate::wm::program_words(command)],
            Command::Words(words) => vec![words.clone()],
        };
        let mut out: Vec<Start> = Vec::new();
        let mut killed: Vec<&'static str> = Vec::new();
        for words in &commands {
            let words = program_words(words);
            let kills = killed_bars(words);
            if !kills.is_empty() {
                killed.extend(kills);
                continue;
            }
            let Some((word, args)) = words.split_first() else {
                continue;
            };
            if let Some(bar) = started_bar(word, args) {
                if !self.may_exist(word, search)? {
                    continue;
                }
                if out.iter().any(|s| s.bar == bar) {
                    continue;
                }
                out.push(Start {
                    bar,
                    args: args.to_vec(),
                    kind: source.kind,
                    origin: source.origin.clone(),
                    script: None,
                    self_replacing: killed.contains(&bar) && source_can_replace(source.kind),
                });
                continue;
            }
            if word.contains('$') || !self.may_exist(word, search)? {
                continue;
            }
            let Some((path, text)) = self.script(word, args, search)? else {
                continue;
            };
            for ScriptStart {
                bar,
                args,
                line,
                self_replacing,
            } in self.script_starts(&text, search)?
            {
                if out.iter().any(|s| s.bar == bar) {
                    continue;
                }
                out.push(Start {
                    bar,
                    args,
                    kind: source.kind,
                    origin: source.origin.clone(),
                    script: Some(Place {
                        path: path.clone(),
                        line: Some(line),
                        note: format!("the script line that starts {bar}"),
                    }),
                    self_replacing: (self_replacing || killed.contains(&bar))
                        && source_can_replace(source.kind),
                });
            }
        }
        Ok(out)
    }

    /// The bars a script starts, one per bar at its first start line,
    /// with whether a kill of that bar comes earlier in the script.
    fn script_starts(
        &self,
        text: &str,
        search: Option<&[String]>,
    ) -> Result<Vec<ScriptStart>, FsError> {
        let mut out = Vec::<ScriptStart>::new();
        let mut killed: Vec<&'static str> = Vec::new();
        for (index, line) in text.lines().enumerate() {
            if line.trim_start().starts_with('#') {
                continue;
            }
            for words in line_commands(line) {
                let words = program_words(&words);
                let kills = killed_bars(words);
                if !kills.is_empty() {
                    killed.extend(kills);
                    continue;
                }
                let Some((word, args)) = words.split_first() else {
                    continue;
                };
                let Some(bar) = started_bar(word, args) else {
                    continue;
                };
                if !self.may_exist(word, search)? || out.iter().any(|start| start.bar == bar) {
                    continue;
                }
                out.push(ScriptStart {
                    bar,
                    args: args.to_vec(),
                    line: index as u32 + 1,
                    self_replacing: killed.contains(&bar),
                });
            }
        }
        Ok(out)
    }
}

fn source_can_replace(kind: Kind) -> bool {
    matches!(kind, Kind::Exec | Kind::ExecAlways)
}

/// Expands a leading `~/` with the home.
pub fn expand_home(home: Option<&str>, path: &str) -> String {
    match (path.strip_prefix("~/"), home) {
        (Some(rest), Some(home)) => format!("{}/{rest}", home.trim_end_matches('/')),
        _ => path.to_owned(),
    }
}

/// Whether a file exists under the root.
pub(crate) fn exists(fs: &RootFs, path: &str) -> Result<bool, FsError> {
    fs.exists_configured(path)
}

/// Reads a configured file, leaving its contents unknown if it cannot be read.
pub fn readable_text(fs: &RootFs, path: &str) -> Result<Option<String>, FsError> {
    match fs.read_configured(path) {
        Ok(bytes) => Ok(bytes.and_then(|bytes| String::from_utf8(bytes).ok())),
        Err(FsError::Io { source, .. })
            if source.kind() == std::io::ErrorKind::PermissionDenied =>
        {
            Ok(None)
        }
        Err(FsError::TooLarge(_)) => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests;
