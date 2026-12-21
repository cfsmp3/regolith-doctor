//! SES-020: NetworkManager needs an agent to ask for network secrets.

use doctor_core::session::autostart;
use doctor_core::wm;
use doctor_core::{CheckError, Evidence, FileKind, Finding, Severity};

use crate::packager::Packager;

use super::super::{NetworkAgent, World, at};
use super::units::Resolver;

const UNIT: &str = "NetworkManager.service";
const ALIAS: &str = "dbus-org.freedesktop.NetworkManager.service";
const PARTIAL: &str = "/usr/share/regolith/common/config.d/88_network-manager";
const KEY: &str = "wm.program.nm-applet";
const APPLET: &str = "nm-applet";
const PACKAGE: &str = "regolith-wm-networkmanager";

pub(crate) fn run(world: &World) -> Result<Vec<Finding>, CheckError> {
    let inputs = &world.inputs;
    let fs = &inputs.fs;
    let units = Resolver::new(fs, inputs.home.as_deref());
    if !units.system_enabled(UNIT, ALIAS)? {
        return Ok(Vec::new());
    }
    let installed = fs.kind(PARTIAL)? == FileKind::File;
    let wm_world = wm::World::read(fs, inputs.home.as_deref());
    let mut out = Vec::new();
    for model in &world.models {
        let session = model.spec.session;
        let config = wm_world.config(fs, session);
        let entries = autostart::evaluate(inputs, model)?;
        if entries.iter().any(|item| {
            item.started()
                && item
                    .winner
                    .as_ref()
                    .and_then(|entry| entry.program())
                    .is_some_and(|p| wm::base_name(&p) == APPLET)
        }) || config.execs.iter().any(|exec| exec.program == APPLET)
            || config
                .startup
                .iter()
                .any(|exec| wm::program(&exec.command) == APPLET)
        {
            continue;
        }

        let f = |reason: &str| {
            Finding::new(
                NetworkAgent::ID,
                Severity::Warning,
                format!("The {session} session has no NetworkManager secret agent. {reason}"),
            )
            .with_sessions(&[session])
        };
        let wm_config = config
            .root
            .as_ref()
            .map_or(model.spec.wm_config, |root| &root.path);
        let partial = config
            .files
            .iter()
            .position(|file| file.entry == PARTIAL || file.path == PARTIAL);
        if let Some(index) = partial {
            if let Some(variable) = config.variables.iter().rev().find(|var| {
                var.file == index
                    && var
                        .resource
                        .as_ref()
                        .is_some_and(|resource| resource.key == KEY)
            }) {
                if wm::program(&variable.value) == APPLET {
                    continue;
                }
                let origin = variable
                    .resource
                    .as_ref()
                    .and_then(|resource| resource.source.as_ref())
                    .unwrap_or(&variable.origin);
                out.push(
                    f(&format!(
                        "{KEY} selects {} instead of {APPLET}. Set it to {APPLET}.",
                        variable.value
                    ))
                    .with_evidence(at(&origin.path, Some(origin.line)).with_note(KEY)),
                );
            } else {
                out.push(
                    f(&format!(
                        "The loaded partial does not set {KEY} or start {APPLET}."
                    ))
                    .with_evidence(Evidence::file(PARTIAL)),
                );
            }
        } else if installed {
            out.push(
                f("The installed NetworkManager partial is not loaded by the window manager.")
                    .with_evidence(Evidence::file(PARTIAL))
                    .with_evidence(
                        Evidence::file(wm_config)
                            .with_note("The configuration does not load the partial"),
                    ),
            );
        } else {
            let command = Packager(inputs.system).install(&[PACKAGE]);
            let mut f = f("No loaded configuration or autostart entry starts nm-applet.")
                .with_evidence(
                    Evidence::file(PARTIAL).with_note("The NetworkManager partial is absent"),
                )
                .with_fix(
                    NetworkAgent::FIX_CLASS,
                    format!("Install {PACKAGE}: `{command}`."),
                );
            if let Some((entry, exec)) = entries.iter().find_map(|item| {
                let entry = item.winner.as_ref()?;
                let exec = entry.keys.get("Exec")?;
                (item.id == "nm-applet.desktop" || wm::program(&exec.value) == "nm-tray")
                    .then_some((entry, exec))
            }) {
                f = f.with_evidence(at(&entry.path, Some(exec.line)));
            }
            out.push(f);
        }
    }
    Ok(out)
}
