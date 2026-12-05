//! COMP-004: the compositor is not running, or restarts in a loop.

use doctor_core::fix::{Proposal, Repair, SessionAction};
use doctor_core::probe::view::{self, Unit};
use doctor_core::probe::{COMPOSITOR_UNIT, JOURNAL, SYSTEMD_UNITS};
use doctor_core::{CheckError, Severity};

use super::{CompositorUnit, Live, probe};

/// Regolith's picom compositor package.
const PACKAGE: &str = "regolith-compositor-picom-glx";

/// The journal priority of warnings (4) and worse.
const WARNING_PRIORITY: i64 = 4;

/// The unit's state for the evidence.
fn describe(unit: &Unit) -> String {
    let text = |v: &Option<String>| v.clone().unwrap_or_else(|| "unknown".to_owned());
    let mut note = format!(
        "{}: {} ({})",
        unit.unit,
        text(&unit.active_state),
        text(&unit.sub_state)
    );
    if let Some(result) = &unit.result {
        note.push_str(&format!(", result {result}"));
    }
    if let Some(restarts) = unit.n_restarts {
        note.push_str(&format!(", restarted {restarts} times"));
    }
    note
}

pub(crate) fn unit(live: &Live<'_>) -> Result<Vec<Proposal>, CheckError> {
    let packages = doctor_core::installed::read_database(&live.cx.fs)?.unwrap_or_default();
    if !packages
        .iter()
        .any(|p| p.name == PACKAGE && p.is_installed())
    {
        return Ok(Vec::new());
    }
    let Some(units) = view::units(live.probes) else {
        return Ok(Vec::new());
    };
    let Some(unit) = units.iter().find(|u| u.unit == COMPOSITOR_UNIT) else {
        return Ok(Vec::new());
    };
    let state = unit.active_state.as_deref();
    let (severity, message) = match state {
        Some("failed") => match unit.result.as_deref() {
            Some("start-limit-hit") => (
                Severity::Error,
                format!(
                    "the compositor {COMPOSITOR_UNIT} is in a crash loop: it failed with start-limit-hit and is not started again"
                ),
            ),
            result => (
                Severity::Error,
                format!(
                    "the compositor {COMPOSITOR_UNIT} failed (result: {}), so windows are not composited",
                    result.unwrap_or("unknown")
                ),
            ),
        },
        Some("activating") if unit.sub_state.as_deref() == Some("auto-restart") => (
            Severity::Warning,
            format!("the compositor {COMPOSITOR_UNIT} crashed and waits to be restarted"),
        ),
        Some("active") if unit.n_restarts.is_some_and(|n| n >= 1) => (
            Severity::Warning,
            format!(
                "the compositor {COMPOSITOR_UNIT} runs but was restarted {} times in this session",
                unit.n_restarts.unwrap_or_default()
            ),
        ),
        Some("inactive") => (
            Severity::Warning,
            format!("the compositor {COMPOSITOR_UNIT} is not running while the session runs"),
        ),
        _ => return Ok(Vec::new()),
    };
    let mut finding = live
        .finding(CompositorUnit::ID, severity, message)
        .with_evidence(probe(SYSTEMD_UNITS, describe(unit)));
    let logged = view::journal(live.probes).and_then(|entries| {
        entries
            .into_iter()
            .rev()
            .find(|e| {
                e.unit.as_deref() == Some(COMPOSITOR_UNIT)
                    && e.priority.is_some_and(|p| p <= WARNING_PRIORITY)
            })
            .and_then(|e| e.message)
    });
    if let Some(message) = logged {
        finding = finding.with_evidence(probe(JOURNAL, message));
    }
    Ok(vec![Proposal {
        finding: finding.with_fix(
            CompositorUnit::FIX_CLASS,
            format!("Restart {COMPOSITOR_UNIT}; the doctor does it in the running session."),
        ),
        repair: Repair::Action(SessionAction::restart_unit(
            live.session,
            live.socket(),
            COMPOSITOR_UNIT,
        )),
    }])
}
