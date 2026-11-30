//! PKG-001: installed Regolith packages built for another codename than
//! the one the system's Regolith entries should name.

use doctor_core::{CheckError, Context, Finding, Severity};

use super::{MixedReleases, at_stanza, finding, of_package, read_status, regolith_codename};
use crate::apt::System;

pub(super) fn run(cx: &Context) -> Result<Vec<Finding>, CheckError> {
    let packages = read_status(cx)?;
    let system = System::read(cx)?;
    let Some(expected) = system.and_then(|s| s.expected) else {
        return Ok(Vec::new());
    };
    let mut findings = Vec::new();
    for package in packages.iter().filter(|p| p.is_present()) {
        let Some(codename) = regolith_codename(package) else {
            continue;
        };
        if codename == expected {
            continue;
        }
        let name = &package.name;
        let version = package.recorded_version().unwrap_or_default();
        findings.push(finding(
            MixedReleases::ID,
            MixedReleases::FIX_CLASS,
            Severity::Warning,
            format!(
                "{name} {version} was built for {codename}, but this system's Regolith packages should be built for {expected}"
            ),
            vec![of_package(at_stanza(package), name).with_note(codename)],
            format!(
                "Install the {expected} build of {name} from the Regolith archive for this release (`apt update`, then `apt install {name}`)."
            ),
        ));
    }
    Ok(findings)
}

#[cfg(test)]
mod tests {
    use doctor_core::Severity::Warning;

    use super::super::testing::{dpkg, installed, stanza, tuples};
    use super::*;
    use crate::apt::testing::Tree;

    fn status() -> String {
        [
            dpkg(),
            installed("regolith-desktop", "4.11.0-1regolith-resolute", &[]),
            installed("i3status-rs", "0.33.1-1regolith-noble", &[]),
            installed("ilia", "0.20.1-1regolith-testing", &[]),
            installed("i3-wm", "4.24-1", &[]),
            stanza(
                "regolith-old",
                "deinstall ok config-files",
                "",
                &["Config-Version: 1.0-1regolith-jammy"],
            ),
        ]
        .concat()
    }

    #[test]
    fn packages_built_for_another_codename() {
        let tree = Tree::new();
        tree.ubuntu("resolute")
            .file("/var/lib/dpkg/status", status());
        assert_eq!(
            tuples(&tree.run(MixedReleases)),
            [
                (
                    Warning,
                    "/var/lib/dpkg/status".into(),
                    Some(12),
                    Some("i3status-rs".into()),
                    Some("noble".into())
                ),
                (
                    Warning,
                    "/var/lib/dpkg/status".into(),
                    Some(17),
                    Some("ilia".into()),
                    Some("testing".into())
                ),
            ]
        );
    }

    #[test]
    fn derivatives_compare_with_their_base_and_unknown_systems_report_nothing() {
        let tree = Tree::new();
        tree.file(
            "/etc/os-release",
            "ID=linuxmint\nID_LIKE=\"ubuntu debian\"\nVERSION_CODENAME=xia\nUBUNTU_CODENAME=resolute\n",
        )
        .file("/var/lib/dpkg/status", status());
        assert_eq!(tree.run(MixedReleases).len(), 2);

        let tree = Tree::new();
        tree.file("/etc/os-release", "ID=arch\n")
            .file("/var/lib/dpkg/status", status());
        assert!(tree.run(MixedReleases).is_empty());
    }

    #[test]
    fn debian_testing_expects_testing_builds() {
        let tree = Tree::new();
        tree.file("/etc/os-release", "ID=debian\nVERSION_CODENAME=forky\n")
            .file("/var/lib/dpkg/status", status());
        let notes: Vec<Option<String>> = tuples(&tree.run(MixedReleases))
            .into_iter()
            .map(|t| t.4)
            .collect();
        assert_eq!(notes, [Some("resolute".into()), Some("noble".into())]);
    }
}
