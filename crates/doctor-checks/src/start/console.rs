//! The console model: the login files a text-console login reads, the
//! display-manager sessions that read the same files, and the start lines
//! whose guard keeps them out of every one of those sessions.
//!
//! - A text-console login runs the login shell of the password database:
//!   bash reads the first existing one of `~/.bash_profile`,
//!   `~/.bash_login` and `~/.profile`, dash or sh reads `~/.profile`, and
//!   zsh (`/bin/zsh` or `/usr/bin/zsh`, with the `zsh` package installed)
//!   reads `~/.zshenv`, `~/.zprofile` and `~/.zlogin`. Any other shell reads
//!   none of them.
//! - A display-manager session reads SES-005's files: the X11 session
//!   `~/.profile`, `~/.xprofile` and `~/.xsessionrc` through bash, and on
//!   the Fedora family also a zsh user's zsh files; the Wayland session the
//!   login shell's files, zsh's only when the shell is listed in
//!   `/etc/shells`.
//! - A `ZDOTDIR` assignment anywhere in `~/.zshenv` takes `~/.zprofile` and
//!   `~/.zlogin` out of both sets.
//! - A top-level `exec` of a starting program in a console login file is a
//!   console-only start when its guard is decided and false in every
//!   installed session that reads the file. With the `sddm` package
//!   installed no guard is decided, so no line is.

use doctor_core::session::{Inputs, SessionType, X11Startup, shell};
use doctor_core::spawn::Program;
use doctor_core::{Evidence, FileKind, FsError, Session};

use super::shell::{Kind, Start, base, classify, exec_words, materialize};
use crate::programs::login;

/// Login shells that are bash.
const BASH_SHELLS: [&str; 2] = ["/bin/bash", "/usr/bin/bash"];

/// Login shells that are dash or sh.
const DASH_SHELLS: [&str; 4] = ["/bin/sh", "/usr/bin/sh", "/bin/dash", "/usr/bin/dash"];

/// Login shells that are zsh.
const ZSH_SHELLS: [&str; 2] = ["/bin/zsh", "/usr/bin/zsh"];

/// The files bash reads for a login, the first existing one only.
const BASH_FILES: [&str; 3] = [".bash_profile", ".bash_login", ".profile"];

/// The files the X11 session's display-manager script reads with bash.
const X11_FILES: [&str; 3] = [".profile", ".xprofile", ".xsessionrc"];

/// zsh's login files, in the order it reads them.
const ZSH_FILES: [&str; 3] = [".zshenv", ".zprofile", ".zlogin"];

/// Whether guards may be decided: the display-manager facts do not hold
/// for SDDM, whose Wayland sessions keep the virtual terminal on standard
/// input and whose X11 session can be on VT 1.
pub(crate) fn guards_trusted(inputs: &Inputs) -> bool {
    !inputs.is_installed("sddm")
}

/// Whether the password database names zsh as the login shell and the
/// `zsh` package is installed.
fn zsh_user(inputs: &Inputs) -> bool {
    ZSH_SHELLS.contains(&inputs.shell().as_str()) && inputs.is_installed("zsh")
}

/// Whether `shell` is a line of its own in `/etc/shells`.
fn listed(inputs: &Inputs, shell: &str) -> bool {
    inputs
        .fs
        .read_to_string("/etc/shells")
        .ok()
        .flatten()
        .is_some_and(|text| text.lines().any(|line| line.trim() == shell))
}

/// The zsh login files a session takes in: all three, or `~/.zshenv`
/// alone when it assigns `ZDOTDIR`.
fn zsh_files(inputs: &Inputs) -> Vec<String> {
    let files: Vec<String> = ZSH_FILES
        .iter()
        .filter_map(|rel| inputs.in_home(rel))
        .collect();
    let moved = files.first().is_some_and(|zshenv| {
        inputs.fs.kind(zshenv).ok() == Some(FileKind::File)
            && inputs
                .fs
                .read_to_string(zshenv)
                .ok()
                .flatten()
                .is_some_and(|text| login::assigns(&text, "ZDOTDIR"))
    });
    if moved {
        files.into_iter().take(1).collect()
    } else {
        files
    }
}

/// The first existing one of bash's login files.
fn bash_file(inputs: &Inputs) -> Option<String> {
    BASH_FILES
        .iter()
        .filter_map(|rel| inputs.in_home(rel))
        .find(|path| inputs.fs.exists(path).unwrap_or(false))
}

/// The login files a display-manager session reads, each with the shell
/// that reads it (SES-005's file sets).
pub(crate) fn session_files(inputs: &Inputs, kind: SessionType) -> Vec<(String, Program)> {
    let shell = inputs.shell();
    match kind {
        SessionType::X11 => {
            let mut files: Vec<_> = X11_FILES
                .iter()
                .filter_map(|rel| inputs.in_home(rel))
                .map(|path| (path, Program::Bash))
                .collect();
            if inputs.x11_family == Some(X11Startup::Xinit) && zsh_user(inputs) {
                files.extend(
                    zsh_files(inputs)
                        .into_iter()
                        .map(|path| (path, Program::Zsh)),
                );
            }
            files
        }
        SessionType::Wayland => {
            if BASH_SHELLS.contains(&shell.as_str()) {
                bash_file(inputs)
                    .map(|path| (path, Program::Bash))
                    .into_iter()
                    .collect()
            } else if DASH_SHELLS.contains(&shell.as_str()) {
                inputs
                    .in_home(".profile")
                    .map(|path| (path, Program::Dash))
                    .into_iter()
                    .collect()
            } else if zsh_user(inputs) && listed(inputs, &shell) {
                zsh_files(inputs)
                    .into_iter()
                    .map(|path| (path, Program::Zsh))
                    .collect()
            } else {
                Vec::new()
            }
        }
    }
}

/// The login files a text-console login reads. `/etc/shells` plays no
/// part there.
pub(crate) fn console_files(inputs: &Inputs) -> Vec<String> {
    let shell = inputs.shell();
    if BASH_SHELLS.contains(&shell.as_str()) {
        bash_file(inputs).into_iter().collect()
    } else if DASH_SHELLS.contains(&shell.as_str()) {
        inputs.in_home(".profile").into_iter().collect()
    } else if zsh_user(inputs) {
        zsh_files(inputs)
    } else {
        Vec::new()
    }
}

/// The package that ships `startx` and `xinit` in a platform family.
pub(super) fn xinit_package(family: X11Startup) -> &'static str {
    match family {
        X11Startup::Xsession => "xinit",
        X11Startup::Xinit => "xorg-x11-xinit",
    }
}

/// Whether the startx route exists: the family's xinit package is
/// installed.
pub(super) fn xinit_installed(inputs: &Inputs) -> bool {
    inputs
        .x11_family
        .is_some_and(|family| inputs.is_installed(xinit_package(family)))
}

/// Whether a class is one of the starting programs START-001 knows.
fn starting(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::Wm(_) | Kind::Launcher(_) | Kind::Removed(_) | Kind::Classic(_) | Kind::Direct { .. }
    )
}

/// The index of the client a `startx` or `xinit` invocation names among
/// its arguments: the first word before `--` that does not start with `-`.
fn client_index(args: &[String]) -> Option<usize> {
    args.iter()
        .take_while(|arg| *arg != "--")
        .position(|arg| !arg.starts_with('-'))
}

/// A console-only start line.
#[derive(Debug, Clone)]
pub(super) struct Line {
    /// The line as a start: the program it names, its class (`Other` for
    /// `startx` and `xinit`), its source and the assignments above it.
    pub start: Start,
    /// The program and its arguments.
    pub words: Vec<String>,
    /// For `startx` and `xinit`: the client the invocation names, if any,
    /// as a start of the same line.
    pub startx: Option<Option<Start>>,
    /// The line of the `if` whose condition is part of the guard.
    pub condition: Option<u32>,
}

impl Line {
    /// The login-file line.
    pub(super) fn source(&self) -> Evidence {
        self.start
            .source
            .clone()
            .expect("a console line has a source")
    }

    /// The program's name as `startx` or `xinit`.
    pub(super) fn startx_name(&self) -> &str {
        base(&self.words[0])
    }

    /// The session the started program belongs to, when the program alone
    /// decides it: `startx` and `xinit` start the X11 session, a plain
    /// window manager its own session, and `regolith-session x11|wayland`
    /// the session it names.
    pub(super) fn session(&self) -> Option<Session> {
        if self.startx.is_some() {
            return Some(Session::I3);
        }
        if let Kind::Wm(session) = self.start.kind {
            return Some(session);
        }
        if let Some(session) = self.start.kind.session() {
            return Some(session);
        }
        match self.words.as_slice() {
            [program, name] if base(program) == "regolith-session" => match name.as_str() {
                "x11" | "regolith-x11" => Some(Session::I3),
                "wayland" | "regolith-wayland" => Some(Session::Sway),
                _ => None,
            },
            _ => None,
        }
    }
}

/// The console-only start lines of the root's console login files.
#[derive(Debug, Clone, Default)]
pub(super) struct Console {
    pub lines: Vec<Line>,
    /// Whether the startx route exists.
    pub xinit: bool,
}

impl Console {
    pub(super) fn read(inputs: &Inputs) -> Result<Self, FsError> {
        let mut console = Self {
            lines: Vec::new(),
            xinit: xinit_installed(inputs),
        };
        if !guards_trusted(inputs) {
            return Ok(console);
        }
        let sessions = inputs.sessions();
        for path in console_files(inputs) {
            let readers: Vec<SessionType> = sessions
                .iter()
                .filter(|spec| {
                    session_files(inputs, spec.kind)
                        .iter()
                        .any(|(file, _)| *file == path)
                })
                .map(|spec| spec.kind)
                .collect();
            if readers.is_empty() || inputs.fs.kind(&path)? != FileKind::File {
                continue;
            }
            let Some(text) = inputs.fs.read_to_string(&path)? else {
                continue;
            };
            let mut found = Vec::new();
            login::commands(&text, |command| {
                let judged = command
                    .guard
                    .is_some_and(|guard| readers.iter().all(|&kind| guard.fails_in(kind)));
                if let Some(words) = exec_words(&command).filter(|_| judged) {
                    found.push((command.line, command.condition, words));
                }
            });
            if found.is_empty() {
                continue;
            }
            let assignments = shell::parse(&text);
            for (line, condition, words) in found {
                let start = materialize(inputs, &path, &assignments, line, words.clone())?;
                let startx = if matches!(base(&words[0]), "startx" | "xinit") {
                    let args = &words[1..];
                    let client = match client_index(args) {
                        Some(index) => {
                            let rest = &args[index + 1..];
                            let end = rest
                                .iter()
                                .position(|arg| arg == "--")
                                .unwrap_or(rest.len());
                            let client_args: Vec<&str> =
                                rest[..end].iter().map(String::as_str).collect();
                            Some(Start {
                                program: args[index].clone(),
                                kind: classify(inputs, &args[index], &client_args)?,
                                source: start.source.clone(),
                                env: start.env.clone(),
                            })
                        }
                        None => None,
                    };
                    Some(client)
                } else if starting(start.kind) {
                    None
                } else {
                    continue;
                };
                console.lines.push(Line {
                    start,
                    words,
                    startx,
                    condition,
                });
            }
        }
        Ok(console)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use doctor_core::testutil::{Rpm, TempTree, rpm_database};
    use doctor_core::{Context, RootFs};

    const TTY: &str = "[ \"\x24(tty)\" = /dev/tty6 ] && ";

    fn status(packages: &[&str]) -> String {
        packages
            .iter()
            .map(|name| {
                format!(
                    "Package: {name}\nStatus: install ok installed\nVersion: 1\nArchitecture: all\n\n"
                )
            })
            .collect()
    }

    /// A login shell and package selection on a Debian-family root.
    fn debian(shell: &str, packages: &[&str]) -> TempTree {
        let tree = TempTree::new();
        tree.dir("/home/u")
            .dir("/etc/X11/Xsession.d")
            .file("/var/lib/dpkg/status", status(packages))
            .file("/etc/passwd", format!("u:x:1000:1000::/home/u:{shell}\n"))
            .file(
                "/etc/shells",
                "/usr/bin/zsh\n/bin/sh\n/bin/bash\n/bin/zsh\n",
            );
        tree
    }

    fn read_cx(tree: &TempTree) -> Inputs {
        let mut cx = Context::new(RootFs::new(tree.root()).unwrap());
        cx.home = Some("/home/u".into());
        Inputs::read(&cx).unwrap()
    }

    fn names(files: Vec<String>) -> Vec<String> {
        files
            .into_iter()
            .map(|path| path.rsplit('/').next().unwrap().to_owned())
            .collect()
    }

    fn session_file_names(inputs: &Inputs, kind: SessionType) -> Vec<(String, Program)> {
        session_files(inputs, kind)
            .into_iter()
            .map(|(path, shell)| (path.rsplit('/').next().unwrap().to_owned(), shell))
            .collect()
    }

    const BOTH: [&str; 2] = ["regolith-session-flashback", "regolith-session-sway"];

    #[test]
    fn console_login_uses_the_shells_first_startup_file() {
        let tree = debian("/bin/bash", &BOTH);
        assert!(console_files(&read_cx(&tree)).is_empty());
        tree.file("/home/u/.profile", "");
        assert_eq!(names(console_files(&read_cx(&tree))), [".profile"]);
        tree.file("/home/u/.bash_login", "");
        assert_eq!(names(console_files(&read_cx(&tree))), [".bash_login"]);
        for (shell, expected) in [
            ("/bin/sh", &[".profile"][..]),
            ("/usr/bin/dash", &[".profile"][..]),
            ("/usr/bin/fish", &[][..]),
            ("/bin/zsh", &[][..]),
        ] {
            let tree = debian(shell, &BOTH);
            tree.file("/home/u/.bash_profile", "");
            assert_eq!(names(console_files(&read_cx(&tree))), expected, "{shell}");
        }
    }

    #[test]
    fn zsh_file_sets_use_the_package_and_wayland_shell_listing() {
        let mut packages = BOTH.to_vec();
        packages.push("zsh");
        let tree = debian("/usr/bin/zsh", &packages);
        let all = [".zshenv", ".zprofile", ".zlogin"];
        assert_eq!(names(console_files(&read_cx(&tree))), all);
        assert_eq!(
            session_file_names(&read_cx(&tree), SessionType::Wayland),
            all.map(|name| (name.to_owned(), Program::Zsh))
        );
        // On this X11 family, only the regular X11 files are read.
        assert_eq!(
            session_file_names(&read_cx(&tree), SessionType::X11).len(),
            X11_FILES.len()
        );
        // Only the display manager requires an exact shell-list entry.
        tree.file("/etc/shells", "/bin/zsh\n/usr/bin/zsh-local\n");
        assert!(session_files(&read_cx(&tree), SessionType::Wayland).is_empty());
        assert_eq!(names(console_files(&read_cx(&tree))), all);
        // The zsh package is required on both paths.
        let tree = debian("/bin/zsh", &BOTH);
        assert!(console_files(&read_cx(&tree)).is_empty());
        assert!(session_files(&read_cx(&tree), SessionType::Wayland).is_empty());
    }

    #[test]
    fn changing_zdotdir_limits_the_console_file_set() {
        let tree = debian("/bin/zsh", &["regolith-session-sway", "zsh"]);
        for zshenv in [
            "ZDOTDIR=/opt/local-zsh\n",
            "export ZDOTDIR=\"\x24HOME/.config/zsh\"\n",
            "if true; then\n  typeset -x ZDOTDIR=/opt/site-zsh\nfi\n",
        ] {
            tree.file("/home/u/.zshenv", zshenv);
            assert_eq!(
                names(console_files(&read_cx(&tree))),
                [".zshenv"],
                "{zshenv}"
            );
        }
        tree.file(
            "/home/u/.zshenv",
            "echo ZDOTDIR=/opt/sample-zsh\n# ZDOTDIR=/opt/ignored-zsh\n",
        );
        assert_eq!(console_files(&read_cx(&tree)).len(), 3);
    }

    #[test]
    fn xinit_family_reads_zsh_outside_the_listed_shells() {
        let tree = TempTree::new();
        tree.dir("/home/u")
            .file("/etc/X11/xinit/xinitrc-common", "")
            .file("/etc/os-release", "ID=fedora\n")
            .file("/etc/passwd", "u:x:1000:1000::/home/u:/bin/zsh\n")
            .file("/etc/shells", "/bin/bash\n")
            .file(
                "/usr/lib/sysimage/rpm/rpmdb.sqlite",
                rpm_database(&[Rpm::new("regolith-session-flashback"), Rpm::new("zsh")]),
            );
        let inputs = read_cx(&tree);
        let x11 = session_file_names(&inputs, SessionType::X11);
        assert_eq!(
            x11[3..],
            [
                (".zshenv".to_owned(), Program::Zsh),
                (".zprofile".to_owned(), Program::Zsh),
                (".zlogin".to_owned(), Program::Zsh),
            ]
        );
        assert!(session_files(&inputs, SessionType::Wayland).is_empty());
    }

    #[test]
    fn console_starts_are_unreachable_for_each_display_reader() {
        let tree = debian("/bin/bash", &BOTH);
        tree.file(
            "/home/u/.profile",
            format!(
                "{TTY}exec sway\n[ -z \"\x24DISPLAY\" ] && exec sway\nexec sway\n\
                 {TTY}exec echo hi\n[ -n \"\x24SSH_TTY\" ] && exec i3\n\
                 if [ -t 0 ]; then\n  exec regolith-session x11\nfi\n"
            ),
        );
        let console = Console::read(&read_cx(&tree)).unwrap();
        let lines: Vec<_> = console
            .lines
            .iter()
            .map(|line| (line.start.source.as_ref().unwrap().line, line.condition))
            .collect();
        assert_eq!(lines, [(Some(1), None), (Some(7), Some(6))]);
        assert_eq!(console.lines[1].session(), Some(Session::I3));
        // Under SDDM, console guards can also hold in graphical logins.
        let mut packages = BOTH.to_vec();
        packages.push("sddm");
        tree.file("/var/lib/dpkg/status", status(&packages));
        assert!(Console::read(&read_cx(&tree)).unwrap().lines.is_empty());
    }

    #[test]
    fn a_bash_profile_needs_an_installed_session_that_reads_it() {
        let tree = debian("/bin/bash", &["regolith-session-flashback"]);
        tree.file("/home/u/.bash_profile", format!("{TTY}exec sway\n"));
        assert!(Console::read(&read_cx(&tree)).unwrap().lines.is_empty());
        let tree = debian("/bin/bash", &BOTH);
        tree.file("/home/u/.bash_profile", format!("{TTY}exec sway\n"));
        assert_eq!(Console::read(&read_cx(&tree)).unwrap().lines.len(), 1);
    }

    #[test]
    fn x_server_options_do_not_supply_the_startx_client() {
        let words = |text: &str| -> Vec<String> { text.split(' ').map(str::to_owned).collect() };
        assert_eq!(client_index(&words("-quiet /usr/bin/i3 -- :1")), Some(1));
        assert_eq!(client_index(&words("-- /usr/bin/i3")), None);
        assert_eq!(client_index(&words("-nolisten tcp")), Some(1));
        assert_eq!(client_index(&[]), None);
        let tree = debian("/bin/bash", &BOTH);
        tree.file(
            "/home/u/.profile",
            format!(
                "{TTY}exec startx /usr/bin/regolith-session-x11-launch -- :1\n\
                 {TTY}exec xinit\n"
            ),
        );
        let console = Console::read(&read_cx(&tree)).unwrap();
        let [client, plain] = console.lines.as_slice() else {
            panic!("{:?}", console.lines);
        };
        let start = client.startx.clone().unwrap().unwrap();
        assert_eq!(start.kind, Kind::Launcher(Session::I3));
        assert_eq!(
            start.source,
            Some(Evidence::file("/home/u/.profile").at_line(1))
        );
        assert_eq!(client.startx_name(), "startx");
        assert!(matches!(plain.startx, Some(None)));
        assert_eq!(plain.session(), Some(Session::I3));
        assert!(!console.xinit);
    }
}
