//! X11 key remaps and tools started by the session.

use std::collections::BTreeSet;

use doctor_core::fix::Proposal;
use doctor_core::installed::PackageSystem;
use doctor_core::session::{Inputs, SessionModel, X11Startup, autostart};
use doctor_core::wm::lines::first_word;
use doctor_core::wm::xwayland::simple_commands;
use doctor_core::wm::{Config, Role, base_name};
use doctor_core::{CheckError, Context, Evidence, RootFs, Session, Severity};

use super::{I3, INPUT_SOURCES, Model, OPTIONS, RemapCheck, SWAY, checked, in_home};
use crate::desktop::at;
use crate::keyboard::sources::first_column;
use crate::keyboard::xkbmap;

pub(crate) struct Launch {
    pub(crate) path: String,
    pub(crate) line: u32,
    pub(crate) command: String,
}

impl Launch {
    fn evidence(&self) -> Evidence {
        at(&self.path, Some(self.line), &self.command)
    }
}

pub(crate) fn wm(config: &Config, home: Option<&str>) -> Vec<Launch> {
    let root_user = config.root.as_ref().is_some_and(|root| root.user);
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    let mut add = |file, line, command: &str| {
        let source: &doctor_core::wm::File = &config.files[file];
        if source.kind == Role::User || (source.kind == Role::Root && root_user) {
            let origin = config.origin(file, line);
            if in_home(home, &origin.path) && seen.insert((origin.path.clone(), origin.line)) {
                out.push(Launch {
                    path: origin.path,
                    line: origin.line,
                    command: command.to_owned(),
                });
            }
        }
    };
    if config.session == Session::I3 {
        for exec in &config.execs {
            add(exec.file, exec.line, &exec.command);
        }
    } else {
        for startup in &config.startup {
            add(startup.file, startup.line, &startup.command);
        }
    }
    for binding in &config.bindings {
        let (keyword, command) = first_word(&binding.command);
        if keyword.eq_ignore_ascii_case("exec") {
            add(binding.file, binding.line, command);
        }
    }
    out
}

fn autostarts(cx: &Context) -> Result<[Vec<Launch>; 2], CheckError> {
    let input = Inputs::read(cx)?;
    let mut all = [Vec::new(), Vec::new()];
    for session in SessionModel::all(&input)? {
        if !matches!(session.spec.session, Session::I3 | Session::Sway) {
            continue;
        }
        let launches = &mut all[usize::from(session.spec.session == Session::Sway)];
        for item in autostart::evaluate(&input, &session)? {
            launches.extend(autostart_launch(&item));
        }
    }
    Ok(all)
}

pub(crate) fn autostart_launch(item: &autostart::Item) -> Option<Launch> {
    let entry = item.winner.as_ref().filter(|_| item.started())?;
    Some(Launch {
        path: entry.path.clone(),
        line: entry.keys.get("Exec")?.line,
        command: entry.keys.string("Exec")?,
    })
}

/// The system remap file that `xinitrc-common` hands to xmodmap.
const SYSTEM_XMODMAP: &str = "/etc/X11/Xmodmap";

/// The keymap and remap files an X11 login loads.
pub(super) struct Login {
    /// `~/.Xkbmap`: when it exists, or on the Xinit family when it is one
    /// of the keymap files `xinitrc-common` applies ([`xkbmap::files`]).
    pub(super) xkbmap: Option<String>,
    /// `~/.Xmodmap`, when it exists.
    xmodmap: Option<String>,
    /// `/etc/X11/Xkbmap`, on the Xinit family only, when it is one of the
    /// keymap files `xinitrc-common` applies.
    system_xkbmap: Option<String>,
    /// `/etc/X11/Xmodmap`, on the Xinit family only, when it holds a line
    /// that is neither blank nor a `!` comment.
    system_xmodmap: Option<String>,
}

impl Login {
    fn read(fs: &RootFs, home: Option<&str>) -> Result<Self, CheckError> {
        let mut login = Self {
            xkbmap: None,
            xmodmap: None,
            system_xkbmap: None,
            system_xmodmap: None,
        };
        let xinit = X11Startup::of(fs)? == X11Startup::Xinit;
        if xinit {
            for file in xkbmap::files(fs, home)? {
                if file.path == xkbmap::SYSTEM {
                    login.system_xkbmap = Some(file.path);
                } else {
                    login.xkbmap = Some(file.path);
                }
            }
            if xkbmap::login_file(fs, SYSTEM_XMODMAP)?
                .is_some_and(|bytes| has_remap_line(&String::from_utf8_lossy(&bytes)))
            {
                login.system_xmodmap = Some(SYSTEM_XMODMAP.to_owned());
            }
        }
        let Some(home) = home else {
            return Ok(login);
        };
        let read_path = |name| -> Result<_, CheckError> {
            let path = format!("{home}/{name}");
            Ok(fs.exists(&path)?.then_some(path))
        };
        if !xinit {
            login.xkbmap = read_path(".Xkbmap")?;
        }
        login.xmodmap = read_path(".Xmodmap")?;
        Ok(login)
    }

    /// The keymap files the login applies, the system file first.
    pub(super) fn keymaps(&self) -> impl Iterator<Item = &String> {
        self.system_xkbmap.iter().chain(&self.xkbmap)
    }

    /// The remap files xmodmap would load, the system file first.
    fn remaps(&self) -> impl Iterator<Item = &String> {
        self.system_xmodmap.iter().chain(&self.xmodmap)
    }

    fn scripts(
        fs: &RootFs,
        home: Option<&str>,
        system: PackageSystem,
    ) -> Result<Vec<Launch>, CheckError> {
        let mut scripts = Vec::new();
        if system != PackageSystem::Dpkg {
            return Ok(scripts);
        }
        let Some(home) = home else {
            return Ok(scripts);
        };
        // KBD-013/014 keep their own gate, the dpkg package system, and read
        // the Debian family's login scripts there whatever files decide the
        // start-up family.
        for name in X11Startup::Xsession.login_scripts() {
            let path = format!("{home}/{name}");
            let Some(bytes) = fs.read(&path)? else {
                continue;
            };
            for (index, line) in String::from_utf8_lossy(&bytes).split('\n').enumerate() {
                let Some(command) = first_column(line) else {
                    continue;
                };
                if is_remap(command) {
                    scripts.push(Launch {
                        path: path.clone(),
                        line: index as u32 + 1,
                        command: command.to_owned(),
                    });
                }
            }
        }
        Ok(scripts)
    }
}

/// Whether an xmodmap file holds a line that is neither blank nor a `!`
/// comment.
fn has_remap_line(text: &str) -> bool {
    text.lines().any(|line| {
        let line = line.trim();
        !line.is_empty() && !line.starts_with('!')
    })
}

fn remaps(args: &[&str]) -> bool {
    let mut args = args.iter().copied();
    let mut changes = false;
    while let Some(word) = args.next() {
        match word {
            "-display" => {
                args.next();
            }
            "-n" => return false,
            "-e" => {
                args.next();
                changes = true;
            }
            "-" => changes = true,
            flag if flag.starts_with('-') => {}
            _ => changes = true,
        }
    }
    changes
}

fn is_remap(command: &str) -> bool {
    simple_commands(command)
        .iter()
        .any(|words| base_name(words[0]) == "xmodmap" && remaps(&words[1..]))
}

pub(crate) fn x11_tools(command: &str) -> BTreeSet<&str> {
    simple_commands(command)
        .into_iter()
        .filter_map(|words| {
            let program = base_name(words[0]);
            match program {
                "xcape" | "xbindkeys" | "sxhkd" | "autokey-gtk" | "autokey-qt" => Some(program),
                "xdotool" if xdotool_keys(&words[1..]) => Some(program),
                _ => None,
            }
        })
        .collect()
}

fn xdotool_keys(mut args: &[&str]) -> bool {
    if args.first() == Some(&"--") {
        args = &args[1..];
    }
    while let Some((&subcommand, rest)) = args.split_first() {
        let command = subcommand.to_ascii_lowercase();
        // xdotool permits command chains. Skip each command's arguments
        // before looking for another command, even when an argument
        // happens to be named "key" or "type".
        let (count, window) = match command.as_str() {
            "key" | "keydown" | "keyup" | "type" => return true,
            "getactivewindow"
            | "getwindowfocus"
            | "getmouselocation"
            | "getdisplaygeometry"
            | "get_num_desktops"
            | "get_desktop"
            | "get_desktop_viewport"
            | "selectwindow" => (0, false),
            "getwindowname"
            | "getwindowclassname"
            | "getwindowpid"
            | "getwindowgeometry"
            | "get_desktop_for_window"
            | "set_window"
            | "windowactivate"
            | "windowfocus"
            | "windowkill"
            | "windowclose"
            | "windowquit"
            | "windowmap"
            | "windowminimize"
            | "windowraise"
            | "windowlower"
            | "windowstate"
            | "windowunmap" => (0, true),
            "search" | "click" | "mousedown" | "mouseup" | "set_num_desktops" | "set_desktop"
            | "sleep" | "behave_screen_edge" => (1, false),
            "windowreparent" | "set_desktop_for_window" => (1, true),
            "mousemove" | "mousemove_relative" | "set_desktop_viewport" | "behave" => (2, false),
            "windowmove" | "windowsize" => (2, true),
            "exec" | "help" | "version" => (0, false),
            _ => return false,
        };
        let mut positionals = rest;
        let mut exec_args = None;
        let mut terminator = None;
        while let Some((&flag, tail)) = positionals.split_first() {
            if !flag.starts_with('-') || flag == "-" {
                break;
            }
            positionals = tail;
            if flag == "--" {
                break;
            }
            let (flag, inline) = flag
                .trim_start_matches('-')
                .split_once('=')
                .map_or((flag.trim_start_matches('-'), None), |(name, value)| {
                    (name, Some(value))
                });
            if matches!(flag, "help" | "h") {
                return false;
            }
            let takes_value = match command.as_str() {
                "search" => matches!(
                    flag,
                    "pid" | "screen" | "desktop" | "limit" | "maxdepth" | "prefix"
                ),
                "set_window" => matches!(
                    flag,
                    "name"
                        | "icon-name"
                        | "role"
                        | "class"
                        | "classname"
                        | "overrideredirect"
                        | "urgency"
                        | "n"
                        | "i"
                        | "r"
                        | "C"
                        | "N"
                        | "O"
                        | "u"
                ),
                "windowstate" => matches!(flag, "add" | "remove" | "toggle" | "a" | "r" | "t"),
                "exec" => matches!(flag, "args" | "terminator"),
                _ => matches!(
                    flag,
                    "window" | "delay" | "repeat" | "screen" | "prefix" | "quiesce" | "w" | "d"
                ),
            };
            if !takes_value {
                continue;
            }
            let value = inline.or_else(|| {
                let (&value, tail) = positionals.split_first()?;
                positionals = tail;
                Some(value)
            });
            if command == "exec" {
                if flag == "args" {
                    exec_args = value.and_then(|value| value.parse::<usize>().ok());
                } else {
                    terminator = value;
                }
            }
        }
        let count = match command.as_str() {
            "exec" => exec_args
                .or_else(|| {
                    let end = terminator?;
                    positionals
                        .iter()
                        .position(|word| *word == end)
                        .map(|i| i + 1)
                })
                .unwrap_or(positionals.len()),
            "mousemove" if positionals.first() == Some(&"restore") => 1,
            // The optional window comes first. xdotool takes it when there is
            // a word after the command's other operands and that word does
            // not name a command (`window_get_arg` in xdotool.c).
            _ if window
                && positionals.get(count).is_some_and(|word| {
                    !XDOTOOL_COMMANDS.contains(&word.to_ascii_lowercase().as_str())
                }) =>
            {
                count + 1
            }
            _ => count,
        };
        args = positionals.get(count..).unwrap_or_default();
    }
    false
}

/// The command names of xdotool's dispatch table (`xdotool.c`), matched
/// without regard to case as xdotool does.
const XDOTOOL_COMMANDS: &[&str] = &[
    "getactivewindow",
    "getwindowfocus",
    "getwindowname",
    "getwindowclassname",
    "getwindowpid",
    "getwindowgeometry",
    "getdisplaygeometry",
    "search",
    "selectwindow",
    "help",
    "version",
    "behave",
    "behave_screen_edge",
    "click",
    "getmouselocation",
    "key",
    "keydown",
    "keyup",
    "mousedown",
    "mousemove",
    "mousemove_relative",
    "mouseup",
    "set_window",
    "type",
    "windowactivate",
    "windowfocus",
    "windowkill",
    "windowclose",
    "windowquit",
    "windowmap",
    "windowminimize",
    "windowmove",
    "windowraise",
    "windowlower",
    "windowreparent",
    "windowsize",
    "windowstate",
    "windowunmap",
    "set_num_desktops",
    "get_num_desktops",
    "set_desktop",
    "get_desktop",
    "set_desktop_for_window",
    "get_desktop_for_window",
    "get_desktop_viewport",
    "set_desktop_viewport",
    "exec",
    "sleep",
];

fn xmodmap_report(session: &[Session], message: String, evidence: Evidence) -> Proposal {
    RemapCheck::Xmodmap.report(
        Severity::Warning,
        session,
        message,
        vec![evidence],
        &format!("Put the remap in {INPUT_SOURCES} {OPTIONS}."),
    )
}

pub(super) fn xmodmap(model: &mut Model, cx: &Context) -> Result<Vec<Proposal>, CheckError> {
    let mut out = Vec::new();
    let flashback = *checked(&model.flashback)?;
    if model.installed.contains(&Session::I3) {
        let login = model.login(cx)?;
        let keymaps: Vec<&String> = login.keymaps().collect();
        for path in login.remaps() {
            if !keymaps.is_empty() {
                let mut proposal = xmodmap_report(
                    I3,
                    ".Xmodmap is skipped because .Xkbmap is present".to_owned(),
                    at(path, None, "Unread login remap"),
                );
                for map in &keymaps {
                    proposal.finding = proposal.finding.with_evidence(at(
                        map,
                        None,
                        "Login keymap takes precedence",
                    ));
                }
                out.push(proposal);
            } else if flashback {
                out.push(xmodmap_report(
                    I3,
                    "GNOME replaces the login remaps from .Xmodmap".to_owned(),
                    at(path, None, "X11 login remap"),
                ));
            }
        }
        if flashback {
            let scripts =
                Login::scripts(&cx.fs, model.home.as_deref(), PackageSystem::of(&cx.fs)?)?;
            out.extend(scripts.iter().map(|line| {
                xmodmap_report(
                    I3,
                    "GNOME replaces the X11 login remap".to_owned(),
                    line.evidence(),
                )
            }));
        }
    }

    if flashback || model.xwayland {
        if model.autostart.is_none() {
            model.autostart = Some(autostarts(cx)?);
        }
        let auto = model.autostart.as_ref().expect("autostart read");
        for (index, scope, message, enabled) in [
            (0, I3, "GNOME replaces the xmodmap remap", flashback),
            (
                1,
                SWAY,
                "The xmodmap remap only affects XWayland clients",
                model.xwayland,
            ),
        ] {
            if enabled {
                out.extend(
                    model.commands[index]
                        .iter()
                        .chain(&auto[index])
                        .filter(|launch| is_remap(&launch.command))
                        .map(|line| xmodmap_report(scope, message.to_owned(), line.evidence())),
                );
            }
        }
    }
    Ok(out)
}

impl Model {
    pub(super) fn login(&mut self, cx: &Context) -> Result<&Login, CheckError> {
        if self.login.is_none() {
            self.login = Some(Login::read(&cx.fs, self.home.as_deref())?);
        }
        Ok(self.login.as_ref().expect("login files checked"))
    }
}

pub(super) fn x11_tool_launches<'a>(
    model: &'a mut Model,
    cx: &Context,
) -> Result<impl Iterator<Item = (&'a Launch, BTreeSet<&'a str>)>, CheckError> {
    let (commands, auto) = if model.xwayland {
        if model.autostart.is_none() {
            model.autostart = Some(autostarts(cx)?);
        }
        (
            model.commands[1].as_slice(),
            model.autostart.as_ref().expect("autostart read")[1].as_slice(),
        )
    } else {
        (&[][..], &[][..])
    };
    Ok(commands.iter().chain(auto).filter_map(|line| {
        let programs = x11_tools(&line.command);
        (!programs.is_empty()).then_some((line, programs))
    }))
}

pub(super) fn tools(model: &mut Model, cx: &Context) -> Result<Vec<Proposal>, CheckError> {
    if !model.xwayland {
        return Ok(Vec::new());
    }
    let launches = x11_tool_launches(model, cx)?;
    let debian = PackageSystem::of(&cx.fs)? == PackageSystem::Dpkg;
    Ok(launches
        .map(|(line, programs)| {
            let advice = if debian && programs.contains("xcape") {
                "Use sway bindsym for hotkeys. For remapping, consider keyd or interception-tools."
            } else {
                "Use sway bindsym for hotkeys."
            };
            RemapCheck::X11Tools.report(
                Severity::Warning,
                SWAY,
                format!(
                    "{} can only see or send keys in X11 under sway",
                    programs.into_iter().collect::<Vec<_>>().join(", ")
                ),
                vec![line.evidence()],
                advice,
            )
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use doctor_core::testutil::TempTree;

    #[test]
    fn xinit_login_lists_system_and_user_files_in_order() {
        let tree = TempTree::new();
        tree.file("/etc/X11/xinit/xinitrc-common", "");
        tree.file(xkbmap::SYSTEM, "fr");
        tree.file("/home/user/.Xkbmap", "");
        tree.file("/home/user/.Xmodmap", "keycode 66 = Escape");
        let stock = "! Default Xmodmap\n\n  ! Add system mappings here\n";
        tree.file(SYSTEM_XMODMAP, stock);
        let fs = RootFs::new(tree.root()).unwrap();
        let home = Some("/home/user");
        let login = Login::read(&fs, home).unwrap();
        assert_eq!(
            login.keymaps().map(String::as_str).collect::<Vec<_>>(),
            [xkbmap::SYSTEM, "/home/user/.Xkbmap"]
        );
        assert_eq!(
            login.remaps().map(String::as_str).collect::<Vec<_>>(),
            ["/home/user/.Xmodmap"]
        );
        assert!(!has_remap_line(stock));
        tree.file(SYSTEM_XMODMAP, format!("{stock}  clear Lock\n"));
        assert!(has_remap_line(" \n! ignored\n  clear Lock\n"));
        let login = Login::read(&fs, home).unwrap();
        assert_eq!(
            login.remaps().map(String::as_str).collect::<Vec<_>>(),
            [SYSTEM_XMODMAP, "/home/user/.Xmodmap"]
        );
        let login = Login::read(&fs, None).unwrap();
        assert_eq!(
            login.keymaps().map(String::as_str).collect::<Vec<_>>(),
            [xkbmap::SYSTEM]
        );
        assert_eq!(
            login.remaps().map(String::as_str).collect::<Vec<_>>(),
            [SYSTEM_XMODMAP]
        );
    }

    #[test]
    fn xmodmap_changes_are_detected_after_shell_prefixes() {
        assert!(is_remap(
            "true && exec env DISPLAY=:7 /usr/bin/xmodmap -pm -e 'clear Mod2'"
        ));
        assert!(is_remap("xmodmap -display :7 studio-remaps"));
        assert!(is_remap("xmodmap - < studio-remaps"));
        for command in [
            "xmodmap -display :7 -pke -verbose",
            "xmodmap -n -e 'clear Mod2'",
            "printf '%s' 'xmodmap studio-remaps'",
        ] {
            assert!(!is_remap(command), "{command}");
        }
        assert!(is_remap(
            "DISPLAY=:7\nexec xmodmap studio-remaps >& log # print setup"
        ));
        assert!(is_remap("printf '%s' ready > log; xmodmap studio-remaps"));
    }

    #[test]
    fn xdotool_counts_when_a_subcommand_sends_keys() {
        assert_eq!(
            x11_tools("xcape; xdotool search --name conservatory key F6"),
            BTreeSet::from(["xcape", "xdotool"])
        );
        assert!(x11_tools("xdotool search --name type").is_empty());
        assert!(x11_tools("xdotool getactivewindow").is_empty());
        assert!(x11_tools("xdotool set_window --icon-name keydown").is_empty());
        assert!(x11_tools("xdotool exec printf '%s' keydown").is_empty());
        assert!(xdotool_keys(&["mousemove", "10", "10", "KEY", "A"]));
        assert!(xdotool_keys(&[
            "windowactivate",
            "--sync",
            "%1",
            "type",
            "A"
        ]));
        assert!(xdotool_keys(&[
            "exec", "--args", "2", "echo", "A", "keyup", "A"
        ]));
    }

    #[test]
    fn only_debian_login_scripts_count_first_column_remaps() {
        let tree = TempTree::new();
        let home = Some("/home/user");
        tree.file(
            "/home/user/.xprofile",
            b"# xmodmap studio-remaps\n xmodmap studio-remaps\nxmodmap studio-remaps\n",
        );
        tree.file("/home/user/.Xmodmap", b"");
        tree.file("/home/user/.Xkbmap", b"");
        let fs = RootFs::new(tree.root()).unwrap();
        let login = Login::read(&fs, home).unwrap();
        assert!(login.xmodmap.is_some() && login.xkbmap.is_some());
        assert!(
            Login::scripts(&fs, home, PackageSystem::Rpm)
                .unwrap()
                .is_empty()
        );
        let scripts = Login::scripts(&fs, home, PackageSystem::Dpkg).unwrap();
        assert_eq!(scripts.len(), 1);
        assert_eq!(scripts[0].line, 3);
        assert!(
            Login::scripts(&fs, None, PackageSystem::Dpkg)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn xdotool_follows_commands_past_their_operands() {
        for command in [
            "xdotool windowactivate $WID key F8",
            "xdotool windowactivate key F8",
            "xdotool windowsize 640 480 key F8",
            "xdotool set_desktop_for_window 3 key F8",
            "xdotool help key F8",
            "xdotool version key F8",
            "xdotool -- exec --terminator=done echo key done key F8",
            "xdotool mousemove restore key F8",
            "xdotool search --pid 42 terrace key F8",
            "xdotool sleep 0.1 click 1 key F8",
            "xdotool windowmove --screen 0 40 50 key F8",
            "xdotool getactivewindow getwindowgeometry key F8",
            "xdotool windowstate --toggle MAXIMIZED_VERT key F8",
            "xdotool set_window --name=type key F8",
        ] {
            assert_eq!(x11_tools(command), BTreeSet::from(["xdotool"]), "{command}");
        }
        for command in [
            "xdotool search --name terrace windowactivate --sync",
            "xdotool getactivewindow getwindowclassname",
            "xdotool set_window --name type",
            "xdotool windowstate --add=key",
            "xdotool windowmove --help key F8",
            "xdotool mousemove --window",
            "xdotool mousemove -- 30 40",
            "xdotool unknown key F8",
            "echo key > /tmp/xcape # xcape",
        ] {
            assert!(x11_tools(command).is_empty(), "{command}");
        }
    }
}
