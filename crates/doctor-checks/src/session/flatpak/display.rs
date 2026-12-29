//! FLAT-002: a Flatpak application that cannot open a window in a
//! session.
//!
//! The applications judged are the ones a session starts (each start that
//! resolves to a deployment, in its own session) and the installed ones
//! with a visible exported desktop entry (the installation's current
//! deployment, in every session). The display rule: Wayland where the
//! effective sockets hold `wayland` and the session is sway; X11 only
//! where an X display exists (always in i3; in sway unless the XWayland
//! mode is `disable`), from `x11`, or from `fallback-x11` by the rule of
//! the installed flatpak (before 1.18 exactly when Wayland was not given;
//! from 1.18 only where the session has no Wayland socket).

use std::collections::BTreeSet;

use doctor_core::flatpak::{Deployment, Flatpak, Outcome, is_component, merge};
use doctor_core::session::desktop::DesktopEntry;
use doctor_core::wm::xwayland::{MODE_RESOURCE, Mode, Xwayland};
use doctor_core::wm::{self, Origin};
use doctor_core::{CheckError, Evidence, Finding, Session, Severity};

use super::super::{FlatpakDisplay, World, at, finding};
use super::{kind, model, note, start_lines};

/// FLAT-002.
pub(crate) fn run(world: &World) -> Result<Vec<Finding>, CheckError> {
    let Some(flatpak) = model(world)? else {
        return Ok(Vec::new());
    };
    let fs = &world.inputs.fs;
    let sessions: Vec<Session> = world.models.iter().map(|m| m.spec.session).collect();
    let mut judged: Vec<(Session, Deployment)> = Vec::new();
    let mut seen: BTreeSet<(Session, String)> = BTreeSet::new();
    let mut add = |session: Session, deployment: Deployment| {
        if seen.insert((session, deployment.dir.clone())) {
            judged.push((session, deployment));
        }
    };
    for start in start_lines(world, &flatpak)? {
        let resolution = flatpak.resolve(fs, &start.start)?;
        if let Outcome::Deployed(inst) = resolution.outcome {
            if let Some(deployment) = flatpak.deployment(
                fs,
                inst,
                &resolution.id,
                &resolution.arch,
                &resolution.branch,
            )? {
                add(start.session, deployment);
            }
        }
    }
    for deployment in exported(world, &flatpak)? {
        for &session in &sessions {
            add(session, deployment.clone());
        }
    }
    let xwayland = sessions
        .contains(&Session::Sway)
        .then(|| Xwayland::read(&config(world, Session::Sway)));
    let mut out = Vec::new();
    for (session, deployment) in judged {
        if let Some(found) = judge(world, &flatpak, session, &deployment, xwayland.as_ref())? {
            out.push(found);
        }
    }
    Ok(out)
}

fn config(world: &World, session: Session) -> wm::Config {
    let fs = &world.inputs.fs;
    wm::World::read(fs, world.inputs.home.as_deref()).config(fs, session)
}

/// The installed applications with a visible exported desktop entry: each
/// installation's current deployment of the entry's application.
fn exported(world: &World, flatpak: &Flatpak) -> Result<Vec<Deployment>, CheckError> {
    let fs = &world.inputs.fs;
    let mut out: Vec<Deployment> = Vec::new();
    for (inst, installation) in flatpak.installations.iter().enumerate() {
        let dir = format!("{}/exports/share/applications", installation.path);
        for name in fs.read_dir(&dir)? {
            let Some(stem) = name.strip_suffix(".desktop") else {
                continue;
            };
            let path = format!("{dir}/{name}");
            let Some(bytes) = fs.read(&path)? else {
                continue;
            };
            let entry = DesktopEntry::new(path, &bytes);
            if entry.flag("Hidden") {
                continue;
            }
            let id = entry
                .keys
                .string("X-Flatpak")
                .map(|id| id.trim().to_owned())
                .unwrap_or_else(|| stem.to_owned());
            if !is_component(&id) {
                continue;
            }
            let Some((arch, branch)) = flatpak.current(fs, inst, &id)? else {
                continue;
            };
            if let Some(deployment) = flatpak.deployment(fs, inst, &id, &arch, &branch)? {
                if !out.iter().any(|d| d.dir == deployment.dir) {
                    out.push(deployment);
                }
            }
        }
    }
    Ok(out)
}

fn sockets_note(value: &str) -> String {
    format!("sockets={}", value.trim())
}

fn judge(
    world: &World,
    flatpak: &Flatpak,
    session: Session,
    deployment: &Deployment,
    xwayland: Option<&Xwayland>,
) -> Result<Option<Finding>, CheckError> {
    let layers = flatpak.layers(&world.inputs.fs, deployment)?;
    let conditional = flatpak.conditional_x11;
    let effective = merge(&layers.layers, conditional);
    let sockets = effective.display_sockets();
    if !sockets.any() {
        return Ok(None);
    }
    let sway = session == Session::Sway;
    let x_display = !sway || !matches!(xwayland, Some(x) if x.mode == Mode::Disabled);
    if sockets.display(sway, x_display, conditional) {
        return Ok(None);
    }
    let base = merge(&layers.layers[..layers.overrides_from], conditional)
        .display_sockets()
        .display(sway, x_display, conditional);
    let deciding = effective
        .display_changes
        .iter()
        .rev()
        .find(|&&index| index >= layers.overrides_from)
        .map(|&index| &layers.layers[index]);
    let id = &deployment.id;
    let reference = format!("app/{id}/{}/{}", deployment.arch, deployment.branch);
    let mut evidence = Vec::new();
    let message = match deciding.filter(|_| base) {
        Some(layer) => {
            evidence.push(kind("override"));
            if let Some(line) = &layer.sockets {
                evidence
                    .push(at(&layer.path, Some(line.line)).with_note(sockets_note(&line.value)));
            }
            format!(
                "{id} ({reference}) cannot open a window in the {session} session: the override {} removes the display its own permissions give it",
                layer.path
            )
        }
        None => {
            evidence.push(kind(if sway {
                "no-display-sway"
            } else {
                "no-display-i3"
            }));
            let reason = if sway {
                if x_display {
                    "it asks for no socket sway serves"
                } else {
                    "it asks only for X11 and XWayland is disabled"
                }
            } else {
                "it asks for no X11 display, the only display i3 has"
            };
            format!("{id} ({reference}) cannot open a window in the {session} session: {reason}")
        }
    };
    match deployment.sockets_line() {
        Some((path, line)) => {
            evidence.push(at(&path, Some(line.line)).with_note(sockets_note(&line.value)));
        }
        None => evidence.push(note(format!(
            "{} and its runtime set no sockets= line",
            deployment.metadata.path
        ))),
    }
    if sway {
        evidence.push(mode_evidence(xwayland));
    }
    let fix = if sway && !x_display {
        format!(
            "Give {id} the wayland socket (flatpak override --user --socket=wayland {id}), or enable XWayland."
        )
    } else if sway {
        format!("Give {id} the wayland or x11 socket with flatpak override --user.")
    } else {
        format!("Give {id} the x11 socket (flatpak override --user --socket=x11 {id}).")
    };
    Ok(Some(finding(
        FlatpakDisplay::ID,
        Severity::Error,
        &[session],
        message,
        evidence,
        FlatpakDisplay::FIX_CLASS,
        fix,
    )))
}

/// Where the sway session's XWayland mode comes from.
fn mode_evidence(xwayland: Option<&Xwayland>) -> Evidence {
    let Some(xwayland) = xwayland else {
        return note(format!("{MODE_RESOURCE} is not read"));
    };
    let word = match xwayland.mode {
        Mode::Disabled => "disabled",
        _ => "enabled",
    };
    let value = xwayland.argument.as_deref().unwrap_or("unset");
    match &xwayland.origin {
        Some(Origin { path, line }) => {
            at(path, Some(*line)).with_note(format!("xwayland {value}: XWayland {word}"))
        }
        None => note(format!("no xwayland statement: XWayland {word}")),
    }
}
