//! SES-018: the login keyring can answer only if its provider was unlocked.

use doctor_core::fix::Proposal;
use doctor_core::session::{dbus, join};
use doctor_core::wm::base_name;
use doctor_core::{CheckError, Evidence, Finding, Severity};

use crate::power::units::Unusable;

use super::super::{LoginKeyring, World, at};
use super::pam::{self, Provider, Stack};
use super::units::Resolver;
use super::{findings, masked, start_fix};

const SECRETS: &str = "org.freedesktop.secrets";
const OO7: &str = "oo7-daemon.service";

pub(crate) fn run(world: &World) -> Result<Vec<Finding>, CheckError> {
    Ok(findings(fixes(world)?))
}

/// What decides which provider answers `org.freedesktop.secrets` on the
/// host: the first activation file for the name in the D-Bus directories,
/// a gnome-keyring activation file anywhere in them, and whether the
/// oo7-daemon unit is installed.
struct Decision {
    service: Option<dbus::Service>,
    activates: Option<Provider>,
    gnome: bool,
    oo7_installed: bool,
}

impl Decision {
    fn read(world: &World, units: &Resolver) -> Result<Decision, CheckError> {
        let inputs = &world.inputs;
        let oo7_installed = units.entry_present(OO7)?;
        let dirs = dbus::dirs(inputs);
        let services = dbus::services(inputs)?;
        let service = dirs
            .iter()
            .find_map(|dir| {
                services.iter().find(|service| {
                    service.name == SECRETS
                        && service
                            .path
                            .rsplit_once('/')
                            .is_some_and(|(parent, _)| parent == dir)
                })
            })
            .cloned();
        let activates = service.as_ref().and_then(provider);
        let gnome = activates == Some(Provider::GnomeKeyring) || gnome_activation(world, &dirs)?;
        Ok(Decision {
            service,
            activates,
            gnome,
            oo7_installed,
        })
    }

    /// The provider that answers; `None` when neither is there.
    fn chosen(&self) -> Option<Provider> {
        match (self.gnome, self.oo7_installed) {
            (false, false) => None,
            (true, true) => Some(self.activates.unwrap_or(Provider::GnomeKeyring)),
            (true, false) => Some(Provider::GnomeKeyring),
            (false, true) => Some(Provider::Oo7),
        }
    }
}

/// The host's Secret Service provider, as SES-018 decides it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HostProvider {
    /// Whether it is oo7-daemon (else gnome-keyring-daemon).
    pub oo7: bool,
    /// The provider's program name.
    pub name: &'static str,
    /// The activation file that names it, when there is one.
    pub activation: Option<Evidence>,
}

/// The provider that answers `org.freedesktop.secrets` on the host:
/// gnome-keyring-daemon or oo7-daemon; `None` when neither is there.
pub(crate) fn host_provider(world: &World) -> Result<Option<HostProvider>, CheckError> {
    let inputs = &world.inputs;
    let units = Resolver::new(&inputs.fs, inputs.home.as_deref());
    let decision = Decision::read(world, &units)?;
    Ok(decision.chosen().map(|chosen| {
        let oo7 = chosen == Provider::Oo7;
        HostProvider {
            oo7,
            name: if oo7 {
                "oo7-daemon"
            } else {
                "gnome-keyring-daemon"
            },
            activation: decision.service.as_ref().map(activation_evidence),
        }
    }))
}

pub(crate) fn fixes(world: &World) -> Result<Vec<Proposal>, CheckError> {
    let inputs = &world.inputs;
    let fs = &inputs.fs;
    let Some(login) = pam::login_service(fs)? else {
        return Ok(Vec::new());
    };
    let units = Resolver::new(fs, inputs.home.as_deref());
    let decision = Decision::read(world, &units)?;
    let Some(chosen) = decision.chosen() else {
        return Ok(Vec::new());
    };
    let Decision {
        service,
        activates,
        oo7_installed,
        ..
    } = &decision;
    let service = service.as_ref();

    let stack = Stack::read(fs, login)?;
    if stack.gnome.is_some() {
        return Ok(Vec::new());
    }
    let Some(unlock) = stack.oo7 else {
        let sessions: Vec<_> = world.models.iter().map(|m| m.spec.session).collect();
        let mut f = Finding::new(
            LoginKeyring::ID, Severity::Warning,
            format!("The login password unlocks no keyring, so the first secret call prompts. Add an auth line invoking {} to {}.",
                    chosen.module(), stack.path),
        )
        .with_sessions(&sessions)
        .with_evidence(Evidence::file(&stack.path).with_note("No auth rule unlocks a provider"));
        if let Some(service) = service {
            f = f.with_evidence(activation_evidence(service));
        }
        return Ok(vec![Proposal::manual(f)]);
    };

    let Some(service) = service.filter(|_| *activates == Some(Provider::GnomeKeyring)) else {
        return Ok(Vec::new());
    };
    if !*oo7_installed {
        return Ok(Vec::new());
    }
    let unusable = units.unusable(OO7)?;
    if unusable
        .as_ref()
        .is_some_and(|reason| !matches!(reason, Unusable::Masked(_)))
        || units.enabled(OO7)?
    {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for model in &world.models {
        if units.starts(model.spec, OO7)? {
            continue;
        }
        let session = model.spec.session;
        let f = Finding::new(
            LoginKeyring::ID,
            Severity::Error,
            format!("The {session} session does not start {OO7}. PAM unlocks oo7, but D-Bus activates gnome-keyring, whose locked login keyring hangs on a prompt"),
        )
        .with_sessions(&[session])
        .with_evidence(unlock.clone())
        .with_evidence(activation_evidence(service))
        .with_evidence(units.missing_start(model.spec, OO7));
        out.push(match &unusable {
            Some(Unusable::Masked(path)) => masked(world, OO7, path, f),
            _ => start_fix(world, model.spec, OO7, "oo7-daemon.conf", f),
        });
    }
    Ok(out)
}

fn provider(service: &dbus::Service) -> Option<Provider> {
    match service.program.as_deref().map(base_name) {
        Some("gnome-keyring-daemon") => Some(Provider::GnomeKeyring),
        Some("oo7-daemon") => Some(Provider::Oo7),
        _ if service
            .systemd_service
            .as_ref()
            .is_some_and(|(unit, _)| unit == OO7) =>
        {
            Some(Provider::Oo7)
        }
        _ => None,
    }
}

fn activation_evidence(service: &dbus::Service) -> Evidence {
    let line = if provider(service) == Some(Provider::Oo7)
        && service.program.as_deref().map(base_name) != Some("oo7-daemon")
    {
        service.systemd_service.as_ref().map(|(_, line)| *line)
    } else {
        service.exec_line
    };
    at(&service.path, Some(line.unwrap_or(service.line)))
        .with_note("D-Bus activation for org.freedesktop.secrets")
}

// A gnome-keyring activation file can be installed beneath a higher-priority
// override. Its presence still matters when advising which PAM module to add.
fn gnome_activation(world: &World, dirs: &[String]) -> Result<bool, CheckError> {
    let fs = &world.inputs.fs;
    for dir in dirs {
        for name in fs.read_dir(dir)? {
            if name.ends_with(".service")
                && dbus::service(fs, &join(dir, &name))?.is_some_and(|service| {
                    service.name == SECRETS && provider(&service) == Some(Provider::GnomeKeyring)
                })
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}
