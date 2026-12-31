//! Sources of pointer settings outside the GNOME mirrors.

use doctor_core::session::X11Startup;
use doctor_core::wm::base_name;
use doctor_core::{CheckError, FileKind, RootFs};

use crate::compositor_exec::{Word, exec_words};
use crate::wm_view::{Exec, InputSetting, Place, WmConfig, split_words};

use super::mirror::{Device, Property, SettingValue};

pub(super) struct Request {
    pub(super) place: Place,
    pub(super) devices: &'static [Device],
    pub(super) property: Property,
    pub(super) name: String,
    pub(super) raw: String,
    pub(super) value: SettingValue,
}

const ALL: &[Device] = &[Device::Touchpad, Device::Pointer, Device::Keyboard];
const TOUCHPAD: &[Device] = &[Device::Touchpad];
const POINTER: &[Device] = &[Device::Pointer];
const KEYBOARD: &[Device] = &[Device::Keyboard];

fn device(identifier: &str, keyboard: bool) -> &'static [Device] {
    if identifier.to_ascii_lowercase().contains("touchpad") {
        TOUCHPAD
    } else if keyboard {
        KEYBOARD
    } else {
        POINTER
    }
}

const SCROLL: &[&str] = &["two_finger", "edge", "on_button_down"];
const CLICK: &[&str] = &["button_areas", "clickfinger"];
const PROFILE: &[&str] = &["adaptive", "flat", "custom"];
const EVENTS: &[&str] = &["disabled", "disabled_on_external_mouse"];

fn choice(word: &str, allowed: &[&'static str]) -> Option<SettingValue> {
    allowed
        .iter()
        .copied()
        .find(|&nick| nick == word)
        .map(SettingValue::Choice)
}

fn number(word: &str) -> Option<f64> {
    word.parse::<f64>().ok().filter(|n| n.is_finite())
}

/// Sway stores repeat's non-negative integers using atoi.
fn sway_repeat(word: &str) -> Option<SettingValue> {
    let word = word.trim_start();
    let digits = word.strip_prefix(['-', '+']).unwrap_or(word);
    let len = digits.bytes().take_while(u8::is_ascii_digit).count();
    let parsed = if len == 0 {
        0
    } else {
        digits[..len].parse::<i32>().ok()?
    };
    if word.starts_with('-') && parsed != 0 {
        return None;
    }
    Some(SettingValue::Integer(parsed as u32))
}

pub(super) fn sway(input: &InputSetting) -> Option<Request> {
    use Property::*;
    let property = match input.key.to_ascii_lowercase().as_str() {
        "tap" => Tap,
        "scroll_method" => Scroll,
        "dwt" => Dwt,
        "events" => Events,
        "drag" => Drag,
        "drag_lock" => DragLock,
        "middle_emulation" => Middle,
        "left_handed" => Left,
        "click_method" => Click,
        "pointer_accel" => Speed,
        "natural_scroll" => Natural,
        "accel_profile" => Profile,
        "repeat_rate" => Rate,
        "repeat_delay" => Delay,
        _ => return None,
    };
    let devices = match input.identifier.as_str() {
        "*" => ALL,
        "type:touchpad" => TOUCHPAD,
        "type:pointer" => POINTER,
        "type:keyboard" => KEYBOARD,
        id if id.starts_with("type:") => return None,
        id => device(id, matches!(property, Rate | Delay)),
    };
    let word = input.value.to_ascii_lowercase();
    let value = match property {
        Tap | Dwt | Drag | DragLock | Middle | Left | Natural => SettingValue::Bool(matches!(
            word.as_str(),
            "1" | "yes" | "on" | "true" | "enable" | "enabled" | "active"
        )),
        Scroll => choice(&word, SCROLL).or_else(|| choice(&word, &["none"]))?,
        Click => choice(&word, CLICK).or_else(|| choice(&word, &["none"]))?,
        Profile => choice(&word, &PROFILE[..2])?,
        Events => choice(&word, EVENTS).or_else(|| choice(&word, &["enabled"]))?,
        Speed => SettingValue::Number(number(&word).filter(|n| (-1.0..=1.0).contains(n))?),
        Rate | Delay => sway_repeat(&word)?,
    };
    Some(Request {
        place: input.place.clone(),
        devices,
        property,
        name: input.key.clone(),
        raw: input.value.clone(),
        value,
    })
}

fn xorg_bool(word: &str) -> Option<bool> {
    match word.to_ascii_lowercase().as_str() {
        "on" | "true" | "yes" | "1" => Some(true),
        "off" | "false" | "no" | "0" => Some(false),
        _ => None,
    }
}

fn xorg_option(name: &str, raw: &str) -> Option<(Property, SettingValue)> {
    use Property::*;
    let property = match name.to_ascii_lowercase().as_str() {
        "tapping" => Tap,
        "naturalscrolling" => Natural,
        "scrollmethod" => Scroll,
        "disablewhiletyping" => Dwt,
        "accelspeed" => Speed,
        "accelprofile" => Profile,
        "lefthanded" => Left,
        "clickmethod" => Click,
        "sendeventsmode" => Events,
        _ => return None,
    };
    let lower = raw.to_ascii_lowercase();
    let value = match property {
        Tap | Natural | Dwt | Left => SettingValue::Bool(xorg_bool(raw)?),
        Speed => SettingValue::Number(number(raw)?),
        Profile => choice(&lower, PROFILE)?,
        Scroll => SettingValue::Choice(if lower.starts_with("twofinger") {
            "two_finger"
        } else if lower.starts_with("edge") {
            "edge"
        } else if lower.starts_with("button") {
            "on_button_down"
        } else if lower.starts_with("none") {
            "none"
        } else {
            return None;
        }),
        Click => SettingValue::Choice(if lower.starts_with("buttonareas") {
            "button_areas"
        } else if lower.starts_with("clickfinger") {
            "clickfinger"
        } else if lower.starts_with("none") {
            "none"
        } else {
            return None;
        }),
        Events => match raw {
            "disabled-on-external-mouse" => SettingValue::Choice("disabled_on_external_mouse"),
            _ => choice(raw, &["enabled", "disabled"])?,
        },
        _ => return None,
    };
    Some((property, value))
}

/// A comment outside quoted text. Shell comments begin at a word boundary;
/// Xorg also allows them immediately after a value.
fn without_comment(line: &str, shell: bool) -> &str {
    let mut quote = None;
    let mut escaped = false;
    let mut boundary = true;
    for (index, c) in line.char_indices() {
        match (quote, c) {
            _ if escaped => escaped = false,
            (q, '\\') if q != Some('\'') => escaped = true,
            (Some(q), c) if q == c => quote = None,
            (None, '\'' | '"') => quote = Some(c),
            (None, '#') if !shell || boundary => return &line[..index],
            _ => {}
        }
        boundary = !escaped && (c.is_ascii_whitespace() || matches!(c, ';' | '|' | '&'));
    }
    line
}

#[derive(Default)]
struct InputClass {
    touchpad: bool,
    pointer: bool,
    driver: Option<String>,
    options: Vec<(u32, String, String)>,
}

fn xorg_file(path: &str, text: &str) -> Vec<Request> {
    let mut class: Option<InputClass> = None;
    let mut requests = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let words = split_words(without_comment(line, false));
        let Some((key, args)) = words.split_first() else {
            continue;
        };
        match (key.to_ascii_lowercase().as_str(), args) {
            ("section", [kind]) => {
                class = kind
                    .eq_ignore_ascii_case("InputClass")
                    .then(InputClass::default);
            }
            ("endsection", []) => {
                let Some(section) = class.take() else {
                    continue;
                };
                if section
                    .driver
                    .is_some_and(|driver| !driver.eq_ignore_ascii_case("libinput"))
                {
                    continue;
                }
                let devices = if section.touchpad {
                    TOUCHPAD
                } else if section.pointer {
                    POINTER
                } else {
                    continue;
                };
                requests.extend(section.options.into_iter().filter_map(|(line, name, raw)| {
                    let (property, value) = xorg_option(&name, &raw)?;
                    Some(Request {
                        place: Place {
                            path: path.to_owned(),
                            line,
                            user: false,
                        },
                        devices,
                        property,
                        name,
                        raw,
                        value,
                    })
                }));
            }
            (key, args) => {
                let Some(section) = &mut class else { continue };
                match (key, args) {
                    ("driver", [driver]) => section.driver = Some(driver.clone()),
                    ("matchistouchpad", [value]) => {
                        section.touchpad = xorg_bool(value) == Some(true)
                    }
                    ("matchispointer", [value]) => section.pointer = xorg_bool(value) == Some(true),
                    ("option", [name, raw]) => {
                        section
                            .options
                            .push((index as u32 + 1, name.clone(), raw.clone()))
                    }
                    _ => {}
                }
            }
        }
    }
    requests
}

pub(crate) fn xorg_sources(fs: &RootFs) -> Result<Vec<String>, CheckError> {
    let mut paths = Vec::new();
    for dir in ["/usr/share/X11/xorg.conf.d", "/etc/X11/xorg.conf.d"] {
        for file in fs
            .read_dir(dir)?
            .into_iter()
            .filter(|file| file.ends_with(".conf"))
        {
            paths.push(format!("{dir}/{file}"));
        }
    }
    paths.push("/etc/X11/xorg.conf".to_owned());
    Ok(paths)
}

pub(super) fn xorg(fs: &RootFs) -> Result<Vec<Request>, CheckError> {
    let mut requests = Vec::new();
    for path in xorg_sources(fs)? {
        if fs.kind(&path)? == FileKind::File {
            if let Some(text) = fs.read_to_string(&path)? {
                requests.extend(xorg_file(&path, &text));
            }
        }
    }
    Ok(requests)
}

fn xinput_args(args: &[Word]) -> Option<(&Word, &Word, &[Word])> {
    let (device, name, values) = xinput_property_words(args)?;
    (device.quoted() && name.quoted()).then_some((device, name, values))
}

pub(super) fn xinput_property_words(args: &[Word]) -> Option<(&Word, &Word, &[Word])> {
    let (command, mut args) = args.split_first()?;
    match command.text.as_str() {
        "set-prop" | "--set-prop" => loop {
            match args {
                [word, _, rest @ ..] if matches!(word.text.as_str(), "-t" | "-f") => args = rest,
                [word, rest @ ..]
                    if word.text.starts_with("--type=") || word.text.starts_with("--format=") =>
                {
                    args = rest
                }
                _ => break,
            }
        },
        "set-int-prop" | "set-float-prop" => {}
        _ => return None,
    }
    let [device, name, values @ ..] = args else {
        return None;
    };
    let values = if command.text == "set-int-prop" {
        let (format, rest) = values.split_first()?;
        if !matches!(format.text.as_str(), "8" | "32") {
            return None;
        }
        rest
    } else {
        values
    };
    Some((device, name, values))
}

fn flags(
    words: &[Word],
    order: &[&'static str],
    zero: Option<&'static str>,
) -> Option<SettingValue> {
    if words.len() != order.len() {
        return None;
    }
    let mut chosen = None;
    for (word, nick) in words.iter().zip(order.iter().copied()) {
        match word.text.as_str() {
            "0" => {}
            "1" if chosen.is_none() && nick != "custom" => chosen = Some(nick),
            _ => return None,
        }
    }
    chosen.or(zero).map(SettingValue::Choice)
}

fn xinput_property(name: &str) -> Option<Property> {
    use Property::*;
    Some(match name {
        "libinput Tapping Enabled" => Tap,
        "libinput Natural Scrolling Enabled" => Natural,
        "libinput Scroll Method Enabled" => Scroll,
        "libinput Disable While Typing Enabled" => Dwt,
        "libinput Accel Speed" => Speed,
        "libinput Accel Profile Enabled" => Profile,
        "libinput Left Handed Enabled" => Left,
        "libinput Click Method Enabled" => Click,
        "libinput Send Events Mode Enabled" => Events,
        _ => return None,
    })
}

pub(super) fn xinput(place: &Place, args: &[Word]) -> Option<Request> {
    use Property::*;
    let (id, name, words) = xinput_args(args)?;
    let property = xinput_property(&name.text)?;
    let value = match (property, words) {
        (Tap | Natural | Dwt | Left, [word]) => SettingValue::Bool(match word.text.as_str() {
            "0" => false,
            "1" => true,
            _ => return None,
        }),
        (Speed, [word]) => SettingValue::Number(number(&word.text)?),
        (Scroll, _) => flags(words, SCROLL, Some("none"))?,
        (Click, _) => flags(words, CLICK, Some("none"))?,
        (Events, _) => flags(words, EVENTS, Some("enabled"))?,
        (Profile, [_, _]) => flags(words, &PROFILE[..2], None)?,
        (Profile, _) => flags(words, PROFILE, None)?,
        _ => return None,
    };
    Some(Request {
        place: place.clone(),
        devices: device(&id.text, false),
        property,
        name: name.text.clone(),
        raw: words
            .iter()
            .map(|word| word.text.as_str())
            .collect::<Vec<_>>()
            .join(" "),
        value,
    })
}

pub(super) type Invocation = (Place, String, Vec<Word>);

/// Simple commands run by user exec directives and by exec bindings.
pub(super) fn user_commands(config: &WmConfig) -> Vec<Invocation> {
    commands_with_bindings(config, &[])
}

pub(super) fn user_device_commands(config: &WmConfig) -> Vec<Invocation> {
    commands_with_bindings(config, &config.switch_commands)
}

fn commands_with_bindings(config: &WmConfig, extra_bindings: &[Exec]) -> Vec<Invocation> {
    let mut commands = Vec::new();
    for line in config.execs.iter().filter(|line| line.place.user) {
        commands.extend(
            exec_words(without_comment(&line.command, true))
                .into_iter()
                .map(|(program, args)| (line.place.clone(), program, args)),
        );
    }
    for line in config
        .binding_commands
        .iter()
        .chain(extra_bindings)
        .filter(|line| line.place.user)
    {
        for part in crate::pkg::features::split_commands(&line.command) {
            let Some(text) = crate::pkg::features::drop_criteria(part.trim()) else {
                continue;
            };
            let Some((kind, command)) = text.split_once(char::is_whitespace) else {
                continue;
            };
            if !kind.eq_ignore_ascii_case("exec") {
                continue;
            }
            commands.extend(
                exec_words(without_comment(command, true))
                    .into_iter()
                    .map(|(program, args)| (line.place.clone(), program, args)),
            );
        }
    }
    commands
}

pub(super) fn xinput_requests(
    config: &WmConfig,
    fs: &RootFs,
    home: Option<&str>,
) -> Result<Vec<Request>, CheckError> {
    let mut requests: Vec<_> = user_commands(config)
        .into_iter()
        .filter_map(|(place, program, args)| {
            (base_name(&program) == "xinput")
                .then(|| xinput(&place, &args))
                .flatten()
        })
        .collect();
    requests.extend(
        login_commands(fs, home)?
            .into_iter()
            .filter(|(_, program, _)| base_name(program) == "xinput")
            .filter_map(|(place, _, args)| xinput(&place, &args)),
    );
    Ok(requests)
}

/// The commands of the first-column lines of the X11 login scripts the
/// root's start-up family sources ([`X11Startup::login_scripts`]).
pub(super) fn login_commands(
    fs: &RootFs,
    home: Option<&str>,
) -> Result<Vec<Invocation>, CheckError> {
    let mut commands = Vec::new();
    if let Some(home) = home {
        for name in X11Startup::login_scripts_of(fs)? {
            let path = format!("{home}/{name}");
            let Some(text) = fs.read_to_string(&path)? else {
                continue;
            };
            for (index, line) in text
                .lines()
                .enumerate()
                .filter(|(_, line)| !line.starts_with([' ', '\t']))
            {
                let place = Place {
                    path: path.clone(),
                    line: index as u32 + 1,
                    user: true,
                };
                commands.extend(
                    exec_words(without_comment(line, true))
                        .into_iter()
                        .map(|(program, args)| (place.clone(), program, args)),
                );
            }
        }
    }
    Ok(commands)
}

pub(super) fn parity_advice(program: &str, args: &[Word]) -> Option<(&'static str, &'static str)> {
    Some(match base_name(program) {
        "xinput" => (
            "xinput",
            match xinput_args(args).and_then(|(_, name, _)| xinput_property(&name.text)) {
                Some(Property::Tap) => "the GNOME tap-to-click key",
                Some(Property::Natural) => "the GNOME natural-scroll key",
                Some(Property::Scroll) => {
                    "the GNOME two-finger-scrolling-enabled and edge-scrolling-enabled keys"
                }
                Some(Property::Dwt) => "the GNOME disable-while-typing key",
                Some(Property::Speed) => "the GNOME speed key",
                Some(Property::Profile) => "the GNOME accel-profile key",
                Some(Property::Left) => "the GNOME left-handed key",
                Some(Property::Click) => "the GNOME click-method key",
                Some(Property::Events) => "the GNOME send-events key",
                _ => "the matching GNOME pointer key, such as speed or natural-scroll",
            },
        ),
        "xset" if args.first().is_some_and(|arg| arg.text == "m") => {
            ("xset m", "the GNOME speed key")
        }
        "xset" if matches!(args, [a, b, ..] if a.text == "r" && b.text == "rate") => (
            "xset r rate",
            "the GNOME repeat, repeat-interval and delay keys",
        ),
        "synclient" => (
            "synclient",
            "the matching GNOME touchpad key, such as tap-to-click",
        ),
        "syndaemon" => ("syndaemon", "the GNOME disable-while-typing key"),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignored_xorg_sections_and_prefix_values() {
        let text = r#"
Section "InputClass"
    MatchIsTouchpad "on"
    Option "ClickMethod" "clickfinger"
    Driver "evdev"
EndSection
Section "InputClass"
    MatchIsTouchpad "on"
    MatchIsPointer "on"
    Option "ScrollMethod" "EdGeSuffix" # trailing comment
    Option "SendEventsMode" "DISABLED"
EndSection
"#;
        let found = xorg_file("/etc/X11/xorg.conf", text);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].devices, TOUCHPAD);
        assert_eq!(found[0].value, SettingValue::Choice("edge"));
        assert_eq!(found[0].place.line, 10);
    }

    #[test]
    fn xinput_flags_and_shell_words() {
        let parse = |line| {
            xinput(
                &Place {
                    path: String::new(),
                    line: 1,
                    user: true,
                },
                &exec_words(line)[0].1,
            )
            .map(|r| r.value)
        };
        assert_eq!(
            parse(
                r#"xinput --set-prop -t int --format=8 "Mouse" 'libinput Accel Profile Enabled' 0 1 0"#
            ),
            Some(SettingValue::Choice("flat"))
        );
        assert_eq!(
            parse(r#"xinput set-int-prop 'Touchpad' "libinput Tapping Enabled" 8 0"#),
            Some(SettingValue::Bool(false))
        );
        assert_eq!(
            parse(r#"xinput set-prop "Mouse" "libinput Accel Profile Enabled" 0 0 1"#),
            None
        );
        assert_eq!(
            parse(r#"xinput set-prop "Mouse" "libinput Accel Profile Enabled" 0 0"#),
            None
        );
        assert_eq!(
            parse(r#"xinput set-prop "Mouse" "libinput Accel Profile Enabled" 1 1"#),
            None
        );
    }

    #[test]
    fn sway_integer_and_number_parsing() {
        assert_eq!(sway_repeat("+50"), Some(SettingValue::Integer(50)));
        assert_eq!(sway_repeat("no"), Some(SettingValue::Integer(0)));
        assert_eq!(sway_repeat("-1"), None);
        assert_eq!(number("1.5"), Some(1.5));
        assert_eq!(number("fast"), None);
    }

    #[test]
    fn xinput_vectors_and_scalar_values_have_property_specific_rules() {
        use SettingValue::{Bool, Choice, Number};
        let place = Place {
            path: "/home/user/.xprofile".into(),
            line: 3,
            user: true,
        };
        for (property, values, expected) in [
            ("Natural Scrolling Enabled", "1", Some(Bool(true))),
            ("Disable While Typing Enabled", "0", Some(Bool(false))),
            ("Left Handed Enabled", "2", None),
            ("Accel Speed", "0.25", Some(Number(0.25))),
            ("Accel Speed", "inf", None),
            ("Scroll Method Enabled", "0 1 0", Some(Choice("edge"))),
            ("Scroll Method Enabled", "0 0", None),
            ("Click Method Enabled", "0 0", Some(Choice("none"))),
            ("Click Method Enabled", "0 1", Some(Choice("clickfinger"))),
            ("Send Events Mode Enabled", "0 0", Some(Choice("enabled"))),
            (
                "Send Events Mode Enabled",
                "0 1",
                Some(Choice("disabled_on_external_mouse")),
            ),
            ("Accel Profile Enabled", "1 0", Some(Choice("adaptive"))),
            ("Accel Profile Enabled", "1 0 0 0", None),
            ("Tapping Enabled", "1 0", None),
            ("Button Areas", "1", None),
        ] {
            let line = format!(
                "xinput set-prop --type=int -f 8 'Touchpad' 'libinput {property}' {values}"
            );
            let commands = exec_words(&line);
            assert_eq!(
                xinput(&place, &commands[0].1).map(|r| r.value),
                expected,
                "{line}"
            );
        }
        let (_, args) =
            &exec_words(r#"xinput set-int-prop "Touchpad" "libinput Tapping Enabled" 16 1"#)[0];
        assert!(xinput(&place, args).is_none());
        let (_, args) = &exec_words("xinput set-prop 'Touchpad'")[0];
        assert!(xinput(&place, args).is_none());
    }

    #[test]
    fn xinput_parity_advice_names_the_gnome_key_for_each_property() {
        for (property, advice) in [
            ("Natural Scrolling Enabled", "natural-scroll key"),
            (
                "Scroll Method Enabled",
                "two-finger-scrolling-enabled and edge-scrolling-enabled keys",
            ),
            ("Disable While Typing Enabled", "disable-while-typing key"),
            ("Accel Speed", "speed key"),
            ("Accel Profile Enabled", "accel-profile key"),
            ("Left Handed Enabled", "left-handed key"),
            ("Click Method Enabled", "click-method key"),
            ("Send Events Mode Enabled", "send-events key"),
        ] {
            let line = format!("/usr/bin/xinput set-prop 'Touchpad' 'libinput {property}' 1");
            let (program, args) = &exec_words(&line)[0];
            let (command, recommendation) = parity_advice(program, args).unwrap();
            assert_eq!(command, "xinput");
            assert!(recommendation.ends_with(advice), "{line}: {recommendation}");
        }
    }

    #[test]
    fn xorg_options_recognize_driver_names_and_values() {
        use Property::*;
        use SettingValue::{Bool, Choice};
        for (name, value, expected) in [
            ("Tapping", "sometimes", None),
            ("LeftHanded", "no", Some((Left, Bool(false)))),
            (
                "ScrollMethod",
                "TwoFinger",
                Some((Scroll, Choice("two_finger"))),
            ),
            (
                "ScrollMethod",
                "ButtonScrolling",
                Some((Scroll, Choice("on_button_down"))),
            ),
            ("ScrollMethod", "other", None),
            (
                "ClickMethod",
                "ClickFinger",
                Some((Click, Choice("clickfinger"))),
            ),
            ("ClickMethod", "None", Some((Click, Choice("none")))),
            ("ClickMethod", "other", None),
            (
                "SendEventsMode",
                "disabled",
                Some((Events, Choice("disabled"))),
            ),
            ("ButtonMapping", "1 2 3", None),
        ] {
            assert_eq!(xorg_option(name, value), expected, "{name} {value}");
        }
        assert!(xorg_file("/etc/X11/xorg.conf", "Section \"OutputClass\"\nEndSection\nSection \"InputClass\"\nIdentifier \"touchpad\"\nOption \"Tapping\" \"off\"\nEndSection\n").is_empty());
    }

    #[test]
    fn comments_preserve_quoted_and_escaped_hashes() {
        assert_eq!(
            without_comment(r#"xinput set-prop 'USB #2' "Name" 1\#2 # comment"#, true),
            r#"xinput set-prop 'USB #2' "Name" 1\#2 "#
        );
        assert_eq!(
            without_comment("xinput set-prop USB#2 Name 1 # comment", true),
            "xinput set-prop USB#2 Name 1 "
        );
        assert_eq!(
            without_comment(r##"Identifier "USB #2"#comment"##, false),
            r#"Identifier "USB #2""#
        );
    }

    #[test]
    fn continued_shell_words_keep_their_quotes_and_literal_backslashes() {
        let commands = exec_words("xinput set-prop \"USB\\\n Mouse\" \"Name\" 1\\\n");
        let (program, args) = &commands[0];
        assert_eq!(program, "xinput");
        assert_eq!(args[1].text, "USB Mouse");
        assert!(args[1].quoted());
        let commands = exec_words("xinput list USB\\");
        assert_eq!(commands[0].1[1].text, "USB\\");
        assert!(!commands[0].1[1].quoted());
    }
}
