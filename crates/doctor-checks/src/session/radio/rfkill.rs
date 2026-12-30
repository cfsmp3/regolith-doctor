//! The GNOME rfkill unit path and competing manual starts.

use std::cmp::Ordering;

use doctor_core::fix::{Edit, FileEdit, Proposal, Repair};
use doctor_core::session::{Inputs, SessionModel, join};
use doctor_core::wm::Config;
use doctor_core::{CheckError, Evidence, FileKind, Finding, FixClass, Severity};

use crate::power::units::{PACKAGE_DIR, Unit, links_to_null};
use crate::session::services::units::Resolver;
use crate::session::{SessionRfkill, World};

use super::{finding, launch_sources, switches, version_order, wm};

const PROGRAM: &str = "gsd-rfkill";
const BINARY: &str = "/usr/libexec/gsd-rfkill";
const SERVICE: &str = "org.gnome.SettingsDaemon.Rfkill.service";
const TARGET: &str = "org.gnome.SettingsDaemon.Rfkill.target";
const DESKTOP: &str = "/etc/xdg/autostart/org.gnome.SettingsDaemon.Rfkill.desktop";

pub(super) enum Problem {
    Masked(&'static str, String),
    Missing,
    Unwanted(Vec<Evidence>),
    Duplicate(Vec<Evidence>),
}

pub(super) fn problem(
    inputs: &Inputs,
    units: &Resolver<'_>,
    model: &SessionModel,
    config: &Config,
) -> Result<Option<Problem>, CheckError> {
    let service = units.find(SERVICE)?;
    let target = units.find(TARGET)?;
    for (name, unit) in [(SERVICE, &service), (TARGET, &target)] {
        if let Unit::Masked(path) = unit {
            return Ok(Some(Problem::Masked(name, path.clone())));
        }
    }
    if inputs.fs.kind(BINARY)? != FileKind::File {
        return Ok(Some(Problem::Missing));
    }
    if let Err(evidence) = units.effective_start(model.spec, TARGET)? {
        return Ok(Some(Problem::Unwanted(evidence)));
    }
    if target == Unit::Absent || service == Unit::Absent {
        let absent = if target == Unit::Absent {
            TARGET
        } else {
            SERVICE
        };
        return Ok(Some(Problem::Unwanted(vec![
            Evidence::file(join(PACKAGE_DIR, absent))
                .with_note("The dependency cannot be pulled in because its unit is absent"),
        ])));
    }
    if !units.wants_directly(TARGET, SERVICE)? {
        let (path, _) = units.effective_list(TARGET, "Wants")?;
        return Ok(Some(Problem::Unwanted(vec![
            Evidence::file(path).with_note(format!("{TARGET} does not pull in {SERVICE}")),
        ])));
    }

    let mut launches = launch_sources(inputs, model, config, PROGRAM, Some(DESKTOP))?;
    if launches.is_empty() {
        return Ok(None);
    }
    if let Unit::Real { path, .. } = service {
        launches.push(Evidence::file(path).with_note("GNOME rfkill service"));
    }
    Ok(Some(Problem::Duplicate(launches)))
}

fn duplicate_consequence(inputs: &Inputs) -> &'static str {
    let package = "gnome-settings-daemon";
    match version_order(inputs, package, "48") {
        Some(Ordering::Equal | Ordering::Greater) => {
            "With gnome-settings-daemon 48 or newer the second copy quits. The remaining copy can be outside the unit's supervision, or the manual launch can fail."
        }
        Some(Ordering::Less)
            if version_order(inputs, package, "46") != Some(Ordering::Less)
                && version_order(inputs, package, "47") == Some(Ordering::Less) =>
        {
            "On gnome-settings-daemon 46 the second copy never gets the name. When the unit starts second it can fail and restart on a 90-second cycle while the manual copy runs unsupervised."
        }
        _ => {
            "On gnome-settings-daemon 46 the unit can fail and restart every 90 seconds if it starts second. With version 48 or newer the second copy quits. The unit can fail or leave the manual copy unsupervised."
        }
    }
}

fn proposal(
    inputs: &Inputs,
    model: &SessionModel,
    problem: Problem,
) -> Result<Proposal, CheckError> {
    let session = model.spec.session;
    let (kind, detail, evidence, advice) = match &problem {
        Problem::Masked(unit, path) => (
            "masked",
            format!("{unit} is masked."),
            vec![Evidence::file(path)],
            format!("Ask the administrator to review the mask on {unit}."),
        ),
        Problem::Missing => (
            "missing",
            format!("{BINARY} is missing."),
            vec![Evidence::file(BINARY)],
            "Install the gnome-settings-daemon package for this session.".to_owned(),
        ),
        Problem::Unwanted(evidence) => (
            "not-wanted",
            format!(
                "the effective session dependencies do not start the service through {TARGET}."
            ),
            evidence.clone(),
            format!("Review the target and its drop-ins so the session starts {TARGET}."),
        ),
        Problem::Duplicate(evidence) => (
            "started-twice",
            format!(
                "the session unit and a separate launch both start {PROGRAM}. They compete for one session bus name. {}",
                duplicate_consequence(inputs),
            ),
            evidence.clone(),
            "Remove the extra launch and allow the session unit to own the service.".to_owned(),
        ),
    };
    let mut evidence = evidence;
    if kind == "not-wanted" {
        evidence.push(Evidence::file(join(PACKAGE_DIR, TARGET)));
    }
    let consequence = if kind == "started-twice" {
        "GNOME Settings' Airplane Mode toggle, its Bluetooth panel and the radio keys depend on that bus owner. If no copy remains, the panel can show no adapter."
    } else {
        "GNOME Settings' Airplane Mode toggle and the radio keys lose the session's airplane-mode state, and its Bluetooth panel may claim there is no adapter."
    };
    let finding = finding(
        SessionRfkill::ID,
        Severity::Warning,
        Some(session),
        kind,
        format!("In the {session} session, {detail} {consequence}"),
        evidence,
    );
    if let Problem::Masked(unit, path) = problem {
        if inputs
            .in_home(&format!(".config/systemd/user/{unit}"))
            .as_deref()
            == Some(path.as_str())
            && links_to_null(&inputs.fs, &path)?
        {
            if let Some(target) = inputs.fs.link_target(&path)? {
                return Ok(Proposal {
                    finding: finding
                        .with_fix(FixClass::Guided, format!("Remove the home mask on {unit}.")),
                    repair: Repair::Edits(vec![FileEdit {
                        path,
                        edit: Edit::RemoveLink { target },
                    }]),
                });
            }
        }
    }
    Ok(Proposal::manual(
        finding.with_fix(FixClass::ReportOnly, advice),
    ))
}

pub(in crate::session) fn fixes(world: &World) -> Result<Vec<Proposal>, CheckError> {
    let inputs = &world.inputs;
    if switches(&inputs.fs)?.is_empty() {
        return Ok(Vec::new());
    }
    let units = Resolver::new(&inputs.fs, inputs.home.as_deref());
    let wm = wm(world);
    let mut proposals = Vec::new();
    for model in &world.models {
        let config = wm.config(&inputs.fs, model.spec.session);
        if let Some(problem) = problem(inputs, &units, model, &config)? {
            proposals.push(proposal(inputs, model, problem)?);
        }
    }
    Ok(proposals)
}

pub(in crate::session) fn run(world: &World) -> Result<Vec<Finding>, CheckError> {
    Ok(fixes(world)?
        .into_iter()
        .map(|proposal| proposal.finding)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::fixture::{context, package, regolith};

    #[test]
    fn duplicate_launch_details_follow_gnome_settings_daemon_version() {
        for (version, text) in [
            ("46.0", "46 the second copy never gets the name"),
            ("47.0", "46 the unit can fail and restart"),
            ("48.0", "48 or newer the second copy quits"),
        ] {
            let tree = regolith(&package("gnome-settings-daemon", version));
            let inputs = Inputs::read(&context(&tree)).unwrap();
            assert!(duplicate_consequence(&inputs).contains(text), "{version}");
        }
    }
}
