//! APT: Regolith apt sources, keys and apt configuration.
//!
//! Every check reads the system through the [`Context`] only: apt sources
//! in both formats, `os-release`, apt configuration, dpkg's status file and
//! keyrings, all under the root. A file a check needs that cannot be read
//! (or whose lookup follows too many links) makes that check fail to run;
//! the other checks are not affected.

mod chain;
mod insecure;
mod keyring;
mod keys;
mod origin;
mod preferences;
mod repair;
mod series;
mod system;
mod universe;
mod upgrade;

use doctor_core::fix::Proposal;
use doctor_core::sources::{self, Combination, Entry, Located, SignedByField};
use doctor_core::{
    Area, Check, CheckError, CheckId, CheckInfo, Context, Evidence, Finding, FixClass, Session,
    Severity, dpkg,
};

use origin::is_regolith_host;

pub(crate) use origin::{Layout, Origin, classify};

pub(crate) use chain::current_sources;
pub use series::installed_series;
pub(crate) use system::System;

/// Whether a source URI is a Regolith entry by APT-001's host rule: http or
/// https on the current archive host or a retired Regolith endpoint (the
/// old Launchpad PPA included).
pub fn is_regolith_uri(uri: &str) -> bool {
    classify(uri).is_some()
}

/// Sessions every APT check and finding concerns.
const SESSIONS: &[Session] = &[Session::I3, Session::Sway];

macro_rules! apt_checks {
    ($($(#[$doc:meta])* $name:ident = $number:literal, $class:ident, $title:literal, $run:path $(, fixes: $fixes:path)? $(, order: $keeps_order:literal)?;)*) => {
        $(
            $(#[$doc])*
            #[derive(Debug, Clone, Copy, Default)]
            pub struct $name;

            impl $name {
                /// The check's id.
                pub const ID: CheckId = CheckId::new(Area::Apt, $number);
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

                fn package_system(&self) -> Option<doctor_core::installed::PackageSystem> {
                    Some(doctor_core::installed::PackageSystem::Dpkg)
                }

                fn run(&self, cx: &Context) -> Result<Vec<Finding>, CheckError> {
                    $run(cx)
                }

                $(
                    fn keeps_order(&self) -> bool {
                        $keeps_order
                    }
                )?

                $(
                    fn has_file_fixes(&self) -> bool {
                        true
                    }

                    fn fixes(&self, cx: &Context) -> Result<Vec<Proposal>, CheckError> {
                        $fixes(cx)
                    }
                )?
            }
        )*

        /// Every APT check, boxed for the registry.
        pub fn checks() -> Vec<Box<dyn Check>> {
            vec![$(Box::new($name)),*]
        }
    };
}

apt_checks! {
    /// APT-001: a Regolith entry names a suite other than the system's
    /// codename. See `docs/checks/APT-001.md`.
    WrongCodename = 1, Guided, "Regolith apt source uses the wrong codename", chain::run_apt001, fixes: chain::fixes_apt001;
    /// APT-002: a Regolith entry uses a retired endpoint. See
    /// `docs/checks/APT-002.md`.
    RetiredEndpoint = 2, Guided, "Regolith source points at a retired host or the old Launchpad PPA", chain::run_apt002, fixes: chain::fixes_apt002;
    /// APT-003: the archive key is missing, expired, wrong or trusted the
    /// deprecated way. See `docs/checks/APT-003.md`.
    SigningKey = 3, Guided, "Signing key missing, expired or configured the deprecated way", keys::run, fixes: keys::fixes;
    /// APT-004: channel or series differs from the installed one, or
    /// several combinations are configured. See `docs/checks/APT-004.md`.
    SeriesDrift = 4, ReportOnly, "Release channel or series does not match what is installed", series::run;
    /// APT-005: an entry for the wrong family, layout or architecture. See
    /// `docs/checks/APT-005.md`.
    PlatformMismatch = 5, Guided, "Regolith source does not match the platform (Ubuntu vs Debian, architecture)", chain::run_apt005, fixes: chain::fixes_apt005;
    /// APT-006: an entry a release upgrade switched off. See
    /// `docs/checks/APT-006.md`.
    DisabledByUpgrade = 6, Guided, "Regolith source disabled by a distribution upgrade", upgrade::run_apt006, fixes: upgrade::fixes_apt006;
    /// APT-007: a derivative's own codename, or a derivative without a base
    /// codename. See `docs/checks/APT-007.md`.
    DerivativeCodename = 7, Guided, "Derivative distribution: wrong codename in the source or unsupported base", chain::run_apt007, fixes: chain::fixes_apt007;
    /// APT-008: channel, codename and component the archive does not have.
    /// See `docs/checks/APT-008.md`.
    UnsupportedRelease = 8, ReportOnly, "Base release not supported by the installed or configured Regolith series", chain::run_apt008;
    /// APT-009: Regolith packages installed without any Regolith source.
    /// See `docs/checks/APT-009.md`.
    NoSource = 9, Guided, "Regolith packages installed but no Regolith source configured", upgrade::run_apt009, fixes: upgrade::fixes_apt009;
    /// APT-010: insecure source options or apt settings. See
    /// `docs/checks/APT-010.md`.
    InsecureOverride = 10, Guided, "Leftover insecure apt overrides for the Regolith host", insecure::run, fixes: insecure::fixes;
    /// APT-011: Ubuntu's universe component is not enabled, while Regolith
    /// needs packages from it. See `docs/checks/APT-011.md`.
    Universe = 11, Guided, "Ubuntu's universe component is not enabled", universe::run;
    /// APT-012: a preference changes a candidate to another archive.
    PreferredOtherArchive = 12, ReportOnly, "An apt preference selects a package from another archive", preferences::redirected;
    /// APT-013: an archive has a pin that permits downgrades.
    DowngradePin = 13, Guided, "An apt pin permits package downgrades", preferences::downgrades, fixes: preferences::downgrade_fixes;
    /// APT-014: an apt preference is invalid, ignored or ineffective.
    InvalidPreference = 14, ReportOnly, "Apt preferences stop apt or have no effect", preferences::invalid;
    /// APT-015: no enabled archive offers an installed Regolith package.
    UnofferedBuild = 15, ReportOnly, "No enabled apt source offers an installed Regolith package", preferences::unoffered, order: true;
}

/// The findings of a list of proposals.
fn findings(proposals: Vec<Proposal>) -> Vec<Finding> {
    proposals.into_iter().map(|p| p.finding).collect()
}

/// An enabled `deb` combination of a live Regolith entry.
#[derive(Debug, Clone)]
struct Target<'a> {
    combo: Combination<'a>,
    origin: Origin,
}

impl<'a> Target<'a> {
    fn entry(&self) -> &'a Entry {
        self.combo.entry
    }

    /// Evidence at a line of the entry.
    fn at(&self, line: u32) -> Evidence {
        Evidence::file(&self.entry().path).at_line(line)
    }

    /// `URI suite`, to tell combinations of one stanza apart in messages.
    fn describe(&self) -> String {
        format!("{} {}", self.combo.uri, self.combo.suite)
    }

    /// The source apt groups entries by: the URI up to one trailing slash,
    /// and the suite.
    fn source(&self) -> (&'a str, &'a str) {
        let uri = self.combo.uri;
        (uri.strip_suffix('/').unwrap_or(uri), self.combo.suite)
    }

    /// The entry's `Signed-By`, unless it is absent or empty (which apt
    /// treats alike).
    fn signed_by(&self) -> Option<&'a Located<SignedByField>> {
        signed_by(self.entry())
    }
}

/// An entry's `Signed-By`, unless it is absent or empty.
fn signed_by(entry: &Entry) -> Option<&Located<SignedByField>> {
    entry
        .options
        .signed_by
        .as_ref()
        .filter(|s| !s.value.is_empty())
}

/// `(major, minor)` of the installed apt, from the dpkg status; `None` when
/// apt is not installed or its version cannot be told.
fn apt_version(packages: &[dpkg::Package]) -> Option<(u32, u32)> {
    dpkg::installed_version(packages, "apt").and_then(dpkg::major_minor)
}

/// Whether `targets[index]` has no `Signed-By` while an entry read before
/// it names the same source with one. apt older than 3.0 refuses such a
/// pair as conflicting values; later versions merge them.
fn unsigned_after_signed(targets: &[Target<'_>], index: usize) -> bool {
    let target = &targets[index];
    target.signed_by().is_none()
        && targets[..index]
            .iter()
            .any(|t| t.source() == target.source() && t.signed_by().is_some())
}

/// Whether apt `version` refuses `targets[index]` for a conflicting
/// `Signed-By` because it has none (see [`unsigned_after_signed`]).
fn refuses_unsigned(targets: &[Target<'_>], index: usize, version: Option<(u32, u32)>) -> bool {
    version.is_some_and(|v| v < (3, 0)) && unsigned_after_signed(targets, index)
}

/// For `targets[index]` without `Signed-By`: the first entry that names the
/// same source with a `Signed-By`. apt merges the two and verifies the
/// source with that entry's keys, unless apt `version` refuses the pair.
fn merged_signer<'a>(
    targets: &[Target<'a>],
    index: usize,
    version: Option<(u32, u32)>,
) -> Option<&'a Entry> {
    let target = &targets[index];
    if target.signed_by().is_some() || refuses_unsigned(targets, index, version) {
        return None;
    }
    targets
        .iter()
        .find(|t| t.source() == target.source() && t.signed_by().is_some())
        .map(Target::entry)
}

/// The Regolith `deb` combinations of the enabled entries, in file order,
/// malformed ones included (see [`targets`]).
fn all_targets(entries: &[Entry]) -> Vec<Target<'_>> {
    entries
        .iter()
        .filter(|e| e.is_enabled())
        .flat_map(Entry::deb_combinations)
        .filter_map(|combo| classify(combo.uri).map(|origin| Target { combo, origin }))
        .collect()
}

/// The Regolith `deb` combinations of the enabled entries apt can parse,
/// in file order. A one-line entry whose option list apt rejects (see
/// [`Malformed`](sources::Malformed)) takes part in no check except
/// APT-004's malformed-entry rule.
fn targets(entries: &[Entry]) -> Vec<Target<'_>> {
    let mut targets = all_targets(entries);
    targets.retain(|t| t.entry().options.malformed.is_none());
    targets
}

/// Reads the live sources.
fn live_sources(cx: &Context) -> Result<Vec<Entry>, CheckError> {
    Ok(sources::read_live(&cx.fs)?)
}

/// A finding with the APT sessions, one piece of evidence and one fix.
fn finding(
    id: CheckId,
    class: FixClass,
    severity: Severity,
    message: String,
    evidence: Evidence,
    fix: impl Into<String>,
) -> Finding {
    Finding::new(id, severity, message)
        .with_sessions(SESSIONS)
        .with_evidence(evidence)
        .with_fix(class, fix)
}

#[cfg(test)]
pub(crate) mod testing {
    //! Fixture trees and runners shared by the APT tests.

    use std::path::PathBuf;

    use doctor_core::testutil::TempTree;
    use doctor_core::{Check, Context, Finding, RootFs, Severity};

    /// A temporary root tree removed on drop. Paths are written as on the
    /// inspected system, with a leading `/`.
    pub struct Tree(TempTree);

    impl Tree {
        pub fn new() -> Self {
            Tree(TempTree::new())
        }

        /// The host path of a path inside the root.
        pub fn host(&self, path: &str) -> PathBuf {
            self.0.path(path)
        }

        /// Writes a file, creating parent directories.
        pub fn file(&self, path: &str, contents: impl AsRef<[u8]>) -> &Self {
            self.0.file(path, contents);
            self
        }

        /// Creates a symbolic link.
        pub fn link(&self, path: &str, target: &str) -> &Self {
            self.0.link(path, target);
            self
        }

        pub fn ubuntu(&self, codename: &str) -> &Self {
            self.file(
                "/etc/os-release",
                format!("ID=ubuntu\nVERSION_ID=\"x\"\nVERSION_CODENAME={codename}\n"),
            )
        }

        pub fn context(&self) -> Context {
            Context::new(RootFs::new(self.0.root()).unwrap())
        }

        /// Runs a check, panicking if it fails to run.
        pub fn run(&self, check: impl Check) -> Vec<Finding> {
            check.run(&self.context()).unwrap()
        }
    }

    /// `(severity, path, line)` of each finding, sorted.
    pub fn summary(findings: &[Finding]) -> Vec<(Severity, String, Option<u32>)> {
        let mut out: Vec<_> = findings
            .iter()
            .map(|f| {
                assert_eq!(f.fixes.len(), 1, "{f:?}");
                assert_eq!(f.sessions.len(), 2, "{f:?}");
                (
                    f.severity,
                    f.evidence[0].path.clone().unwrap_or_default(),
                    f.evidence[0].line,
                )
            })
            .collect();
        out.sort();
        out
    }

    pub const ARCHIVE: &str = "https://archive.regolith-desktop.com";
}

#[cfg(test)]
mod tests {
    use super::*;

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
            let class = format!("| Fix class | {} |", info.fix_class);
            assert!(doc.contains(&class), "{}: {class}", info.id);
        }
    }

    #[test]
    fn malformed_entries_take_part_only_in_apt004() {
        use testing::{ARCHIVE, Tree};
        let tree = Tree::new();
        tree.ubuntu("noble")
            .file("/etc/regolith/version", "REGOLITH_VERSION=3.5\n")
            .file(
                "/var/lib/dpkg/status",
                "Package: dpkg\nStatus: install ok installed\nArchitecture: amd64\n\nPackage: apt\nStatus: install ok installed\nVersion: 2.8.4\n",
            )
            .file(
                "/etc/apt/sources.list.d/regolith.list",
                format!(
                    "deb [arch=] {ARCHIVE}/ubuntu/stable wrong invalid\ndeb [signed-by=] https://regolith-desktop.org/x noble main\ndeb [trusted=] http://archive.regolith-desktop.com/debian/stable noble v3.4\ndeb [arch=] {ARCHIVE}/ubuntu/testing noble main\ndeb [trusted] {ARCHIVE}/ubuntu/stable jammy v3.4\ndeb [arch=amd64 {ARCHIVE}/debian/stable noble v3.5\n"
                ),
            );
        for check in checks() {
            let findings = check.run(&tree.context()).unwrap();
            let lines: Vec<Option<u32>> = findings.iter().map(|f| f.evidence[0].line).collect();
            if check.info().id == SeriesDrift::ID {
                assert!(findings.iter().all(|f| f.severity == Severity::Error));
                assert_eq!(lines, (1..=6).map(Some).collect::<Vec<_>>());
                let notes: Vec<&str> = findings
                    .iter()
                    .filter_map(|f| f.evidence[0].note.as_deref())
                    .collect();
                assert_eq!(
                    notes[4..],
                    [
                        "option `trusted` is not key=value",
                        "the option list has no closing `]`"
                    ]
                );
            } else {
                assert!(findings.is_empty(), "{}: {findings:?}", check.info().id);
            }
        }
    }

    #[test]
    fn fifteen_checks_with_the_documented_classes() {
        let ids: Vec<(String, FixClass)> = checks()
            .iter()
            .map(|c| (c.info().id.to_string(), c.info().fix_class))
            .collect();
        assert_eq!(ids.len(), 15);
        for (id, class) in ids {
            let report_only = matches!(
                id.as_str(),
                "APT-004" | "APT-008" | "APT-012" | "APT-014" | "APT-015"
            );
            assert_eq!(class == FixClass::ReportOnly, report_only, "{id}");
        }
    }
}
