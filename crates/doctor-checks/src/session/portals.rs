//! PORT-001: portal backends the configuration names but that are not
//! there, backends without a D-Bus service, and a user `portals.conf`
//! ahead of Regolith's own configuration.

use doctor_core::session::dbus;
use doctor_core::session::portal::{self, INTERFACES, Via};
use doctor_core::{CheckError, Evidence, Finding, Severity};

use super::{Grouped, PortalBackend, World, at, finding, the_sessions};
use crate::packager::Packager;

/// Regolith's desktop-specific configuration files.
const REGOLITH_CONFIGS: [&str; 2] = ["regolith-portals.conf", "regolith-wayland-portals.conf"];

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Cause {
    /// The backend serving an interface has no service file.
    NoService {
        iface: &'static str,
        backend: String,
    },
    /// Every backend named for an interface has no `.portal` file.
    Absent { iface: &'static str },
    /// A user `portals.conf` answers before Regolith's file.
    Shadow { path: String },
}

#[derive(Debug, Clone)]
struct Detail {
    evidence: Evidence,
    message: String,
    fix: String,
}

/// PORT-001.
pub(super) fn backends(world: &World) -> Result<Vec<Finding>, CheckError> {
    let services = dbus::services(&world.inputs)?;
    let home = world.inputs.home.as_deref();
    let user_files: Vec<String> = [
        ".config/xdg-desktop-portal/portals.conf",
        ".local/share/xdg-desktop-portal/portals.conf",
    ]
    .iter()
    .filter_map(|rel| home.map(|h| doctor_core::session::join(h, rel)))
    .collect();
    let mut grouped: Grouped<Cause, Detail> = Grouped::new();
    for model in &world.models {
        let session = model.spec.session;
        let portals = portal::evaluate(&world.inputs, model)?;
        for iface in INTERFACES {
            let choice = &portals.choices[iface];
            for name in &choice.backends {
                let Some(backend) = portals.backends.get(name) else {
                    continue;
                };
                let Some(bus) = &backend.dbus_name else {
                    continue;
                };
                if services.iter().any(|s| &s.name == bus) {
                    continue;
                }
                let fix = match world.inputs.owner(&backend.path)? {
                    Some(package) => {
                        let command = Packager(world.inputs.system).reinstall(&package);
                        format!("Reinstall {package}: `{command}`.")
                    }
                    None => format!("Install the package that provides the D-Bus service {bus}."),
                };
                grouped.add(
                    Cause::NoService {
                        iface,
                        backend: name.clone(),
                    },
                    session,
                    Detail {
                        evidence: Evidence::file(&backend.path).with_note(bus.clone()),
                        message: format!(
                            "{iface} requests go to the {name} portal backend, but no D-Bus service file starts {bus}, so they time out"
                        ),
                        fix,
                    },
                );
            }
            let served = matches!(choice.via, Via::Config(..));
            let all_absent = !choice.named.is_empty()
                && choice
                    .named
                    .iter()
                    .all(|(n, _, _)| !portals.backends.contains_key(n));
            if !served && all_absent {
                let (_, path, line) = &choice.named[0];
                let listed: Vec<&str> = choice.named.iter().map(|(n, _, _)| n.as_str()).collect();
                let outcome = match choice.backend() {
                    Some(b) => format!("it falls back to {b}"),
                    None => "nothing serves it".to_owned(),
                };
                let installed: Vec<&str> = portals
                    .backends
                    .values()
                    .filter(|b| b.implements(iface))
                    .map(|b| b.name.as_str())
                    .collect();
                let fix = if installed.is_empty() {
                    format!("Install xdg-desktop-portal-{}.", listed[0])
                } else {
                    format!(
                        "Install xdg-desktop-portal-{} or change line {line} of {path} to name an installed backend ({}).",
                        listed[0],
                        installed.join(", ")
                    )
                };
                grouped.add(
                    Cause::Absent { iface },
                    session,
                    Detail {
                        evidence: at(path, Some(*line)),
                        message: format!(
                            "The portal configuration names {} for {iface}, but none of them is installed; {outcome}",
                            listed.join(", ")
                        ),
                        fix,
                    },
                );
            }
        }
        let consulted: Vec<&str> = portals.configs.iter().map(|c| c.path.as_str()).collect();
        for (index, path) in consulted.iter().enumerate() {
            if !user_files.iter().any(|u| u == path) {
                continue;
            }
            let later = consulted[index + 1..]
                .iter()
                .find(|p| REGOLITH_CONFIGS.contains(&p.rsplit('/').next().unwrap_or_default()));
            if let Some(regolith) = later {
                grouped.add(
                    Cause::Shadow {
                        path: (*path).to_owned(),
                    },
                    session,
                    Detail {
                        evidence: Evidence::file(*path),
                        message: format!(
                            "{path} answers before Regolith's {regolith}, so its choices replace Regolith's"
                        ),
                        fix: format!("Remove {path}, or keep in it only the interfaces you mean to change."),
                    },
                );
            }
        }
    }
    let mut out = Vec::new();
    for (_, sessions, detail) in grouped.into_iter() {
        out.push(finding(
            PortalBackend::ID,
            Severity::Warning,
            &sessions,
            format!("{} (in {})", detail.message, the_sessions(&sessions)),
            vec![detail.evidence],
            PortalBackend::FIX_CLASS,
            detail.fix,
        ));
    }
    Ok(out)
}
