//! Effective radio key handling in GNOME Flashback and sway.

use std::collections::BTreeMap;

use doctor_core::gsettings::{Origin, Settings};
use doctor_core::session::{Inputs, SessionModel, join, programs};
use doctor_core::wm::{self, Binding, Config, Role, Wm};
use doctor_core::{CheckError, Evidence, FileKind, Finding, Session, Severity};

use crate::pkg::features::{drop_criteria, split_commands, unquote_whole};
use crate::power::units::{PACKAGE_DIR, Unit};
use crate::session::services::units::Resolver;
use crate::session::{RadioKeys, World, at};
use crate::settings::{MEDIA_KEYS, origin_evidence};

use super::{BLUETOOTH_KEY, KEYS, finding, rfkill, switches, wm as window_managers};

const MEDIA_BINARY: &str = "/usr/libexec/gsd-media-keys";
const MEDIA_SERVICE: &str = "org.gnome.SettingsDaemon.MediaKeys.service";
const MEDIA_TARGET: &str = "org.gnome.SettingsDaemon.MediaKeys.target";
const MEDIA_SCHEMA: &str =
    "/usr/share/glib-2.0/schemas/org.gnome.settings-daemon.plugins.media-keys.gschema.xml";
const MEDIA_PACKAGE: &str = "regolith-sway-media-keys";
const MEDIA_PARTIAL: &str = "/usr/share/regolith/sway/config.d/65_media_keybindings";
const HELPER: &str = "regolith-sway-gsd-keys";
const HELPER_PATH: &str = "/usr/bin/regolith-sway-gsd-keys";

#[derive(Default)]
struct Affected {
    keys: Vec<&'static str>,
    evidence: Vec<Evidence>,
}

impl Affected {
    fn add(&mut self, key: &'static str, sources: impl IntoIterator<Item = Evidence>) {
        self.keys.push(key);
        for source in sources {
            if !self.evidence.contains(&source) {
                self.evidence.push(source);
            }
        }
    }

    fn finding(self, session: Session, kind: &str) -> Finding {
        let explanation = if kind == "no-rfkill" {
            "See SES-022. GNOME's airplane-mode state no longer follows these keys, although the kernel can still flip the radios."
        } else {
            "These keys have no effect because gsd-rfkill suppresses the kernel's built-in key handling while it runs."
        };
        finding(
            RadioKeys::ID,
            Severity::Warning,
            Some(session),
            kind,
            format!(
                "Radio keys in the {session} session: {}. {explanation}",
                self.keys.join(", ")
            ),
            self.evidence,
        )
    }
}

pub(in crate::session) fn run(world: &World) -> Result<Vec<Finding>, CheckError> {
    let inputs = &world.inputs;
    let switches = switches(&inputs.fs)?;
    if switches.is_empty() {
        return Ok(Vec::new());
    }
    let key_count = if switches.iter().any(|switch| switch.bluetooth()) {
        KEYS.len()
    } else {
        KEYS.len() - 1
    };
    let keys = &KEYS[..key_count];
    let wm = window_managers(world);
    let units = Resolver::new(&inputs.fs, inputs.home.as_deref());
    let mut findings = Vec::new();
    for model in &world.models {
        let session = model.spec.session;
        let config = wm.config(&inputs.fs, session);
        if rfkill::problem(inputs, &units, model, &config)?.is_some() {
            findings.push(
                Affected {
                    keys: keys.to_vec(),
                    evidence: Vec::new(),
                }
                .finding(session, "no-rfkill"),
            );
            continue;
        }
        let groups = match session {
            Session::I3 => x11(inputs, &units, model, keys)?,
            Session::Sway => sway(inputs, model, &config, keys)?,
            Session::Gnome => continue,
        };
        findings.extend(
            groups
                .into_iter()
                .map(|(kind, affected)| affected.finding(session, kind)),
        );
    }
    Ok(findings)
}

fn x11_problem(
    inputs: &Inputs,
    units: &Resolver<'_>,
    model: &SessionModel,
) -> Result<Vec<Evidence>, CheckError> {
    for name in [MEDIA_SERVICE, MEDIA_TARGET] {
        match units.find(name)? {
            Unit::Masked(path) => {
                return Ok(vec![
                    Evidence::file(path).with_note("Media keys unit is masked"),
                ]);
            }
            Unit::Absent if inputs.fs.kind(MEDIA_BINARY)? == FileKind::File => {
                return Ok(vec![
                    Evidence::file(join(PACKAGE_DIR, name)).with_note("Media keys unit is absent"),
                ]);
            }
            _ => {}
        }
    }
    if inputs.fs.kind(MEDIA_BINARY)? != FileKind::File {
        return Ok(vec![
            Evidence::file(MEDIA_BINARY).with_note("Media keys program is absent"),
        ]);
    }
    if let Err(evidence) = units.effective_start(model.spec, MEDIA_TARGET)? {
        return Ok(evidence);
    }
    if !units.wants_directly(MEDIA_TARGET, MEDIA_SERVICE)? {
        let (path, _) = units.effective_list(MEDIA_TARGET, "Wants")?;
        return Ok(vec![Evidence::file(path).with_note(format!(
            "{MEDIA_TARGET} does not pull in {MEDIA_SERVICE}"
        ))]);
    }
    Ok(Vec::new())
}

fn x11(
    inputs: &Inputs,
    units: &Resolver<'_>,
    model: &SessionModel,
    keys: &[&'static str],
) -> Result<BTreeMap<&'static str, Affected>, CheckError> {
    let problem = x11_problem(inputs, units, model)?;
    if !problem.is_empty() {
        return Ok(BTreeMap::from([(
            "no-handler",
            Affected {
                keys: keys.to_vec(),
                evidence: problem,
            },
        )]));
    }

    let settings = Settings::load(&inputs.fs, inputs.home.as_deref())?;
    let mut off = Affected::default();
    for &key in keys {
        let names = if key == BLUETOOTH_KEY {
            ["rfkill-bluetooth-static", "rfkill-bluetooth"]
        } else {
            ["rfkill-static", "rfkill"]
        };
        let mut sources = Vec::new();
        for name in names {
            let Some((schema, setting)) = settings.key(MEDIA_KEYS, name) else {
                sources.push(
                    Evidence::file(MEDIA_SCHEMA)
                        .with_note(format!("{key}: setting {name} is unavailable")),
                );
                continue;
            };
            let path = schema.path.as_deref().unwrap_or("/");
            let resolved = settings.resolve(schema, path, setting, &model.desktops);
            if resolved
                .value
                .as_strs()
                .is_some_and(|keys| keys.iter().any(|value| value.eq_ignore_ascii_case(key)))
            {
                sources.clear();
                break;
            }
            let origin = match resolved.origin {
                Origin::User { .. } => "user database",
                Origin::Database { .. } => "profile database",
                Origin::Override { .. } => "schema override",
                Origin::Default { .. } => "schema default",
            };
            sources.push(origin_evidence(
                &resolved.origin,
                format!("{key} is absent from {name} ({origin})"),
            ));
        }
        if !sources.is_empty() {
            off.add(key, sources);
        }
    }
    Ok(if off.keys.is_empty() {
        BTreeMap::new()
    } else {
        BTreeMap::from([("key-off", off)])
    })
}

pub(super) fn effective_bindings<'a>(
    config: &'a Config,
    key: &'a str,
) -> impl Iterator<Item = &'a Binding> {
    config
        .bindings
        .iter()
        .enumerate()
        .filter_map(move |(index, binding)| {
            if binding.mode != "default"
                || !binding.modifiers.is_empty()
                || binding.kind.as_str() != "bindsym"
                || !binding.key.eq_ignore_ascii_case(key)
            {
                return None;
            }
            let effective = match config.session {
                Session::I3 => binding.same_as.is_none(),
                Session::Sway => !config.bindings[index + 1..]
                    .iter()
                    .any(|later| later.same_key(binding, Wm::Sway)),
                Session::Gnome => false,
            };
            effective.then_some(binding)
        })
}

pub(super) fn from_user(config: &Config, binding: &Binding) -> bool {
    let file = &config.files[binding.file];
    file.kind == Role::User
        || (file.kind == Role::Root && config.root.as_ref().is_some_and(|root| root.user))
}

fn exec_words(command: &str) -> impl Iterator<Item = Vec<String>> {
    split_commands(command)
        .into_iter()
        .filter_map(|part| {
            let (verb, command) = wm::lines::first_word(drop_criteria(part.trim())?);
            verb.eq_ignore_ascii_case("exec")
                .then_some(unquote_whole(command.trim()))
        })
        .flat_map(|command| {
            wm::xwayland::simple_commands(command)
                .into_iter()
                .map(|words| {
                    words
                        .into_iter()
                        .map(|word| wm::lines::strip_quotes(word).to_owned())
                        .collect::<Vec<_>>()
                })
        })
        .map(|words| wm::without_exec_prefixes(&words).to_vec())
}

pub(super) fn own_command(binding: &Binding) -> Option<&'static str> {
    exec_words(&binding.command).find_map(|words| {
        let (program, arguments) = words.split_first()?;
        let command = arguments
            .iter()
            .find(|argument| !argument.starts_with('-'))
            .map(String::as_str);
        match (wm::base_name(program), command) {
            ("rfkill", _) => Some("rfkill"),
            ("nmcli", Some("radio")) => Some("nmcli radio"),
            ("bluetoothctl", Some("power")) => Some("bluetoothctl power"),
            _ => None,
        }
    })
}

fn binding_origin(binding: &Binding, note: String) -> Evidence {
    at(&binding.origin.path, Some(binding.origin.line)).with_note(note)
}

fn media_replacement(config: &Config) -> Option<&str> {
    let replacement = config
        .files
        .iter()
        .find(|file| file.replaces.iter().any(|path| path == MEDIA_PARTIAL))
        .map(|file| file.path.as_str());
    replacement.or_else(|| {
        config
            .switch_offs
            .iter()
            .find(|partial| partial.replaces.iter().any(|path| path == MEDIA_PARTIAL))
            .map(|partial| partial.path.as_str())
    })
}

fn sway(
    inputs: &Inputs,
    model: &SessionModel,
    config: &Config,
    keys: &[&'static str],
) -> Result<BTreeMap<&'static str, Affected>, CheckError> {
    let search = model.wm_path();
    let replacement = media_replacement(config);
    let mut groups = BTreeMap::<_, Affected>::new();
    for &key in keys {
        let expected = if key == BLUETOOTH_KEY {
            "bluetooth"
        } else {
            "rfkill"
        };
        let bindings: Vec<_> = effective_bindings(config, key).collect();
        if bindings
            .iter()
            .any(|binding| from_user(config, binding) && own_command(binding).is_some())
        {
            continue;
        }
        let mut missing = Vec::new();
        let mut handled = false;
        for binding in &bindings {
            for argv in exec_words(&binding.command) {
                let Some((program, args)) = argv.split_first() else {
                    continue;
                };
                if wm::base_name(program) != HELPER
                    || args.first().map(String::as_str) != Some(expected)
                {
                    continue;
                }
                if programs::resolve(&inputs.fs, program, search.as_deref())?.may_exist() {
                    handled = true;
                } else {
                    missing.push(binding_origin(
                        binding,
                        format!("{key}: {program} has no executable ({HELPER_PATH})"),
                    ));
                }
            }
        }
        if handled {
            continue;
        }
        if !missing.is_empty() && inputs.is_installed(MEDIA_PACKAGE) {
            groups.entry("no-helper").or_default().add(key, missing);
        } else {
            let source = bindings.last().map_or_else(
                || {
                    Evidence::file(replacement.unwrap_or(MEDIA_PARTIAL))
                        .with_note(format!("{key}: no effective binding from {MEDIA_PACKAGE}"))
                },
                |binding| {
                    binding_origin(
                        binding,
                        format!("{key} does not invoke a working {HELPER} {expected} binding"),
                    )
                },
            );
            groups.entry("binding-off").or_default().add(key, [source]);
        }
    }
    Ok(groups)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::fixture::{context, regolith};

    #[test]
    fn radio_bindings_ignore_modes_modifiers_and_keycodes() {
        let tree = regolith("");
        let root = "/etc/regolith/i3/config";
        tree.file(
            root,
            "\
bindsym Mod4+XF86WLAN exec wrong-modifier\n\
bindcode 238 exec wrong-kind\n\
mode \"other\" {\n  bindsym XF86WLAN exec wrong-mode\n}\n\
bindsym xf86wlan exec rfkill toggle wlan\n\
bindsym xf86wlan exec ignored-duplicate\n",
        );
        let world = World::read(&context(&tree)).unwrap();
        let config = window_managers(&world).config_from(&world.inputs.fs, Session::I3, root);
        let bindings: Vec<_> = effective_bindings(&config, "XF86WLAN").collect();
        assert_eq!(bindings.len(), 1, "{bindings:?}");
        assert_eq!(own_command(bindings[0]), Some("rfkill"));
        assert!(!from_user(&config, bindings[0]));
    }

    #[test]
    fn exec_words_find_radio_commands_among_sway_actions() {
        let words: Vec<_> = exec_words(
            r#"[class="Settings"] ExEc --no-startup-id "/usr/bin/nmcli" --terse radio wifi off; nop ignored; exec bluetoothctl --timeout=5 power off"#,
        )
        .collect();
        assert_eq!(
            words[0],
            ["/usr/bin/nmcli", "--terse", "radio", "wifi", "off"]
        );
        assert_eq!(words[1], ["bluetoothctl", "--timeout=5", "power", "off"]);
        assert_eq!(words.len(), 2);
        assert_eq!(exec_words("[bad criteria exec nmcli radio").count(), 0);
    }
}
