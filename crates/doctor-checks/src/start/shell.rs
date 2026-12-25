//! Classification and the file-based shell environment before a start.

use std::collections::BTreeMap;

use doctor_core::session::{Inputs, SPECS, Spec, X11Startup, dir_list, join, shell};
use doctor_core::{Evidence, FileKind, FsError, Session};

use crate::programs::login::{self, Command};

pub(super) const CLASSIC: &str = "/usr/bin/regolith-session";
pub(super) const DEBIAN_XSESSION: &str = "/etc/X11/Xsession";
pub(super) const FEDORA_XSESSION: &str = "/etc/X11/xinit/Xsession";
const XDG_DIRS: &str = "XDG_CONFIG_DIRS";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Launcher(Session),
    Classic(Session),
    ExistingLegacy,
    Removed(Option<Session>),
    Direct { session: Session, builtin: bool },
    Wm(Session),
    Xsession(X11Startup),
    Other,
}

impl Kind {
    pub(super) fn session(self) -> Option<Session> {
        match self {
            Self::Launcher(session) | Self::Classic(session) | Self::Direct { session, .. } => {
                Some(session)
            }
            Self::Removed(session) => session,
            _ => None,
        }
    }

    pub(super) fn wayland(self) -> bool {
        self.session() == Some(Session::Sway)
            && matches!(
                self,
                Self::Launcher(_) | Self::Classic(_) | Self::Direct { .. }
            )
            || self == Self::Wm(Session::Sway)
    }

    pub(super) fn regolith_launcher(self) -> bool {
        matches!(
            self,
            Self::Launcher(_) | Self::Classic(_) | Self::ExistingLegacy
        )
    }
}

pub(super) fn base(program: &str) -> &str {
    program.rsplit('/').next().unwrap_or(program)
}

pub(super) fn spec(session: Session) -> &'static Spec {
    Spec::of(session).expect("start paths have i3 or sway sessions")
}

fn session_type(name: &str) -> Option<Session> {
    SPECS
        .iter()
        .find(|spec| spec.name == name)
        .map(|spec| spec.session)
}

// These commands are classified when bare as well as after exec.
fn known(program: &str) -> bool {
    matches!(
        base(program),
        "regolith-session"
            | "regolith-session-init"
            | "regolith-session-wayland"
            | "regolith-session-trixie-x11"
            | "regolith-session-trixie-wayland"
            | "i3-gnome-flashback"
            | "i3"
            | "sway"
    ) || SPECS
        .iter()
        .any(|spec| base(spec.launcher) == base(program))
        || matches!(program, DEBIAN_XSESSION | FEDORA_XSESSION)
}

fn gnome_args(args: impl IntoIterator<Item = impl AsRef<str>>) -> Option<(Session, bool)> {
    let mut args = args.into_iter();
    let mut session = None;
    let mut builtin = false;
    while let Some(arg) = args.next() {
        match arg.as_ref() {
            "--" => break,
            "--builtin" => builtin = true,
            "--session" => session = args.next().and_then(|arg| session_type(arg.as_ref())),
            arg => {
                if let Some(value) = arg.strip_prefix("--session=") {
                    session = session_type(value);
                }
            }
        }
    }
    session.map(|session| (session, builtin))
}

fn is_debian_shell(program: &str) -> bool {
    matches!(program, "/bin/sh" | "/usr/bin/sh")
}

pub(super) fn classify(inputs: &Inputs, program: &str, args: &[&str]) -> Result<Kind, FsError> {
    if args.is_empty() {
        match program {
            DEBIAN_XSESSION => return Ok(Kind::Xsession(X11Startup::Xsession)),
            FEDORA_XSESSION => return Ok(Kind::Xsession(X11Startup::Xinit)),
            _ => {}
        }
    }
    if is_debian_shell(program) && args == [DEBIAN_XSESSION] {
        return Ok(Kind::Xsession(X11Startup::Xsession));
    }
    let program = base(program);
    for spec in SPECS {
        if base(spec.launcher) == program {
            return Ok(Kind::Launcher(spec.session));
        }
        if spec.wm == program {
            return Ok(Kind::Wm(spec.session));
        }
    }
    Ok(match program {
        "gnome-session" => gnome_args(args).map_or(Kind::Other, |(session, builtin)| {
            Kind::Direct { session, builtin }
        }),
        "regolith-session" => {
            let session = match args {
                [name] => session_type(name),
                _ => None,
            };
            match session {
                Some(session) if inputs.fs.kind(CLASSIC)? == FileKind::File => {
                    Kind::Classic(session)
                }
                _ => Kind::Removed(session),
            }
        }
        name if name == base(Spec::BUILTIN_X11_INIT)
            || matches!(
                name,
                "i3-gnome-flashback"
                    | "regolith-session-trixie-x11"
                    | "regolith-session-wayland"
                    | "regolith-session-trixie-wayland"
            ) =>
        {
            if inputs.fs.kind(join("/usr/bin", name))? == FileKind::File {
                Kind::ExistingLegacy
            } else {
                let session = if name.ends_with("wayland") {
                    Session::Sway
                } else {
                    Session::I3
                };
                Kind::Removed(Some(session))
            }
        }
        _ => Kind::Other,
    })
}

#[derive(Debug, Clone, Default)]
pub(super) struct Environment {
    values: BTreeMap<String, Option<String>>,
    /// Every top-level assignment above the start, in order: the name, the
    /// evaluated value and the line.
    assigned: Vec<(String, Option<String>, u32)>,
}

impl Environment {
    pub(super) fn before(inputs: &Inputs, assignments: &[shell::Line], line: u32) -> Self {
        let mut env = Self::default();
        for assignment in assignments.iter().take_while(|a| a.line() < line) {
            if let shell::Line::Assign {
                name,
                value,
                line: at,
            } = assignment
            {
                let value = shell::evaluate(value, &|key| match key {
                    "HOME" => Some(inputs.home.clone()),
                    _ => env
                        .values
                        .get(key)
                        .cloned()
                        .or_else(|| Some((key == XDG_DIRS).then(|| "/etc/xdg".to_owned()))),
                });
                env.values.insert(name.clone(), value.clone());
                env.assigned.push((name.clone(), value, *at));
            }
        }
        env
    }

    pub(super) fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).and_then(Option::as_deref)
    }

    /// The top-level assignments of `key` above the start: each evaluated
    /// value and its line.
    pub(super) fn assignments<'a>(
        &'a self,
        key: &'a str,
    ) -> impl Iterator<Item = (Option<&'a str>, u32)> + 'a {
        self.assigned
            .iter()
            .filter(move |(name, _, _)| name == key)
            .map(|(_, value, line)| (value.as_deref(), *line))
    }

    pub(super) fn dirs(&self) -> Vec<String> {
        dir_list(self.get(XDG_DIRS).unwrap_or("/etc/xdg"))
    }
}

#[derive(Debug, Clone)]
pub(super) struct Start {
    pub program: String,
    pub kind: Kind,
    pub source: Option<Evidence>,
    pub env: Environment,
}

impl Start {
    pub(super) fn program(inputs: &Inputs, name: String, args: &[&str]) -> Result<Self, FsError> {
        Ok(Self {
            kind: classify(inputs, &name, args)?,
            program: name,
            source: None,
            env: Environment::default(),
        })
    }

    pub(super) fn configuration(
        &self,
        inputs: &Inputs,
        wm: Session,
    ) -> Result<Option<String>, FsError> {
        let mut paths = Vec::new();
        let mut home =
            |names: &[&str]| paths.extend(names.iter().filter_map(|name| inputs.in_home(name)));
        match wm {
            Session::I3 => {
                home(&[".config/i3/config", ".i3/config"]);
                paths.extend(
                    self.env
                        .dirs()
                        .into_iter()
                        .map(|dir| join(&dir, "i3/config")),
                );
            }
            Session::Sway => {
                home(&[
                    ".sway/config",
                    ".config/sway/config",
                    ".i3/config",
                    ".config/i3/config",
                ]);
                paths.push("/etc/sway/config".to_owned());
            }
            _ => unreachable!("only i3 and sway are classified as window managers"),
        }
        paths.push("/etc/i3/config".to_owned());
        for path in paths {
            if inputs.fs.kind(&path)? == FileKind::File {
                return Ok(Some(path));
            }
        }
        Ok(None)
    }
}

fn literal(word: &str) -> &str {
    word.strip_prefix('"')
        .and_then(|w| w.strip_suffix('"'))
        .or_else(|| word.strip_prefix('\'').and_then(|w| w.strip_suffix('\'')))
        .unwrap_or(word)
}

fn unwrap_env<'a, 'b>(words: &'a [&'b str]) -> &'a [&'b str] {
    let mut words = words;
    while let ["env" | "/usr/bin/env" | "/bin/env", rest @ ..] = words {
        words = rest;
        while let [first, rest @ ..] = words {
            if first.split_once('=').is_none_or(|(name, _)| {
                name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            }) {
                break;
            }
            words = rest;
        }
    }
    words
}

/// Program and arguments of a starting command.
fn invocation(command: &Command<'_>) -> Option<Vec<String>> {
    let words = unwrap_env(&command.words);
    let (exec, words) = words
        .strip_prefix(&["exec"])
        .map_or((false, words), |w| (true, unwrap_env(w)));
    let words = if exec {
        words.strip_prefix(&["--"]).unwrap_or(words)
    } else {
        words
    };
    let (source, words) = match words {
        ["." | "source", rest @ ..] if !exec => (true, rest),
        _ => (false, words),
    };
    let (first, args) = words.split_first()?;
    let program = literal(first);
    if source && (!args.is_empty() || !matches!(program, DEBIAN_XSESSION | FEDORA_XSESSION)) {
        return None;
    }
    let args = args.iter().map(|word| literal(word));
    if !(exec
        || known(program)
        || is_debian_shell(program) && args.clone().eq([DEBIAN_XSESSION])
        || base(program) == "gnome-session" && gnome_args(args.clone()).is_some())
    {
        return None;
    }
    Some(
        std::iter::once(program)
            .chain(args)
            .map(str::to_owned)
            .collect(),
    )
}

/// Program and arguments of a top-level `exec` line, as `invocation` reads
/// a start: `env` wrappers, `exec` and `--` are passed over, quotes are
/// taken off whole words. `None` for a command that is no `exec` of a
/// program.
pub(super) fn exec_words(command: &Command<'_>) -> Option<Vec<String>> {
    let words = unwrap_env(&command.words);
    let words = unwrap_env(words.strip_prefix(&["exec"])?);
    let words = words.strip_prefix(&["--"]).unwrap_or(words);
    let (first, args) = words.split_first()?;
    Some(
        std::iter::once(literal(first))
            .chain(args.iter().map(|word| literal(word)))
            .map(str::to_owned)
            .collect(),
    )
}

pub(super) fn materialize(
    inputs: &Inputs,
    path: &str,
    assignments: &[shell::Line],
    line: u32,
    words: Vec<String>,
) -> Result<Start, FsError> {
    let args: Vec<_> = words[1..].iter().map(String::as_str).collect();
    let kind = classify(inputs, &words[0], &args)?;
    Ok(Start {
        program: words.into_iter().next().expect("a start has a program"),
        kind,
        source: Some(Evidence::file(path).at_line(line)),
        env: Environment::before(inputs, assignments, line),
    })
}

pub(super) fn scan_start(
    inputs: &Inputs,
    path: &str,
    text: &str,
) -> Result<Option<Start>, FsError> {
    let mut last = None;
    login::commands(text, |command| {
        if let Some(words) = invocation(&command) {
            last = Some((command.line, words));
        }
    });
    last.map(|(line, words)| materialize(inputs, path, &shell::parse(text), line, words))
        .transpose()
}
