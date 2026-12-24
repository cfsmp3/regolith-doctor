//! Services a Regolith session needs for settings, secrets and SSH.

pub(super) mod keyring;
pub(super) mod network;
pub(super) mod night_light;
pub(super) mod ssh;

mod pam;
pub(super) mod units;

#[cfg(test)]
mod tests;

use doctor_core::fix::{Edit, FileEdit, Proposal, Repair};
use doctor_core::session::Spec;
use doctor_core::{Evidence, Finding, FixClass};

use super::World;

fn findings(proposals: Vec<Proposal>) -> Vec<Finding> {
    proposals.into_iter().map(|p| p.finding).collect()
}

fn start_fix(world: &World, spec: &Spec, unit: &str, dropin: &str, finding: Finding) -> Proposal {
    let target = units::session_target(spec);
    let Some(path) = world
        .inputs
        .in_home(&format!(".config/systemd/user/{target}.d/{dropin}"))
    else {
        return Proposal::manual(finding.with_fix(
            FixClass::ReportOnly,
            format!("Add a drop-in for {target} with Wants={unit}."),
        ));
    };
    Proposal {
        finding: finding.with_fix(FixClass::Auto, format!("Create {path} with Wants={unit}.")),
        repair: Repair::Edits(vec![FileEdit {
            path,
            edit: Edit::Create {
                bytes: format!("[Unit]\nWants={unit}\n").into_bytes(),
            },
        }]),
    }
}

fn masked(world: &World, unit: &str, path: &str, finding: Finding) -> Proposal {
    let user = world
        .inputs
        .in_home(&format!(".config/systemd/user/{unit}"))
        .as_deref()
        == Some(path);
    let owner = if user { "user" } else { "administrator" };
    let mut finding = finding
        .with_evidence(Evidence::file(path).with_note(format!("{unit} is masked by the {owner}")));
    if user {
        finding = finding.with_fix(
            FixClass::Guided,
            format!("Run `systemctl --user unmask {unit}`."),
        );
    }
    Proposal::manual(finding)
}
