//! The programs and requests a session action can run.

use doctor_core::wm::{Wm, base_name};

use crate::compositor_exec::{is_assignment, shell_commands};
use crate::wm::workspaces::{after_criteria, commands};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Action {
    Logout,
    Reboot,
    PowerOff,
}

impl Action {
    pub(super) const ALL: [Self; 3] = [Self::Logout, Self::Reboot, Self::PowerOff];

    pub(super) fn key(self) -> &'static str {
        match self {
            Self::Logout => "logout",
            Self::Reboot => "reboot",
            Self::PowerOff => "shutdown",
        }
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::PowerOff => "power-off",
            _ => self.key(),
        }
    }

    pub(super) fn variable(self) -> String {
        format!("$sway.prompt.{}", self.key())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Request {
    pub(super) action: Action,
    pub(super) exempt: bool,
}

impl Request {
    pub(super) fn prompts(self) -> bool {
        self.action != Action::Logout || !self.exempt
    }
}

#[derive(Debug)]
pub(super) struct Program {
    pub(super) name: String,
    pub(super) args: Vec<String>,
}

impl Program {
    pub(super) fn has(&self, arg: &str) -> bool {
        self.args.iter().any(|value| value == arg)
    }

    pub(super) fn verb(&self) -> Option<&str> {
        self.args
            .iter()
            .find(|arg| !arg.starts_with('-'))
            .map(String::as_str)
    }

    fn request(&self) -> Option<Request> {
        (self.name == "gnome-session-quit").then(|| Request {
            action: if self.has("--reboot") {
                Action::Reboot
            } else if self.has("--power-off") {
                Action::PowerOff
            } else {
                Action::Logout
            },
            exempt: self.has("--no-prompt") || self.has("--force"),
        })
    }

    fn ipc_prompt(&self) -> Option<(Action, String)> {
        if self.name != "swaymsg" {
            return None;
        }
        let message = self.ipc_message()?;
        let (command, tail) = message.split_once(char::is_whitespace)?;
        if command != "exec" {
            return None;
        }
        let tail = tail.trim_start();
        let name = tail.split_whitespace().next()?;
        let action = Action::ALL
            .into_iter()
            .find(|action| action.variable() == name)?;
        Some((action, tail.to_owned()))
    }

    fn exits_wm(&self) -> bool {
        matches!(self.name.as_str(), "i3-msg" | "swaymsg")
            && self.ipc_message().is_some_and(|text| text.trim() == "exit")
    }

    fn ipc_message(&self) -> Option<String> {
        // The command may arrive in one argument or several.
        let mut args = self.args.iter().map(String::as_str);
        while let Some(arg) = args.next() {
            match arg {
                "-s" | "--socket" => {
                    args.next()?;
                }
                "-t" | "--type" => {
                    if args.next()? != "command" {
                        return None;
                    }
                }
                "--" => return Some(args.collect::<Vec<_>>().join(" ")),
                option if option.starts_with('-') => {}
                first => {
                    return Some(
                        std::iter::once(first)
                            .chain(args)
                            .collect::<Vec<_>>()
                            .join(" "),
                    );
                }
            }
        }
        None
    }

    fn buttons(&self) -> impl Iterator<Item = &str> {
        self.args.windows(3).filter_map(|words| {
            let button = match self.name.as_str() {
                "i3-nagbar" => matches!(
                    words[0].as_str(),
                    "-b" | "-B" | "--button" | "--button-no-terminal"
                ),
                "swaynag" => matches!(
                    words[0].as_str(),
                    "-b" | "-B"
                        | "-z"
                        | "-Z"
                        | "--button"
                        | "--button-no-terminal"
                        | "--button-dismiss"
                        | "--button-dismiss-no-terminal"
                ),
                _ => false,
            };
            button.then_some(words[2].as_str())
        })
    }

    fn bypasses(&self) -> bool {
        match self.name.as_str() {
            "systemctl" => matches!(self.verb(), Some("poweroff" | "reboot" | "halt")),
            "loginctl" => matches!(
                self.verb(),
                Some(
                    "poweroff"
                        | "reboot"
                        | "terminate-session"
                        | "terminate-user"
                        | "kill-session"
                        | "kill-user"
                )
            ),
            "halt" | "poweroff" | "reboot" | "shutdown" => true,
            "pkill" => self.has("-u"),
            "kill" => self.kill_targets_all(),
            _ => false,
        }
    }

    fn kill_targets_all(&self) -> bool {
        let mut args = self.args.iter().map(String::as_str).peekable();
        match args.peek().copied() {
            Some("-s" | "--signal" | "-n") => {
                args.next();
                args.next();
            }
            Some(arg) if arg.starts_with('-') && (arg != "-1" || self.args.len() > 1) => {
                args.next();
            }
            _ => {}
        }
        args.any(|arg| arg == "-1")
    }
}

/// Simple commands, after shell assignments and the command prefixes.
pub(super) fn programs(text: &str) -> Vec<Program> {
    shell_commands(text)
        .into_iter()
        .flatten()
        .filter_map(|words| {
            let mut words = words.into_iter();
            let program = words.find(|word| {
                !is_assignment(&word.raw)
                    && !matches!(base_name(&word.text), "sudo" | "exec" | "env")
            })?;
            let args = words.map(|word| word.text).collect();
            Some(Program {
                name: base_name(&program.text).to_owned(),
                args,
            })
        })
        .collect()
}

#[derive(Default, Debug)]
pub(super) struct Command {
    programs: Vec<Program>,
    buttons: Vec<Vec<Program>>,
    wm_exit: bool,
}

impl Command {
    pub(super) fn shell(text: &str) -> Self {
        let mut result = Self::default();
        result.append(text);
        result
    }

    pub(super) fn binding(text: &str, wm: Wm) -> Self {
        let mut result = Self::default();
        for part in commands(text, wm)
            .into_iter()
            .filter_map(|part| after_criteria(part, wm))
        {
            let end = part.find(char::is_whitespace).unwrap_or(part.len());
            match &part[..end] {
                "exec" | "exec_always" => result.append_exec(&part[end..]),
                "exit" if !result.programs.iter().any(|p| p.request().is_some()) => {
                    result.wm_exit = true
                }
                _ => {}
            }
        }
        result
    }

    pub(super) fn exec(text: &str) -> Self {
        let mut result = Self::default();
        result.append_exec(text);
        result
    }

    fn append_exec(&mut self, text: &str) {
        let text = text.trim();
        let text = text
            .strip_prefix("--no-startup-id")
            .filter(|s| s.is_empty() || s.starts_with(char::is_whitespace))
            .unwrap_or(text)
            .trim_start();
        let wrapper = shell_commands(text).and_then(|commands| {
            let [words] = commands.as_slice() else {
                return None;
            };
            let [word] = words.as_slice() else {
                return None;
            };
            (word.quoted() && word.text.contains(char::is_whitespace)).then(|| word.text.clone())
        });
        self.append(wrapper.as_deref().unwrap_or(text));
    }

    fn append(&mut self, text: &str) {
        let programs = programs(text);
        self.buttons.extend(
            programs
                .iter()
                .flat_map(Program::buttons)
                .map(self::programs),
        );
        self.programs.extend(programs);
    }

    pub(super) fn requests(&self) -> impl Iterator<Item = Request> {
        self.programs
            .iter()
            .chain(self.buttons.iter().flatten())
            .filter_map(Program::request)
    }

    pub(super) fn direct_requests(&self) -> impl Iterator<Item = Request> {
        self.programs.iter().filter_map(Program::request)
    }

    pub(super) fn button_requests(&self) -> impl Iterator<Item = Request> {
        self.buttons.iter().flatten().filter_map(Program::request)
    }

    pub(super) fn ipc_prompt(&self) -> Option<(Action, String)> {
        self.programs.iter().find_map(Program::ipc_prompt)
    }

    pub(super) fn exits_wm(&self) -> bool {
        self.wm_exit
            || std::iter::once(&self.programs)
                .chain(&self.buttons)
                .any(|list| {
                    list.iter()
                        .take_while(|program| program.request().is_none())
                        .any(Program::exits_wm)
                })
    }

    pub(super) fn old_sway_logout(&self) -> bool {
        let mut requested = false;
        self.programs.iter().any(|program| {
            if program.request()
                == Some(Request {
                    action: Action::Logout,
                    exempt: true,
                })
            {
                requested = true;
            }
            requested && program.name == "swaymsg" && program.exits_wm()
        })
    }

    pub(super) fn bypass(&self) -> Option<&Program> {
        self.programs
            .iter()
            .chain(self.buttons.iter().flatten())
            .find(|p| p.bypasses())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nagbar_buttons_use_the_same_command_parser_as_bindings() {
        let line =
            r#"exec "i3-nagbar -m 'Leave i3?' -B 'Leave' 'LC_ALL=C sudo /usr/bin/i3-msg exit'""#;
        assert!(Command::binding(line, Wm::I3).exits_wm());
        let line = "exec swaynag -m Restart -z Continue 'true && gnome-session-quit --reboot'";
        assert_eq!(
            Command::binding(line, Wm::Sway).button_requests().next(),
            Some(Request {
                action: Action::Reboot,
                exempt: false,
            })
        );
        assert!(Command::binding("focus right, exit", Wm::I3).exits_wm());
        assert_eq!(
            programs("LC_ALL=C exec sudo env XDG_CURRENT_DESKTOP=i3 /usr/bin/true&&printf 'a|b'")
                .len(),
            2
        );
        assert!(!Command::shell("bash -c 'i3-msg exit'").exits_wm());
        assert!(Command::shell("swaymsg --socket /run/sway.sock --type command exit").exits_wm());
        assert!(!Command::shell("printf '#'; true # trailing text; swaymsg exit").exits_wm());
        assert!(!Command::shell("swaymsg --type get_tree exit").exits_wm());
        assert!(Command::exec("true && swaymsg exit").exits_wm());
    }

    #[test]
    fn only_logout_flags_exempt_a_request_from_confirmation() {
        for (flags, action, prompts) in [
            ("--logout", Action::Logout, true),
            ("--force", Action::Logout, false),
            ("--no-prompt --logout", Action::Logout, false),
            ("--force --reboot", Action::Reboot, true),
            ("--no-prompt --power-off", Action::PowerOff, true),
        ] {
            let command = Command::shell(&format!("/usr/bin/gnome-session-quit {flags}"));
            let request = command.direct_requests().next().unwrap();
            assert_eq!(request.action, action);
            assert_eq!(request.prompts(), prompts);
        }
    }

    #[test]
    fn sway_ipc_requires_an_exec_message_naming_a_prompt() {
        for text in [
            "swaymsg -q",
            "swaymsg -t command nop $sway.prompt.logout",
            "swaymsg -t get_tree exec $sway.prompt.logout",
            "swaymsg exec $sway.prompt.unassigned",
        ] {
            assert!(Command::shell(text).ipc_prompt().is_none(), "{text}");
        }
        assert_eq!(
            Command::shell("swaymsg -t command -- 'exec $sway.prompt.logout'").ipc_prompt(),
            Some((Action::Logout, "$sway.prompt.logout".to_owned()))
        );
    }

    #[test]
    fn logout_before_sway_exit_and_signal_options_have_distinct_meanings() {
        let legacy = Command::shell("gnome-session-quit --no-prompt --logout; swaymsg exit");
        assert!(legacy.old_sway_logout());
        assert!(!legacy.exits_wm());
        let direct = Command::shell("swaymsg exit || gnome-session-quit --no-prompt");
        assert!(!direct.old_sway_logout());
        assert!(direct.exits_wm());
        for text in [
            "kill -s TERM -1",
            "kill -1",
            "loginctl terminate-user user",
            "pkill -u user",
        ] {
            assert!(Command::shell(text).bypass().is_some(), "{text}");
        }
        for text in ["kill -1 4321", "loginctl suspend", "printf 'poweroff'"] {
            assert!(Command::shell(text).bypass().is_none(), "{text}");
        }
    }
}
