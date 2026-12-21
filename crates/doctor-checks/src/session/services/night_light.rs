//! SES-017: whether sway starts the color plugin Night Light needs.

use doctor_core::fix::Proposal;
use doctor_core::gsettings::{Origin, Settings};
use doctor_core::gvariant::Value;
use doctor_core::installed::PackageSystem;
use doctor_core::session::desktop::KeyFile;
use doctor_core::{
    CheckError, Evidence, Finding, Session, Severity, dpkg, rpmdb, version::Version,
};

use crate::power::units::Unusable;

use super::super::{NightLight, World, at};
use super::units::Resolver;
use super::{findings, masked, start_fix};

const SCHEMA: &str = "org.gnome.settings-daemon.plugins.color";
const KEY: &str = "night-light-enabled";
const DISPLAYD: &str = "regolith-displayd";
const COLOR: &str = "org.gnome.SettingsDaemon.Color";
const TARGET: &str = "org.gnome.SettingsDaemon.Color.target";
const SERVICE: &str = "org.gnome.SettingsDaemon.Color.service";

pub(crate) fn run(world: &World) -> Result<Vec<Finding>, CheckError> {
    Ok(findings(fixes(world)?))
}

pub(crate) fn fixes(world: &World) -> Result<Vec<Proposal>, CheckError> {
    Ok(check(world)?.into_iter().collect())
}

fn check(world: &World) -> Result<Option<Proposal>, CheckError> {
    let Some(model) = world
        .models
        .iter()
        .find(|m| m.spec.session == Session::Sway)
    else {
        return Ok(None);
    };
    let inputs = &world.inputs;
    let fs = &inputs.fs;
    let settings = Settings::load(fs, inputs.home.as_deref())?;
    let Some((schema, key)) = settings.key(SCHEMA, KEY) else {
        return Ok(None);
    };
    let Some(path) = &schema.path else {
        return Ok(None);
    };
    let value = settings.resolve(schema, path, key, &model.desktops);
    if value.value != Value::Bool(true) {
        return Ok(None);
    }
    let layer = match value.origin {
        Origin::User { .. } => "user dconf",
        Origin::Database { .. } => "system dconf",
        Origin::Override { .. } => "vendor override",
        Origin::Default { .. } => "schema default",
    };
    let finding = |message| {
        Finding::new(NightLight::ID, Severity::Warning, message)
            .with_sessions(&[Session::Sway])
            .with_evidence(
                at(value.origin.path(), value.origin.line())
                    .with_note(format!("Night Light is enabled by the {layer}")),
            )
    };

    let version = inputs.installed.get(DISPLAYD);
    if !version.is_some_and(|v| supports_night_light(inputs.system, v)) {
        let line = inputs
            .packages
            .iter()
            .rfind(|package| package.name == DISPLAYD && package.is_installed())
            .map(|package| package.line)
            .filter(|&line| line != 0);
        let db = match inputs.system {
            PackageSystem::Dpkg => dpkg::STATUS,
            PackageSystem::Rpm => {
                rpmdb::locate(fs)?.unwrap_or("/usr/lib/sysimage/rpm/rpmdb.sqlite")
            }
        };
        let reason = version.map_or_else(
            || format!("{DISPLAYD} is missing"),
            |version| format!("{DISPLAYD} {version} does not support Night Light"),
        );
        return Ok(Some(Proposal::manual(
            finding(format!(
                "Night Light is on but {reason}. Install or upgrade {DISPLAYD} to 0.6.0 or later."
            ))
            .with_evidence(at(db, line).with_note(reason)),
        )));
    }

    let units = Resolver::new(fs, inputs.home.as_deref());
    for unit in [TARGET, SERVICE] {
        if let Some(cause) = units.unusable(unit)? {
            let f = finding(format!(
                "Night Light is on but the sway session cannot start {unit}"
            ));
            let proposal = match &cause {
                Unusable::Masked(path) => masked(world, unit, path, f),
                Unusable::NoProgram { unit: path, .. } => {
                    Proposal::manual(f.with_evidence(cause.evidence(unit)).with_evidence(
                        Evidence::file(path).with_note("The unit's program is absent"),
                    ))
                }
                _ => Proposal::manual(f.with_evidence(cause.evidence(unit))),
            };
            return Ok(Some(proposal));
        }
    }
    if units.starts(model.spec, TARGET)? {
        return Ok(None);
    }
    let session_file = model.spec.gnome_session_file;
    let bytes = fs.read(session_file)?.unwrap_or_default();
    let keys = KeyFile::parse_group(&bytes, "GNOME Session");
    if keys
        .list("RequiredComponents")
        .is_some_and(|items| items.iter().any(|item| item.trim() == COLOR))
    {
        return Ok(None);
    }
    let f = finding(format!(
        "Night Light is on but the sway session does not start {TARGET}, so nothing computes the color temperature"
    ))
    .with_evidence(units.missing_start(model.spec, TARGET))
    .with_evidence(Evidence::file(session_file).with_note(format!("RequiredComponents does not name {COLOR}")));
    Ok(Some(start_fix(
        world,
        model.spec,
        TARGET,
        "gsd-color.conf",
        f,
    )))
}

fn supports_night_light(system: PackageSystem, version: &str) -> bool {
    match system {
        PackageSystem::Dpkg => {
            Version::parse(version).is_ok_and(|version| version >= Version::parse("0.6.0").unwrap())
        }
        PackageSystem::Rpm => !rpmdb::evrcmp(version, "0.6.0").is_lt(),
    }
}
