//! FLAT-001: a Flatpak application a session starts is not installed
//! where the start looks for it.

use doctor_core::flatpak::{Flatpak, Outcome, Resolution};
use doctor_core::{CheckError, Finding, Severity};

use super::super::{FlatpakStarts, World, at, finding};
use super::{StartLine, kind, model, note, place, start_lines};

/// FLAT-001.
pub(crate) fn run(world: &World) -> Result<Vec<Finding>, CheckError> {
    let Some(flatpak) = model(world)? else {
        return Ok(Vec::new());
    };
    let fs = &world.inputs.fs;
    let mut out = Vec::new();
    for start in start_lines(world, &flatpak)? {
        let resolution = flatpak.resolve(fs, &start.start)?;
        if let Some(found) = report(&flatpak, &start, &resolution) {
            out.push(found);
        }
    }
    Ok(out)
}

/// The installations a resolution searched, for a note.
fn searched(flatpak: &Flatpak, resolution: &Resolution) -> String {
    if resolution.selected.is_empty() {
        return "no installation of that name".to_owned();
    }
    let names: Vec<String> = resolution
        .selected
        .iter()
        .map(|&i| flatpak.installations[i].describe())
        .collect();
    names.join(", ")
}

fn report(flatpak: &Flatpak, start: &StartLine, resolution: &Resolution) -> Option<Finding> {
    let (word, what) = match resolution.outcome {
        Outcome::Deployed(_) => return None,
        Outcome::Missing => ("missing", "no installation holds it".to_owned()),
        Outcome::OtherInstallation(holder) => (
            "other-installation",
            format!(
                "only {} holds it, which the start does not search",
                flatpak.installations[holder].describe()
            ),
        ),
        Outcome::OtherArch => (
            "other-arch",
            format!(
                "the installations it searches do not deploy it for {}",
                resolution.arch
            ),
        ),
        Outcome::OtherBranch => (
            "other-branch",
            format!(
                "the installations it searches do not deploy its branch {} for {}",
                resolution.branch, resolution.arch
            ),
        ),
    };
    let id = &resolution.id;
    let reference = resolution.reference();
    let mut evidence = vec![
        kind(word),
        at(&start.path, start.line)
            .with_note(format!("flatpak start of {id}: {}", start.command.trim())),
        note(format!(
            "resolved {reference} in {}",
            searched(flatpak, resolution)
        )),
    ];
    if let Outcome::OtherInstallation(holder) = resolution.outcome {
        evidence.push(note(format!(
            "{} holds app/{id}",
            flatpak.installations[holder].describe()
        )));
    }
    let mut message = format!(
        "{} starts the Flatpak application {id} ({reference}), but {what}",
        place(&start.path, start.line)
    );
    if resolution.missing_file {
        if let Some(inst) = start.start.export {
            let file = format!("{}{id}", flatpak.installations[inst].exports_bin());
            evidence.push(note(format!("the start file {file} does not exist")));
            message.push_str(&format!("; the start file {file} does not exist"));
        }
    }
    let fix = match resolution.outcome {
        Outcome::Missing => format!(
            "Install {id} with flatpak, or remove the start at {}.",
            place(&start.path, start.line)
        ),
        _ => format!(
            "Change the start at {} to the installation, arch and branch that hold {id}, or install that deployment.",
            place(&start.path, start.line)
        ),
    };
    Some(finding(
        FlatpakStarts::ID,
        Severity::Warning,
        &[start.session],
        message,
        evidence,
        FlatpakStarts::FIX_CLASS,
        fix,
    ))
}
