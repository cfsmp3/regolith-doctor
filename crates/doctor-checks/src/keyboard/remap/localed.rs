//! Keyboard options read by localed and the two session startup paths.

use std::collections::BTreeMap;

use doctor_core::fix::Proposal;
use doctor_core::gsettings::Origin;
use doctor_core::installed::PackageSystem;
use doctor_core::resources::{self, Assignment};
use doctor_core::wm::lines::{split_args, strip_quotes};
use doctor_core::{CheckError, Context, Evidence, RootFs, Session, Severity};

use super::{
    I3, Model, OPTIONS, OptionSet, RemapCheck, SESSIONS, checked, gnome_evidence, input_evidence,
    sway_own,
};
use crate::desktop::at;
use crate::wm_view::WmConfig;

const VCONSOLE: &str = "/etc/vconsole.conf";
const INPUTCLASS: &str = "/etc/X11/xorg.conf.d/00-keyboard.conf";

#[derive(Default)]
struct Options {
    set: OptionSet,
    evidence: Option<Evidence>,
}

impl Options {
    fn assignment(assignment: &Assignment) -> Self {
        Self {
            set: OptionSet::split(&assignment.value),
            evidence: Some(at(
                &assignment.path,
                Some(assignment.line),
                &assignment.value,
            )),
        }
    }

    fn gnome(keys: &super::GnomeKeys) -> Self {
        Self {
            set: keys.option_set(),
            evidence: keys
                .options
                .as_ref()
                .map(|value| gnome_evidence(OPTIONS, value)),
        }
    }
}

/// The `InputClass` options of `00-keyboard.conf` and the
/// `vconsole.conf` names they are kept under.
const XORG_OPTIONS: [(&str, &str); 4] = [
    ("XkbLayout", "XKBLAYOUT"),
    ("XkbModel", "XKBMODEL"),
    ("XkbVariant", "XKBVARIANT"),
    ("XkbOptions", "XKBOPTIONS"),
];

fn localed(fs: &RootFs, system: PackageSystem) -> Result<Options, CheckError> {
    let key = "XKBOPTIONS";
    let options = match system {
        PackageSystem::Dpkg => resources::assignments(fs, super::super::LOCALED)?
            .get(key)
            .map(Options::assignment),
        PackageSystem::Rpm => rpm_settings(fs)?.get(key).map(Options::assignment),
    };
    Ok(options.unwrap_or_default())
}

/// localed's X11 keyboard settings on an rpm system, as localed itself
/// picks them: the assignments of `/etc/vconsole.conf` when it assigns
/// any `XKB*` key, otherwise the `XkbLayout`, `XkbModel`, `XkbVariant` and
/// `XkbOptions` options of the `InputClass` sections of
/// `/etc/X11/xorg.conf.d/00-keyboard.conf`, kept under the vconsole.conf
/// names (`XKBLAYOUT`, `XKBMODEL`, `XKBVARIANT`, `XKBOPTIONS`). Only the
/// chosen file is read, and in each the last assignment of a key wins.
pub(crate) fn rpm_settings(fs: &RootFs) -> Result<BTreeMap<String, Assignment>, CheckError> {
    let console = resources::assignments(fs, VCONSOLE)?;
    if console.keys().any(|key| key.starts_with("XKB")) {
        return Ok(console);
    }
    Ok(match fs.read(INPUTCLASS)? {
        Some(bytes) => inputclass(&String::from_utf8_lossy(&bytes)),
        None => BTreeMap::new(),
    })
}

/// Whether `path` is localed's Xorg file, whose option names are written
/// in Xorg's spelling.
pub(crate) fn is_inputclass(path: &str) -> bool {
    path == INPUTCLASS
}

fn inputclass(text: &str) -> BTreeMap<String, Assignment> {
    let mut in_class = false;
    let mut found = BTreeMap::new();
    for (index, line) in text.lines().enumerate() {
        let words = split_args(line.trim_start());
        let starts =
            |local: &str, expected: &str| strip_quotes(local).eq_ignore_ascii_case(expected);
        match words.as_slice() {
            [first, section, ..] if starts(first, "Section") => {
                in_class = starts(section, "InputClass");
            }
            [first, ..] if starts(first, "EndSection") => in_class = false,
            [first, key, value, ..] if in_class && starts(first, "Option") => {
                let Some((_, name)) = XORG_OPTIONS.iter().find(|(option, _)| starts(key, option))
                else {
                    continue;
                };
                found.insert(
                    (*name).to_owned(),
                    Assignment {
                        value: strip_quotes(value).to_owned(),
                        path: INPUTCLASS.to_owned(),
                        line: index as u32 + 1,
                        layer: None,
                    },
                );
            }
            _ => {}
        }
    }
    found
}

fn sway_options(
    keys: &super::GnomeKeys,
    mirrors: bool,
    config: &WmConfig,
    environment: impl FnOnce() -> Result<Option<Assignment>, CheckError>,
) -> Result<Options, CheckError> {
    if mirrors {
        let gnome = Options::gnome(keys);
        if !gnome.set.is_empty() {
            return Ok(gnome);
        }
    }
    if let Some(line) = sway_own(config, "xkb_options") {
        return Ok(Options {
            set: OptionSet::split(&line.value),
            evidence: Some(input_evidence(line)),
        });
    }
    Ok(environment()?
        .as_ref()
        .map(Options::assignment)
        .unwrap_or_default())
}

pub(super) fn evaluate(model: &mut Model, cx: &Context) -> Result<Vec<Proposal>, CheckError> {
    let mut out = Vec::new();
    if model.installed.is_empty() {
        return Ok(out);
    }
    let fs = &cx.fs;
    let flashback = *checked(&model.flashback)?;
    let system = localed(fs, PackageSystem::of(fs)?)?;
    if flashback {
        let keymaps: Vec<Evidence> = model
            .login(cx)?
            .keymaps()
            .map(|path| at(path, None, "X11 login keymap"))
            .collect();
        if !keymaps.is_empty() {
            out.push(RemapCheck::Localed.report(
                Severity::Warning,
                I3,
                "GNOME replaces the keymap loaded from .Xkbmap after login".to_owned(),
                keymaps,
                "Set the keyboard layout and options in GNOME.",
            ));
        }
    }

    if !system.set.is_empty() {
        for &session in &model.installed {
            let keys = model.gnome(session)?;
            let Some(value) = keys
                .options
                .as_ref()
                .filter(|v| matches!(v.origin, Origin::User { .. }))
            else {
                continue;
            };
            let lost = system.set.lost_against(&keys.option_set());
            if !lost.is_empty() {
                let evidence = system
                    .evidence
                    .iter()
                    .cloned()
                    .chain([gnome_evidence(OPTIONS, value)])
                    .collect();
                out.push(RemapCheck::Localed.report(
                    Severity::Info,
                    &model.installed,
                    format!(
                        "GNOME's user value takes precedence over these system options: {}",
                        lost.join(", ")
                    ),
                    evidence,
                    "Review the options in GNOME if the system defaults are still wanted.",
                ));
            }
            break;
        }
    }

    if model.installed == SESSIONS {
        let x11 = if flashback {
            Options::gnome(model.gnome(Session::I3)?)
        } else {
            system
        };
        let sway = sway_options(
            model.gnome(Session::Sway)?,
            *checked(&model.mirrors)?,
            &model.sway,
            || {
                Ok(resources::xkb_environment(fs, model.home.as_deref())?
                    .remove("XKB_DEFAULT_OPTIONS"))
            },
        )?;
        if !x11.set.matches(&sway.set) {
            out.push(RemapCheck::Localed.report(
                Severity::Warning,
                SESSIONS,
                format!(
                    "The sessions use different keyboard options (i3: [{}], sway: [{}])",
                    x11.set.0.join(", "),
                    sway.set.0.join(", ")
                ),
                x11.evidence.into_iter().chain(sway.evidence).collect(),
                "Use the same keyboard options in both sessions if the remaps should match.",
            ));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wm_view::{InputSetting, Place};
    use doctor_core::gsettings::Resolved;
    use doctor_core::gvariant::{Type, Value};
    use doctor_core::testutil::TempTree;

    #[test]
    fn localed_selects_debian_defaults_or_fedora_console_and_xorg() {
        let tree = TempTree::new();
        let fs = RootFs::new(tree.root()).unwrap();
        tree.file("etc/default/keyboard", b"# defaults\nXKBOPTIONS=deb\n");
        tree.file(
            INPUTCLASS,
            concat!(
                "Section \"InputDevice\"\nOption \"XkbOptions\" \"wrong\"\nEndSection\n",
                "Section \"InputClass\"\nOption \"XkbLayout\" \"fr\"\n",
                "Option \"XkbModel\" \"pc105\"\nOption \"XkbVariant\" \"azerty\"\n",
                "Option \"XkbOptions\" \"xorg\"\nOption \"MatchSeat\" \"seat0\"\nEndSection\n",
            ),
        );
        tree.file("etc/vconsole.conf", b"KEYMAP=us\n");
        assert_eq!(localed(&fs, PackageSystem::Dpkg).unwrap().set.0, ["deb"]);
        assert_eq!(localed(&fs, PackageSystem::Rpm).unwrap().set.0, ["xorg"]);
        let settings = rpm_settings(&fs).unwrap();
        assert_eq!(settings.len(), 4);
        assert_eq!(settings["XKBLAYOUT"].value, "fr");
        assert_eq!(settings["XKBMODEL"].value, "pc105");
        assert_eq!(settings["XKBVARIANT"].value, "azerty");
        assert_eq!(settings["XKBOPTIONS"].line, 8);
        tree.file(VCONSOLE, "XKBEXTRA=present\n");
        let settings = rpm_settings(&fs).unwrap();
        assert_eq!(settings.len(), 1);
        assert_eq!(settings["XKBEXTRA"].path, VCONSOLE);
        tree.file("etc/vconsole.conf", b"XKBLAYOUT=us\n");
        assert!(localed(&fs, PackageSystem::Rpm).unwrap().set.is_empty());
        tree.file("etc/vconsole.conf", b"XKBOPTIONS=console\n");
        assert_eq!(localed(&fs, PackageSystem::Rpm).unwrap().set.0, ["console"]);
    }

    #[test]
    fn sway_option_precedence_follows_mirroring_and_input_scope() {
        let mut config = WmConfig::default();
        let input = |id: &str, value: &str| InputSetting {
            place: Place {
                path: "/etc/regolith/sway/option-order.conf".into(),
                line: 1,
                user: false,
            },
            identifier: id.into(),
            key: "xkb_options".into(),
            value: value.into(),
        };
        config.inputs.extend([
            input("*", "wild"),
            input("type:keyboard", "old"),
            input("type:keyboard", "type"),
            input("device", "ignored"),
        ]);
        let keys = super::super::GnomeKeys {
            options: Some(Resolved {
                value: Value::Array(
                    Type::parse("as").unwrap(),
                    vec![Value::String("gnome".into())],
                ),
                origin: Origin::User { path: "/db".into() },
                ignored: Vec::new(),
                locked: false,
            }),
            ..Default::default()
        };
        let env = || {
            Ok(Some(Assignment {
                value: "env".into(),
                path: "/env".into(),
                line: 1,
                layer: None,
            }))
        };
        assert_eq!(
            sway_options(&keys, true, &config, env).unwrap().set.0,
            ["gnome"]
        );
        assert_eq!(
            sway_options(&keys, false, &config, env).unwrap().set.0,
            ["type"]
        );
        config
            .inputs
            .retain(|input| input.identifier != "type:keyboard");
        assert_eq!(
            sway_options(&keys, false, &config, env).unwrap().set.0,
            ["wild"]
        );
        config.inputs.retain(|input| input.identifier != "*");
        assert_eq!(
            sway_options(&keys, false, &config, env).unwrap().set.0,
            ["env"]
        );
    }
}
