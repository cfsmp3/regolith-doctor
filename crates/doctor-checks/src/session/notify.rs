//! Notification daemon conflicts, compatibility and consumers.

use doctor_core::fix::{Command, Proposal, Repair};
use doctor_core::gsettings::{Origin, Settings};
use doctor_core::i3status_rs::Outcome;
use doctor_core::installed::{InstalledSet, PackageSystem};
use doctor_core::resources::Resources;
use doctor_core::session::notification_chain::{
    Chain, Daemon, FLASHBACK_KEY, FLASHBACK_SCHEMA, Owner, SessionChain, Source, settings_layers,
};
use doctor_core::session::notify::ROFICATION;
use doctor_core::session::{Inputs, dbus::Service};
use doctor_core::{CheckError, Evidence, Finding, FixClass, Session, Severity};

use super::compositor::hide;
use super::{
    Grouped, NotificationCompatibility, NotificationConsumers, NotificationDaemon, World, at,
    finding, the_sessions,
};
use crate::bar;
use crate::packager::Packager;
use crate::settings::{fix_summary, reset_command, restore_command};

/// NOTIF-001.
pub(super) fn daemon(world: &World) -> Result<Vec<Finding>, CheckError> {
    Ok(daemon_fixes(world)?
        .into_iter()
        .map(|p| p.finding)
        .collect())
}

enum Conflict<'a> {
    Started(&'a Daemon),
    Service(&'a doctor_core::session::dbus::Service),
}

fn competing_daemons(session: &SessionChain) -> impl Iterator<Item = &Daemon> {
    session
        .started
        .iter()
        .filter(|daemon| daemon.name != ROFICATION && !matches!(daemon.source, Source::Partial))
}

fn competing_services(chain: &Chain) -> impl Iterator<Item = &Service> {
    chain.services.iter().filter(|service| {
        service.program.as_deref().map(doctor_core::wm::base_name) != Some(ROFICATION)
    })
}

/// Sessions with a notification ownership or compatibility finding.
pub(crate) fn deferred(inputs: &Inputs, chain: &Chain) -> Result<Vec<Session>, CheckError> {
    let mut sessions: Vec<_> = chain
        .sessions
        .iter()
        .filter(|session| {
            session.owner() == Owner::None
                || (session.starts_rofication()
                    && (competing_daemons(session).next().is_some()
                        || competing_services(chain).next().is_some()))
        })
        .map(|session| session.session)
        .collect();
    sessions.extend(
        compatibility_in(inputs, chain)?
            .into_iter()
            .flat_map(|finding| finding.sessions),
    );
    Ok(sessions)
}

fn warning(sessions: &[Session], name: &str, evidence: &Evidence) -> Finding {
    Finding::new(
        NotificationDaemon::ID,
        Severity::Warning,
        format!(
            "{name} ({}) can take org.freedesktop.Notifications in {} before or instead of Regolith's {ROFICATION}",
            evidence.path.as_deref().expect("warning evidence has a file"),
            the_sessions(sessions)
        ),
    )
    .with_sessions(sessions)
    .with_evidence(evidence.clone())
}

fn flashback_warning(
    world: &World,
    sessions: &[Session],
    daemon: &Daemon,
    origin: &Origin,
) -> Result<Proposal, CheckError> {
    let fs = &world.inputs.fs;
    let mut finding = Finding::new(NotificationDaemon::ID, Severity::Warning, format!(
        "GNOME Flashback takes org.freedesktop.Notifications first in {}, so {ROFICATION} queues silently ({}).",
        the_sessions(sessions), daemon.file(),
    )).with_sessions(sessions).with_evidence(daemon.evidence.clone());
    if matches!(origin, Origin::User { .. }) {
        let settings = Settings::load(fs, world.inputs.home.as_deref())?;
        if let Some((schema, key)) = settings.key(FLASHBACK_SCHEMA, FLASHBACK_KEY) {
            if let Some(path) = schema.path.as_deref() {
                let repair = Repair::Command(Command {
                    command: reset_command(schema, path, &key.name),
                    undo: Some(restore_command(&settings, schema, path, key)),
                });
                finding = finding.with_fix(FixClass::Guided, fix_summary(&repair, ""));
                return Ok(Proposal { finding, repair });
            }
        }
    }
    let mut advice = "Ask the administrator to disable the GNOME Flashback notifications module if Rofication should serve notifications.".to_owned();
    let override_file = "/usr/share/glib-2.0/schemas/10_regolith-default-settings.gschema.override";
    if fs.stat(override_file)?.is_none() {
        advice.push_str(" Install regolith-default-settings for Regolith's default.");
    }
    Ok(Proposal::manual(
        finding.with_fix(FixClass::ReportOnly, advice),
    ))
}

/// NOTIF-001 with the user's autostart override or GSettings advice.
pub(super) fn daemon_fixes(world: &World) -> Result<Vec<Proposal>, CheckError> {
    let chain = Chain::read(&world.inputs, &world.models)?;
    let mut conflicts = Grouped::new();
    let mut empty = Grouped::new();
    for session in &chain.sessions {
        if session.owner() == Owner::None {
            let key: Vec<_> = session
                .no_owner
                .iter()
                .map(|e| (e.path.as_deref(), e.line))
                .collect();
            empty.add(key, session.session, &session.no_owner);
        }
        if !session.starts_rofication() {
            continue;
        }
        for daemon in competing_daemons(session) {
            let line = if matches!(daemon.source, Source::Autostart(_)) {
                None
            } else {
                daemon.evidence.line
            };
            conflicts.add(
                (daemon.file(), line),
                session.session,
                Conflict::Started(daemon),
            );
        }
        for service in competing_services(&chain) {
            conflicts.add(
                (service.path.as_str(), Some(service.line)),
                session.session,
                Conflict::Service(service),
            );
        }
    }
    let mut out = Vec::new();
    for ((path, line), sessions, conflict) in conflicts.into_iter() {
        let proposal = match conflict {
            Conflict::Service(service) => {
                let name = service.program.as_deref().map(doctor_core::wm::base_name).unwrap_or_default();
                let summary = match world.inputs.owner(path)? {
                    Some(package) => {
                        let command = Packager(world.inputs.system).remove(&package);
                        format!("Remove {package}, which ships {path}: `{command}`.")
                    }
                    None => format!("Remove {path}."),
                };
                Proposal::manual(warning(&sessions, name, &at(path, line)).with_fix(FixClass::Guided, summary))
            }
            Conflict::Started(daemon) => match &daemon.source {
                Source::Flashback(origin) => flashback_warning(world, &sessions, daemon, origin)?,
                Source::Exec => Proposal::manual(Finding::new(
                    NotificationDaemon::ID, Severity::Warning,
                    format!("{} competes with {ROFICATION} in {}. Remove the exec line in {path} or stop starting the daemon.",
                            daemon.name, the_sessions(&sessions)),
                ).with_sessions(&sessions).with_evidence(daemon.evidence.clone())),
                Source::Autostart(id) => {
                    let entry = chain.sessions.iter().flat_map(|s| &s.autostart)
                        .find(|item| &item.id == id && item.started() && item.winner.as_ref().is_some_and(|e| e.path == path));
                    let fix = match entry {
                        Some(item) => hide(world, item)?,
                        None => None,
                    };
                    let (repair, summary) = match fix {
                        Some((edit, target)) => (
                            Repair::Edits(vec![edit]),
                            format!("Create {target} with Hidden=true, which hides the entry for you."),
                        ),
                        None => (
                            Repair::None,
                            "Hide the entry for the user: put Hidden=true in a working copy in ~/.config/autostart.".to_owned(),
                        ),
                    };
                    Proposal {
                        finding: warning(&sessions, &daemon.name, &at(path, None))
                            .with_fix(FixClass::Guided, summary),
                        repair,
                    }
                }
                Source::Partial | Source::Service => unreachable!("not a started conflict"),
            },
        };
        out.push(proposal);
    }
    for (_, sessions, evidence) in empty.into_iter() {
        out.push(Proposal::manual(finding(
            NotificationDaemon::ID,
            Severity::Error,
            &sessions,
            format!(
                "Nothing takes notifications in {}: no notification daemon is installed or started",
                the_sessions(&sessions)
            ),
            evidence.clone(),
            FixClass::Guided,
            format!(
                "Install Regolith's notification daemon: `{}`.",
                Packager(world.inputs.system).install(&["regolith-wm-rofication-ilia"])
            ),
        )));
    }
    Ok(out)
}

fn first_wayland_version(name: &str) -> Option<&'static str> {
    match name {
        "dunst" => Some("1.6.0"),
        "xfce4-notifyd" => Some("0.9.7"),
        _ => None,
    }
}

fn older(system: PackageSystem, recorded: &str, threshold: &str) -> bool {
    match system {
        PackageSystem::Rpm => doctor_core::rpmdb::evrcmp(recorded, threshold).is_lt(),
        PackageSystem::Dpkg => {
            use doctor_core::version::Version;
            match (Version::parse(recorded), Version::parse(threshold)) {
                (Ok(version), Ok(minimum)) => version < minimum,
                _ => false,
            }
        }
    }
}

fn works(name: &str, session: Session, xwayland_disabled: bool, old: bool) -> bool {
    match session {
        Session::I3 => !matches!(name, "mako" | "swaync" | "fnott"),
        Session::Sway => {
            name != "gnome-flashback" && (!xwayland_disabled || (!old && name != "notify-osd"))
        }
        Session::Gnome => true,
    }
}

pub(super) fn compatibility(world: &World) -> Result<Vec<Finding>, CheckError> {
    let chain = Chain::read(&world.inputs, &world.models)?;
    compatibility_in(&world.inputs, &chain)
}

fn compatibility_in(inputs: &Inputs, chain: &Chain) -> Result<Vec<Finding>, CheckError> {
    let packages = InstalledSet::new(&inputs.packages);
    let files = packages.files(&inputs.fs, |p| first_wayland_version(p.name()).is_some())?;
    let mut broken = Grouped::new();
    for session in &chain.sessions {
        let mut failures = Vec::new();
        for daemon in session.candidates() {
            let mut old = false;
            if session.xwayland_disabled && session.session == Session::Sway {
                if let Some(threshold) = first_wayland_version(&daemon.name) {
                    if let Some(path) = &daemon.program_path {
                        let canonical = inputs.fs.canonical(path)?;
                        old = packages.packages().iter().enumerate().any(|(index, p)| {
                            p.name() == daemon.name
                                && p.stanza
                                    .recorded_version()
                                    .is_some_and(|v| older(inputs.system, v, threshold))
                                && files.of(index).iter().any(|file| {
                                    let installed = files.diversions().locate(file, p.name());
                                    installed == path
                                        || canonical.as_deref()
                                            == Some(std::path::Path::new(installed))
                                })
                        });
                    }
                }
            }
            if !works(
                &daemon.name,
                session.session,
                session.xwayland_disabled,
                old,
            ) {
                failures.push(daemon);
            }
        }
        if failures.len() == session.candidates().len() {
            for daemon in failures {
                broken.add(
                    (&daemon.name, daemon.file(), daemon.evidence.line),
                    session.session,
                    &daemon.evidence,
                );
            }
        }
    }
    Ok(broken.into_iter().map(|((name, path, _), sessions, evidence)| {
        Finding::new(
            NotificationCompatibility::ID, Severity::Error,
            format!("{name} from {path} cannot run in {}. Start a daemon that works there or remove {name}.",
                    the_sessions(&sessions)),
        ).with_sessions(&sessions).with_evidence(evidence.clone())
    }).collect())
}

pub(super) fn consumers(world: &World) -> Result<Vec<Finding>, CheckError> {
    let chain = Chain::read(&world.inputs, &world.models)?;
    let fs = &world.inputs.fs;
    let home = world.inputs.home.as_deref();
    let mut out = Vec::new();
    for (model, session) in world.models.iter().zip(&chain.sessions) {
        let candidates = session.candidates();
        let owners: Vec<_> = match session.owner() {
            Owner::Flashback => candidates
                .iter()
                .filter(|d| matches!(d.source, Source::Flashback(_)))
                .collect(),
            Owner::Other => candidates.iter().collect(),
            _ => continue,
        };
        if !session.rofication_on_path {
            continue;
        }
        let resources = Resources::load_layers(fs, &settings_layers(&world.inputs, model))?;
        let mut consumers = Vec::new();
        if session.session == Session::I3 {
            if let Some(model) = bar::i3_bar(fs, &resources, home)? {
                consumers.extend(
                    model
                        .bar
                        .blocks
                        .into_iter()
                        .filter(|b| b.name == "rofication")
                        .map(|b| ("i3xrocks rofication blocklet", at(&b.path, Some(b.line)))),
                );
            }
        }
        if session.session == Session::Sway {
            let config = bar::sway_bar(fs, &resources, home)?;
            if let (Outcome::Loaded, Some(path)) = (config.outcome, config.path.as_deref()) {
                let session_path = model.session_path();
                for block in config.blocks.iter().filter(|b| b.block == "rofication") {
                    if let Some(guard) = block.string("if_command") {
                        if !bar::guard_allows(
                            fs,
                            guard,
                            block.string("instance").unwrap_or(""),
                            session_path.as_deref(),
                            home,
                        )? {
                            continue;
                        }
                    }
                    consumers.push(("i3status-rs rofication block", at(path, Some(block.line))));
                }
            }
        }
        consumers.extend(
            session
                .viewers
                .iter()
                .map(|(name, evidence)| (name.as_str(), evidence.clone())),
        );
        if consumers.is_empty() {
            continue;
        }
        let names: Vec<_> = owners.iter().map(|d| d.name.as_str()).collect();
        let descriptions: Vec<_> = consumers.iter().map(|(name, _)| *name).collect();
        let mut finding = Finding::new(
            NotificationConsumers::ID, Severity::Warning,
            format!("{} owns notifications in {}. The {} talk to Rofication's rofi_notification_daemon socket and show empty counts or lists while bubbles appear elsewhere.",
                    names.join(", "), the_sessions(&[session.session]), descriptions.join(", ")),
        ).with_sessions(&[session.session]);
        for evidence in owners
            .iter()
            .map(|d| d.evidence.clone())
            .chain(consumers.into_iter().map(|(_, e)| e))
        {
            finding = finding.with_evidence(evidence);
        }
        out.push(finding);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daemon_support_and_package_order() {
        assert!(!works("mako", Session::I3, false, false));
        assert!(works("swaync", Session::Sway, true, false));
        assert!(!works("notify-osd", Session::Sway, true, false));
        assert!(works("notify-osd", Session::Sway, false, false));
        assert!(!works("xfce4-notifyd", Session::Sway, true, true));
        assert!(works("xfce4-notifyd", Session::Sway, true, false));
        assert!(!works("gnome-flashback", Session::Sway, false, false));
        assert!(works("notify-osd", Session::Gnome, false, false));
        assert!(works("a-custom-daemon", Session::I3, true, false));
        assert!(older(PackageSystem::Dpkg, "1.6.0~rc1-1", "1.6.0"));
        assert!(!older(PackageSystem::Rpm, "1.6.0-1.fc44", "1.6.0"));
    }
}
