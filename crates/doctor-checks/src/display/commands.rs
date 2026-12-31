//! DISP-012: `xrandr`, `autorandr` and `~/.screenlayout` layout commands
//! in the user's startup and login files.
//!
//! For each installed session: the `exec`/`exec_always` lines and the
//! `exec` bindings of the user's own window manager files, and, for i3,
//! the first-column lines of the X11 login scripts the root's start-up
//! family sources (`~/.xprofile` and `~/.xsessionrc` on the Xsession
//! family, none on the Xinit family; see
//! [`X11Startup::login_scripts`]). In i3, GNOME Flashback re-applies its
//! own layout over such a command (warning); in sway, the command reaches
//! only Xwayland's outputs (warning). A binding that only switches one
//! output off or on is info.

use doctor_core::fix::Proposal;
use doctor_core::session::X11Startup;
use doctor_core::wm::lines::{split_args, strip_quotes};
use doctor_core::wm::{self, Config, Role, World};
use doctor_core::{CheckError, FixClass, FsError, RootFs, Session, Severity};

use super::XrandrLayouts;
use crate::desktop::{Desktop, at, finding};

/// Commands beginning at the first column of the user's X11 login scripts,
/// those of the root's start-up family.
pub(crate) fn x_start_lines(
    fs: &RootFs,
    home: &str,
    mut visit: impl FnMut(&str, u32, &str),
) -> Result<(), FsError> {
    for name in X11Startup::login_scripts_of(fs)? {
        let path = format!("{home}/{name}");
        let Some(bytes) = fs.read(&path)? else {
            continue;
        };
        for (index, line) in String::from_utf8_lossy(&bytes).split('\n').enumerate() {
            let line = line.trim_end_matches('\r');
            if !line.starts_with([' ', '\t']) {
                visit(&path, index as u32 + 1, line);
            }
        }
    }
    Ok(())
}

/// The xrandr options that, with `--output`, change the layout.
const LAYOUT_OPTIONS: [&str; 14] = [
    "--auto",
    "--below",
    "--left-of",
    "--mode",
    "--off",
    "--pos",
    "--primary",
    "--rate",
    "--reflect",
    "--right-of",
    "--rotate",
    "--same-as",
    "--scale",
    "--transform",
];

/// How a command arranges monitors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// xrandr switching exactly one output off or on, nothing more.
    Switch,
    /// Any other layout command.
    Layout,
}

/// A path with `.` and `..` components and repeated slashes removed.
fn normalize(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    format!("/{}", parts.join("/"))
}

/// What a command line does, from its words once the program
/// normalisation has dropped the prefixes; `None` when it arranges no
/// monitor.
fn judge(words: &[String], home: &str) -> Option<Kind> {
    let (first, args) = words.split_first()?;
    match wm::base_name(first) {
        "xrandr" => {
            let has = |option: &str| args.iter().any(|a| a == option);
            if has("--fb") || (has("--output") && LAYOUT_OPTIONS.iter().any(|o| has(o))) {
                let switch = args.len() == 3
                    && args.iter().filter(|a| *a == "--output").count() == 1
                    && args
                        .iter()
                        .filter(|a| *a == "--off" || *a == "--auto")
                        .count()
                        == 1
                    && args
                        .iter()
                        .position(|a| a == "--output")
                        .is_some_and(|at| at + 1 < args.len() && !args[at + 1].starts_with("--"));
                return Some(if switch { Kind::Switch } else { Kind::Layout });
            }
            None
        }
        "autorandr" => Some(Kind::Layout),
        _ => {
            let path = if first == "~" {
                home.to_owned()
            } else if let Some(rest) = first.strip_prefix("~/") {
                format!("{home}/{rest}")
            } else {
                first.clone()
            };
            if !path.starts_with('/') {
                return None;
            }
            let folder = format!("{}/.screenlayout/", normalize(home).trim_end_matches('/'));
            normalize(&path)
                .starts_with(&folder)
                .then_some(Kind::Layout)
        }
    }
}

/// The program words of a command, as the window manager model's
/// normalisation leaves them.
fn words(command: &str) -> Vec<String> {
    wm::program_words(command)
}

/// The `exec` command a binding runs: the words after the `exec` word of
/// its first command that is one (commands split at `;`).
fn binding_exec(command: &str) -> Option<String> {
    let mut current = String::new();
    let mut parts = Vec::new();
    let mut quote: Option<char> = None;
    let mut chars = command.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                current.push(c);
                current.extend(chars.next());
            }
            '"' | '\'' if quote.is_none() => {
                quote = Some(c);
                current.push(c);
            }
            c if quote == Some(c) => {
                quote = None;
                current.push(c);
            }
            ';' if quote.is_none() => parts.push(std::mem::take(&mut current)),
            c => current.push(c),
        }
    }
    parts.push(current);
    parts.into_iter().find_map(|part| {
        let args = split_args(&part);
        let (first, rest) = args.split_first()?;
        strip_quotes(first)
            .eq_ignore_ascii_case("exec")
            .then(|| rest.join(" "))
    })
}

/// Whether a file of `config` lives in the home.
fn user_file(config: &Config, file: usize) -> bool {
    let file = &config.files[file];
    file.kind == Role::User
        || (file.kind == Role::Root && config.root.as_ref().is_some_and(|r| r.user))
}

/// Where a command line of a session comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Source {
    /// An `exec` or `exec_always` line of a home file.
    Exec,
    /// An `exec` binding of a home file.
    Binding,
    /// A line of an X11 login script of the root's start-up family:
    /// `~/.xprofile` or `~/.xsessionrc` on the Xsession family (i3 only).
    StartFile,
}

/// A command a session starts from the user's files.
#[derive(Debug, Clone)]
pub(crate) struct CommandLine {
    /// The line as written: the exec line's command, the binding's whole
    /// command list, or the start file's line.
    pub written: String,
    /// The program words of the command it runs, as the window manager
    /// model's normalisation leaves them.
    pub words: Vec<String>,
    /// The file.
    pub path: String,
    /// The line.
    pub line: u32,
    /// Where it comes from.
    pub source: Source,
}

/// The commands DISP-012 reads for `session`, in its order: the
/// `exec`/`exec_always` lines and the `exec` bindings of the home files of
/// `config`, then, for i3 with a home, the first-column lines of the X
/// start files.
pub(crate) fn command_lines(
    fs: &RootFs,
    home: Option<&str>,
    config: &Config,
    session: Session,
) -> Result<Vec<CommandLine>, FsError> {
    let mut out = Vec::new();
    for exec in config.execs.iter().filter(|e| user_file(config, e.file)) {
        let command = exec.command.trim();
        out.push(CommandLine {
            written: command.to_owned(),
            words: words(command),
            path: exec.origin.path.clone(),
            line: exec.origin.line,
            source: Source::Exec,
        });
    }
    for binding in config.bindings.iter().filter(|b| user_file(config, b.file)) {
        let Some(exec) = binding_exec(&binding.command) else {
            continue;
        };
        out.push(CommandLine {
            written: binding.command.trim().to_owned(),
            words: words(&exec),
            path: binding.origin.path.clone(),
            line: binding.origin.line,
            source: Source::Binding,
        });
    }
    if let (Session::I3, Some(home)) = (session, home) {
        x_start_lines(fs, home, |path, index, line| {
            out.push(CommandLine {
                written: line.to_owned(),
                words: words(line),
                path: path.to_owned(),
                line: index,
                source: Source::StartFile,
            });
        })?;
    }
    Ok(out)
}

fn message(session: Session, command: &str) -> (String, &'static str) {
    match session {
        Session::Sway => (
            format!(
                "`{command}` arranges X11 outputs; in the sway session it reaches only Xwayland's outputs and has no effect on the Wayland ones"
            ),
            "Arrange the monitors in Settings ▸ Displays, which saves them for kanshi, or with an output line in the sway configuration.",
        ),
        _ => (
            format!(
                "`{command}` arranges monitors behind GNOME Flashback's back: it holds until the next hotplug, resume or Settings apply, when GNOME Flashback re-applies its stored or default layout"
            ),
            "Save the layout in Settings ▸ Displays instead, where GNOME Flashback keeps it and applies it again.",
        ),
    }
}

/// DISP-012.
pub(super) fn xrandr(desktop: &mut Desktop<'_>) -> Result<Vec<Proposal>, CheckError> {
    let Some(home) = desktop.home().map(str::to_owned) else {
        return Ok(Vec::new());
    };
    let fs = &desktop.cx.fs;
    let world = World::read(fs, Some(&home));
    let mut out = Vec::new();
    for session in [Session::I3, Session::Sway] {
        if !desktop.installed(session) {
            continue;
        }
        let sessions = [session];
        let mut push = |kind: Kind, command: &str, path: &str, line: u32, binding: bool| {
            let severity = if binding && kind == Kind::Switch {
                Severity::Info
            } else {
                Severity::Warning
            };
            let (text, fix) = message(session, command);
            out.push(Proposal::manual(finding(
                XrandrLayouts::ID,
                severity,
                FixClass::ReportOnly,
                &sessions,
                text,
                vec![at(path, Some(line), command)],
                fix,
            )));
        };
        let config = world.config(fs, session);
        for command in command_lines(fs, Some(&home), &config, session)? {
            if let Some(kind) = judge(&command.words, &home) {
                push(
                    kind,
                    &command.written,
                    &command.path,
                    command.line,
                    command.source == Source::Binding,
                );
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests;
