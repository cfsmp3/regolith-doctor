//! BAR-004: the system tray is not shown: drawn on no output, on an output
//! the bar is not drawn on, fought over by two X11 bars, or drawn by a bar
//! that is never visible.

use doctor_core::fix::{Edit, FileEdit, Proposal, Repair};
use doctor_core::probe::view::{self, Bar, Output};
use doctor_core::probe::{WM_BARS, WM_OUTPUTS};
use doctor_core::{CheckError, Finding, Session, Severity};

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

/// Whether an i3bar list entry selects an output: its name in any letter
/// case, or `primary` (any letter case) for the primary output.
fn i3_selects(entry: &str, output: &Output) -> bool {
    output.name.eq_ignore_ascii_case(entry)
        || (entry.eq_ignore_ascii_case("primary") && output.primary)
}

/// Whether a swaybar list entry selects an output: its name or its
/// identifier, byte for byte.
fn sway_selects(entry: &str, output: &Output) -> bool {
    output.name == entry || output.identifier().as_deref() == Some(entry)
}

/// The active outputs a bar is drawn on, in the outputs' order: every one
/// when its reply has no outputs list (or an empty one); otherwise those
/// an entry selects. i3bar also takes `nonprimary` for every output that
/// is not primary; swaybar takes `*` for every output.
fn bar_outputs<'o>(session: Session, bar: &Bar, outputs: &'o [Output]) -> Vec<&'o Output> {
    let active = outputs.iter().filter(|o| o.active);
    let list = match &bar.outputs {
        Some(list) if !list.is_empty() => list,
        _ => return active.collect(),
    };
    match session {
        Session::Sway => {
            if list.iter().any(|e| e == "*") {
                return active.collect();
            }
            active
                .filter(|o| list.iter().any(|e| sway_selects(e, o)))
                .collect()
        }
        _ => active
            .filter(|o| {
                list.iter().any(|e| {
                    i3_selects(e, o) || (e.eq_ignore_ascii_case("nonprimary") && !o.primary)
                })
            })
            .collect(),
    }
}

/// The output the tray lands on among those the bar is drawn on: the first
/// one some tray entry selects, or the first one at all when the list is
/// empty (on sway: when the reply has no list).
fn tray_output<'o>(session: Session, bar: &Bar, shown: &[&'o Output]) -> Option<&'o Output> {
    let every = match session {
        Session::Sway => bar.tray_outputs == ["*"],
        _ => bar.tray_outputs.is_empty(),
    };
    if every {
        return shown.first().copied();
    }
    shown.iter().copied().find(|o| {
        bar.tray_outputs.iter().any(|e| match session {
            Session::Sway => sway_selects(e, o),
            _ => i3_selects(e, o),
        })
    })
}

/// What becomes of a bar's tray.
enum Outcome<'o> {
    /// No output, as configured (`none`).
    Off,
    /// The tray list selects no active output.
    Lost,
    /// The tray list selects outputs, but none the bar is drawn on.
    Elsewhere(Vec<&'o Output>),
    /// The tray is drawn on this output.
    Reaches(&'o Output),
}

/// A bar's outputs list for messages and evidence.
fn outputs_word(bar: &Bar) -> String {
    match &bar.outputs {
        Some(outputs) if !outputs.is_empty() => format!("[{}]", outputs.join(", ")),
        _ => "(every output)".to_owned(),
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
    let outcomes: Vec<Outcome> = bars
        .iter()
        .map(|bar| outcome(live.session, bar, &outputs))
        .collect();
    // X11 has one tray selection per screen: on i3 every bar that draws a
    // tray competes for it.
    let competing: Vec<(&Bar, &Output)> = match live.session {
        Session::Sway => Vec::new(),
        _ => bars
            .iter()
            .zip(&outcomes)
            .filter_map(|(bar, outcome)| match outcome {
                Outcome::Reaches(output) => Some((bar, *output)),
                _ => None,
            })
            .collect(),
    };
    let mut proposals = Vec::new();
    for (bar, outcome) in bars.iter().zip(&outcomes) {
        let list = format!("[{}]", bar.tray_outputs.join(", "));
        let finding = |severity, message: String, bars_note: String| {
            live.finding(TrayOutput::ID, severity, message)
                .with_evidence(probe(WM_BARS, bars_note))
                .with_evidence(probe(WM_OUTPUTS, active_note(&outputs)))
        };
        let tray_note = format!("bar {}: tray_outputs {list}", bar.id);
        let proposal = match outcome {
            Outcome::Off => Proposal::manual(
                finding(
                    Severity::Info,
                    format!("bar {} draws no tray: its tray output is none", bar.id),
                    tray_note,
                )
                .with_fix(
                    TrayOutput::FIX_CLASS,
                    format!(
                        "Set {RESOURCE} to an output name in the Xresources file if you want the tray."
                    ),
                ),
            ),
            Outcome::Lost => {
                let first = outputs.iter().find(|o| o.active).map(|o| o.name.clone());
                let message = format!(
                    "bar {} draws its tray on {list}, which selects no active output, so tray icons are not shown",
                    bar.id
                );
                fix(live, finding(Severity::Warning, message, tray_note), first)?
            }
            Outcome::Elsewhere(shown) => {
                let names: Vec<String> = shown.iter().map(|o| o.name.clone()).collect();
                let message = if names.is_empty() {
                    format!(
                        "bar {} is drawn on no active output (its outputs: {}), so its tray is not shown",
                        bar.id,
                        outputs_word(bar)
                    )
                } else {
                    format!(
                        "bar {} is drawn only on {}, and its tray output {list} selects none of them, so tray icons are not shown",
                        bar.id,
                        names.join(", ")
                    )
                };
                let note = format!(
                    "bar {}: outputs {}, tray_outputs {list}",
                    bar.id,
                    outputs_word(bar)
                );
                let finding = finding(Severity::Warning, message, note);
                match names.first() {
                    Some(name) => fix(live, finding, Some(name.clone()))?,
                    None => Proposal::manual(finding.with_fix(
                        TrayOutput::FIX_CLASS,
                        format!(
                            "Give bar {} an active output to be drawn on, then set {RESOURCE} to that output in ~/.config/regolith3/Xresources.",
                            bar.id
                        ),
                    )),
                }
            }
            Outcome::Reaches(_) if competing.len() >= 2 => {
                // One finding for all of them, at the first one's place.
                if competing.first().is_none_or(|(first, _)| first.id != bar.id) {
                    continue;
                }
                let ids: Vec<String> = competing.iter().map(|(b, _)| b.id.clone()).collect();
                let message = format!(
                    "bars {} each draw a tray, but X11 has one tray selection per screen: every bar claims it when it starts, and the tray icons end up on whichever bar claimed it last",
                    ids.join(", ")
                );
                let note = competing
                    .iter()
                    .map(|(b, output)| {
                        format!(
                            "bar {}: tray_outputs [{}], tray on {}",
                            b.id,
                            b.tray_outputs.join(", "),
                            output.name
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("; ");
                Proposal::manual(finding(Severity::Warning, message, note).with_fix(
                    TrayOutput::FIX_CLASS,
                    "Keep the tray on one bar: set tray_output none on the others. Nothing is changed.",
                ))
            }
            Outcome::Reaches(output) if bar.mode.as_deref() == Some("invisible") => {
                let message = format!(
                    "bar {} draws its tray on {}, but its mode is invisible, so the tray icons are taken and never shown",
                    bar.id, output.name
                );
                let note = format!("bar {}: mode invisible, tray_outputs {list}", bar.id);
                Proposal::manual(finding(Severity::Info, message, note).with_fix(
                    TrayOutput::FIX_CLASS,
                    "Set the bar's mode to dock or hide, or its tray output to none, if you want the tray icons elsewhere.",
                ))
            }
            Outcome::Reaches(_) => continue,
        };
        proposals.push(proposal);
    }
    Ok(proposals)
}

/// The first outcome that applies to a bar: no output selected at all (or
/// none on purpose), no output the bar is drawn on, or the output the tray
/// is drawn on.
fn outcome<'o>(session: Session, bar: &Bar, outputs: &'o [Output]) -> Outcome<'o> {
    let tray = match session {
        Session::Sway => sway_tray(bar, outputs),
        _ => i3_tray(bar, outputs),
    };
    match tray {
        Tray::Off => return Outcome::Off,
        Tray::Lost => return Outcome::Lost,
        Tray::Shown => {}
    }
    let shown = bar_outputs(session, bar, outputs);
    match tray_output(session, bar, &shown) {
        Some(output) => Outcome::Reaches(output),
        None => Outcome::Elsewhere(shown),
    }
}

/// The guided fix: `wm.bar.trayoutput` set to `name` in the user's
/// Xresources file; a manual item without a name or a home.
fn fix(live: &Live<'_>, finding: Finding, name: Option<String>) -> Result<Proposal, CheckError> {
    let (Some(path), Some(name)) = (live.xresources(), name) else {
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
