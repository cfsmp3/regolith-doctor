//! Whether each session has a mirror running, from its packages, settings and units.

use std::cmp::Ordering;

use doctor_core::fix::{Command, Proposal, Repair};
use doctor_core::gsettings::{Origin, Resolved, SessionInfo, Settings, keyfile};
use doctor_core::gvariant::Value;
use doctor_core::installed::{self, PackageSystem};
use doctor_core::session::join;
use doctor_core::version::Version;
use doctor_core::{CheckError, Evidence, FileKind, FixClass, RootFs, Session, Severity, rpmdb};

use crate::desktop::{Desktop, at, finding};
use crate::power::units;
use crate::settings::{
    FLASHBACK, fix_summary, note, origin_evidence, reset_command, restore_command,
};

use super::MissingMirror;

const INPUTD: &str = "regolith-inputd";
const INPUTD_UNIT: &str = "regolith-init-inputd.service";
const WANTS: &str = "regolith-wayland.target.wants/regolith-init-inputd.service";
const DROPINS: &str = "regolith-wayland.target.d";
const INPUT_SETTINGS: &str = "input-settings";
const DPKG_STATUS: &str = "/var/lib/dpkg/status";
const MIN_INPUTD: &str = "0.5.0";

enum Inputd {
    Absent(&'static str),
    Old,
    Current,
}

fn package(
    fs: &RootFs,
    dpkg_version: impl FnOnce() -> Result<Option<Option<Version>>, CheckError>,
) -> Result<Inputd, CheckError> {
    let old = match PackageSystem::of(fs)? {
        PackageSystem::Dpkg => {
            let Some(version) = dpkg_version()? else {
                return Ok(Inputd::Absent(DPKG_STATUS));
            };
            version.is_some_and(|v| v < Version::parse(MIN_INPUTD).expect("valid minimum"))
        }
        PackageSystem::Rpm => {
            let packages = installed::rpm_packages(fs)?.unwrap_or_default();
            let native = packages
                .iter()
                .find(|p| p.name == "rpm")
                .and_then(|p| p.arch.as_deref());
            let Some(package) = packages
                .iter()
                .filter(|p| {
                    p.name == INPUTD
                        && match (native, p.arch.as_deref()) {
                            (Some(native), Some(arch)) => arch == native || arch == "noarch",
                            _ => true,
                        }
                })
                .max_by(|a, b| rpmdb::evrcmp(&a.evr(), &b.evr()))
            else {
                return Ok(Inputd::Absent(
                    rpmdb::locate(fs)?.unwrap_or(rpmdb::PATHS[0]),
                ));
            };
            !package.version.is_empty()
                && rpmdb::evrcmp(&package.evr(), MIN_INPUTD) == Ordering::Less
        }
    };
    Ok(if old { Inputd::Old } else { Inputd::Current })
}

pub(crate) enum SwayMirror {
    Unavailable(Proposal),
    Old,
    Active,
}

pub(crate) fn sway(desktop: &Desktop<'_>) -> Result<SwayMirror, CheckError> {
    let fs = &desktop.cx.fs;
    let inputd = package(fs, || Ok(inputd_version(&desktop.set()?)))?;
    sway_with(fs, desktop.home(), inputd)
}

pub(crate) fn mirrors_cursor(desktop: &Desktop<'_>) -> Result<bool, CheckError> {
    use doctor_core::session::programs::Resolution;

    if !matches!(sway(desktop)?, SwayMirror::Active) {
        return Ok(false);
    }
    let fs = &desktop.cx.fs;
    let units::Unit::Real { text, .. } = units::find(fs, desktop.home(), INPUTD_UNIT)? else {
        return Ok(false);
    };
    let Some(exec) = units::exec_start(&text) else {
        return Ok(false);
    };
    let Resolution::Found(path) = units::resolve_program(fs, exec.program())? else {
        return Ok(false);
    };
    Ok(crate::settings::cursor::has_marker(
        fs,
        &path,
        b"seat * xcursor_theme ",
    ))
}

fn inputd_version(installed: &installed::InstalledSet<'_>) -> Option<Option<Version>> {
    installed
        .packages()
        .iter()
        .find(|p| !p.foreign && p.name() == INPUTD)
        .map(|p| p.version.clone())
}

fn sway_with(fs: &RootFs, home: Option<&str>, inputd: Inputd) -> Result<SwayMirror, CheckError> {
    if let Inputd::Absent(database) = inputd {
        return Ok(SwayMirror::Unavailable(missing(
            Session::Sway,
            "regolith-inputd is not installed, so sway does not receive the GNOME pointer settings",
            Evidence::file(database)
                .with_note("regolith-inputd is absent from the installed packages"),
            "Install regolith-inputd for the sway session.",
            Repair::None,
        )));
    }
    let dirs = units::dirs(home);
    if let Some(problem) = unit_problem(fs, home, &dirs)? {
        return Ok(SwayMirror::Unavailable(problem));
    }
    if !wanted(fs, &dirs)? {
        let path = format!("/etc/systemd/user/{WANTS}");
        return Ok(SwayMirror::Unavailable(missing(
            Session::Sway,
            "Nothing wants regolith-init-inputd.service in the sway session",
            Evidence::file(&path)
                .with_note("The shipped wants entry is absent and no drop-in wants the unit"),
            &format!("Enable {INPUTD_UNIT} for regolith-wayland.target. Check {path}."),
            Repair::None,
        )));
    }
    Ok(if matches!(inputd, Inputd::Old) {
        SwayMirror::Old
    } else {
        SwayMirror::Active
    })
}

/// Whether sway's mirror can start and includes accelerator mirroring.
pub(crate) fn mirrors_accelerators(
    inputs: &doctor_core::session::Inputs,
) -> Result<bool, CheckError> {
    let installed = installed::InstalledSet::new(&inputs.packages);
    let version = inputd_version(&installed);
    if !crate::settings::grabs::mirrors_shortcuts(version.as_ref().and_then(Option::as_ref)) {
        return Ok(false);
    }
    let inputd = package(&inputs.fs, || Ok(version))?;
    Ok(matches!(
        sway_with(&inputs.fs, inputs.home.as_deref(), inputd)?,
        SwayMirror::Active
    ))
}

fn unit_problem(
    fs: &RootFs,
    home: Option<&str>,
    dirs: &[String],
) -> Result<Option<Proposal>, CheckError> {
    for dir in dirs {
        let path = join(dir, INPUTD_UNIT);
        if !fs.entry_exists(&path)? {
            continue;
        }
        let text = if units::links_to_null(fs, &path)? {
            Some(String::new())
        } else if fs.kind(&path)? == FileKind::File {
            fs.read_to_string(&path)?
        } else {
            None
        };
        if text.as_deref() == Some("") {
            let repair = if home.is_some_and(|h| *dir == join(h, ".config/systemd/user")) {
                Repair::Command(Command {
                    command: format!("systemctl --user unmask {INPUTD_UNIT}"),
                    undo: Some(format!("systemctl --user mask {INPUTD_UNIT}")),
                })
            } else {
                Repair::None
            };
            return Ok(Some(missing(
                Session::Sway,
                "regolith-init-inputd.service is masked, so the sway mirror cannot start",
                Evidence::file(&path).with_note("This user-unit entry masks the inputd service"),
                &format!("Ask the administrator to remove the mask at {path}."),
                repair,
            )));
        }
        let Some(exec) = text.as_deref().and_then(units::exec_start) else {
            return Ok(Some(missing(
                Session::Sway,
                "regolith-init-inputd.service has no usable ExecStart command",
                Evidence::file(&path).with_note("This entry has no usable ExecStart program"),
                &format!("Restore the unit file at {path}."),
                Repair::None,
            )));
        };
        if !units::program_present(fs, exec.program())? {
            return Ok(Some(missing(
                Session::Sway,
                format!(
                    "The ExecStart program {} of {INPUTD_UNIT} is missing",
                    exec.program()
                ),
                at(
                    &path,
                    Some(exec.line),
                    format!("ExecStart names {}", exec.program()),
                ),
                &format!("Restore the program named in {path}:{}.", exec.line),
                Repair::None,
            )));
        }
        return Ok(None);
    }
    let path = join(units::PACKAGE_DIR, INPUTD_UNIT);
    Ok(Some(missing(
        Session::Sway,
        "The packaged regolith-init-inputd.service unit file is missing",
        Evidence::file(&path)
            .with_note("The inputd unit file is absent in every user-unit directory"),
        &format!("Restore the packaged unit at {path}."),
        Repair::None,
    )))
}

fn wanted(fs: &RootFs, dirs: &[String]) -> Result<bool, CheckError> {
    for dir in dirs {
        if fs.entry_exists(join(dir, WANTS))? {
            return Ok(true);
        }
        let dropins = join(dir, DROPINS);
        for name in fs
            .read_dir(&dropins)?
            .into_iter()
            .filter(|name| name.ends_with(".conf"))
        {
            let path = join(&dropins, &name);
            if fs.kind(&path)? == FileKind::File
                && fs
                    .read_to_string(&path)?
                    .is_some_and(|text| dropin_wants(&text))
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn dropin_wants(text: &str) -> bool {
    let mut unit = false;
    let mut continued = String::new();
    for line in text.lines().map(str::trim) {
        if line.starts_with(['#', ';']) {
            continue;
        }
        if let Some(prefix) = line.strip_suffix('\\') {
            continued.push_str(prefix);
            continued.push(' ');
            continue;
        }
        continued.push_str(line);
        let line = std::mem::take(&mut continued);
        if line.starts_with('[') {
            unit = line == "[Unit]";
        }
        if unit {
            if let Some((key, value)) = line.split_once('=') {
                if key.trim() == "Wants"
                    && value
                        .split_ascii_whitespace()
                        .any(|word| word == INPUTD_UNIT)
                {
                    return true;
                }
            }
        }
    }
    false
}

pub(super) fn flashback_setting(settings: &Settings, session: &SessionInfo) -> Option<Resolved> {
    let (schema, key) = settings.key(FLASHBACK, INPUT_SETTINGS)?;
    Some(settings.resolve(schema, schema.path.as_deref()?, key, &session.desktops))
}

pub(super) fn i3(
    fs: &RootFs,
    settings: &Settings,
    session: &SessionInfo,
) -> Result<Vec<Proposal>, CheckError> {
    let mut problems = Vec::new();
    if let Some(resolved) =
        flashback_setting(settings, session).filter(|resolved| resolved.value == Value::Bool(false))
    {
        let layer = match &resolved.origin {
            Origin::User { .. } => "the user's database",
            Origin::Database { .. } => "a system database",
            Origin::Override { .. } => "a vendor override",
            Origin::Default { .. } => "the schema default",
        };
        let lock = if resolved.locked { " (locked)" } else { "" };
        let entry = format!("{}{lock}", note(FLASHBACK, INPUT_SETTINGS, &resolved.value));
        let repair = if matches!(resolved.origin, Origin::User { .. }) {
            let (schema, key) = settings
                .key(FLASHBACK, INPUT_SETTINGS)
                .expect("resolved key");
            let path = schema.path.as_deref().expect("non-relocatable key");
            Repair::Command(Command {
                command: reset_command(schema, path, INPUT_SETTINGS),
                undo: Some(restore_command(settings, schema, path, key)),
            })
        } else {
            Repair::None
        };
        problems.push(missing(
            Session::I3,
            format!("GNOME Flashback input-settings is false in {layer}{lock}"),
            origin_evidence(&resolved.origin, entry),
            &format!(
                "Review the effective input-settings value from {}.",
                resolved.origin.path()
            ),
            repair,
        ));
    }
    if !session.requires("gnome-flashback") {
        let entry = fs
            .read_to_string(session.session_file)?
            .and_then(|text| keyfile::parse(&text))
            .and_then(|mut groups| groups.remove("GNOME Session"))
            .and_then(|mut entries| entries.remove("RequiredComponents"));
        problems.push(missing(
            Session::I3,
            "gnome-flashback is absent from RequiredComponents for the i3 session",
            at(
                session.session_file,
                entry.as_ref().map(|e| e.line),
                "RequiredComponents does not name gnome-flashback",
            ),
            &format!(
                "Restore gnome-flashback to RequiredComponents in {}.",
                session.session_file
            ),
            Repair::None,
        ));
    }
    Ok(problems)
}

fn missing(
    session: Session,
    message: impl Into<String>,
    evidence: Evidence,
    advice: &str,
    repair: Repair,
) -> Proposal {
    let class = if matches!(repair, Repair::Command(_)) {
        FixClass::Guided
    } else {
        FixClass::ReportOnly
    };
    Proposal {
        finding: finding(
            MissingMirror::ID,
            Severity::Warning,
            class,
            &[session],
            message.into(),
            vec![evidence],
            fix_summary(&repair, advice),
        ),
        repair,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wants_is_a_unit_directive_and_names_the_whole_unit() {
        assert!(dropin_wants(
            "[Unit]\nWants=other.service \\\n    regolith-init-inputd.service\n"
        ));
        assert!(!dropin_wants(
            "[Unit]\nWants=not-regolith-init-inputd.service\n"
        ));
        assert!(!dropin_wants(
            "[Service]\nWants=regolith-init-inputd.service\n"
        ));
    }
}
