//! PWR-006: what logind does with the lid where no session daemon holds
//! it: the i3 session always, the sway session while regolith-powerd does
//! not run (with it, PWR-001 judges the lid).

use doctor_core::fix::Proposal;
use doctor_core::{CheckError, Evidence, FixClass, Session, Severity};

use super::logind::{self, Assignment, LID, LID_AC, LID_DOCKED, sleeps};
use super::{Facts, LogindLid, Sway, finding, gsd_power};

fn lid_finding(
    session: Session,
    kind: &str,
    severity: Severity,
    assignment: &Assignment,
    message: String,
    fix: &str,
) -> Proposal {
    Proposal::manual(finding(
        LogindLid::ID,
        severity,
        session,
        kind,
        message,
        vec![Evidence::file(&assignment.path).at_line(assignment.line)],
        FixClass::ReportOnly,
        fix,
    ))
}

/// PWR-006.
pub(super) fn pwr006(facts: &Facts) -> Result<Vec<Proposal>, CheckError> {
    let lid = logind::read(&facts.fs)?;
    let mut out = Vec::new();
    for judged in &facts.judged {
        let session = judged.info.session;
        // Whether a daemon of the session holds logind's lid inhibitor
        // while docked (gsd-power holds it while an external monitor is
        // connected).
        let docked_inhibitor = match session {
            Session::I3 => gsd_power(facts, &judged.info)?.is_ok(),
            Session::Sway => {
                if Sway::read(facts)?.daemon() {
                    continue;
                }
                false
            }
            Session::Gnome => continue,
        };
        if let (action, Some(assignment)) = lid.action(LID) {
            if !sleeps(&action) {
                out.push(lid_finding(
                    session,
                    "lid-no-sleep",
                    Severity::Warning,
                    assignment,
                    format!(
                        "logind decides what closing the lid does in the {session} session, and {LID}={action} does not put the machine to sleep"
                    ),
                    "Set HandleLidSwitch to suspend (or remove the assignment) if closing the lid should suspend the machine.",
                ));
            }
        }
        if let (action, Some(assignment)) = lid.action(LID_AC) {
            if !sleeps(&action) {
                out.push(lid_finding(
                    session,
                    "lid-no-sleep-ac",
                    Severity::Info,
                    assignment,
                    format!(
                        "On external power, closing the lid in the {session} session does not sleep: {LID_AC}={action}"
                    ),
                    "Nothing to change if the machine should stay awake on external power with the lid closed.",
                ));
            }
        }
        if let (action, Some(assignment)) = lid.action(LID_DOCKED) {
            if sleeps(&action) && !docked_inhibitor {
                out.push(lid_finding(
                    session,
                    "lid-docked-sleeps",
                    Severity::Warning,
                    assignment,
                    format!(
                        "{LID_DOCKED}={action} suspends a docked machine, or one with a second display, when its lid is closed in the {session} session, and no daemon of the session holds the lid while an external monitor is connected"
                    ),
                    "Set HandleLidSwitchDocked to ignore if the machine should keep running with its lid closed on an external monitor.",
                ));
            }
        }
    }
    Ok(out)
}
