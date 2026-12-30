//! sway's startup mode and the deferred command that activates XSETTINGS.

use super::lines::{first_word, split_args, strip_quotes};
use super::{Config, Origin, base_name, without_exec_prefixes};

/// The resource read by the shipped sway integration.
pub const MODE_RESOURCE: &str = "wm.xwayland.mode";
/// The default value of that resource in the integration.
pub const DEFAULT_RESOURCE_MODE: &str = "force";

const READY_TARGET: &str = "gnome-session-x11-services-ready.target";
const X11_PROGRAMS: &[&str] = &[
    "xdotool",
    "wmctrl",
    "xclip",
    "xsel",
    "xbindkeys",
    "sxhkd",
    "dmenu",
    "stalonetray",
    "trayer",
    "polybar",
    "lemonbar",
];

/// How sway starts XWayland.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Start XWayland with sway.
    Immediate,
    /// Start XWayland when an X11 application connects.
    Lazy,
    /// X11 applications cannot start.
    Disabled,
}

impl Mode {
    fn from_argument(argument: Option<&str>) -> Self {
        match argument.map(str::to_ascii_lowercase).as_deref() {
            None | Some("1" | "yes" | "on" | "true" | "enable" | "enabled" | "active") => {
                Self::Lazy
            }
            _ if argument == Some("force") => Self::Immediate,
            _ => Self::Disabled,
        }
    }
}

/// The settings activation command and whether it can start gsd-xsettings.
#[derive(Debug)]
pub struct Guard {
    /// The startup line.
    pub origin: Origin,
    /// Whether the command's test matches and XWayland supplies DISPLAY.
    pub passes: bool,
}

/// XWayland in a sway configuration as it will be at the next login.
#[derive(Debug)]
pub struct Xwayland {
    /// The mode decided while sway reads its configuration.
    pub mode: Mode,
    /// The expanded argument of the deciding statement, if any.
    pub argument: Option<String>,
    /// The resource or statement that decided the mode.
    pub origin: Option<Origin>,
    /// The activation command, preferring one that can run.
    pub guard: Option<Guard>,
}

impl Xwayland {
    /// Reads the already expanded sway configuration.
    pub fn read(config: &Config) -> Self {
        let statement = config
            .statements
            .iter()
            .rfind(|s| s.keyword == "xwayland" && !s.in_block && !s.opens);
        let argument = statement.map(|s| strip_quotes(first_word(&s.text).1.trim()).to_owned());
        let mode = Mode::from_argument(argument.as_deref());
        let origin = statement.map(|s| {
            let rest = first_word(&s.text).1;
            let start = s.text.len() - rest.len();
            s.substitutions
                .iter()
                .filter(|sub| sub.span.end > start)
                .filter_map(|sub| config.variables[sub.definition].resource.as_ref())
                .filter(|resource| resource.key == MODE_RESOURCE)
                .find_map(|resource| resource.source.clone())
                .unwrap_or_else(|| config.origin(s.file, s.line))
        });
        let mut guards = config.startup.iter().filter_map(|startup| {
            guard_test(&startup.command).map(|matches| Guard {
                origin: config.origin(startup.file, startup.line),
                passes: matches && mode != Mode::Disabled,
            })
        });
        let guard = guards
            .clone()
            .find(|guard| guard.passes)
            .or_else(|| guards.next_back());
        Xwayland {
            mode,
            argument,
            origin,
            guard,
        }
    }

    /// Whether the startup configuration activates gsd-xsettings.
    pub fn serves_settings(&self) -> bool {
        self.guard.as_ref().is_some_and(|guard| guard.passes)
    }
}

fn guard_test(command: &str) -> Option<bool> {
    let words = shell_words(command);
    if !words.iter().any(|word| strip_quotes(word) == READY_TARGET) {
        return None;
    }
    let words = words.strip_prefix(&["--no-startup-id"]).unwrap_or(&words);
    Some(match words {
        ["[", word, "=", "force", "]", ..] => strip_quotes(word) == "force",
        _ => true,
    })
}

#[derive(Clone, Copy)]
enum ShellToken<'a> {
    Word(&'a str),
    RedirectFd(&'a str),
    Operator(char),
}

// Shell control operators separate words even without surrounding spaces.
fn shell_tokens(command: &str, commas: bool) -> Vec<ShellToken<'_>> {
    let mut tokens = Vec::new();
    let mut start = None;
    let mut quote = None;
    let mut chars = command.char_indices();
    while let Some((index, c)) = chars.next() {
        match (quote, c) {
            (None, c)
                if matches!(
                    c,
                    ' ' | '\t' | '\n' | ';' | '&' | '|' | '(' | ')' | '<' | '>'
                ) || (commas && c == ',') =>
            {
                if let Some(start) = start.take() {
                    let word = &command[start..index];
                    tokens.push(
                        if matches!(c, '<' | '>') && word.bytes().all(|b| b.is_ascii_digit()) {
                            ShellToken::RedirectFd(word)
                        } else {
                            ShellToken::Word(word)
                        },
                    );
                }
                if !c.is_ascii_whitespace() || c == '\n' {
                    tokens.push(ShellToken::Operator(c));
                }
            }
            (None, '\'' | '"') => {
                start.get_or_insert(index);
                quote = Some(c);
            }
            (Some(q), c) if q == c => quote = None,
            (quote, '\\') if quote != Some('\'') => {
                start.get_or_insert(index);
                chars.next();
            }
            _ => {
                start.get_or_insert(index);
            }
        }
    }
    if let Some(start) = start {
        tokens.push(ShellToken::Word(&command[start..]));
    }
    tokens
}

fn shell_words(command: &str) -> Vec<&str> {
    shell_tokens(command, false)
        .into_iter()
        .filter_map(|token| match token {
            ShellToken::Word(word) | ShellToken::RedirectFd(word) => Some(word),
            ShellToken::Operator(_) => None,
        })
        .collect()
}

/// The program and arguments of each simple command, with shell launch
/// prefixes and assignments removed. Quoted operators stay in their word.
pub fn simple_commands(command: &str) -> Vec<Vec<&str>> {
    simple_invocations(command, false)
        .into_iter()
        .map(|invocation| invocation.words)
        .collect()
}

/// As in [simple_commands], with the WM command-list comma as another
/// separator. Quoted commas and commas in comments are kept in context.
pub fn simple_commands_with_commas(command: &str) -> Vec<Vec<&str>> {
    simple_invocations(command, true)
        .into_iter()
        .map(|invocation| invocation.words)
        .collect()
}

/// As in [simple_commands], without the descriptor numbers of redirects
/// (the `2` of `2>&1` or `2>/dev/null`), which the shell does not pass to
/// the program as arguments.
pub fn simple_commands_without_descriptors(command: &str) -> Vec<Vec<&str>> {
    invocations(command, false, false)
        .into_iter()
        .map(|invocation| invocation.words)
        .collect()
}

/// One statically identifiable shell command and its output redirects.
pub struct Invocation<'a> {
    /// The program followed by its arguments.
    pub words: Vec<&'a str>,
    /// The filenames redirected to by this invocation.
    pub outputs: Vec<&'a str>,
}

/// Reads simple commands, retaining output paths for callers that inspect writes.
pub fn simple_invocations(command: &str, commas: bool) -> Vec<Invocation<'_>> {
    invocations(command, commas, true)
}

/// Reads simple commands; `descriptors` keeps the number before a redirect
/// operator as a word.
fn invocations(command: &str, commas: bool, descriptors: bool) -> Vec<Invocation<'_>> {
    fn finish<'a>(
        words: &mut Vec<&'a str>,
        outputs: &mut Vec<&'a str>,
        commands: &mut Vec<Invocation<'a>>,
    ) {
        let prefix = words
            .iter()
            .take_while(|word| {
                matches!(base_name(word), "--no-startup-id" | "exec" | "env") || assignment(word)
            })
            .count();
        if prefix < words.len() {
            commands.push(Invocation {
                words: words[prefix..].to_vec(),
                outputs: std::mem::take(outputs),
            });
        }
        words.clear();
        outputs.clear();
    }

    let mut commands = Vec::new();
    let mut words = Vec::new();
    let mut outputs = Vec::new();
    let mut redirect = None;
    let mut comment = false;
    for token in shell_tokens(command, commas) {
        let token = match token {
            ShellToken::RedirectFd(word) if descriptors => ShellToken::Word(word),
            token => token,
        };
        match token {
            ShellToken::Operator('\n') => {
                finish(&mut words, &mut outputs, &mut commands);
                comment = false;
                redirect = None;
            }
            _ if comment => {}
            ShellToken::RedirectFd(_) => {}
            ShellToken::Word(word) if word.starts_with('#') => comment = true,
            ShellToken::Word(word) if redirect.is_some() => {
                if redirect.take() == Some('>') {
                    outputs.push(strip_quotes(word));
                }
            }
            ShellToken::Word(word) => words.push(strip_quotes(word)),
            ShellToken::Operator(op @ ('<' | '>')) => redirect = Some(op),
            ShellToken::Operator('&') if redirect.is_some() => redirect = Some('&'),
            ShellToken::Operator(_) => {
                finish(&mut words, &mut outputs, &mut commands);
                redirect = None;
            }
        }
    }
    finish(&mut words, &mut outputs, &mut commands);
    commands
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

fn x11_assignment(word: &str) -> bool {
    let Some((name, value)) = word.split_once('=') else {
        return false;
    };
    matches!(
        (name, strip_quotes(value)),
        ("GDK_BACKEND" | "SDL_VIDEODRIVER", "x11") | ("QT_QPA_PLATFORM", "xcb")
    )
}

fn env_assignments_force<'a>(mut words: impl Iterator<Item = &'a str>) -> bool {
    words.next().is_some_and(|word| base_name(word) == "env")
        && words
            .take_while(|word| assignment(word))
            .any(x11_assignment)
}

/// Whether the assignments in the leading `env` force an X11 backend.
pub fn env_forces_x11(command: &str) -> bool {
    let words = split_args(command);
    env_assignments_force(words.iter().map(|word| strip_quotes(word)))
}

/// The normalized program and whether this command needs X11.
pub fn command_needing_x11(command: &str) -> Option<String> {
    let words: Vec<_> = split_args(command)
        .iter()
        .map(|word| strip_quotes(word).to_owned())
        .collect();
    let rest = if words.first().is_some_and(|word| word == "--no-startup-id") {
        &words[1..]
    } else {
        &words
    };
    let prefix = rest.iter().take_while(|word| assignment(word)).count();
    let forced = rest[..prefix].iter().any(|word| x11_assignment(word))
        || env_assignments_force(rest[prefix..].iter().map(String::as_str));
    let [program, arguments @ ..] = without_exec_prefixes(&rest[prefix..]) else {
        return None;
    };
    let ozone = arguments.iter().any(|word| word == "--ozone-platform=x11")
        || arguments
            .windows(2)
            .any(|pair| pair[0] == "--ozone-platform" && pair[1] == "x11");
    (forced || ozone || X11_PROGRAMS.contains(&base_name(program))).then(|| program.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempTree;
    use crate::{RootFs, Session, wm::World};

    #[test]
    fn shell_invocations_keep_output_paths_and_hide_redirect_operands() {
        let led = "/sys/class/leds/tpacpi::kbd_backlight/brightness";
        let command = format!(
            "exec env MODE=test echo 'a,b;>c' > '{led}' 2>&1 < input # ignore > fake\nprintf '%s' 1 >> '{led}' | tee copy > log"
        );
        let words = vec![
            vec!["echo", "a,b;>c", "2"],
            vec!["printf", "%s", "1"],
            vec!["tee", "copy"],
        ];
        for commas in [false, true] {
            let calls = simple_invocations(&command, commas);
            assert_eq!(
                calls.iter().map(|call| &call.words).collect::<Vec<_>>(),
                words.iter().collect::<Vec<_>>()
            );
            assert_eq!(calls[0].outputs, [led]);
            assert_eq!(calls[1].outputs, [led]);
            assert_eq!(calls[2].outputs, ["log"]);
        }
        assert_eq!(simple_commands(&command), words);
        assert_eq!(simple_commands_with_commas(&command), words);
        let calls = simple_invocations("echo one > first, exec echo two > second", true);
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].words, ["echo", "one"]);
        assert_eq!(calls[0].outputs, ["first"]);
        assert_eq!(calls[1].words, ["echo", "two"]);
        assert_eq!(calls[1].outputs, ["second"]);
    }

    #[test]
    fn descriptor_free_commands_keep_digits_that_are_arguments() {
        let command = "polybar 7 2>&1; lemonbar 2>/dev/null; waybar 9 1>log";
        let kept = vec![
            vec!["polybar", "7", "2"],
            vec!["lemonbar", "2"],
            vec!["waybar", "9", "1"],
        ];
        assert_eq!(simple_commands(command), kept);
        assert_eq!(simple_commands_with_commas(command), kept);
        assert_eq!(
            simple_commands_without_descriptors(command),
            [vec!["polybar", "7"], vec!["lemonbar"], vec!["waybar", "9"]]
        );
        assert_eq!(shell_words("polybar 7 2>&1"), ["polybar", "7", "2", "1"]);
    }

    #[test]
    fn parses_mode_words() {
        assert_eq!(Mode::from_argument(None), Mode::Lazy);
        assert_eq!(Mode::from_argument(Some("force")), Mode::Immediate);
        for word in ["1", "yes", "on", "true", "enable", "enabled", "active"] {
            assert_eq!(Mode::from_argument(Some(word)), Mode::Lazy, "{word}");
            assert_eq!(
                Mode::from_argument(Some(&word.to_ascii_uppercase())),
                Mode::Lazy,
                "{word}"
            );
        }
        for word in ["disable", "toggle", "Force", "lazy", "typo", ""] {
            assert_eq!(Mode::from_argument(Some(word)), Mode::Disabled, "{word}");
        }
    }

    #[test]
    fn tests_only_the_opening_force_comparison_and_exact_target() {
        for (test, passes) in [
            ("", true),
            ("[ \"force\" = force ] && ", true),
            ("[ \"Force\" = force ] && ", false),
            ("[ \"\" = force ] && ", false),
        ] {
            let command = format!("{test}systemctl --user start {READY_TARGET}");
            assert_eq!(guard_test(&command), Some(passes), "{command}");
        }
        assert_eq!(
            guard_test(&format!("systemctl start {READY_TARGET}.extra")),
            None
        );
        assert_eq!(
            guard_test(&format!("echo \"contains {READY_TARGET} in one word\"")),
            None
        );
        assert_eq!(
            guard_test(&format!(
                "--no-startup-id [ \"enable\" = force ]&&systemctl start {READY_TARGET};true"
            )),
            Some(false)
        );
    }

    #[test]
    fn shell_words_keep_escaped_spaces_and_drop_trailing_operators() {
        assert_eq!(
            shell_words(r#"printf a\ b "c\ d";"#),
            ["printf", r"a\ b", r#""c\ d""#]
        );
    }

    #[test]
    fn keeps_the_modes_early_origin_and_expands_the_guard_late() {
        let t = TempTree::new();
        let root = "/etc/regolith/sway/config";
        let resource = "/home/user/.Xresources";
        let fs = RootFs::new(t.root()).unwrap();
        let world = World::read(&fs, Some("/home/user"));
        let read = || Xwayland::read(&world.config_from(&fs, Session::Sway, root));
        t.file(resource, "wm.xwayland.mode: force\n");
        let config = format!(
            "set_from_resource $mode wm.xwayland.mode force\nxwayland $mode\n\
            exec_always [ \"$mode\" = force ] && systemctl start {READY_TARGET}\nset $mode enable\n"
        );
        t.file(root, &config);
        let state = read();
        assert_eq!(state.mode, Mode::Immediate);
        assert_eq!(
            state.origin,
            Some(Origin {
                path: resource.into(),
                line: 1
            })
        );
        assert_eq!(state.guard.as_ref().unwrap().origin.line, 3);
        assert!(!state.serves_settings());

        t.file(root, format!("{config}xwayland disable\n"));
        let state = read();
        assert_eq!(state.mode, Mode::Disabled);
        assert_eq!(
            state.origin,
            Some(Origin {
                path: root.into(),
                line: 5
            })
        );

        t.file(root, format!("exec systemctl start {READY_TARGET}\n"));
        let state = read();
        assert_eq!(state.mode, Mode::Lazy);
        assert_eq!(state.origin, None);
        assert!(state.serves_settings());

        t.file(
            root,
            format!("xwayland\nexec systemctl start {READY_TARGET}\n"),
        );
        let state = read();
        assert_eq!(state.mode, Mode::Disabled);
        assert_eq!(state.argument.as_deref(), Some(""));
        assert!(!state.serves_settings());
    }

    #[test]
    fn matches_backend_words_and_normalized_x11_programs() {
        for (command, name) in [
            ("--no-startup-id env GDK_BACKEND=x11 app", "app"),
            ("QT_QPA_PLATFORM=\"xcb\" app", "app"),
            ("env X=1 SDL_VIDEODRIVER=x11 app", "app"),
            ("app --ozone-platform=x11", "app"),
            ("app --ozone-platform x11", "app"),
            (
                "env X=1 systemd-run --user --scope /usr/bin/xdotool",
                "/usr/bin/xdotool",
            ),
            ("env GDK_BACKEND=x11 xclip", "xclip"),
        ] {
            assert_eq!(
                command_needing_x11(command).as_deref(),
                Some(name),
                "{command}"
            );
        }
        for command in [
            "dmenu_run",
            "xinput",
            "xrandr",
            "app GDK_BACKEND=x11",
            "app --ozone-platform=wayland",
            "sh -c 'app --ozone-platform=x11'",
            "env GDK_BACKEND=x11",
        ] {
            assert_eq!(command_needing_x11(command), None, "{command}");
        }
        assert!(env_forces_x11("env QT_QPA_PLATFORM=xcb agent"));
        assert!(!env_forces_x11("QT_QPA_PLATFORM=xcb agent"));
        assert!(!env_forces_x11("env agent --ozone-platform=x11"));
        assert!(!x11_assignment("GDK_BACKEND"));
    }
}

#[cfg(test)]
#[test]
fn wm_commas_preserve_quoted_words_and_strip_redirect_targets() {
    let line =
        r#"echo "a,b", /usr/bin/xrandr --brightness 0.5 > brightness.log && echo done # xrandr"#;
    assert_eq!(
        simple_commands_with_commas(line),
        [
            vec!["echo", "a,b"],
            vec!["/usr/bin/xrandr", "--brightness", "0.5"],
            vec!["echo", "done"],
        ],
    );
}
