//! The Flatpak checks: applications a session starts that are not
//! installed where the start looks (FLAT-001), applications that cannot
//! open a window in a session (FLAT-002), the look the sandbox cannot see
//! (FLAT-003) and where sandboxed applications keep their secrets
//! (FLAT-004).
//!
//! Every check works from [`doctor_core::flatpak`]'s model and stays quiet
//! where the package database has no `flatpak`, except FLAT-003's snap
//! half, which works from [`doctor_core::snap`] wherever `snapd` is
//! installed. Nothing here runs `flatpak` or `snap`: the installations,
//! deployments, overrides and mount profiles are read as files.

mod display;
mod look;
mod secrets;
mod starts;

pub(super) use display::run as display;
pub(super) use look::run as look;
pub(super) use secrets::run as secrets;
pub(super) use starts::run as starts;

use doctor_core::flatpak::{Deployment, Effective, Flatpak, Start, merge};
use doctor_core::session::autostart as model_autostart;
use doctor_core::wm::{self, lines::first_word};
use doctor_core::{CheckError, Evidence, Session};

use super::World;

/// The kind word that opens a finding's evidence.
fn kind(word: &str) -> Evidence {
    note(word)
}

/// Evidence that is a note alone.
fn note(text: impl Into<String>) -> Evidence {
    Evidence {
        note: Some(text.into()),
        ..Evidence::default()
    }
}

/// The model, `None` where flatpak is not installed.
fn model(world: &World) -> Result<Option<Flatpak>, CheckError> {
    Ok(Flatpak::read(
        &world.inputs.fs,
        world.inputs.home.as_deref(),
    )?)
}

/// An application's effective context.
fn effective(
    world: &World,
    flatpak: &Flatpak,
    deployment: &Deployment,
) -> Result<Effective, CheckError> {
    let layers = flatpak.layers(&world.inputs.fs, deployment)?;
    Ok(merge(&layers.layers, flatpak.conditional_x11))
}

/// One Flatpak start a session runs.
#[derive(Debug, Clone)]
struct StartLine {
    session: Session,
    /// The file holding the start.
    path: String,
    /// Its line.
    line: Option<u32>,
    /// The command as written (for `X-Flatpak=`, the key and value).
    command: String,
    start: Start,
}

/// Every Flatpak start of every session: exec lines and exec bindings of
/// the window manager configuration, then the autostart entries the
/// session starts (`Exec=`, or `X-Flatpak=` when `Exec=` is no Flatpak
/// start).
fn start_lines(world: &World, flatpak: &Flatpak) -> Result<Vec<StartLine>, CheckError> {
    let fs = &world.inputs.fs;
    let wm_world = wm::World::read(fs, world.inputs.home.as_deref());
    let mut out: Vec<StartLine> = Vec::new();
    let push = |out: &mut Vec<StartLine>, line: StartLine| {
        let seen = out
            .iter()
            .any(|o| o.session == line.session && o.path == line.path && o.line == line.line);
        if !seen {
            out.push(line);
        }
    };
    for model in &world.models {
        let session = model.spec.session;
        let config = wm_world.config(fs, session);
        let mut commands: Vec<(String, u32, String)> = config
            .execs
            .iter()
            .map(|exec| {
                (
                    exec.origin.path.clone(),
                    exec.origin.line,
                    exec.command.clone(),
                )
            })
            .collect();
        for binding in &config.bindings {
            let (keyword, command) = first_word(&binding.command);
            if keyword.eq_ignore_ascii_case("exec") {
                commands.push((
                    binding.origin.path.clone(),
                    binding.origin.line,
                    command.to_owned(),
                ));
            }
        }
        for (path, line, command) in commands {
            if let Some(start) = flatpak.parse_start(&wm::program_words(&command)) {
                push(
                    &mut out,
                    StartLine {
                        session,
                        path,
                        line: Some(line),
                        command,
                        start,
                    },
                );
            }
        }
        for item in model_autostart::evaluate(&world.inputs, model)? {
            let Some(entry) = item.winner.as_ref().filter(|_| item.started()) else {
                continue;
            };
            let exec = entry.keys.get("Exec");
            let parsed = exec.and_then(|exec| {
                let start = flatpak.parse_start(&wm::program_words(&exec.value))?;
                Some((exec, start))
            });
            if let Some((exec, start)) = parsed {
                push(
                    &mut out,
                    StartLine {
                        session,
                        path: entry.path.clone(),
                        line: Some(exec.line),
                        command: exec.value.clone(),
                        start,
                    },
                );
                continue;
            }
            let Some(key) = entry.keys.get("X-Flatpak") else {
                continue;
            };
            let id = key.value.trim();
            if !doctor_core::flatpak::is_component(id) {
                continue;
            }
            push(
                &mut out,
                StartLine {
                    session,
                    path: entry.path.clone(),
                    line: Some(key.line),
                    command: format!("X-Flatpak={id}"),
                    start: Start {
                        id: id.to_owned(),
                        selection: doctor_core::flatpak::Selection::All,
                        arch: None,
                        branch: None,
                        export: None,
                    },
                },
            );
        }
    }
    Ok(out)
}

/// `path:line`, or the path alone.
fn place(path: &str, line: Option<u32>) -> String {
    line.map_or_else(|| path.to_owned(), |line| format!("{path}:{line}"))
}
