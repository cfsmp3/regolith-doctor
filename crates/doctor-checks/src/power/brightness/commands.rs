//! Brightness invocations from the window managers' effective configuration.

use std::collections::BTreeMap;

use doctor_core::wm::lines::first_word;
use doctor_core::wm::xwayland::{simple_commands, simple_invocations};
use doctor_core::wm::{Config, Origin, without_exec_prefixes};
use doctor_core::{Evidence, FileKind, FsError, RootFs, Session};

use super::super::keyboard::keyboard_name;
use crate::pkg::features::{drop_criteria, split_commands, unquote_whole};

#[derive(Clone, Copy)]
pub(super) enum Tool<'a> {
    Light {
        target: Option<&'a str>,
        lowers_to_zero: bool,
    },
    Brightnessctl {
        backlight_only: bool,
        lowers_to_zero: bool,
    },
}

#[derive(Clone, Copy)]
pub(super) enum Command<'a> {
    Lightctl { down: bool },
    Direct(Tool<'a>),
    Randr,
    Gamma,
}

impl Tool<'_> {
    pub fn name(self) -> &'static str {
        match self {
            Self::Light { .. } => "light",
            Self::Brightnessctl { .. } => "brightnessctl",
        }
    }

    pub fn lowers_to_zero(self) -> bool {
        match self {
            Self::Light { lowers_to_zero, .. } | Self::Brightnessctl { lowers_to_zero, .. } => {
                lowers_to_zero
            }
        }
    }
}

fn lightctl(arg: &str) -> Option<Command<'_>> {
    let down = match arg {
        "-" | "down" | "lower" => true,
        "+" | "=" | "up" | "raise" | "set" => false,
        _ => {
            let value = arg.strip_suffix('%')?;
            let amount = value.strip_prefix(['+', '-', '=']).unwrap_or(value);
            amount.parse::<f64>().ok().filter(|n| n.is_finite())?;
            arg.starts_with('-')
        }
    };
    Some(Command::Lightctl { down })
}

struct LightArgs<'a> {
    target: Option<&'a str>,
    selector: Option<&'a str>,
    lowers_to_zero: bool,
}

fn light_args(args: &[String]) -> Option<LightArgs<'_>> {
    let mut target = None;
    let mut selector = None;
    let mut writes = false;
    let mut lowers_to_zero = false;
    let mut args = args.iter().map(String::as_str);
    while let Some(arg) = args.next() {
        match arg {
            "-s" | "-d" => {
                let value = args.next()?;
                target = Some(value);
                selector = (arg == "-s").then_some(value);
            }
            "-S" | "-A" | "-U" => {
                let number = args.next()?.parse::<f64>().ok()?;
                writes = true;
                lowers_to_zero |= arg == "-U" || (arg == "-S" && number == 0.0);
            }
            "-h" | "-V" => return None,
            _ => {}
        }
    }
    writes.then_some(LightArgs {
        target,
        selector,
        lowers_to_zero,
    })
}

pub(in crate::power) fn light_led(args: &[String]) -> Option<&str> {
    light_args(args)?.selector?.strip_prefix("sysfs/leds/")
}

fn light(args: &[String]) -> Option<Tool<'_>> {
    let light = light_args(args)?;
    if light
        .selector
        .and_then(|path| path.strip_prefix("sysfs/leds/"))
        .is_some_and(keyboard_name)
    {
        return None;
    }
    Some(Tool::Light {
        target: light
            .target
            .map(|value| value.strip_prefix("sysfs/backlight/").unwrap_or(value)),
        lowers_to_zero: light.lowers_to_zero,
    })
}

fn brightnessctl(args: &[String]) -> Option<Tool<'_>> {
    let (backlight_only, minimum, value, device) = brightnessctl_args(args)?;
    if device.is_some_and(keyboard_name) {
        return None;
    }
    let zero = value.parse::<u64>() == Ok(0);
    let decrement = value
        .strip_suffix("%-")
        .is_some_and(|value| value.parse::<u64>().is_ok());
    Some(Tool::Brightnessctl {
        backlight_only,
        lowers_to_zero: !minimum && (zero || decrement),
    })
}

pub(in crate::power) fn brightnessctl_args(
    args: &[String],
) -> Option<(bool, bool, &str, Option<&str>)> {
    fn unquote_device(value: &str) -> &str {
        value
            .strip_prefix('\'')
            .and_then(|value| value.strip_suffix('\''))
            .unwrap_or_else(|| unquote_whole(value))
    }

    let mut backlight_only = false;
    let mut minimum = false;
    let mut value = None;
    let mut device = None;
    let mut args = args.iter().map(String::as_str);
    while let Some(arg) = args.next() {
        match arg {
            "-c" | "--class" => backlight_only = args.next()? == "backlight",
            "-d" | "--device" => device = Some(unquote_device(args.next()?)),
            "-n" | "--min-value" => minimum = true,
            "set" | "s" => value = Some(args.next()?),
            "restore" | "r" => value = Some(""),
            "-h" | "--help" | "-l" | "--list" => return None,
            arg if arg.starts_with("--class=") => backlight_only = arg == "--class=backlight",
            arg if arg.starts_with("--device=") => {
                device = arg.strip_prefix("--device=").map(unquote_device);
            }
            arg if arg.starts_with("-n") || arg.starts_with("--min-value=") => minimum = true,
            _ => {}
        }
    }
    Some((backlight_only, minimum, value?, device))
}

/// A visible minimum protects the wrapper only when every visible
/// brightnessctl write carries it.
pub(super) fn wrapper_minimum(fs: &RootFs, path: &str) -> Result<bool, FsError> {
    if fs.kind(path)? != FileKind::File {
        return Ok(false);
    }
    let text = fs.read_to_string(path)?.unwrap_or_default();
    let mut protected = false;
    for words in simple_commands(&text) {
        let Some(("brightnessctl" | "/usr/bin/brightnessctl", args)) =
            words.split_first().map(|(program, args)| (*program, args))
        else {
            continue;
        };
        let args: Vec<_> = args.iter().map(|word| (*word).to_owned()).collect();
        if let Some((_, minimum, _, _)) = brightnessctl_args(&args) {
            if !minimum {
                return Ok(false);
            }
            protected = true;
        }
    }
    Ok(protected)
}

fn recognized<'a>(program: &str, args: &'a [String]) -> Option<Command<'a>> {
    let program = program.strip_prefix("/usr/bin/").unwrap_or(program);
    match program {
        "lightctl" => lightctl(args.first()?),
        "light" => light(args).map(Command::Direct),
        "brightnessctl" => brightnessctl(args).map(Command::Direct),
        "xbacklight" => Some(Command::Randr),
        "xrandr" if args.iter().any(|arg| arg == "--brightness") => Some(Command::Gamma),
        _ => None,
    }
}

pub(super) struct Line {
    pub origin: Origin,
    commands: Vec<Invocation>,
}

pub(in crate::power) struct Invocation {
    pub words: Vec<String>,
    pub outputs: Vec<String>,
}

/// Parse the shell fragment after a WM exec, retaining redirects.
pub(in crate::power) fn invocations(command: &str) -> Vec<Invocation> {
    simple_invocations(unquote_whole(command.trim()), true)
        .into_iter()
        .filter_map(|invocation| {
            let words: Vec<_> = invocation.words.into_iter().map(str::to_owned).collect();
            let words = without_exec_prefixes(&words);
            (!words.is_empty()).then(|| Invocation {
                words: words.to_vec(),
                outputs: invocation.outputs.into_iter().map(str::to_owned).collect(),
            })
        })
        .collect()
}

/// The shell fragments of every exec in a binding's WM command list.
pub(in crate::power) fn binding_execs(command: &str) -> impl Iterator<Item = &str> {
    split_commands(command).into_iter().filter_map(|part| {
        let part = drop_criteria(part.trim())?;
        let (keyword, command) = first_word(part);
        keyword.eq_ignore_ascii_case("exec").then_some(command)
    })
}

impl Line {
    pub fn evidence(&self) -> Evidence {
        Evidence::file(&self.origin.path).at_line(self.origin.line)
    }

    pub fn commands(&self) -> impl Iterator<Item = Command<'_>> {
        self.commands.iter().filter_map(|invocation| {
            let (program, args) = invocation.words.split_first()?;
            recognized(program, args)
        })
    }
}

pub(super) fn lines(config: &Config) -> Vec<Line> {
    let mut lines = BTreeMap::<(String, u32), Line>::new();
    let mut record = |origin: &Origin, command: &str| {
        for invocation in invocations(command) {
            let key = (origin.path.clone(), origin.line);
            lines
                .entry(key)
                .or_insert_with(|| Line {
                    origin: origin.clone(),
                    commands: Vec::new(),
                })
                .commands
                .push(invocation);
        }
    };
    for binding in &config.bindings {
        for command in binding_execs(&binding.command) {
            record(&binding.origin, command);
        }
    }
    if config.session == Session::I3 {
        for exec in &config.execs {
            record(&exec.origin, &exec.command);
        }
    } else {
        for exec in &config.startup {
            record(&config.origin(exec.file, exec.line), &exec.command);
        }
    }
    lines.into_values().collect()
}

#[cfg(test)]
mod tests {
    use doctor_core::testutil::TempTree;

    use super::*;

    #[test]
    fn lightctl_accepts_brightness_steps_and_ignores_other_arguments() {
        for (arg, expected) in [
            ("-", Some(true)),
            ("lower", Some(true)),
            ("raise", Some(false)),
            ("-2.5%", Some(true)),
            ("=50%", Some(false)),
            ("NaN%", None),
            ("status", None),
        ] {
            let actual = match lightctl(arg) {
                Some(Command::Lightctl { down }) => Some(down),
                _ => None,
            };
            assert_eq!(actual, expected, "{arg}");
        }
    }

    #[test]
    fn light_recognizes_writes_with_optional_targets() {
        for (command, expected) in [
            ("-G", None),
            ("-h", None),
            ("-S", None),
            ("-S unknown", None),
            ("-q -U 5", Some((None, true))),
            ("-d panel -S 10", Some((Some("panel"), false))),
            ("-s sysfs/backlight/panel -S 0", Some((Some("panel"), true))),
            ("-s sysfs/leds/tpacpi::kbd_backlight -S 0", None),
            (
                "-s sysfs/leds/input0::capslock -S 0",
                Some((Some("sysfs/leds/input0::capslock"), true)),
            ),
        ] {
            let args = command
                .split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>();
            let actual = match light(&args) {
                Some(Tool::Light {
                    target,
                    lowers_to_zero,
                }) => Some((target, lowers_to_zero)),
                _ => None,
            };
            assert_eq!(actual, expected, "{command}");
        }
    }

    #[test]
    fn brightnessctl_parses_class_device_and_minimum_options() {
        for (command, expected) in [
            ("-c", None),
            ("--device", None),
            ("-l", None),
            ("get", None),
            ("--class=backlight --device panel s 0", Some((true, true))),
            ("--device=intel_backlight set 0", Some((false, true))),
            ("-d tpacpi::kbd_backlight set 0", None),
            ("--device tpacpi::kbd_backlight set 0", None),
            ("--device=tpacpi::kbd_backlight set 0", None),
            ("--class backlight -d panel -n s 15%-", Some((true, false))),
            ("--min-value=2 --class=leds set 0", Some((false, false))),
            ("--min-value set 20%-", Some((false, false))),
            ("-c backlight restore", Some((true, false))),
        ] {
            let args = command
                .split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>();
            let actual = match brightnessctl(&args) {
                Some(Tool::Brightnessctl {
                    backlight_only,
                    lowers_to_zero,
                }) => Some((backlight_only, lowers_to_zero)),
                _ => None,
            };
            assert_eq!(actual, expected, "{command}");
        }
    }

    #[test]
    fn a_wrapper_needs_a_minimum_on_every_brightnessctl_write() {
        let tree = TempTree::new();
        let fs = RootFs::new(tree.root()).unwrap();
        let path = "/usr/bin/lightctl";
        assert!(!wrapper_minimum(&fs, path).unwrap());
        for (wrapper, expected) in [
            ("echo brightnessctl\nbrightnessctl get\n", false),
            (
                "brightnessctl -n4 set 5%-\n/usr/bin/brightnessctl -n set 1%-\n",
                true,
            ),
            ("brightnessctl -n set 5%-\nbrightnessctl set 5%-\n", false),
        ] {
            tree.file(path, wrapper);
            assert_eq!(wrapper_minimum(&fs, path).unwrap(), expected, "{wrapper}");
        }
    }
}
