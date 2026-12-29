//! Reasons the physical keyboard-light keys cannot control an offered light.

use doctor_core::fix::{Command, Proposal, Repair};
use doctor_core::gsettings::Origin;
use doctor_core::gvariant::Value;
use doctor_core::installed::PackageSystem;
use doctor_core::wm::{self, Binding, Config};
use doctor_core::{CheckError, Evidence, FileKind, Session, Severity};

use super::super::brightness::commands::{binding_execs, invocations};
use super::super::{DPKG_STATUS, Facts, Judged, KeyboardLightKeys, SESSIONS, setting_evidence};
use super::service::{MEDIA, POWER};
use super::writers::{Effects, Writers};
use super::{Backlights, UPOWER_MASK, effective_bindings, keyboard_name, report};

const MEDIA_SCHEMA: &str = "org.gnome.settings-daemon.plugins.media-keys";
const TOGGLE: &str = "regolith-quick-toggle";
const TOGGLE_BINARY: &str = "/usr/bin/regolith-quick-toggle";
const TOGGLES: &str = "regolith-wm-quick-toggles";
const SHIPPED: &str = "/usr/share/regolith/sway/config.d/66_keyboard_backlight";

const KEYS: [(&str, &str); 3] = [
    ("XF86KbdBrightnessUp", "keyboard-brightness-up"),
    ("XF86KbdBrightnessDown", "keyboard-brightness-down"),
    ("XF86KbdLightOnOff", "keyboard-brightness-toggle"),
];
const KEY_NAMES: &str = "XF86KbdBrightnessUp, XF86KbdBrightnessDown and XF86KbdLightOnOff";

fn warning(
    session: Session,
    kind: &str,
    message: String,
    evidence: Vec<Evidence>,
    advice: &str,
    repair: Repair,
) -> Proposal {
    report(
        KeyboardLightKeys::ID,
        Severity::Warning,
        Some(session),
        kind,
        message,
        evidence,
        advice,
        repair,
    )
}

fn no_upower(facts: &Facts, lights: &Backlights) -> Vec<Proposal> {
    let affected: Vec<_> = lights
        .leds
        .iter()
        .filter(|led| keyboard_name(&led.name) && lights.upower.generation.offers(&led.name))
        .collect();
    if affected.is_empty() {
        return Vec::new();
    }
    let (reason, source) = if lights.upower.masked {
        ("upower.service is masked", UPOWER_MASK)
    } else {
        let source = match facts.inputs.system {
            PackageSystem::Dpkg => DPKG_STATUS,
            PackageSystem::Rpm => "/usr/lib/sysimage/rpm/rpmdb.sqlite",
        };
        ("the upower package is missing", source)
    };
    facts
        .judged
        .iter()
        .filter(|judged| SESSIONS.contains(&judged.info.session))
        .map(|judged| {
            let session = judged.info.session;
            warning(
                session,
                "no-upower",
                format!("{session} has no usable UPower for {KEY_NAMES}: {reason}"),
                lights.evidence([Evidence::file(source).with_note(reason)], &affected),
                "Ask the administrator to install UPower or remove the system service mask.",
                Repair::None,
            )
        })
        .collect()
}

fn i3_handlers(
    facts: &Facts,
    judged: &Judged,
    lights: &Backlights,
    out: &mut Vec<Proposal>,
) -> Result<(), CheckError> {
    let offered = lights.offered();
    for plugin in [MEDIA, POWER] {
        if let Some(problem) = plugin.block(facts)? {
            let (advice, repair) = if let Some(unit) = problem.home_unit {
                (
                    "Unmask the GNOME Settings Daemon user unit.",
                    Repair::Command(Command {
                        command: format!("systemctl --user unmask {unit}"),
                        undo: Some(format!("systemctl --user mask {unit}")),
                    }),
                )
            } else {
                (
                    "Ask the administrator to restore the plugin or remove its system mask.",
                    Repair::None,
                )
            };
            out.push(warning(
                Session::I3,
                "no-handler",
                format!(
                    "{} is unavailable in i3, so {KEY_NAMES} cannot use its keyboard-light handler",
                    wm::base_name(plugin.binary)
                ),
                lights.evidence([problem.evidence], &offered),
                advice,
                repair,
            ));
        }
    }
    for (key, setting) in KEYS {
        let static_key = format!("{setting}-static");
        let Some(value) = facts.setting(&judged.info, MEDIA_SCHEMA, &static_key) else {
            continue;
        };
        if matches!(&value.origin, Origin::User { .. })
            && matches!(&value.value, Value::Array(_, values) if values.is_empty())
            && facts
                .setting(&judged.info, MEDIA_SCHEMA, setting)
                .is_some_and(|resolved| {
                    matches!(&resolved.value, Value::Array(_, values) if values.iter().all(|value|
                    matches!(value, Value::String(text) if text.is_empty())))
                })
        {
            out.push(warning(
                Session::I3,
                "key-off",
                format!("{key} is disabled in i3 by {static_key}"),
                lights.evidence(
                    [setting_evidence(&value, MEDIA_SCHEMA, &static_key)],
                    &offered,
                ),
                "Restore the key's static shortcut or set its regular shortcut in Settings.",
                Repair::None,
            ));
        }
    }
    Ok(())
}

fn is_key(binding: &Binding, key: &str) -> bool {
    binding.mode == "default"
        && binding.modifiers.is_empty()
        && binding.key.eq_ignore_ascii_case(key)
}

fn binding_evidence(binding: &Binding) -> Evidence {
    Evidence::file(&binding.origin.path).at_line(binding.origin.line)
}

fn replaced_partial(config: &Config) -> Option<&str> {
    let replaces = |paths: &[String]| paths.iter().any(|path| path == SHIPPED);
    config
        .files
        .iter()
        .find(|file| replaces(&file.replaces))
        .map(|file| file.path.as_str())
        .or_else(|| {
            config
                .switch_offs
                .iter()
                .find(|entry| replaces(&entry.replaces))
                .map(|entry| entry.path.as_str())
        })
}

fn sway_binding(
    facts: &Facts,
    lights: &Backlights,
    config: &Config,
    key: &str,
    binding: Option<&Binding>,
    effects: &Effects<'_>,
) -> Result<Option<Proposal>, CheckError> {
    let installed = facts.inputs.is_installed(TOGGLES);
    let mut toggle = false;
    let mut keyboard = false;
    if let Some(binding) = binding {
        for step in binding_execs(&binding.command).flat_map(invocations) {
            let [program, args @ ..] = step.words.as_slice() else {
                continue;
            };
            if wm::base_name(program) == TOGGLE {
                toggle = true;
                keyboard |= args.first().is_some_and(|arg| arg == "keyboard-backlight");
            }
        }
        if toggle && !installed && facts.fs.kind(TOGGLE_BINARY)? != FileKind::File {
            return Ok(Some(warning(
                Session::Sway,
                "no-helper",
                format!("{key} in sway calls {TOGGLE}, which is missing"),
                lights.evidence(
                    [binding_evidence(binding), Evidence::file(TOGGLE_BINARY)],
                    &lights.offered(),
                ),
                "Install regolith-wm-quick-toggles or bind the key to an installed helper.",
                Repair::None,
            )));
        }
    }
    if !installed || keyboard || effects.writes_led || effects.sudo {
        return Ok(None);
    }
    let replacement = replaced_partial(config);
    let source = match binding {
        Some(binding)
            if replacement.is_some()
                || config.bindings.iter().any(|stock| {
                    stock.origin.path == SHIPPED
                        && stock.origin != binding.origin
                        && is_key(stock, key)
                }) =>
        {
            Some(binding_evidence(binding))
        }
        None => replacement.map(Evidence::file),
        _ => None,
    };
    Ok(source.map(|source| {
        warning(
            Session::Sway,
            "binding-off",
            format!("{key} in sway no longer invokes {TOGGLE} for the keyboard light"),
            lights.evidence([source], &lights.offered()),
            "Restore the shipped binding or configure another working keyboard-light control.",
            Repair::None,
        )
    }))
}

pub(in crate::power) fn pwr022(facts: &Facts) -> Result<Vec<Proposal>, CheckError> {
    let Some(lights) = Backlights::read(facts)? else {
        return Ok(Vec::new());
    };
    if !lights.upower.usable() {
        return Ok(no_upower(facts, &lights));
    }
    if lights.offered().is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    let world = wm::World::read(&facts.fs, facts.home.as_deref());
    let writers = Writers::read(facts)?;
    let available: Vec<_> = lights.leds.iter().collect();
    for judged in &facts.judged {
        let session = judged.info.session;
        if !SESSIONS.contains(&session) {
            continue;
        }
        if session == Session::I3 {
            i3_handlers(facts, judged, &lights, &mut out)?;
        }
        let config = world.config(&facts.fs, session);
        let bindings: Vec<_> = effective_bindings(&config).collect();
        for (key, _) in KEYS {
            let binding = bindings
                .iter()
                .copied()
                .rfind(|binding| is_key(binding, key));
            let calls = binding
                .iter()
                .flat_map(|binding| binding_execs(&binding.command))
                .flat_map(invocations)
                .collect::<Vec<_>>();
            let effects = writers.inspect(&calls, &available, false)?;
            if let Some(binding) = binding.filter(|_| effects.sudo || !effects.blocked.is_empty()) {
                let reason = if effects.sudo {
                    "its sudo invocation has no terminal"
                } else {
                    "its writer lacks access to the selected LED"
                };
                out.push(warning(
                    session,
                    "no-access",
                    format!("{key} in {session} cannot change the keyboard light because {reason}"),
                    lights.evidence([binding_evidence(binding)], &effects.blocked),
                    "Use a session helper with permission to change this LED.",
                    Repair::None,
                ));
            }
            if session == Session::Sway {
                out.extend(sway_binding(
                    facts, &lights, &config, key, binding, &effects,
                )?);
            }
        }
    }
    Ok(out)
}
