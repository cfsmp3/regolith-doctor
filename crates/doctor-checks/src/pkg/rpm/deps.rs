//! PKG-013 on rpm systems: what `dnf check` reports as dependency problems
//! and duplicates, for Regolith packages.
//!
//! - **Unmet requirements:** a Regolith package with a requirement that no
//!   installed package meets, as dnf judges it ([`DepSet`]): versions,
//!   rich dependencies and paths included. rpm's own features
//!   (`rpmlib(…)`) and requirements needed only while the package is
//!   installed (see [`Dependency::install_time_only`]) do not count, nor
//!   do weak dependencies. Such a state follows `rpm -i --nodeps`,
//!   `rpm -e --nodeps`, or a provider replaced by hand.
//! - **Installed twice:** two or more installed packages with the same
//!   name and architecture, one of them a Regolith package, the classic
//!   leftover of a dnf transaction that was killed half-way. Packages dnf
//!   installs side by side on purpose (kernels and what its
//!   `installonlypkgs` default names) do not count.

use std::collections::{BTreeMap, BTreeSet};

use doctor_core::rpmdb::{Dependency, RpmPackage, evrcmp};
use doctor_core::rpmdep::DepSet;
use doctor_core::{CheckError, Context, Evidence, Finding, Severity};

use super::super::{Unsatisfied, finding, is_rpm, of_package};
use super::{installed, is_regolith};

/// The package names dnf installs side by side (its default
/// `installonlypkgs`).
const INSTALL_ONLY_NAMES: [&str; 2] = ["kernel", "kernel-PAE"];

/// The provides that make a package one dnf installs side by side.
const INSTALL_ONLY_PROVIDES: [&str; 4] = [
    "installonlypkg(kernel)",
    "installonlypkg(kernel-module)",
    "installonlypkg(vm)",
    "multiversion(kernel)",
];

/// PKG-013 on rpm systems; nothing on a dpkg system.
pub(in crate::pkg) fn run(cx: &Context) -> Result<Vec<Finding>, CheckError> {
    if !is_rpm(cx)? {
        return Ok(Vec::new());
    }
    let Some((database, packages, files)) = installed(cx)? else {
        return Ok(Vec::new());
    };
    let set = DepSet::new(&cx.fs, &packages, &files);
    let mut findings = unmet(&set, database);
    findings.extend(duplicates(&packages, database));
    Ok(findings)
}

/// The requirements of a package that count, each text once, in header
/// order.
fn checked(package: &RpmPackage) -> Vec<&Dependency> {
    let mut seen = BTreeSet::new();
    package
        .dependencies
        .requires
        .iter()
        .filter(|r| !r.is_rpmlib() && !r.install_time_only())
        .filter(|r| seen.insert(r.text()))
        .collect()
}

/// One error per Regolith package with unmet requirements.
fn unmet(set: &DepSet<'_>, database: &str) -> Vec<Finding> {
    let mut findings = Vec::new();
    for package in set.packages().iter().filter(|p| is_regolith(p)) {
        let missing: Vec<String> = checked(package)
            .into_iter()
            .filter(|r| !set.requirement_met(r))
            .map(Dependency::text)
            .collect();
        if missing.is_empty() {
            continue;
        }
        let name = &package.name;
        let list = missing
            .iter()
            .map(|m| format!("`{m}`"))
            .collect::<Vec<_>>()
            .join(", ");
        let what = if missing.len() == 1 {
            "a requirement"
        } else {
            "requirements"
        };
        findings.push(finding(
            Unsatisfied::ID,
            Unsatisfied::FIX_CLASS,
            Severity::Error,
            format!(
                "{name} {} has {what} that no installed package meets: {list}",
                package.evr()
            ),
            missing
                .iter()
                .map(|m| of_package(Evidence::file(database), name).with_note(format!("requires {m}")))
                .collect(),
            format!(
                "Reinstall it with `sudo dnf reinstall {name}`, which also installs what it requires from the enabled repositories."
            ),
        ));
    }
    findings
}

/// Whether dnf installs a package side by side with its other versions.
fn install_only(package: &RpmPackage) -> bool {
    INSTALL_ONLY_NAMES.contains(&package.name.as_str())
        || package
            .dependencies
            .provides
            .iter()
            .any(|p| INSTALL_ONLY_PROVIDES.contains(&p.name.as_str()))
}

/// One warning per name and architecture installed more than once.
fn duplicates(packages: &[RpmPackage], database: &str) -> Vec<Finding> {
    let mut groups: BTreeMap<(&str, &str), Vec<&RpmPackage>> = BTreeMap::new();
    for package in packages {
        groups
            .entry((&package.name, package.arch.as_deref().unwrap_or("")))
            .or_default()
            .push(package);
    }
    let mut findings = Vec::new();
    for ((name, arch), mut copies) in groups {
        if copies.len() < 2
            || !copies.iter().any(|p| is_regolith(p))
            || copies.iter().any(|p| install_only(p))
        {
            continue;
        }
        // Newest first.
        copies.sort_by(|a, b| evrcmp(&b.evr(), &a.evr()));
        let versions: Vec<String> = copies.iter().map(|p| p.evr()).collect();
        let arch = if arch.is_empty() {
            String::new()
        } else {
            format!(" ({arch})")
        };
        findings.push(finding(
            Unsatisfied::ID,
            Unsatisfied::FIX_CLASS,
            Severity::Warning,
            format!(
                "{name}{arch} is installed {} times, as {}: a dnf transaction did not finish, so the older copies' files and scriptlets may still be in force",
                copies.len(),
                versions.join(", ")
            ),
            versions
                .iter()
                .map(|v| of_package(Evidence::file(database), name).with_note(format!("duplicate {v}")))
                .collect(),
            "Remove the older copies with `sudo dnf remove --duplicates`, which keeps the newest one of each package.",
        ));
    }
    findings
}

#[cfg(test)]
mod tests {
    use doctor_core::RootFs;
    use doctor_core::rpmdb::{
        self, SENSE_EQ, SENSE_GREATER, SENSE_POST, SENSE_PREUN, SENSE_RPMLIB,
    };
    use doctor_core::testutil::{Rpm, TempTree, rpm_database_of_headers, rpm_header};

    use super::*;

    /// The header of a package with (name, flags, version) requires and
    /// extra unversioned provides.
    fn header(rpm: &Rpm, requires: &[(&str, u32, &str)], provides: &[&str]) -> Vec<u8> {
        fn strings<S: AsRef<str>>(list: &[S]) -> (u32, usize, Vec<u8>) {
            let mut b = Vec::new();
            for s in list {
                b.extend(s.as_ref().as_bytes());
                b.push(0);
            }
            (8, list.len(), b)
        }
        fn string(s: &str) -> (u32, usize, Vec<u8>) {
            let (_, _, data) = strings(&[s]);
            (6, 1, data)
        }
        fn int32(list: &[u32]) -> (u32, usize, Vec<u8>) {
            (
                4,
                list.len(),
                list.iter().flat_map(|n| n.to_be_bytes()).collect(),
            )
        }
        let mut provide_names = vec![rpm.name.as_str()];
        provide_names.extend(provides);
        let mut provide_flags = vec![SENSE_EQ];
        provide_flags.extend(provides.iter().map(|_| 0));
        let evr = format!("{}-{}", rpm.version, rpm.release);
        let mut provide_versions = vec![evr.as_str()];
        provide_versions.extend(provides.iter().map(|_| ""));
        let names: Vec<&str> = requires.iter().map(|r| r.0).collect();
        let flags: Vec<u32> = requires.iter().map(|r| r.1).collect();
        let versions: Vec<&str> = requires.iter().map(|r| r.2).collect();
        let entries = [
            (1000, string(&rpm.name)),
            (1001, string(&rpm.version)),
            (1002, string(&rpm.release)),
            (1011, string(rpm.vendor.as_deref().unwrap_or_default())),
            (1022, string(rpm.arch.as_deref().unwrap_or("noarch"))),
            (1047, strings(&provide_names)),
            (1048, int32(&flags)),
            (1049, strings(&names)),
            (1050, strings(&versions)),
            (1112, int32(&provide_flags)),
            (1113, strings(&provide_versions)),
        ];
        rpm_header(
            &entries
                .into_iter()
                .map(|(tag, (kind, count, data))| (tag, kind, count, data))
                .collect::<Vec<_>>(),
        )
    }

    fn run_on(headers: &[Vec<u8>], os: &str) -> Vec<Finding> {
        let tree = TempTree::new();
        tree.file("/etc/os-release", os)
            .file(rpmdb::PATHS[0], rpm_database_of_headers(headers));
        run(&Context::new(RootFs::new(tree.root()).unwrap())).unwrap()
    }

    fn notes(finding: &Finding) -> Vec<(&str, &str)> {
        finding
            .evidence
            .iter()
            .map(|e| {
                (
                    e.package.as_deref().unwrap_or_default(),
                    e.note.as_deref().unwrap_or_default(),
                )
            })
            .collect()
    }

    #[test]
    fn unmet_requirements_of_regolith_packages() {
        let app = header(
            &Rpm::regolith("app"),
            &[
                ("lib", SENSE_GREATER | SENSE_EQ, "2"),
                (
                    "rpmlib(CompressedFileNames)",
                    SENSE_RPMLIB | SENSE_EQ | 2,
                    "3.0.4-1",
                ),
                ("only-post", SENSE_POST, ""),
                ("kept", SENSE_POST | SENSE_PREUN, ""),
                ("lib", SENSE_GREATER | SENSE_EQ, "2"),
                ("(virt or nothing)", 0, ""),
            ],
            &[],
        );
        let lib = header(&Rpm::new("lib"), &[], &["virt"]);
        let fedora = header(&Rpm::new("fedora-app"), &[("missing", 0, "")], &[]);
        let findings = run_on(&[app, lib, fedora], "ID=fedora\n");
        assert_eq!(findings.len(), 1);
        let f = &findings[0];
        assert_eq!(f.severity, Severity::Error);
        assert_eq!(
            notes(f),
            [("app", "requires lib >= 2"), ("app", "requires kept")]
        );
        assert!(f.fixes[0].summary.contains("`sudo dnf reinstall app`"));
        // A dpkg system has nothing to report.
        assert!(
            run_on(
                &[header(&Rpm::regolith("x"), &[("y", 0, "")], &[])],
                "ID=ubuntu\n"
            )
            .is_empty()
        );
    }

    #[test]
    fn copies_of_one_name_and_arch() {
        let copy = |version: &str, regolith: bool, arch: &str| {
            let mut rpm = if regolith {
                Rpm::regolith("tool")
            } else {
                Rpm::new("tool")
            };
            rpm.version = version.into();
            rpm.arch = Some(arch.into());
            header(&rpm, &[], &[])
        };
        let findings = run_on(
            &[
                copy("1.0", true, "x86_64"),
                copy("2.0", false, "x86_64"),
                copy("3.0", true, "noarch"),
            ],
            "ID=fedora\n",
        );
        assert_eq!(findings.len(), 1);
        assert_eq!(
            notes(&findings[0]),
            [
                ("tool", "duplicate 2.0-1.fc44"),
                ("tool", "duplicate 1.0-1.fc44")
            ]
        );
        assert_eq!(findings[0].severity, Severity::Warning);
        assert!(
            findings[0].fixes[0]
                .summary
                .contains("`sudo dnf remove --duplicates`")
        );
        // Packages dnf installs side by side are not duplicates.
        let mut module = Rpm::regolith("kmod");
        module.version = "1".into();
        let one = header(&module, &[], &["installonlypkg(kernel-module)"]);
        module.version = "2".into();
        let two = header(&module, &[], &["installonlypkg(kernel-module)"]);
        assert!(run_on(&[one, two], "ID=fedora\n").is_empty());
    }
}
