use doctor_core::gvariant::Value;
use doctor_core::installed::{PackageSystem, rpm_packages};
use doctor_core::session::Inputs;
use doctor_core::{CheckError, Evidence, Finding, FsError, Session, Severity, rpmdb};

use super::{Facts, Key, MANAGER, POWERD, SCHEMA, finding, setting_evidence};
use crate::pkg::features::recommends_package;
use crate::power::{FLASHBACK, FLASHBACK_SCHEMA, units::links_to_null};

pub(super) const MONITOR: &str = "/usr/share/gvfs/remote-volume-monitors/udisks2.monitor";
const MEDIA_SCHEMA: &str =
    "/usr/share/glib-2.0/schemas/org.gnome.desktop.media-handling.gschema.xml";
const UDISKS: &str = "udisks2";
const MASKS: [&str; 2] = [
    "/etc/systemd/system/udisks2.service",
    "/run/systemd/system/udisks2.service",
];
const BACKENDS: [&str; 2] = ["gvfs-mtp", "gvfs-gphoto2"];

#[derive(Clone)]
pub(super) struct Problem {
    kind: &'static str,
    message: &'static str,
    evidence: Evidence,
}

impl Problem {
    fn report(&self, session: Session) -> Finding {
        finding(
            1,
            self.kind,
            Severity::Warning,
            &[session],
            self.message,
            [self.evidence.clone()],
        )
    }
}

pub(super) fn flashback_problem(
    component: Result<(), Evidence>,
    manager: Option<&Key>,
) -> Option<Problem> {
    let evidence = match (component, manager) {
        (Err(mut evidence), _) => {
            let detail = evidence.note.take().unwrap_or_default();
            evidence.with_note(format!("{MANAGER} cannot run: {detail}"))
        }
        (Ok(()), Some(key)) if key.effective.value == Value::Bool(true) => return None,
        (Ok(()), Some(key)) => setting_evidence(&key.effective, FLASHBACK, MANAGER),
        (Ok(()), None) => Evidence::file(FLASHBACK_SCHEMA)
            .with_note(format!("{FLASHBACK} {MANAGER} is not an installed key")),
    };
    Some(Problem {
        kind: "automount-manager",
        message: "GNOME Flashback's automount manager is unavailable",
        evidence,
    })
}

pub(super) fn sway_problem(
    startup: Option<Evidence>,
    marker: bool,
    schema: bool,
    monitor: bool,
) -> Option<Problem> {
    let (kind, message, evidence) = if let Some(startup) = startup {
        (
            "powerd-not-started",
            "sway has no automounter because regolith-powerd does not start",
            startup,
        )
    } else if !marker {
        (
            "no-automount",
            "This build of regolith-powerd cannot automount",
            Evidence::file(POWERD).with_note("Automount module marker missing"),
        )
    } else if !schema {
        (
            "no-schema",
            "powerd cannot read the removable media preferences",
            Evidence::file(MEDIA_SCHEMA).with_note(format!("{SCHEMA} is not installed")),
        )
    } else if !monitor {
        (
            "no-monitor",
            "powerd cannot see removable volumes. Check the gvfs installation.",
            Evidence::file(MONITOR)
                .with_note("Install or repair gvfs (gvfs-daemons on Debian-family systems)"),
        )
    } else {
        return None;
    };
    Some(Problem {
        kind,
        message,
        evidence,
    })
}

fn package_record(inputs: &Inputs) -> Result<&'static str, FsError> {
    Ok(match inputs.system {
        PackageSystem::Dpkg => "/var/lib/dpkg/status",
        PackageSystem::Rpm => {
            rpmdb::locate(&inputs.fs)?.unwrap_or("/usr/lib/sysimage/rpm/rpmdb.sqlite")
        }
    })
}

pub(super) fn udisks_problem(inputs: &Inputs) -> Result<Option<Problem>, FsError> {
    let evidence = if !inputs.is_installed(UDISKS) {
        Some(Evidence::file(package_record(inputs)?).with_note("udisks2 is not installed"))
    } else {
        let mut mask = None;
        for path in MASKS {
            if links_to_null(&inputs.fs, path)? {
                mask = Some(Evidence::file(path).with_note("udisks2.service is masked"));
                break;
            }
        }
        mask
    };
    Ok(evidence.map(|evidence| Problem {
        kind: UDISKS,
        message: "Removable media cannot be mounted through udisks2",
        evidence,
    }))
}

fn phone_backends(inputs: &Inputs) -> Result<Vec<&'static str>, FsError> {
    if inputs.system != PackageSystem::Rpm || !inputs.is_installed("regolith-desktop") {
        return Ok(Vec::new());
    }
    let Some(packages) = rpm_packages(&inputs.fs)? else {
        return Ok(Vec::new());
    };
    Ok(BACKENDS
        .into_iter()
        .filter(|backend| {
            !inputs.is_installed(backend)
                && packages
                    .iter()
                    .filter(|p| p.name == "regolith-desktop")
                    .any(|p| {
                        p.recommends
                            .iter()
                            .any(|entry| recommends_package(entry, backend))
                    })
        })
        .collect())
}

pub(super) fn check(facts: &Facts, selected: Option<Session>) -> Result<Vec<Finding>, CheckError> {
    let mut findings = facts
        .selected(selected)
        .filter_map(|session| {
            session
                .warning
                .as_ref()
                .map(|p| p.report(session.model.spec.session))
        })
        .collect::<Vec<_>>();
    let sessions: Vec<_> = facts
        .selected(selected)
        .map(|session| session.model.spec.session)
        .collect();
    if !sessions.is_empty() {
        let missing = phone_backends(&facts.inputs)?;
        if !missing.is_empty() {
            findings.push(finding(
                1,
                "phone-camera",
                Severity::Info,
                &sessions,
                "Some phones or cameras may be unavailable without their GVfs backend",
                [
                    Evidence::file(package_record(&facts.inputs)?).with_note(format!(
                        "regolith-desktop recommends {} but these packages are absent",
                        missing.join(", ")
                    )),
                ],
            ));
        }
    }
    Ok(findings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use doctor_core::testutil::{Rpm, TempTree, rpm_database};
    use doctor_core::{Context, RootFs};

    #[test]
    fn sway_mount_failures_have_precedence() {
        let cases = [
            (
                Some(Evidence::file(POWERD)),
                false,
                false,
                false,
                "powerd-not-started",
            ),
            (None, false, false, false, "no-automount"),
            (None, true, false, false, "no-schema"),
            (None, true, true, false, "no-monitor"),
        ];
        for (startup, marker, schema, monitor, kind) in cases {
            assert_eq!(
                sway_problem(startup, marker, schema, monitor).unwrap().kind,
                kind
            );
        }
        assert!(sway_problem(None, true, true, true).is_none());
    }

    #[test]
    fn missing_flashback_setting_names_the_key() {
        let problem = flashback_problem(Ok(()), None).unwrap();
        assert_eq!(problem.kind, MANAGER);
        assert!(problem.evidence.note.unwrap().contains(MANAGER));
    }

    #[test]
    fn udisks_package_and_both_masks() {
        let tree = TempTree::new();
        let read = || Inputs::read(&Context::new(RootFs::new(tree.root()).unwrap())).unwrap();
        let missing = udisks_problem(&read()).unwrap().unwrap();
        assert_eq!(missing.kind, UDISKS);
        tree.file(
            "/var/lib/dpkg/status",
            "Package: udisks2\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1\n",
        );
        assert!(udisks_problem(&read()).unwrap().is_none());
        for path in MASKS.into_iter().rev() {
            tree.link(path, "/dev/null");
            assert_eq!(
                udisks_problem(&read())
                    .unwrap()
                    .unwrap()
                    .evidence
                    .path
                    .as_deref(),
                Some(path)
            );
        }
    }

    #[test]
    fn removed_rpm_database_cannot_supply_backend_recommendations() {
        let tree = TempTree::new();
        let database = "/usr/lib/sysimage/rpm/rpmdb.sqlite";
        let mut desktop = Rpm::regolith("regolith-desktop");
        desktop.recommends = vec!["gvfs-mtp".into()];
        tree.file("/etc/os-release", "ID=fedora\n")
            .file(database, rpm_database(&[desktop]));
        let inputs = Inputs::read(&Context::new(RootFs::new(tree.root()).unwrap())).unwrap();
        assert_eq!(phone_backends(&inputs).unwrap(), ["gvfs-mtp"]);
        std::fs::remove_file(tree.path(database)).unwrap();
        assert!(phone_backends(&inputs).unwrap().is_empty());
        assert_eq!(package_record(&inputs).unwrap(), database);
    }
}
