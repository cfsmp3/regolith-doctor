//! PORT-001: portal backends the configuration names but that are not
//! there, backends without a D-Bus service, and a user `portals.conf`
//! ahead of Regolith's own configuration. PORT-003: a chosen backend that
//! cannot serve its interface in the session. PORT-004: a frontend older
//! than 1.17 that ignores the configuration.

use std::collections::BTreeMap;

use doctor_core::session::dbus::{self, Service};
use doctor_core::session::portal::{self, Backend, INTERFACES, PREFIX, Portals, Via};
use doctor_core::session::{SessionModel, SessionType};
use doctor_core::{CheckError, Evidence, Finding, Session, Severity};

use super::{
    Grouped, LegacyFrontend, PortalBackend, UnfitBackend, World, at, finding, the_sessions,
};
use crate::packager::Packager;

/// Whether PORT-001 reports a backend for a missing D-Bus service file:
/// its `.portal` file names a service no service file provides.
fn missing_service(services: &[Service], backend: &Backend) -> bool {
    backend
        .dbus_name
        .as_ref()
        .is_some_and(|bus| !services.iter().any(|s| &s.name == bus))
}

/// Whether PORT-001 reports an interface's line: no configuration line
/// serves the interface and every backend the files name for it is absent.
pub(super) fn listed_but_absent(portals: &Portals, iface: &str) -> bool {
    let Some(choice) = portals.choices.get(iface) else {
        return false;
    };
    !matches!(choice.via, Via::Config(..))
        && !choice.named.is_empty()
        && choice
            .named
            .iter()
            .all(|(n, _, _)| !portals.backends.contains_key(n))
}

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
                if !missing_service(&services, backend) {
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
            if listed_but_absent(&portals, iface) {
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

/// The first `xdg-desktop-portal-gnome` release that serves more than
/// `Settings` outside GNOME on Wayland, and the first one that serves
/// only `Settings` there.
const GNOME_FULL: &str = "48";
const GNOME_SETTINGS_ONLY: &str = "44";

/// Why a backend cannot serve an interface in a session (PORT-003), the
/// first matching rule winning; `None` when nothing says it cannot.
fn unfit_reason(
    world: &World,
    kind: SessionType,
    backend: &str,
    iface: &str,
) -> Option<&'static str> {
    let x11 = kind == SessionType::X11;
    match backend {
        "regolith" => Some("no-op"),
        "wlr" if x11 => Some("needs-wlroots"),
        "gnome" => {
            let inputs = &world.inputs;
            // Without the package, the backend counts as 48 or later.
            let settings_only = inputs
                .installed
                .get("xdg-desktop-portal-gnome")
                .filter(|v| !v.is_empty())
                .is_some_and(|v| {
                    !portal::older_than(inputs.system, v, GNOME_SETTINGS_ONLY)
                        && portal::older_than(inputs.system, v, GNOME_FULL)
                });
            if !x11 && settings_only && iface != "Settings" {
                return Some("settings-only");
            }
            match iface {
                "ScreenCast" => Some("needs-mutter"),
                "Screenshot" if !x11 || !inputs.is_installed("gnome-flashback") => {
                    Some("needs-gnome-shell")
                }
                _ => None,
            }
        }
        _ => None,
    }
}

/// What a PORT-003 reason means.
fn explanation(world: &World, reason: &str) -> String {
    match reason {
        "no-op" => "its interfaces are stubs that answer without doing anything".to_owned(),
        "needs-wlroots" => "it needs a wlroots compositor such as sway".to_owned(),
        "settings-only" => format!(
            "xdg-desktop-portal-gnome {} serves only Settings outside GNOME on Wayland",
            world
                .inputs
                .installed
                .get("xdg-desktop-portal-gnome")
                .map_or("44 to 47", String::as_str)
        ),
        "needs-mutter" => "screen casting needs Mutter's screen cast service".to_owned(),
        _ => "screenshots need GNOME Shell's screenshot service, which gnome-flashback provides in the X11 session".to_owned(),
    }
}

/// The backends in the order the doctor proposes them: the index of the
/// first desktop of the list their `UseIn` names, then name.
fn proposal_order<'a>(portals: &'a Portals, desktops: &[String]) -> Vec<&'a Backend> {
    let rank = |b: &Backend| {
        desktops
            .iter()
            .position(|d| b.use_in.iter().any(|u| u.eq_ignore_ascii_case(d)))
            .unwrap_or(usize::MAX)
    };
    let mut all: Vec<&Backend> = portals.backends.values().collect();
    all.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| a.name.cmp(&b.name)));
    all
}

/// What PORT-003 proposes for one session: a backend that can serve the
/// interface there, `none` for the X11 session's ScreenCast, or nothing
/// when no installed backend fits.
fn replacement(
    world: &World,
    model: &SessionModel,
    portals: &Portals,
    services: &[Service],
    iface: &str,
    chosen: &str,
) -> Option<String> {
    if model.spec.kind == SessionType::X11 && iface == "ScreenCast" {
        return Some("none".to_owned());
    }
    proposal_order(portals, &model.desktops)
        .into_iter()
        .find(|b| {
            b.name != chosen
                && b.implements(iface)
                && !missing_service(services, b)
                && unfit_reason(world, model.spec.kind, &b.name, iface).is_none()
        })
        .map(|b| b.name.clone())
}

/// The user's configuration file for a session's first desktop, where a
/// PORT-003 line goes: read before Regolith's own file.
fn user_config(world: &World, model: &SessionModel) -> String {
    let name = format!(
        "{}-portals.conf",
        model
            .desktops
            .first()
            .map_or("regolith", String::as_str)
            .to_lowercase()
    );
    let rel = format!(".config/xdg-desktop-portal/{name}");
    world
        .inputs
        .in_home(&rel)
        .unwrap_or_else(|| format!("~/{rel}"))
}

/// A PORT-003 cause's data: the `.portal` file of the backend and what
/// made each session choose it, one evidence per distinct file and line
/// in session order.
#[derive(Debug, Clone, Default)]
struct Unfit {
    portal: String,
    evidence: Vec<Evidence>,
}

/// A PORT-003 cause: the interface, the backend and the reason.
type UnfitKey = (&'static str, String, &'static str);

/// Per session of a cause, what PORT-003 proposes and where its line goes.
type SessionProposals = Vec<(Session, Option<String>, String)>;

/// PORT-003.
pub(super) fn unfit(world: &World) -> Result<Vec<Finding>, CheckError> {
    let services = dbus::services(&world.inputs)?;
    let mut grouped: Grouped<UnfitKey, ()> = Grouped::new();
    let mut details: BTreeMap<UnfitKey, Unfit> = BTreeMap::new();
    let mut proposals: BTreeMap<UnfitKey, SessionProposals> = BTreeMap::new();
    for model in &world.models {
        let session = model.spec.session;
        let kind = model.spec.kind;
        let portals = portal::evaluate(&world.inputs, model)?;
        for iface in INTERFACES {
            let choice = &portals.choices[iface];
            let Some(name) = choice.backend() else {
                continue;
            };
            let Some(backend) = portals.backends.get(name) else {
                continue;
            };
            // PORT-001 already reports a backend nothing can start.
            if missing_service(&services, backend) {
                continue;
            }
            let Some(reason) = unfit_reason(world, kind, name, iface) else {
                continue;
            };
            // Settings is served by every backend in the list: only when
            // none of them can serve it is it lost.
            if iface == "Settings"
                && choice
                    .backends
                    .iter()
                    .any(|b| unfit_reason(world, kind, b, iface).is_none())
            {
                continue;
            }
            let evidence = match &choice.via {
                Via::Config(path, line) => at(path, Some(*line)),
                _ => Evidence::file(&backend.path),
            }
            .with_note(reason);
            let key = (iface, name.to_owned(), reason);
            grouped.add(key.clone(), session, ());
            let detail = details.entry(key.clone()).or_insert_with(|| Unfit {
                portal: backend.path.clone(),
                evidence: Vec::new(),
            });
            if !detail.evidence.contains(&evidence) {
                detail.evidence.push(evidence);
            }
            let proposal = replacement(world, model, &portals, &services, iface, name);
            proposals
                .entry(key)
                .or_default()
                .push((session, proposal, user_config(world, model)));
        }
    }
    let mut out = Vec::new();
    for (key, sessions, ()) in grouped.into_iter() {
        let detail = details.remove(&key).unwrap_or_default();
        let (iface, backend, reason) = &key;
        let message = format!(
            "{iface} requests in {} go to the {backend} portal backend, which cannot serve them there ({reason}: {})",
            the_sessions(&sessions),
            explanation(world, reason)
        );
        let mut parts: Vec<String> = Vec::new();
        for (session, proposal, config) in proposals.get(&key).into_iter().flatten() {
            let line = |value: &str| format!("{PREFIX}{iface}={value}");
            parts.push(match proposal.as_deref() {
                Some("none") => format!(
                    "No backend can share the screen in the X11 session: for the {session} session, add `{}` under [preferred] in {config}.",
                    line("none")
                ),
                Some(other) => format!(
                    "For the {session} session, add `{}` under [preferred] in {config} to use the installed {other} backend.",
                    line(other)
                ),
                None => format!(
                    "No installed backend can serve {iface} in the {session} session."
                ),
            });
        }
        if *reason == "no-op" {
            if let Some(package) = world.inputs.owner(&detail.portal)? {
                let command = Packager(world.inputs.system).remove(&package);
                parts.push(format!(
                    "{} comes from {package}; removing it (`{command}`) stops the backend being chosen.",
                    detail.portal
                ));
            }
        }
        out.push(finding(
            UnfitBackend::ID,
            Severity::Warning,
            &sessions,
            message,
            detail.evidence,
            UnfitBackend::FIX_CLASS,
            parts.join(" "),
        ));
    }
    Ok(out)
}

#[derive(Debug, Clone)]
struct Legacy {
    version: String,
    portal: Option<String>,
}

/// The names of a choice for a PORT-004 message: `none` for nothing.
fn listed(backends: &[String]) -> String {
    if backends.is_empty() {
        "none".to_owned()
    } else {
        backends.join(", ")
    }
}

/// PORT-004.
pub(super) fn legacy(world: &World) -> Result<Vec<Finding>, CheckError> {
    let mut grouped: Grouped<(String, Vec<String>), Legacy> = Grouped::new();
    for model in &world.models {
        let portals = portal::evaluate(&world.inputs, model)?;
        if portals.frontend.reads_configuration {
            continue;
        }
        let Some(first) = portals.ignored.first() else {
            continue;
        };
        let current = portal::evaluate_current(&world.inputs, model)?;
        let mut differences = Vec::new();
        let mut taker: Option<String> = None;
        for iface in INTERFACES {
            let (old, new) = (&portals.choices[iface], &current.choices[iface]);
            let differs = if iface == "Settings" {
                old.backends != new.backends
            } else {
                old.backend() != new.backend()
            };
            if !differs {
                continue;
            }
            let (old, new) = if iface == "Settings" {
                (listed(&old.backends), listed(&new.backends))
            } else {
                (
                    old.backend().unwrap_or("none").to_owned(),
                    new.backend().unwrap_or("none").to_owned(),
                )
            };
            if differences.is_empty() {
                taker = portals.choices[iface]
                    .backend()
                    .and_then(|b| portals.backends.get(b))
                    .map(|b| b.path.clone());
            }
            differences.push(format!("{iface}: {old} instead of {new}"));
        }
        if differences.is_empty() {
            continue;
        }
        grouped.add(
            (first.clone(), differences),
            model.spec.session,
            Legacy {
                version: portals.frontend.version.clone().unwrap_or_default(),
                portal: taker,
            },
        );
    }
    let mut out = Vec::new();
    for ((first, differences), sessions, detail) in grouped.into_iter() {
        let message = format!(
            "xdg-desktop-portal {} is older than 1.17 and reads no configuration file, so {first} is ignored in {} and backends are chosen by UseIn: {}",
            detail.version,
            the_sessions(&sessions),
            differences.join("; ")
        );
        let mut fix =
            "Upgrade xdg-desktop-portal to 1.17 or later, which reads the configuration".to_owned();
        if let Some(path) = &detail.portal {
            if let Some(package) = world.inputs.owner(path)? {
                let command = Packager(world.inputs.system).remove(&package);
                fix.push_str(&format!(
                    ", or remove {package} (`{command}`), whose {path} takes the first of these interfaces"
                ));
            }
        }
        fix.push('.');
        out.push(finding(
            LegacyFrontend::ID,
            Severity::Warning,
            &sessions,
            message,
            vec![
                Evidence::file(&first).with_note(format!("xdg-desktop-portal {}", detail.version)),
            ],
            LegacyFrontend::FIX_CLASS,
            fix,
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use doctor_core::testutil::TempTree;

    use super::super::fixture::{self, backend, package, regolith};
    use super::*;

    /// `(interface or message start, sessions, path, line, note)` of a
    /// finding.
    type Row = (String, Vec<Session>, String, Option<u32>, String);

    /// The rows of every finding of a check.
    fn rows(check: &dyn doctor_core::Check, tree: &TempTree) -> Vec<Row> {
        fixture::run(check, tree)
            .into_iter()
            .map(|f| {
                let e = &f.evidence[0];
                (
                    f.message.split(' ').next().unwrap().to_owned(),
                    f.sessions.clone(),
                    e.path.clone().unwrap_or_default(),
                    e.line,
                    e.note.clone().unwrap_or_default(),
                )
            })
            .collect()
    }

    fn summaries(check: &dyn doctor_core::Check, tree: &TempTree) -> Vec<String> {
        fixture::run(check, tree)
            .into_iter()
            .map(|f| f.fixes[0].summary.clone())
            .collect()
    }

    const REGOLITH_PORTAL: &str = "/usr/share/xdg-desktop-portal/portals/regolith.portal";

    #[test]
    fn only_interfaces_with_named_but_missing_backends_are_reported() {
        let tree = regolith("");
        let conf = "/usr/share/xdg-desktop-portal/regolith-portals.conf";
        tree.file(
            conf,
            "[preferred]\ndefault=gtk\norg.freedesktop.impl.portal.Secret=gnome-keyring\n",
        );
        let world = World::read(&fixture::context(&tree)).unwrap();
        let model = world
            .models
            .iter()
            .find(|m| m.spec.session == Session::I3)
            .unwrap();
        let portals = portal::evaluate(&world.inputs, model).unwrap();
        assert!(listed_but_absent(&portals, "Secret"));
        assert!(!listed_but_absent(&portals, "NotAnInterface"));
        backend(&tree, "gnome-keyring", "Secret", None);
        let portals = portal::evaluate(&world.inputs, model).unwrap();
        assert!(!listed_but_absent(&portals, "Secret"));
    }

    /// The retired Regolith backend, shipped by its package.
    fn with_regolith_backend(tree: &TempTree, extra_status: &str) {
        tree.file(
            "/var/lib/dpkg/status",
            format!(
                "{}{}{extra_status}",
                std::fs::read_to_string(tree.path("/var/lib/dpkg/status")).unwrap(),
                package("xdg-desktop-portal-regolith", "0.3.11-2")
            ),
        )
        .file(
            "/var/lib/dpkg/info/xdg-desktop-portal-regolith.list",
            format!("/usr\n{REGOLITH_PORTAL}\n"),
        );
        backend(
            tree,
            "regolith",
            "FileChooser;Screenshot;ScreenCast;Settings",
            Some("regolith"),
        );
    }

    #[test]
    fn the_regolith_backend_is_a_no_op_wherever_it_is_chosen() {
        let tree = regolith("");
        with_regolith_backend(&tree, "");
        tree.file(
            "/usr/share/xdg-desktop-portal/regolith-portals.conf",
            "[preferred]\ndefault=gtk\norg.freedesktop.impl.portal.Settings=regolith\n",
        );
        let conf = "/usr/share/xdg-desktop-portal/regolith-portals.conf";
        let row = |iface: &str, path: &str, line| {
            (
                iface.to_owned(),
                vec![Session::I3],
                path.to_owned(),
                line,
                "no-op".to_owned(),
            )
        };
        assert_eq!(
            rows(&UnfitBackend, &tree),
            [
                row("ScreenCast", REGOLITH_PORTAL, None),
                row("Screenshot", REGOLITH_PORTAL, None),
                row("Settings", conf, Some(3)),
            ]
        );
        let fixes = summaries(&UnfitBackend, &tree);
        let file = "/home/user/.config/xdg-desktop-portal/regolith-portals.conf";
        assert!(fixes[0].starts_with(&format!("No backend can share the screen in the X11 session: for the i3 session, add `org.freedesktop.impl.portal.ScreenCast=none` under [preferred] in {file}.")), "{}", fixes[0]);
        assert!(
            fixes[1].starts_with("No installed backend can serve Screenshot in the i3 session."),
            "{}",
            fixes[1]
        );
        assert!(
            fixes[2].contains("`org.freedesktop.impl.portal.Settings=gtk`"),
            "{}",
            fixes[2]
        );
        for fix in &fixes {
            assert!(fix.ends_with(&format!("{REGOLITH_PORTAL} comes from xdg-desktop-portal-regolith; removing it (`sudo apt remove xdg-desktop-portal-regolith`) stops the backend being chosen.")), "{fix}");
        }
        // Settings served by gtk as well: not lost.
        tree.file(
            "/usr/share/xdg-desktop-portal/regolith-portals.conf",
            "[preferred]\ndefault=gtk\norg.freedesktop.impl.portal.Settings=regolith;gtk\n",
        );
        assert_eq!(rows(&UnfitBackend, &tree).len(), 2);
        // A backend nothing can start is PORT-001's.
        std::fs::remove_file(tree.path(
            "/usr/share/dbus-1/services/org.freedesktop.impl.portal.desktop.regolith.service",
        ))
        .unwrap();
        assert_eq!(rows(&UnfitBackend, &tree), []);
        assert!(
            rows(&PortalBackend, &tree)
                .iter()
                .all(|r| r.2 == REGOLITH_PORTAL)
        );
    }

    /// sway configured for the gnome backend, at `version` (none: not
    /// installed); the interfaces and reasons PORT-003 gives sway.
    fn gnome_on_sway(
        version: Option<&str>,
        flashback: bool,
    ) -> Vec<(String, String, Vec<Session>)> {
        let extra = version.map_or(String::new(), |v| package("xdg-desktop-portal-gnome", v));
        let tree = regolith(&extra);
        if !flashback {
            tree.file(
                "/var/lib/dpkg/status",
                format!(
                    "{}{}{extra}",
                    package("regolith-session-flashback", "1.0-1"),
                    package("regolith-session-sway", "1.0-1")
                ),
            );
        }
        backend(
            &tree,
            "gnome",
            "FileChooser;AppChooser;Screenshot;ScreenCast;Settings",
            Some("gnome"),
        );
        tree.file(
            "/usr/share/xdg-desktop-portal/regolith-wayland-portals.conf",
            "[preferred]\ndefault=gnome;gtk\n",
        );
        fixture::run(&UnfitBackend, &tree)
            .into_iter()
            .map(|f| {
                let iface = f.message.split(' ').next().unwrap().to_owned();
                (iface, f.evidence[0].note.clone().unwrap(), f.sessions)
            })
            .collect()
    }

    #[test]
    fn the_gnome_backend_by_version_and_session() {
        let row = |iface: &str, reason: &str, sessions: &[Session]| {
            (iface.to_owned(), reason.to_owned(), sessions.to_vec())
        };
        let sway = [Session::Sway];
        // 44 to 47: everything but Settings.
        for version in ["44.2-1", "46.2-1ubuntu1", "47.0-1"] {
            assert_eq!(
                gnome_on_sway(Some(version), true),
                [
                    row("AppChooser", "settings-only", &sway),
                    row("FileChooser", "settings-only", &sway),
                    row("ScreenCast", "settings-only", &sway),
                    row("Screenshot", "settings-only", &sway),
                ],
                "{version}"
            );
        }
        // Earlier and later releases, or no package: the shell services.
        for version in [Some("43.1-2"), Some("48.0-1"), Some("1:46.0-1"), None] {
            assert_eq!(
                gnome_on_sway(version, true),
                [
                    row("ScreenCast", "needs-mutter", &sway),
                    row("Screenshot", "needs-gnome-shell", &sway),
                ],
                "{version:?}"
            );
        }
        // Without gnome-flashback the X11 session's Screenshot is lost too.
        assert_eq!(
            gnome_on_sway(None, false),
            [
                row("ScreenCast", "needs-mutter", &sway),
                row(
                    "Screenshot",
                    "needs-gnome-shell",
                    &[Session::I3, Session::Sway]
                ),
            ]
        );
    }

    #[test]
    fn a_merged_warning_names_each_sessions_line() {
        let tree = regolith("");
        backend(&tree, "gnome", "ScreenCast;Settings", Some("gnome"));
        let x11 = "/usr/share/xdg-desktop-portal/regolith-portals.conf";
        let wayland = "/usr/share/xdg-desktop-portal/regolith-wayland-portals.conf";
        tree.file(
            x11,
            "[preferred]\ndefault=gtk\norg.freedesktop.impl.portal.ScreenCast=gnome\n",
        )
        .file(
            wayland,
            "[preferred]\ndefault=wlr;gtk\n# casting\norg.freedesktop.impl.portal.ScreenCast=gnome\n",
        );
        let findings = fixture::run(&UnfitBackend, &tree);
        assert_eq!(findings.len(), 1, "{findings:#?}");
        assert_eq!(findings[0].sessions, [Session::I3, Session::Sway]);
        let evidence: Vec<(Option<String>, Option<u32>, Option<String>)> = findings[0]
            .evidence
            .iter()
            .map(|e| (e.path.clone(), e.line, e.note.clone()))
            .collect();
        let note = Some("needs-mutter".to_owned());
        assert_eq!(
            evidence,
            [
                (Some(x11.to_owned()), Some(3), note.clone()),
                (Some(wayland.to_owned()), Some(4), note),
            ]
        );
        // The same line for both: one evidence.
        std::fs::remove_file(tree.path(x11)).unwrap();
        std::fs::remove_file(tree.path(wayland)).unwrap();
        tree.file(
            "/home/user/.config/xdg-desktop-portal/portals.conf",
            "[preferred]\ndefault=gtk\norg.freedesktop.impl.portal.ScreenCast=gnome\n",
        );
        let findings = fixture::run(&UnfitBackend, &tree);
        assert_eq!(findings.len(), 1, "{findings:#?}");
        assert_eq!(findings[0].evidence.len(), 1);
        assert_eq!(findings[0].evidence[0].line, Some(3));
    }

    #[test]
    fn the_wlr_backend_in_the_x11_session_and_merged_proposals() {
        let tree = regolith("");
        tree.file(
            "/home/user/.config/xdg-desktop-portal/portals.conf",
            "[preferred]\ndefault=gtk;wlr\n",
        );
        let user = "/home/user/.config/xdg-desktop-portal/portals.conf";
        let row = |iface: &str| {
            (
                iface.to_owned(),
                vec![Session::I3],
                user.to_owned(),
                Some(2),
                "needs-wlroots".to_owned(),
            )
        };
        assert_eq!(
            rows(&UnfitBackend, &tree),
            [row("ScreenCast"), row("Screenshot")]
        );
        // gnome for ScreenCast in both sessions: one finding, a proposal
        // per session.
        let tree = regolith("");
        backend(&tree, "gnome", "ScreenCast", Some("gnome"));
        for conf in ["regolith-portals.conf", "regolith-wayland-portals.conf"] {
            tree.file(
                &format!("/usr/share/xdg-desktop-portal/{conf}"),
                "[preferred]\ndefault=gtk\norg.freedesktop.impl.portal.ScreenCast=gnome\n",
            );
        }
        let found = fixture::run(&UnfitBackend, &tree);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].sessions, [Session::I3, Session::Sway]);
        assert_eq!(
            found[0].message,
            "ScreenCast requests in the i3 and sway sessions go to the gnome portal backend, which cannot serve them there (needs-mutter: screen casting needs Mutter's screen cast service)"
        );
        assert_eq!(
            found[0].fixes[0].summary,
            "No backend can share the screen in the X11 session: for the i3 session, add `org.freedesktop.impl.portal.ScreenCast=none` under [preferred] in /home/user/.config/xdg-desktop-portal/regolith-portals.conf. For the sway session, add `org.freedesktop.impl.portal.ScreenCast=wlr` under [preferred] in /home/user/.config/xdg-desktop-portal/regolith-wayland-portals.conf to use the installed wlr backend."
        );
    }

    #[test]
    fn a_fresh_install_gives_nothing() {
        let tree = regolith("");
        backend(
            &tree,
            "gnome",
            "FileChooser;AppChooser;Screenshot;ScreenCast;Settings",
            Some("gnome"),
        );
        let tree_status = format!(
            "{}{}",
            std::fs::read_to_string(tree.path("/var/lib/dpkg/status")).unwrap(),
            package("xdg-desktop-portal", "1.20.3-1")
                + &package("xdg-desktop-portal-gnome", "50.0-1")
        );
        tree.file("/var/lib/dpkg/status", tree_status);
        assert_eq!(rows(&UnfitBackend, &tree), []);
        assert_eq!(rows(&LegacyFrontend, &tree), []);
    }

    /// A Debian 12 system: frontend `version`, the Regolith backend and
    /// the gtk backend's package listing its file.
    fn debian12(version: &str) -> TempTree {
        let tree = regolith(&package("xdg-desktop-portal", version));
        with_regolith_backend(&tree, &package("xdg-desktop-portal-gtk", "1.14.1-1"));
        tree.file(
            "/var/lib/dpkg/info/xdg-desktop-portal-gtk.list",
            "/usr/share/xdg-desktop-portal/portals/gtk.portal\n",
        );
        tree
    }

    #[test]
    fn an_old_frontend_ignores_the_configuration() {
        let tree = debian12("1.16.0-2");
        let note = "xdg-desktop-portal 1.16.0-2".to_owned();
        let x11 = "/usr/share/xdg-desktop-portal/regolith-portals.conf";
        let wayland = "/usr/share/xdg-desktop-portal/regolith-wayland-portals.conf";
        assert_eq!(
            rows(&LegacyFrontend, &tree),
            [
                (
                    "xdg-desktop-portal".to_owned(),
                    vec![Session::I3],
                    x11.to_owned(),
                    None,
                    note.clone()
                ),
                (
                    "xdg-desktop-portal".to_owned(),
                    vec![Session::Sway],
                    wayland.to_owned(),
                    None,
                    note.clone()
                ),
            ]
        );
        let found = fixture::run(&LegacyFrontend, &tree);
        assert!(
            found[0].message.ends_with(": FileChooser: regolith instead of gtk; ScreenCast: regolith instead of none; Settings: regolith, gtk instead of gtk"),
            "{}",
            found[0].message
        );
        assert!(
            found[1]
                .message
                .ends_with(": Settings: gtk, regolith instead of gtk"),
            "{}",
            found[1].message
        );
        // The first difference's backend: regolith on X11, the first of
        // the Settings list (gtk) on Wayland.
        assert!(
            found[0].fixes[0]
                .summary
                .contains("remove xdg-desktop-portal-regolith")
        );
        assert!(
            found[1].fixes[0]
                .summary
                .contains("remove xdg-desktop-portal-gtk")
        );
        // The regolith backend, chosen by UseIn, is no-op: PORT-003.
        assert!(
            rows(&UnfitBackend, &tree)
                .iter()
                .all(|r| r.2 == REGOLITH_PORTAL && r.4 == "no-op")
        );
        // A user portals.conf: no PORT-001 shadow, PORT-004 names it.
        tree.file(
            "/home/user/.config/xdg-desktop-portal/portals.conf",
            "[preferred]\norg.freedesktop.impl.portal.Settings=gtk\n",
        );
        assert_eq!(rows(&PortalBackend, &tree), []);
        assert!(
            rows(&LegacyFrontend, &tree)
                .iter()
                .all(|r| r.2 == "/home/user/.config/xdg-desktop-portal/portals.conf")
        );
        // 1.17 and later, an epoch, or no frontend package: nothing.
        for version in ["1.17.0-1", "1:1.16.0-1", "1.18.4-1"] {
            assert_eq!(rows(&LegacyFrontend, &debian12(version)), [], "{version}");
        }
        let tree = regolith("");
        with_regolith_backend(&tree, "");
        assert_eq!(rows(&LegacyFrontend, &tree), []);
    }

    #[test]
    fn port_001_judges_the_legacy_choice() {
        let tree = debian12("1.16.99-1");
        std::fs::remove_file(tree.path(
            "/usr/share/dbus-1/services/org.freedesktop.impl.portal.desktop.regolith.service",
        ))
        .unwrap();
        let found = rows(&PortalBackend, &tree);
        assert!(!found.is_empty());
        assert!(found.iter().all(
            |r| r.2 == REGOLITH_PORTAL && r.4 == "org.freedesktop.impl.portal.desktop.regolith"
        ));
        assert_eq!(rows(&UnfitBackend, &tree), []);
    }
}
