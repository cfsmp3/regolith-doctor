//! BAR-004: the system tray is drawn on no output.

use doctor_core::fix::{Edit, FileEdit, Proposal, Repair};
use doctor_core::probe::view::{self, Bar, Output};
use doctor_core::probe::{WM_BARS, WM_OUTPUTS};
use doctor_core::{CheckError, Session, Severity};

use super::xres::{is_preprocessor, literals};
use super::{Live, TrayOutput, probe};

/// The resource Regolith's bar takes its tray output from.
const RESOURCE: &str = "wm.bar.trayoutput";

/// Where a bar draws its tray.
#[derive(Debug, PartialEq, Eq)]
enum Tray {
    /// On at least one output.
    Shown,
    /// Nowhere, as configured (`none`).
    Off,
    /// Nowhere: no entry selects an output.
    Lost,
}

/// i3bar's rule: an empty list draws on the first active output; `none`
/// first draws nowhere; otherwise each entry in turn selects the first
/// active output of its name (any letter case), `primary` the primary
/// output.
fn i3_tray(bar: &Bar, outputs: &[Output]) -> Tray {
    let active: Vec<&Output> = outputs.iter().filter(|o| o.active).collect();
    let Some(first) = bar.tray_outputs.first() else {
        return Tray::Shown;
    };
    if first.eq_ignore_ascii_case("none") {
        return Tray::Off;
    }
    let selects = |entry: &String| {
        active.iter().any(|o| {
            o.name.eq_ignore_ascii_case(entry)
                || (entry.eq_ignore_ascii_case("primary") && o.primary)
        })
    };
    if bar.tray_outputs.iter().any(selects) {
        Tray::Shown
    } else {
        Tray::Lost
    }
}

/// swaybar's rule: no list (shown as `*`) draws on every output; `none`
/// alone draws nowhere; otherwise an entry selects the active output whose
/// name or identifier it equals byte for byte.
fn sway_tray(bar: &Bar, outputs: &[Output]) -> Tray {
    match bar.tray_outputs.as_slice() {
        [all] if all == "*" => return Tray::Shown,
        [none] if none == "none" => return Tray::Off,
        _ => {}
    }
    let selects = |entry: &String| {
        outputs
            .iter()
            .filter(|o| o.active)
            .any(|o| &o.name == entry || o.identifier().as_deref() == Some(entry.as_str()))
    };
    if bar.tray_outputs.iter().any(selects) {
        Tray::Shown
    } else {
        Tray::Lost
    }
}

/// The active outputs for the evidence.
fn active_note(outputs: &[Output]) -> String {
    let active: Vec<String> = outputs
        .iter()
        .filter(|o| o.active)
        .map(|o| {
            if o.primary {
                format!("{} (primary)", o.name)
            } else {
                o.name.clone()
            }
        })
        .collect();
    if active.is_empty() {
        "active outputs: none".to_owned()
    } else {
        format!("active outputs: {}", active.join(", "))
    }
}

pub(crate) fn tray(live: &Live<'_>) -> Result<Vec<Proposal>, CheckError> {
    let Some(bars) = view::bars(live.probes, live.session) else {
        return Ok(Vec::new());
    };
    let Some(outputs) = view::outputs(live.probes, live.session) else {
        return Ok(Vec::new());
    };
    let mut proposals = Vec::new();
    for bar in &bars {
        let tray = match live.session {
            Session::Sway => sway_tray(bar, &outputs),
            _ => i3_tray(bar, &outputs),
        };
        let list = format!("[{}]", bar.tray_outputs.join(", "));
        let (severity, message) = match tray {
            Tray::Shown => continue,
            Tray::Off => (
                Severity::Info,
                format!("bar {} draws no tray: its tray output is none", bar.id),
            ),
            Tray::Lost => (
                Severity::Warning,
                format!(
                    "bar {} draws its tray on {list}, which selects no active output, so tray icons are not shown",
                    bar.id
                ),
            ),
        };
        let finding = live
            .finding(TrayOutput::ID, severity, message)
            .with_evidence(probe(
                WM_BARS,
                format!("bar {}: tray_outputs {list}", bar.id),
            ))
            .with_evidence(probe(WM_OUTPUTS, active_note(&outputs)));
        let proposal = if tray == Tray::Lost {
            fix(live, finding, &outputs)?
        } else {
            Proposal::manual(finding.with_fix(
                TrayOutput::FIX_CLASS,
                format!(
                    "Set {RESOURCE} to an output name in the Xresources file if you want the tray."
                ),
            ))
        };
        proposals.push(proposal);
    }
    Ok(proposals)
}

/// The guided fix: `wm.bar.trayoutput` set to the first active output in
/// the user's Xresources file.
fn fix(
    live: &Live<'_>,
    finding: doctor_core::Finding,
    outputs: &[Output],
) -> Result<Proposal, CheckError> {
    let first = outputs.iter().find(|o| o.active).map(|o| o.name.clone());
    let (Some(path), Some(name)) = (live.xresources(), first) else {
        return Ok(Proposal::manual(finding.with_fix(
            TrayOutput::FIX_CLASS,
            format!("Set {RESOURCE} to the name of an active output in ~/.config/regolith3/Xresources, then run `regolith-look refresh` and reload the window manager."),
        )));
    };
    let line = format!("{RESOURCE}: {name}");
    let text = live.cx.fs.read_to_string(&path)?;
    let summary = format!(
        "Set {RESOURCE} to {name} in {path}; the change takes effect after `regolith-look refresh` and a window manager reload."
    );
    let edit = match &text {
        Some(text) if text.lines().any(is_preprocessor) => {
            return Ok(Proposal::manual(finding.with_fix(
                TrayOutput::FIX_CLASS,
                format!("{summary} The file has preprocessor lines, so the doctor leaves the change to you."),
            )));
        }
        Some(text) => match literals(text).into_iter().rfind(|l| l.name == RESOURCE) {
            Some(literal) => Edit::Splice {
                expect: text.as_bytes()[literal.span.clone()].to_vec(),
                range: literal.span,
                with: line.into_bytes(),
            },
            None => Edit::Append {
                line: format!("{line}\n").into_bytes(),
            },
        },
        None => Edit::Append {
            line: format!("{line}\n").into_bytes(),
        },
    };
    Ok(Proposal {
        finding: finding.with_fix(TrayOutput::FIX_CLASS, summary),
        repair: Repair::Edits(vec![FileEdit { path, edit }]),
    })
}
