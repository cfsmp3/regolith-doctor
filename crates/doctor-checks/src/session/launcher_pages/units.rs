//! Static availability of the services ilia asks for.

use std::collections::BTreeMap;

use doctor_core::session::join;
use doctor_core::{CheckError, Evidence, FileKind, Finding, FixClass, FsError, RootFs, Severity};

use crate::power::units::links_to_null;
use crate::session::services::units::{SYSTEM_DIR, system_enablement};

use super::{Marker, Model, PANELS};

pub(in crate::session) const PACKAGED_SYSTEM_DIRS: [&str; 2] =
    ["/usr/lib/systemd/system", "/lib/systemd/system"];
const NETWORK: &str = "NetworkManager.service";
pub(super) const BLUETOOTH: &str = "bluetooth.service";
pub(super) const BLUEZ_ALIAS: &str = "dbus-org.bluez.service";
const PPD: &str = "power-profiles-daemon.service";
const TUNED_PPD: &str = "tuned-ppd.service";
const TUNED: &str = "tuned.service";
const PPD_CONFLICTS: [&str; 3] = [
    "tlp.service",
    "auto-cpufreq.service",
    "system76-power.service",
];
const TUNED_CONFLICTS: [&str; 3] = ["tlp.service", "auto-cpufreq.service", "cpupower.service"];

#[derive(Clone)]
pub(super) enum SystemUnit {
    Available(String),
    Unavailable(Evidence),
}

impl SystemUnit {
    pub(super) fn read(fs: &RootFs, name: &str, alias: Option<&str>) -> Result<Self, FsError> {
        let mask = join(SYSTEM_DIR, name);
        if links_to_null(fs, &mask)? {
            return Ok(Self::Unavailable(
                Evidence::file(mask).with_note(format!("{name} is masked")),
            ));
        }
        for dir in [SYSTEM_DIR].into_iter().chain(PACKAGED_SYSTEM_DIRS) {
            let path = join(dir, name);
            if fs.kind(&path)? == FileKind::File {
                return Ok(match system_enablement(fs, name, alias)? {
                    Some(link) => Self::Available(link),
                    None => Self::Unavailable(
                        Evidence::file(path).with_note(format!("{name} is not enabled")),
                    ),
                });
            }
        }
        Ok(Self::Unavailable(
            Evidence::file(join(PACKAGED_SYSTEM_DIRS[0], name))
                .with_note(format!("{name} is not installed")),
        ))
    }

    pub(super) fn problem(self) -> Option<Evidence> {
        match self {
            Self::Available(_) => None,
            Self::Unavailable(evidence) => Some(evidence),
        }
    }
}

fn power_problem(
    mut unit: impl FnMut(&'static str) -> Result<SystemUnit, FsError>,
) -> Result<Option<Vec<Evidence>>, FsError> {
    let mut missing = Vec::new();
    let mut conflicts = BTreeMap::new();
    for (provider, rules) in [(PPD, PPD_CONFLICTS), (TUNED_PPD, TUNED_CONFLICTS)] {
        if let Some(problem) = unit(provider)?.problem() {
            missing.push(problem);
            continue;
        }
        if provider == TUNED_PPD {
            if let Some(problem) = unit(TUNED)?.problem() {
                missing.push(problem);
                continue;
            }
        }
        let mut clean = true;
        for name in rules {
            if let SystemUnit::Available(link) = unit(name)? {
                clean = false;
                conflicts.insert(
                    name,
                    Evidence::file(link)
                        .with_note(format!("{name} conflicts with the power panel's provider")),
                );
            }
        }
        if clean {
            return Ok(None);
        }
    }
    Ok(Some(if conflicts.is_empty() {
        missing
    } else {
        conflicts.into_values().collect()
    }))
}

pub(super) fn panels(model: &Model) -> Result<Vec<Finding>, CheckError> {
    let Some(marker) = model.markers()?.path(Marker::Panels) else {
        return Ok(Vec::new());
    };
    let mut findings = Vec::new();
    for session in model.sessions() {
        let session = session.spec.session;
        let bound = model.bound(session);
        for (page, unit, alias) in [
            (
                "wifi",
                NETWORK,
                Some("dbus-org.freedesktop.NetworkManager.service"),
            ),
            ("bluetooth", BLUETOOTH, Some(BLUEZ_ALIAS)),
            ("power", PPD, None),
        ] {
            let Some(binding) = bound.get(page) else {
                continue;
            };
            let problem = if page == "power" {
                power_problem(|name| model.system_unit(name, None))?
            } else {
                model
                    .system_unit(unit, alias)?
                    .problem()
                    .map(|evidence| vec![evidence])
            };
            if let Some(problem) = problem {
                let mut evidence = binding.clone();
                evidence.push(Evidence::file(marker).with_note("ilia supports quick panels"));
                evidence.extend(problem);
                findings.push(super::super::finding(
                    PANELS,
                    Severity::Warning,
                    &[session],
                    format!("The bound ilia {page} panel has no working service"),
                    evidence,
                    FixClass::ReportOnly,
                    "Check the system services named in the evidence.",
                ));
            }
        }
    }
    Ok(findings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use doctor_core::testutil::TempTree;

    #[test]
    fn availability_uses_wants_and_alias_links_but_a_mask_wins() {
        let tree = TempTree::new();
        let vendor = "/lib/systemd/system/bluetooth.service";
        let wants = "/etc/systemd/system/bluetooth.target.wants/bluetooth.service";
        let alias = "dbus-org.bluez.service";
        let alias_path = join(SYSTEM_DIR, alias);
        let mask = join(SYSTEM_DIR, BLUETOOTH);
        tree.file(vendor, "[Unit]\n");
        let fs = RootFs::new(tree.root()).unwrap();
        let read = || SystemUnit::read(&fs, BLUETOOTH, Some(alias)).unwrap();
        assert!(read().problem().is_some());
        tree.link(wants, vendor);
        assert!(matches!(read(), SystemUnit::Available(path) if path == wants));
        tree.link(&alias_path, vendor);
        assert!(matches!(read(), SystemUnit::Available(path) if path == alias_path));
        tree.link(&mask, "/dev/null");
        assert_eq!(
            read().problem().unwrap().path.as_deref(),
            Some(mask.as_str())
        );
    }

    #[test]
    fn a_clean_provider_wins_and_a_shared_conflict_is_listed_once() {
        let read = |names: &[&str]| {
            power_problem(|name| {
                Ok(if names.contains(&name) {
                    SystemUnit::Available(format!("/enable/{name}"))
                } else {
                    SystemUnit::Unavailable(Evidence::file(format!("/absent/{name}")))
                })
            })
            .unwrap()
        };
        assert!(read(&[PPD, TUNED_PPD, TUNED, "system76-power.service"]).is_none());
        assert_eq!(read(&[TUNED_PPD]).unwrap().len(), 2);
        assert_eq!(
            read(&[PPD, TUNED_PPD, TUNED, "tlp.service"]).unwrap(),
            [Evidence::file("/enable/tlp.service")
                .with_note("tlp.service conflicts with the power panel's provider")]
        );
    }
}
