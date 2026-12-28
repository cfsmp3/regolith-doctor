//! Typing-aid support and the options regolith-inputd mirrors.

use std::fmt;

use doctor_core::fix::{Command, Edit, FileEdit, Proposal, Repair};
use doctor_core::gsettings::SessionInfo;
use doctor_core::gvariant::Value;
use doctor_core::{CheckError, Context, FixClass, Session, Severity};

use crate::settings::{restore_command, set_command};

use super::{Accessibility, Binary, Effective, FLASHBACK, Facts, KEYBOARD, MIRROR, finding};

const ACCESSX: &str = "accessx_keyboard_toggles";
const PARTIAL: &str = ".config/regolith3/sway/config.d/43_a11y_keyboard";
const FLASHBACK_KEY: &str = "a11y-keyboard";

pub(super) struct Aid {
    name: &'static str,
    switch: &'static str,
    marker: &'static str,
    pub options: &'static [OptionSpec],
}

pub(super) struct OptionSpec {
    pub word: &'static str,
    setting: &'static str,
    kind: Kind,
}

enum Kind {
    Switch,
    Integer { default: i32, minimum: i32 },
}

impl OptionSpec {
    const fn flag(word: &'static str, setting: &'static str) -> Self {
        Self {
            word,
            setting,
            kind: Kind::Switch,
        }
    }

    const fn integer(
        word: &'static str,
        setting: &'static str,
        default: i32,
        minimum: i32,
    ) -> Self {
        Self {
            word,
            setting,
            kind: Kind::Integer { default, minimum },
        }
    }
}

pub(super) const AIDS: &[Aid] = &[
    Aid {
        name: "sticky keys",
        switch: "stickykeys-enable",
        marker: "sticky_keys",
        options: &[
            OptionSpec::flag("sticky_keys_two_key_off", "stickykeys-two-key-off"),
            OptionSpec::flag("sticky_keys", "stickykeys-enable"),
        ],
    },
    Aid {
        name: "slow keys",
        switch: "slowkeys-enable",
        marker: "slow_keys",
        options: &[OptionSpec::integer("slow_keys", "slowkeys-delay", 300, 0)],
    },
    Aid {
        name: "bounce keys",
        switch: "bouncekeys-enable",
        marker: "bounce_keys",
        options: &[OptionSpec::integer(
            "bounce_keys",
            "bouncekeys-delay",
            300,
            0,
        )],
    },
    Aid {
        name: "mouse keys",
        switch: "mousekeys-enable",
        marker: "mouse_keys",
        options: &[
            OptionSpec::integer("mouse_keys_max_speed", "mousekeys-max-speed", 10, 1),
            OptionSpec::integer("mouse_keys_accel_time", "mousekeys-accel-time", 300, 0),
            OptionSpec::integer("mouse_keys_init_delay", "mousekeys-init-delay", 300, 0),
            OptionSpec::flag("mouse_keys", "mousekeys-enable"),
        ],
    },
    Aid {
        name: "toggle keys",
        switch: "togglekeys-enable",
        marker: ACCESSX,
        options: &[],
    },
    Aid {
        name: "Enable by keyboard",
        switch: "enable",
        marker: ACCESSX,
        options: &[],
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Argument {
    Word(&'static str),
    Integer(i32),
}

impl Argument {
    fn matches(self, actual: &str) -> bool {
        match self {
            Self::Word(word) => actual == word,
            Self::Integer(value) => actual.parse::<i32>() == Ok(value),
        }
    }

    fn enables(self, actual: &str) -> bool {
        match self {
            Self::Word(_) => actual == "enabled",
            Self::Integer(_) => actual.parse::<i32>().is_ok_and(|delay| delay > 0),
        }
    }
}

impl fmt::Display for Argument {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Word(word) => f.write_str(word),
            Self::Integer(value) => value.fmt(f),
        }
    }
}

struct Mapped {
    word: &'static str,
    argument: Argument,
    source: Effective<'static>,
}

fn mapping(
    specs: &[OptionSpec],
    setting: impl Fn(&'static str, Value) -> Effective<'static>,
) -> Vec<Mapped> {
    specs
        .iter()
        .map(|spec| {
            let (source, argument) = match spec.kind {
                Kind::Switch => {
                    let source = setting(spec.setting, Value::Bool(false));
                    let word = if source.on() { "enabled" } else { "disabled" };
                    (source, Argument::Word(word))
                }
                Kind::Integer { default, minimum } => {
                    let source = setting(spec.setting, Value::Int32(default));
                    let value = match source.value() {
                        Value::Int32(integer) => *integer,
                        _ => default,
                    };
                    (source, Argument::Integer(value.max(minimum)))
                }
            };
            Mapped {
                word: spec.word,
                argument,
                source,
            }
        })
        .collect()
}

fn primary_option(aid: &Aid, mapped: &[Mapped]) -> Option<Argument> {
    mapped
        .iter()
        .find(|option| option.word == aid.marker)
        .map(|option| option.argument)
}

pub(super) fn ineffective(cx: &Context, facts: &Facts) -> Result<Vec<Proposal>, CheckError> {
    let mut proposals = Vec::new();
    for info in &facts.sessions {
        let proposal = match info.session {
            Session::I3 => flashback(facts, info),
            _ => sway(cx, facts, info)?,
        };
        proposals.extend(proposal);
    }
    Ok(proposals)
}

fn flashback(facts: &Facts, info: &SessionInfo) -> Option<Proposal> {
    if !info.requires("gnome-flashback") {
        return None;
    }
    let module = facts.resolve(info, FLASHBACK, FLASHBACK_KEY)?;
    if module.value != Value::Bool(false) {
        return None;
    }
    let mut aids = Vec::new();
    let mut evidence = Vec::new();
    for aid in AIDS {
        let enabled = facts.switch(info, KEYBOARD, aid.switch);
        if enabled.on() {
            aids.push(aid.name);
            evidence.extend(enabled.evidence());
        }
    }
    if aids.is_empty() {
        return None;
    }
    evidence.push(super::origin_evidence(
        &module.origin,
        super::note(FLASHBACK, FLASHBACK_KEY, &module.value),
    ));
    let mut message = format!(
        "GNOME has {} on, but gnome-flashback's a11y-keyboard module is off.",
        aids.join(", ")
    );
    let repair = if module.locked {
        message.push_str(" The administrator has locked a11y-keyboard and must enable it.");
        Repair::None
    } else if facts.home.is_some() && facts.settings.profile.first_writable() {
        let (schema, key) = facts.settings.key(FLASHBACK, FLASHBACK_KEY)?;
        let path = schema.path.as_deref()?;
        Repair::Command(Command {
            command: set_command(schema, path, FLASHBACK_KEY, &Value::Bool(true)),
            undo: Some(restore_command(&facts.settings, schema, path, key)),
        })
    } else {
        message.push_str(" A writable home settings profile is needed to offer a guided change.");
        Repair::None
    };
    let mut finding = finding(
        Accessibility::Typing,
        Severity::Error,
        Session::I3,
        message,
        evidence,
    );
    if matches!(repair, Repair::Command(_)) {
        finding = finding.with_fix(FixClass::Guided, crate::settings::fix_summary(&repair, ""));
    }
    Some(Proposal { finding, repair })
}

fn sway(cx: &Context, facts: &Facts, info: &SessionInfo) -> Result<Option<Proposal>, CheckError> {
    let mut causes = Vec::new();
    let mut evidence = Vec::new();
    let mut lines = Vec::new();
    for aid in AIDS {
        let enabled = facts.switch(info, KEYBOARD, aid.switch);
        if !enabled.on() {
            continue;
        }
        let mapped = mapping(aid.options, |key, default| {
            facts.setting(info, KEYBOARD, key, default)
        });
        let primary = primary_option(aid, &mapped);
        // A delay of zero never holds back a keystroke.
        if primary == Some(Argument::Integer(0)) {
            continue;
        }
        if !facts.carries(cx, Binary::Sway, aid.marker)? {
            causes.push(format!("{}: sway lacks {}", aid.name, aid.marker));
            evidence.extend(enabled.evidence());
            evidence.push(Binary::Sway.evidence(aid.marker, false));
        } else if let Some(primary) = primary {
            if !facts.carries(cx, Binary::Inputd, MIRROR)?
                && !facts
                    .sway(cx)
                    .inputs
                    .iter()
                    .any(|line| line.key == aid.marker && primary.enables(&line.value))
            {
                causes.push(format!(
                    "{}: regolith-inputd has no mirror and no loaded input line enables it",
                    aid.name
                ));
                evidence.extend(enabled.evidence());
                evidence.push(Binary::Inputd.evidence(MIRROR, false));
                lines.extend(mapped.into_iter().map(|option| {
                    format!("input type:keyboard {} {}\n", option.word, option.argument)
                }));
            }
        }
    }
    if causes.is_empty() {
        return Ok(None);
    }
    let mut message = format!(
        "GNOME typing aids have no effect in sway: {}.",
        causes.join("; ")
    );
    let mut repair = Repair::None;
    if !lines.is_empty() {
        if let Some(home) = facts.home.as_deref() {
            let path = doctor_core::session::join(home, PARTIAL);
            if cx.fs.is_link(&path)? || cx.fs.exists(&path)? {
                message.push_str(&format!(" The partial {path} already exists."));
            } else {
                let bytes = format!(
                    "# A11Y-001: restore typing aids in sway\n{}",
                    lines.concat()
                )
                .into_bytes();
                repair = Repair::Edits(vec![FileEdit {
                    path,
                    edit: Edit::Create { bytes },
                }]);
            }
        } else {
            message.push_str(" A home is needed to create a user sway partial.");
        }
    }
    let mut finding = finding(
        Accessibility::Typing,
        Severity::Warning,
        Session::Sway,
        message,
        evidence,
    );
    if matches!(repair, Repair::Edits(_)) {
        finding = finding.with_fix(
            FixClass::Auto,
            "Create the sway typing-aid partial 43_a11y_keyboard.",
        );
    }
    Ok(Some(Proposal { finding, repair }))
}

pub(super) fn overridden(cx: &Context, facts: &Facts) -> Result<Vec<Proposal>, CheckError> {
    let Some(info) = facts
        .session(Session::Sway)
        .filter(|_| facts.home.is_some())
    else {
        return Ok(Vec::new());
    };
    let input = &facts.sway(cx).inputs;
    if !input.iter().any(|line| line.user_partial) || !facts.carries(cx, Binary::Inputd, MIRROR)? {
        return Ok(Vec::new());
    }
    let mut mapped = Vec::new();
    for aid in AIDS.iter().filter(|aid| !aid.options.is_empty()) {
        if facts.switch(info, KEYBOARD, aid.switch).on()
            && facts.carries(cx, Binary::Sway, aid.marker)?
        {
            mapped.extend(mapping(aid.options, |key, default| {
                facts.setting(info, KEYBOARD, key, default)
            }));
        }
    }
    Ok(input.iter().filter(|line| line.user_partial).filter_map(|line| {
        let option = mapped.iter().find(|option| option.word == line.key)?;
        if option.argument.matches(&line.value) {
            return None;
        }
        let mut evidence = vec![line.evidence()];
        evidence.extend(option.source.evidence());
        Some(Proposal::manual(finding(
            Accessibility::Overrides, Severity::Warning, Session::Sway,
            format!("regolith-inputd replaces this {} line with {}. Change the aid in Settings or remove the line.",
                option.word, option.argument),
            evidence,
        )))
    }).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mapped(specs: &[OptionSpec], values: &[(&str, Value)]) -> Vec<Mapped> {
        mapping(specs, |name, default| Effective {
            schema: KEYBOARD,
            name,
            resolved: None,
            default: values
                .iter()
                .find(|(key, _)| *key == name)
                .map_or(default, |(_, value)| value.clone()),
        })
    }

    #[test]
    fn mapping_preserves_command_order_and_clamps_mouse_values() {
        let sticky = mapped(AIDS[0].options, &[("stickykeys-enable", Value::Bool(true))]);
        assert_eq!(
            sticky
                .iter()
                .map(|opt| (opt.word, opt.argument))
                .collect::<Vec<_>>(),
            [
                ("sticky_keys_two_key_off", Argument::Word("disabled")),
                ("sticky_keys", Argument::Word("enabled"))
            ]
        );
        let mouse = mapped(
            AIDS[3].options,
            &[
                ("mousekeys-enable", Value::Bool(true)),
                ("mousekeys-max-speed", Value::Int32(-7)),
                ("mousekeys-accel-time", Value::Int32(-8)),
            ],
        );
        assert_eq!(
            mouse
                .iter()
                .map(|opt| (opt.word, opt.argument))
                .collect::<Vec<_>>(),
            [
                ("mouse_keys_max_speed", Argument::Integer(1)),
                ("mouse_keys_accel_time", Argument::Integer(0)),
                ("mouse_keys_init_delay", Argument::Integer(300)),
                ("mouse_keys", Argument::Word("enabled")),
            ]
        );
    }

    #[test]
    fn zero_delay_is_inert_but_still_compares_as_zero() {
        for (aid, delay, value) in [
            (&AIDS[1], "slowkeys-delay", -5),
            (&AIDS[2], "bouncekeys-delay", 0),
        ] {
            let options = mapped(aid.options, &[(delay, Value::Int32(value))]);
            let primary = primary_option(aid, &options).unwrap();
            assert_eq!(primary, Argument::Integer(0));
            assert!(!primary.enables("0"));
            assert!(primary.matches("00"));
            assert!(!primary.matches("300"));
        }
    }

    #[test]
    fn integer_values_are_numeric_and_switch_words_are_exact() {
        let delay = Argument::Integer(300);
        assert!(delay.matches("0300"));
        assert!(!delay.matches("300ms"));
        assert!(!delay.matches("299"));
        assert!(Argument::Word("enabled").matches("enabled"));
        assert!(!Argument::Word("enabled").matches("Enabled"));
    }

    #[test]
    fn option_specs_preserve_fallbacks_and_minimums_when_mapping() {
        let specs = [
            OptionSpec::flag("mouse_keys", "mousekeys-enable"),
            OptionSpec::integer("mouse_keys_max_speed", "mousekeys-max-speed", 10, 1),
        ];
        for (speed, expected) in [
            (Value::String("fast".into()), 10),
            (Value::Int32(-4), 1),
            (Value::Int32(6), 6),
        ] {
            let options = mapped(
                &specs,
                &[
                    ("mousekeys-enable", Value::Bool(true)),
                    ("mousekeys-max-speed", speed),
                ],
            );
            assert_eq!(options[0].word, "mouse_keys");
            assert_eq!(options[0].argument, Argument::Word("enabled"));
            assert_eq!(options[1].word, "mouse_keys_max_speed");
            assert_eq!(options[1].argument, Argument::Integer(expected));
        }
    }
}
