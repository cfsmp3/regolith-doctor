//! PKG: the package state of the system.
//!
//! Every check reads dpkg's status file under the root, and some read more
//! (see each check's page in `docs/checks/`). A file a check needs that
//! cannot be read, or whose lookup follows too many links, makes that check
//! fail to run; an absent file means there is nothing to report.
//!
//! Regolith builds are identified by their version tag or the obsolete
//! package table, as documented by PKG-001.
//!
//! The checks with an honest rpm counterpart also run on rpm systems
//! (Fedora), from rpm's database and dnf's state ([`rpm`]); the others
//! are skipped there. PKG-012 and PKG-013 are about rpm systems only and
//! report nothing on dpkg systems.

mod alternatives;
mod autoremove;
mod conflicts;
pub(crate) mod features;
mod leftovers;
mod mixed;
mod rpm;
mod tables;
mod third_party;
mod upgrade;
mod verify;

use std::collections::BTreeSet;

use doctor_core::fix::Proposal;
use doctor_core::installed::PackageSystem;
use doctor_core::rpmdb::RpmPackage;
use doctor_core::{
    Area, Check, CheckError, CheckId, CheckInfo, Context, Evidence, Finding, FixClass, RootFs,
    Session, Severity, dpkg,
};

/// Sessions every PKG check and finding concerns.
const SESSIONS: &[Session] = &[Session::I3, Session::Sway];

/// The package systems a PKG check runs on.
#[derive(Debug, Clone, Copy)]
enum Systems {
    /// dpkg's only: skipped on rpm systems.
    Dpkg,
    /// dpkg's and rpm's.
    Both,
}

impl Systems {
    /// What [`Check::package_system`] answers.
    const fn only(self) -> Option<PackageSystem> {
        match self {
            Systems::Dpkg => Some(PackageSystem::Dpkg),
            Systems::Both => None,
        }
    }
}

/// Whether the root is an rpm system.
fn is_rpm(cx: &Context) -> Result<bool, CheckError> {
    Ok(PackageSystem::of(&cx.fs)? == PackageSystem::Rpm)
}

macro_rules! pkg_checks {
    ($($(#[$doc:meta])* $name:ident = $number:literal, $class:ident, $systems:ident, $title:literal, $run:path $(, fixes: $fixes:path)? $(, commands: $commands:path)?;)*) => {
        $(
            $(#[$doc])*
            #[derive(Debug, Clone, Copy, Default)]
            pub struct $name;

            impl $name {
                /// The check's id.
                pub const ID: CheckId = CheckId::new(Area::Pkg, $number);
                /// The fix class of its findings.
                pub const FIX_CLASS: FixClass = FixClass::$class;
            }

            impl Check for $name {
                fn info(&self) -> CheckInfo {
                    CheckInfo {
                        id: Self::ID,
                        title: $title,
                        sessions: SESSIONS,
                        fix_class: Self::FIX_CLASS,
                    }
                }

                fn package_system(&self) -> Option<PackageSystem> {
                    Systems::$systems.only()
                }

                fn run(&self, cx: &Context) -> Result<Vec<Finding>, CheckError> {
                    $run(cx)
                }

                $(
                    fn has_file_fixes(&self) -> bool {
                        true
                    }

                    fn fixes(&self, cx: &Context) -> Result<Vec<Proposal>, CheckError> {
                        $fixes(cx)
                    }
                )?

                $(
                    fn has_commands(&self) -> bool {
                        true
                    }

                    fn fixes(&self, cx: &Context) -> Result<Vec<Proposal>, CheckError> {
                        $commands(cx)
                    }
                )?
            }
        )*

        /// Every implemented PKG check, boxed for the registry.
        pub fn checks() -> Vec<Box<dyn Check>> {
            vec![$(Box::new($name)),*]
        }
    };
}

pkg_checks! {
    /// PKG-001: Regolith packages built for another codename. See
    /// `docs/checks/PKG-001.md`.
    MixedReleases = 1, Guided, Dpkg, "Regolith packages from more than one release (mixed versions)", mixed::run;
    /// PKG-002: core packages `apt autoremove` would remove. See
    /// `docs/checks/PKG-002.md`.
    AutoremoveRisk = 2, Auto, Both, "Core Regolith packages at risk of autoremove", autoremove::run, fixes: autoremove::fixes;
    /// PKG-003: held Regolith packages and upgrades `apt upgrade` keeps
    /// back. See `docs/checks/PKG-003.md`.
    KeptBack = 3, Guided, Both, "Regolith upgrades kept back or held", upgrade::run;
    /// PKG-004: a feature nothing in a session's configuration provides
    /// any more. See `docs/checks/PKG-004.md`.
    MissingProvider = 4, Guided, Both, "A feature has no provider: its package was removed and nothing replaces it", features::run, commands: features::fixes;
    /// PKG-005: declared conflicts and files claimed twice. See
    /// `docs/checks/PKG-005.md`.
    Conflicting = 5, Guided, Both, "Two packages installed that should not be installed together", conflicts::run;
    /// PKG-006: removed Regolith packages whose conffiles remain. See
    /// `docs/checks/PKG-006.md`.
    LeftoverConfig = 6, Guided, Dpkg, "Removed but not purged Regolith packages leave active config", leftovers::run;
    /// PKG-007: Regolith package files changed or missing on disk. See
    /// `docs/checks/PKG-007.md`.
    ChangedFiles = 7, Guided, Both, "Regolith files changed or missing on disk (dpkg verify)", verify::run;
    /// PKG-008: installed versions with a known, fixed bug. See
    /// `docs/checks/PKG-008.md`.
    KnownBug = 8, ReportOnly, Both, "Installed version has a known, fixed bug", tables::run_known_bugs;
    /// PKG-009: packages from outside Regolith known to break it. See
    /// `docs/checks/PKG-009.md`.
    ThirdParty = 9, ReportOnly, Both, "Third-party package known to break Regolith", third_party::run;
    /// PKG-010: obsolete packages of old Regolith releases. See
    /// `docs/checks/PKG-010.md`.
    Obsolete = 10, Guided, Dpkg, "Obsolete packages from Regolith 1.x/2.x still installed", tables::run_obsolete;
    /// PKG-011: the terminal or browser alternative leads nowhere or off
    /// the registered list. See `docs/checks/PKG-011.md`.
    BrokenAlternative = 11, Guided, Dpkg, "Default terminal or browser alternative points somewhere unexpected", alternatives::run;
    /// PKG-012: Regolith packages another COPR or source built; reports
    /// on rpm systems only. See `docs/checks/PKG-012.md`.
    ForeignBuild = 12, Guided, Both, "Regolith packages installed from another COPR or source", rpm::foreign::run;
    /// PKG-013: Regolith packages with unmet requirements, and packages
    /// installed twice; reports on rpm systems only. See
    /// `docs/checks/PKG-013.md`.
    Unsatisfied = 13, Guided, Both, "Regolith packages with unmet dependencies or installed twice", rpm::deps::run;
}

/// The codename a Regolith package was built for: what follows the last
/// `regolith-` of its version. `None` when the version does not end in
/// `regolith-<codename>`.
fn build_codename(version: &str) -> Option<&str> {
    version
        .rsplit_once("regolith-")
        .map(|(_, codename)| codename)
        .filter(|codename| !codename.is_empty())
}

/// The build codename of a stanza, from `Version:` (`Config-Version:` for
/// a `config-files` stanza); `None` without a codename tag.
fn regolith_codename(package: &dpkg::Package) -> Option<&str> {
    package.recorded_version().and_then(build_codename)
}

/// An older build tag at the end of the Debian revision.
fn bare_build(package: &dpkg::Package) -> bool {
    package
        .recorded_version()
        .and_then(|v| v.rsplit_once('-'))
        .and_then(|(_, revision)| revision.rsplit_once("regolith"))
        .is_some_and(|(_, suffix)| suffix.bytes().all(|b| b.is_ascii_digit()))
}

/// The dpkg membership rule documented by PKG-001.
pub fn is_regolith(package: &dpkg::Package) -> bool {
    regolith_codename(package).is_some()
        || bare_build(package)
        || tables::obsolete(&package.name).is_some()
}

/// Names PKG-001 or PKG-010 take precedence on for the given package state.
pub(crate) fn reported_builds<'a>(
    packages: &'a [dpkg::Package],
    expected: Option<&str>,
) -> BTreeSet<&'a str> {
    let current = expected.is_some_and(|expected| mixed::has_current(packages, expected));
    packages
        .iter()
        .filter(|package| {
            tables::obsolete(&package.name).is_some()
                || expected
                    .is_some_and(|expected| mixed::classify(package, expected, current).is_some())
        })
        .map(|package| package.name.as_str())
        .collect()
}

/// Whether an rpm package is a Regolith package: the Regolith COPR built
/// it, by its vendor, the rule of the rpm counterparts of the checks.
pub fn is_regolith_rpm(package: &RpmPackage) -> bool {
    rpm::is_regolith(package)
}

/// The names an rpm dependency can be satisfied by: the name or path
/// itself, or every name of a rich dependency such as `(a or b)`.
pub fn rpm_dependency_names(dependency: &str) -> Vec<&str> {
    rpm::autoremove::dependency_names(dependency)
}

/// The `name.arch` of each package dnf5's state records as installed as a
/// dependency or a weak dependency, the counterpart of apt's automatic
/// mark; `None` without dnf5's state file.
pub fn rpm_dependencies(fs: &RootFs) -> Result<Option<BTreeSet<String>>, CheckError> {
    rpm::autoremove::dependencies(fs)
}

/// The package names dnf's versionlock has an entry for, whatever its
/// conditions, the counterpart of a hold; none without the file.
pub fn rpm_locked(fs: &RootFs) -> Result<BTreeSet<String>, CheckError> {
    rpm::lock::locked(fs)
}

/// Reads the status file; an absent one has no packages.
fn read_status(cx: &Context) -> Result<Vec<dpkg::Package>, CheckError> {
    Ok(dpkg::read_status(&cx.fs)?.unwrap_or_default())
}

/// Evidence at a stanza's `Package:` line in the status file.
fn at_stanza(package: &dpkg::Package) -> Evidence {
    Evidence::file(dpkg::STATUS).at_line(package.line)
}

/// Sets the package an evidence entry is about.
fn of_package(mut evidence: Evidence, name: &str) -> Evidence {
    evidence.package = Some(name.to_owned());
    evidence
}

/// A finding with the PKG sessions, its evidence and one fix.
fn finding(
    id: CheckId,
    class: FixClass,
    severity: Severity,
    message: String,
    evidence: Vec<Evidence>,
    fix: impl Into<String>,
) -> Finding {
    evidence
        .into_iter()
        .fold(Finding::new(id, severity, message), Finding::with_evidence)
        .with_sessions(SESSIONS)
        .with_fix(class, fix)
}

#[cfg(test)]
pub(crate) mod testing {
    //! Status-file builders shared by the PKG tests.

    /// A status stanza: `Package`, `Status`, `Architecture: amd64` and
    /// `Version`, then the extra field lines.
    pub fn stanza(name: &str, status: &str, version: &str, extra: &[&str]) -> String {
        let mut text =
            format!("Package: {name}\nStatus: {status}\nArchitecture: amd64\nVersion: {version}\n");
        for line in extra {
            text.push_str(line);
            text.push('\n');
        }
        text.push('\n');
        text
    }

    /// An installed stanza.
    pub fn installed(name: &str, version: &str, extra: &[&str]) -> String {
        stanza(name, "install ok installed", version, extra)
    }

    /// The `dpkg` stanza that sets the native architecture to amd64.
    pub fn dpkg() -> String {
        installed("dpkg", "1.23.7", &["Essential: yes"])
    }

    /// `(id, severity, first path, first line, first package, first note)`
    /// of each finding, sorted, checking the sessions and the single fix.
    pub fn tuples(findings: &[doctor_core::Finding]) -> Vec<Tuple> {
        let mut out: Vec<Tuple> = findings
            .iter()
            .map(|f| {
                assert_eq!(f.fixes.len(), 1, "{f:?}");
                assert_eq!(f.sessions.len(), 2, "{f:?}");
                let first = &f.evidence[0];
                (
                    f.severity,
                    first.path.clone().unwrap_or_default(),
                    first.line,
                    first.package.clone(),
                    first.note.clone(),
                )
            })
            .collect();
        out.sort();
        out
    }

    pub type Tuple = (
        doctor_core::Severity,
        String,
        Option<u32>,
        Option<String>,
        Option<String>,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dpkg_membership_includes_older_builds_and_obsolete_names() {
        for (name, version, bare, regolith) in [
            ("regolith-desktop", "4.3.0-1regolith", true, true),
            ("i3status-rs", "0.2.2-1-1regolith", true, true),
            ("i3-wm", "4.18.2-1~regolith2", true, true),
            ("i3-wm", "1.0-1regolithx", false, false),
            ("i3-wm", "1.0-1regolith-", false, false),
            ("i3-wm", "4.24-1", false, false),
            ("regolith-look-foo", "1.0-1ubuntu1", false, false),
            ("i3-gaps-wm", "2.3.6-1ubuntu1~ppa1", false, true),
            (
                "regolith-i3-gaps-config",
                "2.3.6-1ubuntu1~ppa1",
                false,
                true,
            ),
            ("regolith-styles", "1.0.11-1", false, true),
        ] {
            let packages = dpkg::parse_status(&testing::installed(name, version, &[]));
            assert_eq!(bare_build(&packages[0]), bare, "{name} {version}");
            assert_eq!(is_regolith(&packages[0]), regolith, "{name} {version}");
        }
    }

    #[test]
    fn dpkg_membership_checks_the_version_of_leftover_config_files() {
        for (version, regolith) in [("4.3.0-1regolith", true), ("4.3.0-1ubuntu1", false)] {
            let packages = dpkg::parse_status(&testing::stanza(
                "regolith-desktop",
                "deinstall ok config-files",
                "4.3.0-1",
                &[&format!("Config-Version: {version}")],
            ));
            assert_eq!(is_regolith(&packages[0]), regolith, "{version}");
        }
    }

    #[test]
    fn infos_match_the_docs() {
        for check in checks() {
            let info = check.info();
            let doc = crate::docs::doc(info.id).unwrap();
            assert!(
                doc.starts_with(&format!("# {}: {}\n", info.id, info.title)),
                "{}",
                info.id
            );
            let class = match info.fix_class {
                FixClass::ReportOnly => "| Fix class | report-only |",
                FixClass::Guided => "| Fix class | guided |",
                FixClass::Auto => "| Fix class | auto |",
            };
            assert!(doc.contains(class), "{}: {class}", info.id);
        }
    }

    #[test]
    fn thirteen_checks() {
        let ids: Vec<String> = checks().iter().map(|c| c.info().id.to_string()).collect();
        assert_eq!(
            ids,
            [
                "PKG-001", "PKG-002", "PKG-003", "PKG-004", "PKG-005", "PKG-006", "PKG-007",
                "PKG-008", "PKG-009", "PKG-010", "PKG-011", "PKG-012", "PKG-013"
            ]
        );
    }

    #[test]
    fn regolith_packages_are_told_by_their_version() {
        assert_eq!(
            build_codename("4.11.0-1regolith-resolute"),
            Some("resolute")
        );
        assert_eq!(
            build_codename("1.3.1-1-1regolith-resolute"),
            Some("resolute")
        );
        assert_eq!(
            build_codename("1:2.1.1-1ubuntu1~ppa9-1regolith-noble"),
            Some("noble")
        );
        assert_eq!(build_codename("4.11.0-1regolith-testing"), Some("testing"));
        assert_eq!(build_codename("1.0-1regolith"), None);
        assert_eq!(build_codename("1.0-1regolith-"), None);
        assert_eq!(build_codename("4.24-1"), None);
    }
}
