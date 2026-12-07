//! PKG-003: held Regolith packages, and Regolith upgrades `apt upgrade`
//! keeps back.
//!
//! Candidates come from the uncompressed `Packages` lists apt keeps for the
//! enabled Regolith entries that the APT checks accept as the current
//! archive for this system, for the native architecture only. A package's
//! candidate is its newest version there whose architecture is the native
//! one or `all`; apt pinning is not taken into account.
//!
//! `apt upgrade` installs the new dependencies of an upgrade but removes
//! nothing. It keeps an upgrade back when the new version needs a package
//! that no installed package and no enabled source satisfies, or when the
//! new version, or every package that could satisfy one of its new
//! dependencies, conflicts with an installed package that has no newer
//! version without the conflict: that installed package would have to go.
//! What all enabled sources offer is read only when an upgrade needs it,
//! and when one of their lists is kept only compressed nothing is reported,
//! since what apt can install is then unknown.
//!
//! On rpm systems the check reports dnf's versionlocks on Regolith
//! packages instead ([`super::rpm::lock`]).

use std::collections::{BTreeMap, BTreeSet};

use doctor_core::installed::{Installed, InstalledSet};
use doctor_core::relation::{Alternative, Group, Offer};
use doctor_core::version::Version;
use doctor_core::{CheckError, Context, Evidence, Finding, Severity, apt_state, dpkg, sources};

use super::{KeptBack, at_stanza, finding, is_regolith, is_rpm, of_package, read_status};
use crate::apt::current_sources;

/// The dependency fields an upgrade must satisfy, in the order they are
/// looked at.
const NEEDED: [&str; 2] = ["Pre-Depends", "Depends"];

/// Suffixes of the compressed lists apt keeps when told to
/// (`Acquire::GzipIndexes`).
const COMPRESSED: [&str; 6] = [".lz4", ".gz", ".xz", ".zst", ".bz2", ".lzma"];

/// One package version a list offers.
struct Listed {
    stanza: dpkg::Package,
    version: Version,
    provides: Vec<Alternative>,
    /// `Conflicts` and `Breaks`, flattened.
    conflicts: Vec<Alternative>,
    /// The list file it is in, as a path inside the root.
    list: String,
}

impl Listed {
    fn new(stanza: dpkg::Package, version: Version, list: &str) -> Self {
        Listed {
            provides: stanza.provides(),
            conflicts: declared_conflicts(&stanza),
            stanza,
            version,
            list: list.to_owned(),
        }
    }

    fn offer(&self) -> Offer<'_> {
        Offer {
            name: &self.stanza.name,
            version: Some(&self.version),
            provides: &self.provides,
        }
    }

    fn side(&self) -> Side<'_> {
        Side {
            offer: self.offer(),
            conflicts: &self.conflicts,
        }
    }
}

/// A package version as far as conflicts go: what it offers and the
/// `Conflicts` and `Breaks` it declares.
#[derive(Clone, Copy)]
struct Side<'x> {
    offer: Offer<'x>,
    conflicts: &'x [Alternative],
}

/// Whether two different packages cannot be installed together: one
/// side's `Conflicts` or `Breaks` matches the other.
fn clash(a: Side<'_>, b: Side<'_>) -> bool {
    a.offer.name != b.offer.name
        && (a.conflicts.iter().any(|c| c.satisfied_by(&b.offer))
            || b.conflicts.iter().any(|c| c.satisfied_by(&a.offer)))
}

fn declared_conflicts(stanza: &dpkg::Package) -> Vec<Alternative> {
    ["Conflicts", "Breaks"]
        .into_iter()
        .flat_map(|field| stanza.relations(field))
        .flatten()
        .collect()
}

/// Why `apt upgrade` keeps an upgrade back.
enum Blocked {
    /// The new version needs this name, which nothing installed or offered
    /// satisfies.
    Unavailable(String),
    /// Upgrading would remove the installed package `removed`: the new
    /// version conflicts with it (`needed` is `None`), or every package
    /// that could satisfy the new dependency `needed` does.
    Removes {
        needed: Option<String>,
        removed: usize,
    },
}

pub(super) fn run(cx: &Context) -> Result<Vec<Finding>, CheckError> {
    if is_rpm(cx)? {
        return super::rpm::lock::run(cx);
    }
    let packages = read_status(cx)?;
    let set = InstalledSet::new(&packages);
    let native = dpkg::native_architecture(&packages);
    let candidates = candidates(cx, native)?;
    let mut findings = Vec::new();
    let mut pending = Vec::new();
    for package in set.packages().iter().filter(|p| !p.foreign) {
        let stanza = package.stanza;
        if !is_regolith(stanza) {
            continue;
        }
        let name = package.name();
        if stanza.is_held() {
            findings.push(finding(
                KeptBack::ID,
                KeptBack::FIX_CLASS,
                Severity::Warning,
                format!("{name} is held, so upgrades leave it at its installed version"),
                vec![of_package(at_stanza(stanza), name)],
                format!("Release the hold with `apt-mark unhold {name}`, then run `apt upgrade`."),
            ));
        }
        if let (Some(installed), Some(candidate)) = (&package.version, candidates.get(name)) {
            if candidate.version > *installed {
                pending.push((package, candidate));
            }
        }
    }
    let Some(native) = native else {
        return Ok(findings);
    };
    let judge = Judge::new(&set, &candidates);
    // What every enabled source offers is read only when some upgrade
    // cannot be settled by the installed packages alone.
    let mut wanted = BTreeSet::new();
    for (_, candidate) in &pending {
        for group in judge.unmet(candidate) {
            wanted.extend(group.iter().map(|a| a.name.clone()));
        }
    }
    let conflicting = pending.iter().any(|(_, candidate)| {
        judge
            .removed_by(candidate.side(), candidate, None)
            .is_some()
    });
    if wanted.is_empty() && !conflicting {
        return Ok(findings);
    }
    let Some(archive) = Archive::read(cx, native, &set, &wanted)? else {
        return Ok(findings);
    };
    for (package, candidate) in pending {
        if let Some(blocked) = judge.blocked(candidate, &archive) {
            findings.push(report(&set, package, candidate, blocked));
        }
    }
    Ok(findings)
}

fn report(
    set: &InstalledSet<'_>,
    package: &Installed<'_>,
    candidate: &Listed,
    blocked: Blocked,
) -> Finding {
    let name = package.name();
    let installed = package
        .version
        .as_ref()
        .map(ToString::to_string)
        .unwrap_or_default();
    let new = &candidate.version;
    let at_candidate = Evidence::file(&candidate.list).at_line(candidate.stanza.line);
    let (message, note, mut evidence, fix) = match blocked {
        Blocked::Unavailable(missing) => (
            format!(
                "{name} {installed} is kept back: {new} needs {missing}, which no installed package and no enabled apt source provides"
            ),
            missing.clone(),
            vec![at_candidate],
            format!(
                "Find out where {missing} should come from (`apt policy {missing}`): usually an apt source that is switched off or out of date. Once apt sees it, `apt upgrade` installs it with the new {name}."
            ),
        ),
        Blocked::Removes { needed, removed } => {
            let removed = set.packages()[removed].stanza;
            let other = &removed.name;
            let message = match &needed {
                None => format!(
                    "{name} {installed} is kept back: {new} conflicts with the installed {other}, and `apt upgrade` removes nothing"
                ),
                Some(needed) => format!(
                    "{name} {installed} is kept back: {new} needs {needed}, which conflicts with the installed {other}, and `apt upgrade` removes nothing"
                ),
            };
            (
                message,
                other.clone(),
                vec![at_candidate, of_package(at_stanza(removed), other)],
                format!(
                    "Run `apt install {name}` (or `apt full-upgrade`) and check its list of removals, {other} among them, before you confirm."
                ),
            )
        }
    };
    evidence.insert(
        0,
        of_package(at_stanza(package.stanza), name).with_note(note),
    );
    finding(
        KeptBack::ID,
        KeptBack::FIX_CLASS,
        Severity::Warning,
        message,
        evidence,
        fix,
    )
}

/// Decides upgrades against the installed set.
struct Judge<'j, 'a> {
    set: &'j InstalledSet<'a>,
    /// The Regolith candidates newer than what is installed: what an
    /// upgrade of the installed set brings, including names only the new
    /// versions provide.
    upgrades: Vec<&'j Listed>,
    /// `Conflicts` and `Breaks` of each installed package, by index.
    conflicts: Vec<Vec<Alternative>>,
}

impl<'j, 'a> Judge<'j, 'a> {
    fn new(set: &'j InstalledSet<'a>, candidates: &'j BTreeMap<String, Listed>) -> Self {
        let upgrades = set
            .packages()
            .iter()
            .filter(|p| !p.foreign)
            .filter_map(|p| {
                candidates
                    .get(p.name())
                    .filter(|c| p.version.as_ref().is_none_or(|v| c.version > *v))
            })
            .collect();
        let conflicts = set
            .packages()
            .iter()
            .map(|p| declared_conflicts(p.stanza))
            .collect();
        Judge {
            set,
            upgrades,
            conflicts,
        }
    }

    /// Whether an installed package satisfies an alternative, at its
    /// installed version or at its newer Regolith candidate.
    fn satisfied(&self, alternative: &Alternative) -> bool {
        !self.set.satisfiers(alternative).is_empty()
            || self
                .upgrades
                .iter()
                .any(|upgrade| alternative.satisfied_by(&upgrade.offer()))
    }

    /// The `Pre-Depends`, then `Depends`, groups of a candidate that no
    /// installed package satisfies.
    fn unmet(&self, candidate: &Listed) -> Vec<Group> {
        NEEDED
            .into_iter()
            .flat_map(|field| candidate.stanza.relations(field))
            .filter(|group| !group.iter().any(|a| self.satisfied(a)))
            .collect()
    }

    /// The first installed package that would have to be removed for
    /// `side` to be installed while `upgrade` replaces its installed
    /// version. Another installed package counts at its newest version in
    /// `archive` when that is newer, as `apt upgrade` would upgrade it too.
    fn removed_by(
        &self,
        side: Side<'_>,
        upgrade: &Listed,
        archive: Option<&Archive>,
    ) -> Option<usize> {
        self.set
            .packages()
            .iter()
            .enumerate()
            .position(|(index, package)| {
                if package.foreign || package.name() == side.offer.name {
                    return false;
                }
                let other = if package.name() == upgrade.stanza.name {
                    upgrade.side()
                } else if let Some(newer) = archive.and_then(|a| a.newer(package)) {
                    newer.side()
                } else {
                    Side {
                        offer: package.offer(),
                        conflicts: &self.conflicts[index],
                    }
                };
                clash(side, other)
            })
    }

    /// Why `apt upgrade` keeps the upgrade to `candidate` back, if it does.
    fn blocked(&self, candidate: &Listed, archive: &Archive) -> Option<Blocked> {
        if let Some(removed) = self.removed_by(candidate.side(), candidate, Some(archive)) {
            return Some(Blocked::Removes {
                needed: None,
                removed,
            });
        }
        for group in self.unmet(candidate) {
            let offers: Vec<&Listed> = group.iter().flat_map(|a| archive.offering(a)).collect();
            if offers.is_empty() {
                return Some(Blocked::Unavailable(group[0].name.clone()));
            }
            let mut removals = offers
                .iter()
                .map(|offer| self.removed_by(offer.side(), candidate, Some(archive)));
            if let Some(Some(removed)) = removals.next() {
                if removals.all(|r| r.is_some()) {
                    return Some(Blocked::Removes {
                        needed: Some(group[0].name.clone()),
                        removed,
                    });
                }
            }
        }
        None
    }
}

/// What the lists of every enabled `deb` entry offer, for the native
/// architecture: the newest native or `all` version of each package that
/// is installed, is wanted, or provides a wanted name.
struct Archive {
    newest: BTreeMap<String, Listed>,
    /// Package names by the names they provide.
    providers: BTreeMap<String, BTreeSet<String>>,
}

impl Archive {
    /// `None` when what apt can install cannot be told: a list is kept only
    /// compressed, or an entry is a flat repository.
    fn read(
        cx: &Context,
        native: &str,
        set: &InstalledSet<'_>,
        wanted: &BTreeSet<String>,
    ) -> Result<Option<Archive>, CheckError> {
        let mut lists = BTreeSet::new();
        for entry in sources::read_live(&cx.fs)? {
            if !entry.is_enabled() || entry.options.malformed.is_some() {
                continue;
            }
            if entry
                .options
                .arch
                .as_ref()
                .is_some_and(|archs| !archs.value.iter().any(|a| a == native))
            {
                continue;
            }
            for combo in entry.deb_combinations() {
                if combo.suite.ends_with('/') {
                    return Ok(None);
                }
                for component in &entry.components.value {
                    lists.insert(apt_state::list_path(
                        combo.uri,
                        combo.suite,
                        component,
                        native,
                    ));
                }
            }
        }
        let installed: BTreeSet<&str> = set
            .packages()
            .iter()
            .filter(|p| !p.foreign)
            .map(Installed::name)
            .collect();
        let mut newest: BTreeMap<String, Listed> = BTreeMap::new();
        for list in lists {
            let Some(text) = cx.fs.read_to_string(&list)? else {
                for suffix in COMPRESSED {
                    if cx.fs.exists(format!("{list}{suffix}"))? {
                        return Ok(None);
                    }
                }
                continue;
            };
            for stanza in dpkg::stanzas(&text) {
                let arch = stanza.architecture.as_deref().unwrap_or_default();
                if arch != native && arch != "all" {
                    continue;
                }
                let relevant = installed.contains(stanza.name.as_str())
                    || wanted.contains(&stanza.name)
                    || stanza.provides().iter().any(|p| wanted.contains(&p.name));
                if !relevant {
                    continue;
                }
                let Some(version) = stanza.parsed_version() else {
                    continue;
                };
                if newest
                    .get(&stanza.name)
                    .is_some_and(|best| best.version >= version)
                {
                    continue;
                }
                newest.insert(stanza.name.clone(), Listed::new(stanza, version, &list));
            }
        }
        let mut providers: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for listed in newest.values() {
            for provided in &listed.provides {
                providers
                    .entry(provided.name.clone())
                    .or_default()
                    .insert(listed.stanza.name.clone());
            }
        }
        Ok(Some(Archive { newest, providers }))
    }

    /// The offered versions that satisfy an alternative, by name or
    /// through `Provides`.
    fn offering<'s>(&'s self, alternative: &'s Alternative) -> impl Iterator<Item = &'s Listed> {
        let mut names: BTreeSet<&str> = self
            .providers
            .get(&alternative.name)
            .into_iter()
            .flatten()
            .map(String::as_str)
            .collect();
        names.insert(&alternative.name);
        names
            .into_iter()
            .filter_map(|name| self.newest.get(name))
            .filter(|listed| alternative.satisfied_by(&listed.offer()))
    }

    /// The offered version of an installed package, when it is newer.
    fn newer(&self, package: &Installed<'_>) -> Option<&Listed> {
        self.newest.get(package.name()).filter(|listed| {
            package
                .version
                .as_ref()
                .is_some_and(|v| listed.version > *v)
        })
    }
}

/// The newest native or `all` version of each package in the Regolith
/// lists. On a tie the first list (by path) and the first stanza win.
fn candidates(cx: &Context, native: Option<&str>) -> Result<BTreeMap<String, Listed>, CheckError> {
    let Some(native) = native else {
        return Ok(BTreeMap::new());
    };
    let mut lists = BTreeSet::new();
    for source in current_sources(cx)? {
        if source
            .architectures
            .as_ref()
            .is_some_and(|archs| !archs.iter().any(|a| a == native))
        {
            continue;
        }
        for component in &source.components {
            lists.insert(apt_state::list_path(
                &source.uri,
                &source.suite,
                component,
                native,
            ));
        }
    }
    let mut candidates: BTreeMap<String, Listed> = BTreeMap::new();
    for list in lists {
        let Some(text) = cx.fs.read_to_string(&list)? else {
            continue;
        };
        for stanza in dpkg::stanzas(&text) {
            let arch = stanza.architecture.as_deref().unwrap_or_default();
            if arch != native && arch != "all" {
                continue;
            }
            let Some(version) = stanza.parsed_version() else {
                continue;
            };
            if candidates
                .get(&stanza.name)
                .is_some_and(|best| best.version >= version)
            {
                continue;
            }
            candidates.insert(stanza.name.clone(), Listed::new(stanza, version, &list));
        }
    }
    Ok(candidates)
}

#[cfg(test)]
mod tests {
    use doctor_core::Severity::Warning;

    use super::super::testing::{Tuple, dpkg, installed, stanza, tuples};
    use super::*;
    use crate::apt::testing::{ARCHIVE, Tree};

    const STATUS: &str = "/var/lib/dpkg/status";
    const LIST: &str = "/var/lib/apt/lists/archive.regolith-desktop.com_ubuntu_stable_dists_resolute_v3.5_binary-amd64_Packages";
    const UBUNTU: &str = "http://archive.ubuntu.com/ubuntu";

    fn list_stanza(name: &str, version: &str, arch: &str, extra: &[&str]) -> String {
        let mut text = format!("Package: {name}\nVersion: {version}\nArchitecture: {arch}\n");
        for line in extra {
            text.push_str(line);
            text.push('\n');
        }
        text.push('\n');
        text
    }

    fn setup(status: &[String], list: &[String]) -> Tree {
        let tree = Tree::new();
        tree.ubuntu("resolute")
            .file(
                "/etc/apt/sources.list.d/regolith.list",
                format!("deb [arch=amd64] {ARCHIVE}/ubuntu/stable resolute v3.5\n"),
            )
            .file(STATUS, status.concat())
            .file(LIST, list.concat());
        tree
    }

    /// Adds the Ubuntu archive's `main` component with the given list.
    fn with_ubuntu(tree: &Tree, list: &[String]) -> String {
        let path = apt_state::list_path(UBUNTU, "resolute", "main", "amd64");
        tree.file(
            "/etc/apt/sources.list.d/ubuntu.sources",
            format!("Types: deb\nURIs: {UBUNTU}\nSuites: resolute\nComponents: main\n"),
        )
        .file(&path, list.concat());
        path
    }

    fn kept_back(package: &str, line: u32, note: &str) -> Tuple {
        (
            Warning,
            STATUS.into(),
            Some(line),
            Some(package.into()),
            Some(note.into()),
        )
    }

    const OLD: &str = "4.12.0-1regolith-resolute";
    const NEW: &str = "4.13.1-1regolith-resolute";

    #[test]
    fn holds_are_reported_for_regolith_packages() {
        let tree = setup(
            &[
                dpkg(),
                stanza("regolith-wm-config", "hold ok installed", NEW, &[]),
                stanza("i3-wm", "hold ok installed", "4.24-1", &[]),
                stanza("regolith-old", "hold ok config-files", NEW, &[]),
            ],
            &[],
        );
        assert_eq!(
            tuples(&tree.run(KeptBack)),
            [(
                Warning,
                STATUS.into(),
                Some(7),
                Some("regolith-wm-config".into()),
                None
            )]
        );
    }

    #[test]
    fn kept_back_when_the_candidate_needs_a_package_nobody_offers() {
        let tree = setup(
            &[
                dpkg(),
                installed("regolith-wm-config", OLD, &[]),
                installed("regolith-look-default", OLD, &[]),
                installed("regolith-session-common", OLD, &[]),
                installed("regolith-session-sway", OLD, &[]),
                installed("regolith-ok", OLD, &[]),
            ],
            &[
                list_stanza(
                    "regolith-wm-config",
                    NEW,
                    "amd64",
                    &["Depends: dpkg (>= 1.20), brand-new | other-new, also-new"],
                ),
                list_stanza(
                    "regolith-look-default",
                    NEW,
                    "all",
                    &[
                        "Pre-Depends: regolith-session-common (>= 4.13)",
                        "Depends: absent",
                    ],
                ),
                list_stanza("regolith-session-common", NEW, "all", &[]),
                list_stanza("regolith-session-sway", NEW, "i386", &["Depends: absent"]),
                list_stanza(
                    "regolith-ok",
                    NEW,
                    "amd64",
                    &["Depends: regolith-session-common (= 4.13.1-1regolith-resolute)"],
                ),
            ],
        );
        let findings = tree.run(KeptBack);
        assert_eq!(
            tuples(&findings),
            [
                kept_back("regolith-wm-config", 7, "brand-new"),
                kept_back("regolith-look-default", 12, "absent"),
            ]
        );
        let second = &findings[0].evidence[1];
        assert_eq!((second.path.as_deref(), second.line), (Some(LIST), Some(1)));
    }

    #[test]
    fn a_dependency_any_enabled_source_offers_is_installed_by_apt_upgrade() {
        let status = [
            dpkg(),
            installed("regolith-wm-config", OLD, &[]),
            installed("libglib2.0-0t64", "2.84.0-1", &[]),
        ];
        let lists = [list_stanza(
            "regolith-wm-config",
            NEW,
            "all",
            &[
                "Depends: regolith-new-helper, libglib2.0-0t64 (>= 2.84.1), x-helper",
                "Recommends: never-mind",
            ],
        )];
        let tree = setup(&status, &lists);
        assert_eq!(
            tuples(&tree.run(KeptBack)),
            [kept_back("regolith-wm-config", 7, "regolith-new-helper")]
        );
        // The Regolith list offers the new helper; the Ubuntu list offers
        // a newer library and a package that provides x-helper.
        tree.file(
            LIST,
            [
                lists[0].clone(),
                list_stanza(
                    "regolith-new-helper",
                    "1.0-1regolith-resolute",
                    "amd64",
                    &[],
                ),
            ]
            .concat(),
        );
        let ubuntu = with_ubuntu(
            &tree,
            &[
                list_stanza("libglib2.0-0t64", "2.84.1-1", "amd64", &[]),
                list_stanza("some-helper", "1.0", "amd64", &["Provides: x-helper"]),
            ],
        );
        assert!(tree.run(KeptBack).is_empty());
        // A version too old, or for another architecture, does not count.
        tree.file(
            &ubuntu,
            [
                list_stanza("libglib2.0-0t64", "2.84.0-2", "amd64", &[]),
                list_stanza("some-helper", "1.0", "arm64", &["Provides: x-helper"]),
            ]
            .concat(),
        );
        assert_eq!(
            tuples(&tree.run(KeptBack)),
            [kept_back("regolith-wm-config", 7, "libglib2.0-0t64")]
        );
        // A list kept only compressed leaves what apt offers unknown.
        std::fs::rename(tree.host(&ubuntu), tree.host(&format!("{ubuntu}.lz4"))).unwrap();
        assert!(tree.run(KeptBack).is_empty());
    }

    #[test]
    fn kept_back_when_the_upgrade_would_remove_an_installed_package() {
        // The new version needs a package that conflicts with an installed
        // one, as when a release renames packages: `apt upgrade` removes
        // nothing, `apt full-upgrade` does.
        let status = [
            dpkg(),
            installed("regolith-i3-session", OLD, &[]),
            installed("regolith-i3-config", "2.2.0-1regolith-jammy", &[]),
        ];
        let tree = setup(
            &status,
            &[
                list_stanza(
                    "regolith-i3-session",
                    NEW,
                    "all",
                    &["Depends: regolith-wm-config"],
                ),
                list_stanza(
                    "regolith-wm-config",
                    NEW,
                    "all",
                    &["Breaks: regolith-i3-config (<< 3)"],
                ),
            ],
        );
        let findings = tree.run(KeptBack);
        assert_eq!(
            tuples(&findings),
            [kept_back("regolith-i3-session", 7, "regolith-i3-config")]
        );
        let last = findings[0].evidence.last().unwrap();
        assert_eq!(
            (last.path.as_deref(), last.line, last.package.as_deref()),
            (Some(STATUS), Some(12), Some("regolith-i3-config"))
        );
        // A newer version of the installed package that the declaration no
        // longer matches is upgraded instead.
        tree.file(
            LIST,
            [
                list_stanza(
                    "regolith-i3-session",
                    NEW,
                    "all",
                    &["Depends: regolith-wm-config"],
                ),
                list_stanza(
                    "regolith-wm-config",
                    NEW,
                    "all",
                    &["Breaks: regolith-i3-config (<< 3)"],
                ),
                list_stanza("regolith-i3-config", "3.0-1regolith-resolute", "all", &[]),
            ]
            .concat(),
        );
        assert!(tree.run(KeptBack).is_empty());
    }

    #[test]
    fn kept_back_when_the_new_version_itself_conflicts() {
        let lists = [list_stanza(
            "regolith-look-default",
            NEW,
            "all",
            &[
                "Provides: regolith-look",
                "Conflicts: regolith-styles, regolith-look",
            ],
        )];
        let tree = setup(
            &[
                dpkg(),
                installed("regolith-look-default", OLD, &["Provides: regolith-look"]),
                installed("regolith-styles", "1.5.2-1regolith-jammy", &[]),
            ],
            &lists,
        );
        // The conflict with what the package provides itself is ignored.
        assert_eq!(
            tuples(&tree.run(KeptBack)),
            [kept_back("regolith-look-default", 7, "regolith-styles")]
        );
        // The installed package declaring the conflict counts too.
        let tree = setup(
            &[
                dpkg(),
                installed("regolith-look-default", OLD, &[]),
                installed(
                    "old-theme",
                    "1.0",
                    &["Breaks: regolith-look-default (>= 4.13)"],
                ),
            ],
            &[list_stanza("regolith-look-default", NEW, "all", &[])],
        );
        assert_eq!(
            tuples(&tree.run(KeptBack)),
            [kept_back("regolith-look-default", 7, "old-theme")]
        );
    }

    #[test]
    fn a_name_the_new_version_of_a_peer_provides_is_not_missing() {
        // apt upgrades both packages together.
        let lists = [
            list_stanza(
                "regolith-wm-config",
                NEW,
                "amd64",
                &["Depends: regolith-session-api (>= 2)"],
            ),
            list_stanza(
                "regolith-session-common",
                NEW,
                "all",
                &["Provides: regolith-session-api (= 2.1)"],
            ),
        ];
        let tree = setup(
            &[
                dpkg(),
                installed("regolith-wm-config", OLD, &[]),
                installed("regolith-session-common", OLD, &[]),
            ],
            &lists,
        );
        assert!(tree.run(KeptBack).is_empty());
        // Without the peer installed, apt installs it as a new package.
        let tree = setup(&[dpkg(), installed("regolith-wm-config", OLD, &[])], &lists);
        assert!(tree.run(KeptBack).is_empty());
        // Unless its version does not provide the name.
        let tree = setup(
            &[dpkg(), installed("regolith-wm-config", OLD, &[])],
            &[
                lists[0].clone(),
                list_stanza("regolith-session-common", NEW, "all", &[]),
            ],
        );
        assert_eq!(
            tuples(&tree.run(KeptBack)),
            [kept_back("regolith-wm-config", 7, "regolith-session-api")]
        );
    }

    #[test]
    fn a_newer_candidate_alone_is_no_finding_and_older_ones_are_ignored() {
        let tree = setup(
            &[dpkg(), installed("regolith-wm-config", NEW, &[])],
            &[
                list_stanza("regolith-wm-config", OLD, "amd64", &["Depends: brand-new"]),
                list_stanza("regolith-wm-config", "garbage version", "amd64", &[]),
            ],
        );
        assert!(tree.run(KeptBack).is_empty());
        let tree = setup(
            &[dpkg(), installed("regolith-wm-config", OLD, &[])],
            &[list_stanza("regolith-wm-config", NEW, "amd64", &[])],
        );
        assert!(tree.run(KeptBack).is_empty());
    }

    #[test]
    fn lists_of_rejected_entries_are_not_read() {
        let kept_back = [list_stanza(
            "regolith-wm-config",
            NEW,
            "amd64",
            &["Depends: brand-new"],
        )];
        let tree = setup(&[dpkg(), installed("regolith-wm-config", OLD, &[])], &[]);
        for (entry, uri) in [
            // Another family: APT-005.
            ("deb", format!("{ARCHIVE}/debian/stable")),
            // A retired endpoint: APT-002.
            (
                "deb",
                "https://regolith-desktop.org/ubuntu/stable".to_owned(),
            ),
            // Not a deb entry.
            ("deb-src", format!("{ARCHIVE}/ubuntu/stable")),
        ] {
            tree.file(
                "/etc/apt/sources.list.d/regolith.list",
                format!("{entry} {uri} resolute v3.5\n"),
            )
            .file(
                &apt_state::list_path(&uri, "resolute", "v3.5", "amd64"),
                kept_back.concat(),
            );
            assert!(tree.run(KeptBack).is_empty(), "{entry} {uri}");
        }
        // The deb-src round wrote the list of the accepted entry.
        tree.file(
            "/etc/apt/sources.list.d/regolith.list",
            format!("deb {ARCHIVE}/ubuntu/stable resolute v3.5\n"),
        );
        assert_eq!(tree.run(KeptBack).len(), 1);
    }

    #[test]
    fn sources_and_lists_that_do_not_count_toward_the_offers() {
        let status = [dpkg(), installed("regolith-wm-config", OLD, &[])];
        let lists = [
            list_stanza("regolith-wm-config", "0.1", "amd64", &[]),
            list_stanza("regolith-wm-config", NEW, "amd64", &["Depends: brand-new"]),
            list_stanza("regolith-wm-config", OLD, "amd64", &[]),
            list_stanza("regolith-x", "not a version!", "amd64", &[]),
        ];
        let tree = setup(&status, &lists);
        // A Regolith source for another architecture gives no candidate.
        tree.file(
            "/etc/apt/sources.list.d/other.list",
            format!("deb [arch=i386] {ARCHIVE}/ubuntu/stable resolute v3.4\n"),
        );
        // Sources that offer nothing: switched off, malformed, for another
        // architecture, and lists that were never fetched. The Ubuntu list
        // offers brand-new only in an unversioned stanza, and an older one
        // after a newer one.
        tree.file(
            "/etc/apt/sources.list.d/ubuntu.sources",
            format!("Types: deb\nURIs: {UBUNTU}\nSuites: resolute\nComponents: main universe\n\nTypes: deb\nURIs: {UBUNTU}\nSuites: resolute-updates\nComponents: main\nEnabled: no\n\nTypes: deb\nURIs: {UBUNTU}\nSuites: resolute-security\nComponents: main\nArchitectures: arm64\n"),
        )
        .file(
            "/etc/apt/sources.list.d/broken.list",
            format!("deb [arch=] {UBUNTU} resolute-backports main\n"),
        )
        .file(
            &apt_state::list_path(UBUNTU, "resolute", "main", "amd64"),
            [
                list_stanza("brand-new", "not a version!", "amd64", &[]),
                list_stanza("regolith-wm-config", "9.0", "amd64", &[]),
                list_stanza("regolith-wm-config", "1.0", "amd64", &[]),
            ]
            .concat(),
        );
        assert_eq!(
            tuples(&tree.run(KeptBack)),
            [kept_back("regolith-wm-config", 7, "brand-new")]
        );
        // A flat repository: what apt can install cannot be told.
        tree.file(
            "/etc/apt/sources.list.d/flat.list",
            "deb http://example.org/flat ./\n",
        );
        assert!(tree.run(KeptBack).is_empty());
    }

    #[test]
    fn a_list_stanza_without_a_version_is_no_candidate() {
        let tree = setup(
            &[dpkg()],
            &[
                list_stanza("regolith-x", "not a version!", "amd64", &[]),
                list_stanza("regolith-y", NEW, "all", &[]),
            ],
        );
        // A source whose list was never fetched offers nothing.
        tree.file(
            "/etc/apt/sources.list.d/more.list",
            format!("deb [arch=amd64] {ARCHIVE}/ubuntu/stable resolute v3.4\n"),
        );
        let found = candidates(&tree.context(), Some("amd64")).unwrap();
        assert_eq!(found.keys().collect::<Vec<_>>(), ["regolith-y"]);
    }
}
