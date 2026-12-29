//! PKG-001: installed Regolith packages built for another codename than
//! the one the system's Regolith entries should name.

use doctor_core::{CheckError, Context, Finding, Severity, dpkg::Package};

use super::{
    MixedReleases, at_stanza, bare_build, finding, of_package, read_status, regolith_codename,
    tables,
};
use crate::apt::System;

pub(super) fn has_current(packages: &[Package], expected: &str) -> bool {
    packages
        .iter()
        .any(|p| p.is_present() && regolith_codename(p) == Some(expected))
}

pub(super) fn classify<'a>(package: &'a Package, expected: &str, current: bool) -> Option<&'a str> {
    if !package.is_present() {
        return None;
    }
    match regolith_codename(package) {
        Some(codename) if codename != expected => Some(codename),
        None if current && bare_build(package) && tables::obsolete(&package.name).is_none() => {
            Some("older-build")
        }
        _ => None,
    }
}

pub(super) fn run(cx: &Context) -> Result<Vec<Finding>, CheckError> {
    let packages = read_status(cx)?;
    let system = System::read(cx)?;
    let Some(expected) = system.and_then(|s| s.expected) else {
        return Ok(Vec::new());
    };
    let current = has_current(&packages, &expected);
    let mut findings = Vec::new();
    for package in &packages {
        let Some(note) = classify(package, &expected, current) else {
            continue;
        };
        let name = &package.name;
        let version = package.recorded_version().unwrap_or_default();
        let message = match regolith_codename(package) {
            Some(codename) => format!(
                "{name} {version} was built for {codename}, but this system's Regolith packages should be built for {expected}"
            ),
            None => format!("{name} {version} was built for an older Regolith release"),
        };
        findings.push(finding(
            MixedReleases::ID,
            MixedReleases::FIX_CLASS,
            Severity::Warning,
            message,
            vec![of_package(at_stanza(package), name).with_note(note)],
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

    #[test]
    fn unqualified_builds_warn_alongside_builds_for_the_current_codename() {
        let tree = Tree::new();
        let older = installed("regolith-desktop", "4.3.0-1regolith", &[]);
        let obsolete = installed("i3-gaps-wm", "1.0-1regolith", &[]);
        tree.ubuntu("resolute").file(
            "/var/lib/dpkg/status",
            [&older, &obsolete].map(String::as_str).concat(),
        );
        assert!(tree.run(MixedReleases).is_empty());

        let current = installed("ilia", "0.20.1-1regolith-resolute", &[]);
        tree.file("/var/lib/dpkg/status", [older, current, obsolete].concat());
        let findings = tree.run(MixedReleases);
        assert_eq!(
            tuples(&findings),
            [(
                Warning,
                "/var/lib/dpkg/status".into(),
                Some(1),
                Some("regolith-desktop".into()),
                Some("older-build".into())
            )],
        );
        assert_eq!(
            findings[0].message,
            "regolith-desktop 4.3.0-1regolith was built for an older Regolith release"
        );
    }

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
