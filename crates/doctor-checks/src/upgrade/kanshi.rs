//! The kanshi configuration after the upgrade: which of its files the
//! target's kanshi refuses.
//!
//! The installed kanshi is read from the status file as DISP-001 reads it
//! (unknown means 1.9); the target's is the newest counted `kanshi` stanza
//! of the lists, by Debian order (older than 1.2.0 is unknown, 1.9). The
//! verdicts are made only with a home, a `kanshi` stanza in the lists,
//! DISP-001's run gate met (a sway session, kanshi or regolith-displayd),
//! a configuration, and none of its files refused by the installed kanshi
//! (DISP-001 reports those). Then the configuration is read once by the
//! target's kanshi, and every file it refuses gets one verdict. A
//! configuration that is exactly the line regolith-displayd writes for the
//! home is read as DISP-001 reads it, and gets none.

use doctor_core::kanshi::KanshiVersion;
use doctor_core::{CheckError, Context};

use super::packages::Lists;
use super::{Evidence, Kind, Verdict};
use crate::desktop::Desktop;
use crate::display::Setup;

/// The `kanshi-refuses` verdicts.
pub(super) fn verdicts(cx: &Context, lists: &Lists) -> Result<Vec<Verdict>, CheckError> {
    let Some(candidate) = lists.offered_version("kanshi") else {
        return Ok(Vec::new());
    };
    let desktop = Desktop::load(cx)?;
    let Some(setup) = Setup::of(&desktop)? else {
        return Ok(Vec::new());
    };
    let fs = &cx.fs;
    match setup.read_installed(fs)? {
        Some(installed) if !installed.refused() => {}
        _ => return Ok(Vec::new()),
    }
    let upstream = KanshiVersion::upstream(&candidate);
    let level = KanshiVersion::from_debian(&candidate).unwrap_or(KanshiVersion::V1_9);
    // The configuration was there for the installed reading.
    let target = setup.read(fs, level, upstream)?.unwrap_or_default();
    let mut out: Vec<Verdict> = Vec::new();
    for refusal in &target.refusals {
        if out
            .iter()
            .any(|v| v.evidence.first().is_some_and(|e| e.path == refusal.path))
        {
            continue;
        }
        let mut verdict = Verdict::new(
            Kind::KanshiRefuses,
            format!(
                "kanshi {upstream} refuses {}: {}",
                refusal.path, refusal.message
            ),
        );
        verdict.package = Some("kanshi".to_owned());
        verdict.installed = setup.installed.recorded.clone();
        verdict.candidate = Some(candidate.clone());
        verdict.evidence = vec![Evidence {
            path: refusal.path.clone(),
            line: refusal.line,
            note: Some(refusal.message.clone()),
        }];
        out.push(verdict);
    }
    Ok(out)
}
