//! Installed keyboard-light interfaces and competing sway endpoints.

use std::collections::BTreeMap;

use doctor_core::fix::{Proposal, Repair};
use doctor_core::gsettings::SessionInfo;
use doctor_core::session::desktop::{exec_program, unescape};
use doctor_core::session::{autostart, dbus};
use doctor_core::wm::{self, Config};
use doctor_core::{CheckError, Evidence, FileKind, FsError, Session, Severity};

use super::super::brightness::commands::{binding_execs, invocations};
use super::super::brightness::marker_evidence;
use super::super::keys::{POWERD_BINARY, has_marker};
use super::super::{Facts, GSD_POWER, GSD_POWER_UNIT, Judged, KeyboardLightService, Sway, units};
use super::{Backlights, effective_bindings, report};

const KEYBOARD_IDLE: &str = "org.regolith.powerd.KeyboardIdle";
const MEDIA_KEYS: &str = "org.gnome.SettingsDaemon.MediaKeys";

pub(super) struct Plugin {
    pub component: &'static str,
    pub binary: &'static str,
    service: &'static str,
    target: &'static str,
}

pub(super) const MEDIA: Plugin = Plugin {
    component: MEDIA_KEYS,
    binary: "/usr/libexec/gsd-media-keys",
    service: "org.gnome.SettingsDaemon.MediaKeys.service",
    target: "org.gnome.SettingsDaemon.MediaKeys.target",
};

pub(super) const POWER: Plugin = Plugin {
    component: GSD_POWER,
    binary: "/usr/libexec/gsd-power",
    service: GSD_POWER_UNIT,
    target: "org.gnome.SettingsDaemon.Power.target",
};

pub(super) struct PluginBlock {
    pub evidence: Evidence,
    pub home_unit: Option<&'static str>,
}

impl Plugin {
    /// A mask on either unit or an absent plugin binary prevents its launch.
    pub fn block(&self, facts: &Facts) -> Result<Option<PluginBlock>, FsError> {
        let home = facts.home.as_deref();
        for unit in [self.service, self.target] {
            if let Some(path) = units::mask(&facts.fs, home, unit)? {
                let home_unit = home
                    .filter(|home| super::super::swayidle::in_home(home, &path))
                    .map(|_| unit);
                return Ok(Some(PluginBlock {
                    home_unit,
                    evidence: Evidence::file(path).with_note(format!("{unit} is masked")),
                }));
            }
        }
        Ok(
            (facts.fs.kind(self.binary)? != FileKind::File).then(|| PluginBlock {
                home_unit: None,
                evidence: Evidence::file(self.binary)
                    .with_note(format!("{} is missing", self.binary)),
            }),
        )
    }

    fn running(&self, facts: &Facts, info: &SessionInfo) -> Result<Result<(), Evidence>, FsError> {
        if !info.requires(self.component) {
            return Ok(Err(Evidence::file(info.session_file).with_note(format!(
                "{} is missing from RequiredComponents",
                self.component
            ))));
        }
        Ok(match self.block(facts)? {
            Some(blocked) => Err(blocked.evidence),
            None => Ok(()),
        })
    }
}

pub(super) fn i3_power(facts: &Facts, judged: &Judged) -> Result<Result<(), Evidence>, FsError> {
    POWER.running(facts, &judged.info)
}

pub(super) fn sway_power(
    facts: &Facts,
    sway: &Sway,
) -> Result<Result<Evidence, Evidence>, FsError> {
    if let Some(problem) = &sway.broken {
        return Ok(Err(problem.clone()));
    }
    let present = facts
        .fs
        .read(POWERD_BINARY)
        .ok()
        .flatten()
        .is_some_and(|bytes| has_marker(&bytes, KEYBOARD_IDLE));
    let evidence = marker_evidence(POWERD_BINARY, KEYBOARD_IDLE, present);
    Ok(if present { Ok(evidence) } else { Err(evidence) })
}

/// The locations and program names of user-supplied contenders for the bus name.
fn collisions(
    facts: &Facts,
    judged: &Judged,
    world: &wm::World,
    config: &Config,
) -> Result<Vec<(String, Evidence)>, FsError> {
    let mut places = BTreeMap::new();
    let mut command = |text: &str, origin: &wm::Origin| {
        if !world.in_home(&origin.path) {
            return;
        }
        for invocation in invocations(text) {
            if let Some(program) = invocation
                .words
                .first()
                .filter(|word| wm::base_name(word) == "gsd-power")
            {
                places.insert((origin.path.clone(), origin.line), program.clone());
            }
        }
    };
    for exec in &config.startup {
        command(&exec.command, &config.origin(exec.file, exec.line));
    }
    for binding in effective_bindings(config) {
        for text in binding_execs(&binding.command) {
            command(text, &binding.origin);
        }
    }
    for item in autostart::evaluate(&facts.inputs, &judged.model)? {
        if !item.started() {
            continue;
        }
        let Some(entry) = item.winner.filter(|entry| world.in_home(&entry.path)) else {
            continue;
        };
        let Some(exec) = entry.keys.get("Exec") else {
            continue;
        };
        if let Some(program) = exec_program(&unescape(&exec.value))
            .filter(|program| wm::base_name(program) == "gsd-power")
        {
            places.insert((entry.path, exec.line), program);
        }
    }
    let mut out: Vec<_> = places
        .into_iter()
        .map(|((path, line), program)| (program, Evidence::file(path).at_line(line)))
        .collect();
    if let Some(dir) = facts.inputs.in_home(".local/share/dbus-1/services") {
        for name in facts.fs.read_dir(&dir)? {
            if !name.ends_with(".service") {
                continue;
            }
            let path = doctor_core::session::join(&dir, &name);
            if let Some(service) =
                dbus::service(&facts.fs, &path)?.filter(|service| service.name == GSD_POWER)
            {
                let program = service
                    .program
                    .or_else(|| service.systemd_service.map(|(unit, _)| unit));
                out.push((
                    program.unwrap_or(service.name),
                    Evidence::file(service.path).at_line(service.line),
                ));
            }
        }
    }
    Ok(out)
}

pub(in crate::power) fn pwr024(facts: &Facts) -> Result<Vec<Proposal>, CheckError> {
    let Some(lights) = Backlights::read(facts)? else {
        return Ok(Vec::new());
    };
    let offered = lights.offered();
    if offered.is_empty() {
        return Ok(Vec::new());
    }
    let id = KeyboardLightService::ID;
    let i3 = facts
        .session(Session::I3)
        .map(|judged| i3_power(facts, judged))
        .transpose()?;
    let sway_session = facts.session(Session::Sway);
    let sway = sway_session
        .map(|_| Sway::read(facts).and_then(|state| sway_power(facts, &state)))
        .transpose()?;
    let mut out = Vec::new();

    for (session, failure, peer_ready) in [
        (
            Session::I3,
            i3.as_ref().and_then(|state| state.as_ref().err()),
            sway.as_ref().is_some_and(Result::is_ok),
        ),
        (
            Session::Sway,
            sway.as_ref().and_then(|state| state.as_ref().err()),
            i3.as_ref().is_some_and(Result::is_ok),
        ),
    ] {
        let Some(failure) = failure else {
            continue;
        };
        let peer = if session == Session::I3 { "sway" } else { "i3" };
        let contrast = if peer_ready {
            "provides the service"
        } else {
            "also has no working service"
        };
        out.push(report(
            id, if peer_ready { Severity::Warning } else { Severity::Info }, Some(session), "no-service",
            format!("{session} has no keyboard Settings slider, idle-dim lowering to idle-brightness, or blank-off. The {peer} session {contrast}"),
            lights.evidence([failure.clone()], &offered),
            "Restore the session's keyboard power service or use a build that provides one.",
            Repair::None,
        ));
    }

    if let (Some(Ok(())), Some(Ok(marker))) = (&i3, &sway) {
        out.push(report(
            id, Severity::Info, Some(Session::Sway), "lid-sleep",
            "sway switches off the keyboard light for a closed lid and during sleep. In i3 the firmware handles those events".into(),
            lights.evidence([marker.clone()], &offered),
            "Check firmware behavior before relying on the i3 session to hold the light off.",
            Repair::None,
        ));
    }
    if let Some(judged) = sway_session {
        let world = wm::World::read(&facts.fs, facts.home.as_deref());
        let config = world.config(&facts.fs, Session::Sway);
        for (program, origin) in collisions(facts, judged, &world, &config)? {
            let path = origin.path.as_deref().unwrap_or_default();
            out.push(report(
                id,
                Severity::Warning,
                Some(Session::Sway),
                "name-taken",
                format!(
                    "{program} from {path} competes for the sway keyboard service name {GSD_POWER}"
                ),
                lights.evidence([origin], &offered),
                "Remove the extra launch or D-Bus service override from the sway session.",
                Repair::None,
            ));
        }
    }
    Ok(out)
}
