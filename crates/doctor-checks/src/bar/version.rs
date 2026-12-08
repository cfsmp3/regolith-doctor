//! BAR-007: the sway bar's i3status-rs predates 0.40.0 and has no
//! `--doctor`.
//!
//! One warning per binary whose release is known and older than 0.40.0,
//! wherever the release comes from (see [`super::program`]); an upstream
//! build and Regolith's count alike. A binary that resolves to nothing, or
//! whose release is not known, draws nothing.

use std::collections::BTreeSet;

use doctor_core::fix::Proposal;
use doctor_core::i3status_rs::doctor::DOCTOR_SINCE;
use doctor_core::{CheckError, Evidence, FixClass, Session, Severity};

use super::program::status_programs;
use super::{BarVersion, launch_evidence};
use crate::desktop::{Desktop, at, finding};

pub(super) fn evaluate(desktop: &mut Desktop<'_>) -> Result<Vec<Proposal>, CheckError> {
    if !desktop.installed(Session::Sway) {
        return Ok(Vec::new());
    }
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    let allowed = desktop.cx.programs_allowed();
    for program in status_programs(desktop, allowed)? {
        let (Some(path), Some(version)) = (&program.path, program.version) else {
            continue;
        };
        if version.has_doctor() || !seen.insert(path.clone()) {
            continue;
        }
        let origin = program.version_origin();
        let mut binary: Evidence = at(path, None, format!("i3status-rs {version}, from {origin}"));
        binary.package = program.package.clone();
        out.push(Proposal::manual(finding(
            BarVersion::ID,
            Severity::Warning,
            FixClass::Guided,
            &[Session::Sway],
            format!(
                "The sway bar's i3status-rs {path} is version {version} (from {origin}), older than {DOCTOR_SINCE}, so it has no --doctor to check the bar's configuration"
            ),
            vec![binary, launch_evidence(&program)],
            format!(
                "Install i3status-rs {DOCTOR_SINCE} or newer, Regolith's package or an upstream build alike."
            ),
        )));
    }
    Ok(out)
}
