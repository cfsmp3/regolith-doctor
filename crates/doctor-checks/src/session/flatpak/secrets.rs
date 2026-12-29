//! FLAT-004: where Flatpak applications keep their secrets.
//!
//! A sandboxed application stores its secrets through the Secret portal
//! whenever the portal has a backend for it, whatever its session bus
//! policy says; only without a backend does it talk to the host's
//! `org.freedesktop.secrets` provider, and then only with a `talk` or `own`
//! grant. The backend is the one each session's portal configuration
//! picks. gnome-keyring's backend keeps the secrets in gnome-keyring's
//! login keyring; the oo7 backend stores through the host provider. So:
//!
//! - `no-backend`: the session's portal model chooses no Secret backend
//!   (PORT-001 stays silent about the line) and some installed
//!   applications lack the grant, so they reach no secret store at all;
//! - `split-store`: gnome-keyring's backend is chosen while the host
//!   provider (SES-018's decision) is oo7-daemon, so sandboxed and host
//!   applications keep their secrets in two stores.

use std::collections::BTreeSet;

use doctor_core::session::portal::{self, Choice, Portals, Via};
use doctor_core::{CheckError, Evidence, Finding, Session, Severity};

use super::super::portals::listed_but_absent;
use super::super::services::keyring::host_provider;
use super::super::{FlatpakSecrets, World, at, finding};
use super::{effective, kind, model, note};

/// The Secret portal interface, as the portal model names it.
const SECRET: &str = "Secret";
/// The Secret Service bus name.
const SECRETS: &str = "org.freedesktop.secrets";
/// gnome-keyring's portal backend.
const GNOME_KEYRING: &str = "gnome-keyring";

/// Where a session's Secret backend keeps the secrets of sandboxed
/// applications.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Store {
    /// No backend: applications need the bus grant to reach the provider.
    Nowhere,
    /// gnome-keyring's login keyring.
    GnomeKeyring,
    /// Whatever answers `org.freedesktop.secrets` on the host.
    HostProvider,
    /// Another backend, whose store the doctor does not know.
    Unknown,
}

/// The store a chosen backend name leads to.
pub(crate) fn store(backend: Option<&str>) -> Store {
    match backend {
        None => Store::Nowhere,
        Some(GNOME_KEYRING) => Store::GnomeKeyring,
        Some("oo7-portal" | "oo7") => Store::HostProvider,
        Some(_) => Store::Unknown,
    }
}

/// Whether the sandboxed and the host applications land in different
/// stores: gnome-keyring's backend beside an oo7-daemon provider.
pub(crate) fn splits(store: Store, provider_is_oo7: bool) -> bool {
    store == Store::GnomeKeyring && provider_is_oo7
}

/// FLAT-004.
pub(crate) fn run(world: &World) -> Result<Vec<Finding>, CheckError> {
    let Some(flatpak) = model(world)? else {
        return Ok(Vec::new());
    };
    let installed = flatpak.installed(&world.inputs.fs)?;
    if installed.is_empty() {
        return Ok(Vec::new());
    }
    let mut denied: Vec<String> = Vec::new();
    let mut seen = BTreeSet::new();
    for deployment in &installed {
        let context = effective(world, &flatpak, deployment)?;
        if !context.bus_grant(SECRETS) && seen.insert(deployment.id.clone()) {
            denied.push(deployment.id.clone());
        }
    }
    let provider = host_provider(world)?;
    let mut out = Vec::new();
    for model in &world.models {
        let session = model.spec.session;
        let portals = portal::evaluate(&world.inputs, model)?;
        let Some(choice) = portals.choices.get(SECRET) else {
            continue;
        };
        match store(choice.backend()) {
            Store::Nowhere => {
                if denied.is_empty() || listed_but_absent(&portals, SECRET) {
                    continue;
                }
                out.push(no_backend(session, &portals, choice, &denied));
            }
            store => {
                let Some(provider) = provider.as_ref() else {
                    continue;
                };
                if !splits(store, provider.oo7) {
                    continue;
                }
                let mut evidence = vec![kind("split-store"), deciding(session, &portals, choice)];
                evidence.extend(provider.activation.clone());
                out.push(finding(
                    FlatpakSecrets::ID,
                    Severity::Info,
                    &[session],
                    format!(
                        "In the {session} session Flatpak applications keep their secrets in gnome-keyring's login keyring through the {GNOME_KEYRING} portal backend, while host applications use {}: a secret saved on one side is not seen on the other",
                        provider.name
                    ),
                    evidence,
                    FlatpakSecrets::FIX_CLASS,
                    "Choose the oo7-portal Secret backend for this session, or make gnome-keyring-daemon the host provider, so both sides share one store.",
                ));
            }
        }
    }
    Ok(out)
}

/// The fact that decides the session's Secret backend: the configuration
/// line, else the configuration file, else a note that none applies.
fn deciding(session: Session, portals: &Portals, choice: &Choice) -> Evidence {
    let backend = choice.backend().unwrap_or("none");
    match &choice.via {
        Via::Config(path, line) | Via::None(path, line) => {
            at(path, Some(*line)).with_note(format!("the Secret portal backend is {backend}"))
        }
        _ => match portals.config() {
            Some(path) => Evidence::file(path).with_note(format!(
                "no Secret or default key; the Secret portal backend is {backend}"
            )),
            None => note(format!(
                "no portal configuration file applies to the {session} session; the Secret portal backend is {backend}"
            )),
        },
    }
}

fn no_backend(session: Session, portals: &Portals, choice: &Choice, denied: &[String]) -> Finding {
    let list = denied.join(", ");
    finding(
        FlatpakSecrets::ID,
        Severity::Warning,
        &[session],
        format!(
            "The {session} session's portal has no Secret backend, and {list} cannot reach {SECRETS} either, so these Flatpak applications cannot store secrets"
        ),
        vec![
            kind("no-backend"),
            deciding(session, portals, choice),
            note(format!("session bus policy without {SECRETS}: {list}")),
        ],
        FlatpakSecrets::FIX_CLASS,
        "Pick a Secret backend for this session in its portal configuration, such as gnome-keyring or oo7-portal.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backends_map_to_stores() {
        assert_eq!(store(None), Store::Nowhere);
        assert_eq!(store(Some("gnome-keyring")), Store::GnomeKeyring);
        assert_eq!(store(Some("oo7-portal")), Store::HostProvider);
        assert_eq!(store(Some("kwallet")), Store::Unknown);
        assert!(splits(Store::GnomeKeyring, true));
        assert!(!splits(Store::GnomeKeyring, false));
        assert!(!splits(Store::HostProvider, true));
        assert!(!splits(Store::HostProvider, false));
        assert!(!splits(Store::Unknown, true));
    }
}
