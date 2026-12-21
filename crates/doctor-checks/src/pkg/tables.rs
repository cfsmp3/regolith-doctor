//! PKG-008 (installed versions with a known, fixed bug) and PKG-010
//! (obsolete packages), both from `data/packages.toml`.
//!
//! The known bugs are fixed in upstream versions, so on rpm systems PKG-008
//! compares the upstream `Version` of rpm's packages with them, under
//! Fedora's names ([`Packager::name`]).

use doctor_core::installed::{self, PackageSystem};
use doctor_core::version::Version;
use doctor_core::{CheckError, Context, Evidence, Finding, Severity, rpmdb};

use super::{KnownBug, Obsolete, at_stanza, finding, is_rpm, of_package, read_status};
use crate::data;
use crate::packager::Packager;

/// PKG-008 on rpm systems: rpm's packages whose upstream version has a
/// known bug.
fn known_bugs_rpm(cx: &Context) -> Result<Vec<Finding>, CheckError> {
    let Some(packages) = installed::rpm_packages(&cx.fs)? else {
        return Ok(Vec::new());
    };
    let database = rpmdb::locate(&cx.fs)?.unwrap_or(rpmdb::PATHS[0]);
    let packager = Packager(PackageSystem::Rpm);
    let mut findings = Vec::new();
    for package in packages.iter() {
        let Ok(version) = Version::parse(&package.version) else {
            continue;
        };
        for bug in data::packages()
            .known_bugs
            .iter()
            .filter(|b| packager.name(&b.package) == package.name && b.affects(&version))
        {
            let name = &package.name;
            let evr = package.evr();
            findings.push(finding(
                KnownBug::ID,
                KnownBug::FIX_CLASS,
                Severity::Warning,
                format!(
                    "{name} {evr} has a known bug, fixed in {}: {}",
                    bug.fixed, bug.symptom
                ),
                vec![of_package(Evidence::file(database), name).with_note(evr.clone())],
                format!(
                    "Upgrade {name} to {} or later (`sudo dnf upgrade {name}`); see {}.",
                    bug.fixed,
                    bug.sources.join(", ")
                ),
            ));
        }
    }
    Ok(findings)
}

pub(super) fn run_known_bugs(cx: &Context) -> Result<Vec<Finding>, CheckError> {
    if is_rpm(cx)? {
        return known_bugs_rpm(cx);
    }
    let packages = read_status(cx)?;
    let mut findings = Vec::new();
    for package in packages.iter().filter(|p| p.is_present()) {
        let Some(version) = package.parsed_version() else {
            continue;
        };
        let written = package.version.as_deref().unwrap_or_default();
        for bug in data::packages()
            .known_bugs
            .iter()
            .filter(|b| b.package == package.name && b.affects(&version))
        {
            let name = &package.name;
            findings.push(finding(
                KnownBug::ID,
                KnownBug::FIX_CLASS,
                Severity::Warning,
                format!("{name} {written} has a known bug, fixed in {}: {}", bug.fixed, bug.symptom),
                vec![of_package(at_stanza(package), name).with_note(written)],
                format!(
                    "Upgrade {name} to {} or later (`apt update`, then `apt install {name}`); see {}.",
                    bug.fixed,
                    bug.sources.join(", ")
                ),
            ));
        }
    }
    Ok(findings)
}

pub(super) fn obsolete(name: &str) -> Option<&'static str> {
    data::packages()
        .obsolete
        .iter()
        .find(|entry| entry.package == name)
        .map(|entry| entry.replaced_by.as_str())
}

pub(super) fn run_obsolete(cx: &Context) -> Result<Vec<Finding>, CheckError> {
    let packages = read_status(cx)?;
    let mut findings = Vec::new();
    for package in packages.iter().filter(|p| p.is_present()) {
        let name = &package.name;
        let Some(replacement) = obsolete(name) else {
            continue;
        };
        findings.push(finding(
            Obsolete::ID,
            Obsolete::FIX_CLASS,
            Severity::Warning,
            format!("{name} is a package from an old Regolith release that {replacement} replaces"),
            vec![at_stanza(package)],
            format!("Remove the obsolete {name} and install {replacement}: `apt purge {name}`, then `apt install {replacement}`."),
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

    const STATUS: &str = "/var/lib/dpkg/status";

    #[test]
    fn known_bug_ranges() {
        let tree = Tree::new();
        tree.file(
            STATUS,
            [
                dpkg(),
                installed(
                    "regolith-session-flashback",
                    "1.2.0-1ubuntu1-1regolith-noble",
                    &[],
                ),
                installed("ilia", "0.18.1-1regolith-noble", &[]),
                installed("picom", "11.2.4-1regolith-resolute", &[]),
                installed("i3-wm", "4.21.1-2build1", &[]),
                installed("regolith-powerd", "garbage version", &[]),
                stanza(
                    "regolith-inputd",
                    "deinstall ok config-files",
                    "0.6.0-1",
                    &[],
                ),
            ]
            .concat(),
        );
        let row = |line: u32, name: &str, version: &str| {
            (
                Warning,
                STATUS.to_owned(),
                Some(line),
                Some(name.to_owned()),
                Some(version.to_owned()),
            )
        };
        assert_eq!(
            tuples(&tree.run(KnownBug)),
            [
                row(
                    7,
                    "regolith-session-flashback",
                    "1.2.0-1ubuntu1-1regolith-noble"
                ),
                row(12, "ilia", "0.18.1-1regolith-noble"),
                row(22, "i3-wm", "4.21.1-2build1"),
            ]
        );
    }

    #[test]
    fn inputd_before_0_5_misses_touchpad_and_cursor_settings_under_sway() {
        let fix_of = |version: &str| -> Vec<(String, String)> {
            let tree = Tree::new();
            tree.file(
                STATUS,
                [dpkg(), installed("regolith-inputd", version, &[])].concat(),
            );
            tree.run(KnownBug)
                .iter()
                .map(|f| (f.message.clone(), f.fixes[0].summary.clone()))
                .collect()
        };
        let old = fix_of("0.4.1-1regolith-noble");
        assert_eq!(old.len(), 1, "{old:?}");
        assert!(old[0].0.contains("click method"), "{old:?}");
        assert!(old[0].0.contains("cursor theme"), "{old:?}");
        assert!(
            old[0]
                .1
                .starts_with("Upgrade regolith-inputd to 0.5.0 or later"),
            "{old:?}"
        );
        assert!(fix_of("0.5.0-1regolith-resolute").is_empty());
        // 0.6.0 has only the later bug.
        let later = fix_of("0.6.0-1regolith-resolute");
        assert_eq!(later.len(), 1, "{later:?}");
        assert!(later[0].1.contains("0.6.1"), "{later:?}");
    }

    #[test]
    fn known_bugs_of_rpm_packages_by_upstream_version() {
        use doctor_core::testutil::{Rpm, TempTree, rpm_database};
        use doctor_core::{Check, RootFs};
        let package = |name: &str, version: &str| {
            let mut p = Rpm::regolith(name);
            p.version = version.to_owned();
            p.release = "1.20261204.231710git216eeff.fc44".to_owned();
            p
        };
        let mut i3 = Rpm::new("i3");
        i3.version = "4.21.1".into();
        let tree = TempTree::new();
        tree.file("/etc/os-release", "ID=fedora\nVERSION_ID=44\n")
            .file(
                rpmdb::PATHS[0],
                rpm_database(&[
                    package("regolith-inputd", "0.6.0"),
                    package("ilia", "0.20.1"),
                    package("regolith-powerd", "0.10.0"),
                    i3,
                ]),
            );
        let cx = Context::new(RootFs::new(tree.root()).unwrap());
        let found = KnownBug.run(&cx).unwrap();
        let got: Vec<(String, String, String)> = found
            .iter()
            .map(|f| {
                let e = &f.evidence[0];
                assert_eq!(e.path.as_deref(), Some(rpmdb::PATHS[0]));
                (
                    e.package.clone().unwrap(),
                    e.note.clone().unwrap(),
                    f.fixes[0].summary.clone(),
                )
            })
            .collect();
        assert_eq!(got.len(), 2, "{got:#?}");
        assert_eq!(got[0].0, "regolith-inputd");
        assert_eq!(got[0].1, "0.6.0-1.20261204.231710git216eeff.fc44");
        assert!(
            got[0]
                .2
                .starts_with("Upgrade regolith-inputd to 0.6.1 or later (`sudo dnf upgrade regolith-inputd`); see "),
            "{}",
            got[0].2
        );
        // Fedora's i3 is Debian's i3-wm.
        assert_eq!(
            (got[1].0.as_str(), got[1].1.as_str()),
            ("i3", "4.21.1-1.fc44")
        );
        assert!(
            found[1]
                .message
                .starts_with("i3 4.21.1-1.fc44 has a known bug, fixed in 4.22: ")
        );
    }

    #[test]
    fn obsolete_packages_whatever_their_version() {
        let tree = Tree::new();
        tree.file(
            STATUS,
            [
                dpkg(),
                installed("i3-gaps-wm", "4.21.1-1regolith-jammy", &[]),
                installed("regolith-styles", "not a version", &[]),
                installed("regolith-look-default", "0.9.0-1regolith-resolute", &[]),
                stanza(
                    "regolith-i3-gaps-config",
                    "deinstall ok config-files",
                    "",
                    &[],
                ),
            ]
            .concat(),
        );
        assert_eq!(
            tuples(&tree.run(Obsolete)),
            [
                (Warning, STATUS.into(), Some(7), None, None),
                (Warning, STATUS.into(), Some(12), None, None),
            ]
        );
    }

    #[test]
    fn rpm_versions_debians_syntax_rejects_are_not_judged() {
        use doctor_core::testutil::{Rpm, TempTree, rpm_database};
        use doctor_core::{Check, RootFs};
        // rpm allows `_` in a version; Debian's syntax does not, so the
        // known-bug ranges cannot place it.
        let mut inputd = Rpm::regolith("regolith-inputd");
        inputd.version = "0.6_0".into();
        let tree = TempTree::new();
        tree.file("/etc/os-release", "ID=fedora\nVERSION_ID=44\n")
            .file(rpmdb::PATHS[0], rpm_database(&[inputd]));
        let cx = Context::new(RootFs::new(tree.root()).unwrap());
        assert!(KnownBug.run(&cx).unwrap().is_empty());
    }
}
