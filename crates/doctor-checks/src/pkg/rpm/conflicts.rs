//! PKG-005 on rpm systems: installed packages that declare a conflict with
//! or obsolete each other, and paths two installed packages list
//! differently. At least one of the two packages must be a Regolith
//! package.
//!
//! rpm refuses such a pair at install time, so a system holds one only
//! after `rpm -i --nodeps`, `--replacefiles` or `--force`, or a
//! transaction that was cut short.
//!
//! - **Declared conflicts:** a `Conflicts` entry of one package that
//!   another installed package matches, by name, by a provide or by a
//!   path it lists, as dnf matches it ([`DepSet::conflicting`]).
//! - **Obsoletes:** an `Obsoletes` entry that another installed package's
//!   name and version match ([`DepSet::obsoleted`]).
//! - **Shared files:** a path, compared as written, that two installed
//!   packages list and that rpm's file-conflict rule calls different:
//!   different file types; regular files with different digests, modes,
//!   owners or groups; directories with different modes, owners or
//!   groups; links with different targets. A `%ghost` entry, a file rpm
//!   did not install, a netshared file and one of the other architecture
//!   of a multilib pair take no part. Two copies of one package name are
//!   an unfinished upgrade, which PKG-013 reports, and are not compared.

use std::collections::{BTreeMap, BTreeSet};

use doctor_core::rpmdb::{RpmFile, RpmPackage};
use doctor_core::rpmdep::DepSet;
use doctor_core::{CheckError, Context, Evidence, Finding, Severity};

use super::super::{Conflicting, finding, of_package};
use super::{installed, is_regolith};

/// The two declarations PKG-005 judges.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Declared {
    Conflicts,
    Obsoletes,
}

impl Declared {
    fn tag(self) -> &'static str {
        match self {
            Declared::Conflicts => "Conflicts",
            Declared::Obsoletes => "Obsoletes",
        }
    }

    fn note(self) -> &'static str {
        match self {
            Declared::Conflicts => "conflicts",
            Declared::Obsoletes => "obsoletes",
        }
    }
}

/// PKG-005 on an rpm system.
pub(in crate::pkg) fn run(cx: &Context) -> Result<Vec<Finding>, CheckError> {
    let Some((database, packages, files)) = installed(cx)? else {
        return Ok(Vec::new());
    };
    let set = DepSet::new(&cx.fs, &packages, &files);
    let mut findings = declared(&set, database);
    findings.extend(shared(&packages, &files));
    Ok(findings)
}

/// One finding per pair and declaration where one side's entry matches
/// the other. When both sides declare one, the declaration of the package
/// whose name sorts first is reported.
fn declared(set: &DepSet<'_>, database: &str) -> Vec<Finding> {
    let packages = set.packages();
    let mut order: Vec<usize> = (0..packages.len()).collect();
    order.sort_by(|&a, &b| packages[a].name.cmp(&packages[b].name));
    // (declaring, other, entry) by declaration and unordered pair.
    let mut pairs: BTreeMap<(Declared, usize, usize), (usize, usize, String)> = BTreeMap::new();
    for &declaring in &order {
        let package = &packages[declaring];
        let entries = [
            (Declared::Conflicts, &package.dependencies.conflicts),
            (Declared::Obsoletes, &package.dependencies.obsoletes),
        ];
        for (kind, entries) in entries {
            for entry in entries {
                let matched = match kind {
                    Declared::Conflicts => set.conflicting(declaring, entry),
                    Declared::Obsoletes => set.obsoleted(declaring, entry),
                };
                for other in matched {
                    if !(is_regolith(package) || is_regolith(&packages[other])) {
                        continue;
                    }
                    pairs
                        .entry((kind, declaring.min(other), declaring.max(other)))
                        .or_insert_with(|| (declaring, other, entry.text()));
                }
            }
        }
    }
    pairs
        .into_iter()
        .map(|((kind, _, _), (declaring, other, entry))| {
            let (a, b) = (&packages[declaring].name, &packages[other]);
            let message = match kind {
                Declared::Conflicts => format!(
                    "{a} declares `{}: {entry}`, which the installed {} matches, yet both are installed",
                    kind.tag(),
                    b.name
                ),
                Declared::Obsoletes => format!(
                    "{a} declares `{}: {entry}`, which the installed {} {} matches: dnf replaces an obsoleted package, yet both are installed",
                    kind.tag(),
                    b.name,
                    b.evr()
                ),
            };
            finding(
                Conflicting::ID,
                Conflicting::FIX_CLASS,
                Severity::Warning,
                message,
                vec![
                    of_package(Evidence::file(database), a)
                        .with_note(format!("{} {entry}", kind.note())),
                    of_package(Evidence::file(database), &b.name),
                ],
                format!(
                    "Remove {other} with `sudo dnf remove {other}`, or remove {a} instead if {other} is the one you want.",
                    other = b.name,
                ),
            )
        })
        .collect()
}

/// Whether rpm's file-conflict rule calls two entries for one path
/// different.
fn differ(a: &RpmFile, b: &RpmFile) -> bool {
    let kind = |f: &RpmFile| f.mode & 0o170_000;
    if kind(a) != kind(b) {
        return true;
    }
    if a.is_link() {
        return a.link != b.link;
    }
    if a.is_regular() && a.digest != b.digest {
        return true;
    }
    a.mode != b.mode || a.user != b.user || a.group != b.group
}

/// One finding per path that two installed packages list differently.
fn shared(packages: &[RpmPackage], files: &[Vec<RpmFile>]) -> Vec<Finding> {
    let mut by_path: BTreeMap<&str, Vec<(usize, &RpmFile)>> = BTreeMap::new();
    for (owner, list) in files.iter().enumerate() {
        for file in list {
            if file.is_ghost() || matches!(file.state, 2..=4) {
                continue;
            }
            by_path
                .entry(file.path.as_str())
                .or_default()
                .push((owner, file));
        }
    }
    let mut findings = Vec::new();
    for (path, entries) in by_path {
        let mut clash: BTreeSet<usize> = BTreeSet::new();
        for (n, &(i, a)) in entries.iter().enumerate() {
            for &(j, b) in &entries[n + 1..] {
                let (p, q) = (&packages[i], &packages[j]);
                if p.name != q.name && (is_regolith(p) || is_regolith(q)) && differ(a, b) {
                    clash.insert(i);
                    clash.insert(j);
                }
            }
        }
        let mut owners: Vec<&RpmPackage> = clash.into_iter().map(|i| &packages[i]).collect();
        owners.sort_by(|a, b| a.name.cmp(&b.name));
        owners.dedup_by(|a, b| a.name == b.name);
        if owners.len() < 2 {
            continue;
        }
        let names: Vec<&str> = owners.iter().map(|p| p.name.as_str()).collect();
        let remove = owners
            .iter()
            .find(|p| !is_regolith(p))
            .map_or(names[1], |p| p.name.as_str());
        let (last, rest) = names.split_last().expect("at least two owners");
        let listed = format!("{} and {last}", rest.join(", "));
        findings.push(finding(
            Conflicting::ID,
            Conflicting::FIX_CLASS,
            Severity::Warning,
            format!(
                "{path} is listed by {listed} with different contents, type, mode or owner, so whichever was installed last put its copy there"
            ),
            names
                .iter()
                .map(|name| of_package(Evidence::file(path), name).with_note("shared-file"))
                .collect(),
            format!(
                "Remove {remove} with `sudo dnf remove {remove}`, then reinstall the package whose {path} should be in place if that copy was overwritten."
            ),
        ));
    }
    findings
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(mode: u32, digest: &str, link: &str, user: &str) -> RpmFile {
        RpmFile {
            path: "/x".into(),
            mode,
            flags: 0,
            digest: digest.into(),
            link: link.into(),
            state: 0,
            user: user.into(),
            group: "root".into(),
        }
    }

    #[test]
    fn files_differ_as_rpm_decides() {
        let file = entry(0o100_644, "aa", "", "root");
        assert!(!differ(&file, &file.clone()));
        assert!(differ(&file, &entry(0o100_644, "bb", "", "root")));
        assert!(differ(&file, &entry(0o100_755, "aa", "", "root")));
        assert!(differ(&file, &entry(0o100_644, "aa", "", "adm")));
        assert!(differ(&file, &entry(0o120_777, "", "t", "root")));
        let dir = entry(0o040_755, "", "", "root");
        assert!(!differ(&dir, &dir.clone()));
        assert!(differ(&dir, &entry(0o040_700, "", "", "root")));
        assert!(differ(&dir, &entry(0o040_755, "", "", "adm")));
        let link = entry(0o120_777, "", "a", "root");
        assert!(!differ(&link, &entry(0o120_777, "", "a", "adm")));
        assert!(differ(&link, &entry(0o120_777, "", "b", "root")));
    }
}
