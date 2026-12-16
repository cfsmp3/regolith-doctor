//! PKG-005: installed packages that declare a conflict with each other,
//! and non-directory paths two installed packages both claim. At least one
//! of the two packages must be a Regolith package. On rpm systems rpm's
//! database is read instead ([`super::rpm::conflicts`]).

use std::collections::BTreeMap;

use doctor_core::installed::{InstalledSet, OwnedFiles};
use doctor_core::{CheckError, Context, Evidence, FileKind, Finding, Severity};

use super::{Conflicting, at_stanza, finding, is_regolith, is_rpm, of_package, read_status};

/// The fields that declare a conflict.
const DECLARING: [&str; 2] = ["Conflicts", "Breaks"];

pub(super) fn run(cx: &Context) -> Result<Vec<Finding>, CheckError> {
    if is_rpm(cx)? {
        return super::rpm::conflicts::run(cx);
    }
    let packages = read_status(cx)?;
    let set = InstalledSet::new(&packages);
    let files = set.files(&cx.fs, |_| true)?;
    let mut findings = declared(&set);
    findings.extend(shared(&set, &files));
    Ok(findings)
}

/// One finding per pair where one side's `Conflicts` or `Breaks` matches
/// the other. When both sides declare one, the declaration of the package
/// whose name sorts first is reported.
fn declared(set: &InstalledSet<'_>) -> Vec<Finding> {
    let packages = set.packages();
    let mut order: Vec<usize> = (0..packages.len())
        .filter(|&i| !packages[i].foreign)
        .collect();
    order.sort_by_key(|&i| packages[i].name());
    // (declaring, other) by unordered pair.
    let mut pairs: BTreeMap<(usize, usize), (usize, usize, String, &str)> = BTreeMap::new();
    for &declaring in &order {
        let stanza = packages[declaring].stanza;
        for field in DECLARING {
            for alternative in stanza.relations(field).iter().flatten() {
                for other in set.satisfiers(alternative) {
                    if other == declaring
                        || !(is_regolith(stanza) || is_regolith(packages[other].stanza))
                    {
                        continue;
                    }
                    let key = (declaring.min(other), declaring.max(other));
                    pairs
                        .entry(key)
                        .or_insert_with(|| (declaring, other, alternative.to_string(), field));
                }
            }
        }
    }
    pairs
        .into_values()
        .map(|(declaring, other, declared, field)| {
            let (declaring, other) = (&packages[declaring], &packages[other]);
            let (a, b) = (declaring.name(), other.name());
            finding(
                Conflicting::ID,
                Conflicting::FIX_CLASS,
                Severity::Warning,
                format!("{a} declares `{field}: {declared}`, which the installed {b} matches, yet both are installed"),
                vec![at_stanza(declaring.stanza), at_stanza(other.stanza)],
                format!("Remove {a} or {b}, whichever is not wanted (for example `apt remove {b}`)."),
            )
        })
        .collect()
}

/// One finding per non-directory path that two installed packages list,
/// unless a diversion sends their copies to different places.
fn shared(set: &InstalledSet<'_>, files: &OwnedFiles<'_, '_>) -> Vec<Finding> {
    let packages = set.packages();
    let mut findings = Vec::new();
    for (path, owners) in files.shared() {
        // Owners whose copies land at the same place, by that place.
        let mut by_place: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        for &owner in owners.iter().filter(|&&o| !packages[o].foreign) {
            by_place
                .entry(files.diversions().locate(path, packages[owner].name()))
                .or_default()
                .push(owner);
        }
        let Some(mut clash) = by_place.into_values().find(|owners| {
            owners.len() > 1 && owners.iter().any(|&o| is_regolith(packages[o].stanza))
        }) else {
            continue;
        };
        // The files on disk are not an input of this check, so a path that
        // cannot be looked up (a link loop) is taken for a file.
        if files
            .locate(clash[0], path)
            .is_ok_and(|on_disk| on_disk.kind == FileKind::Dir)
        {
            continue;
        }
        clash.sort_by_key(|&o| packages[o].name());
        clash.dedup_by_key(|o| packages[*o].name());
        if clash.len() < 2 {
            continue;
        }
        let names: Vec<&str> = clash.iter().map(|&o| packages[o].name()).collect();
        let (last, rest) = names.split_last().expect("at least two owners");
        let owners = format!("{} and {last}", rest.join(", "));
        findings.push(finding(
            Conflicting::ID,
            Conflicting::FIX_CLASS,
            Severity::Warning,
            format!("{path} is claimed by {owners}, so whichever was unpacked last wins"),
            names
                .iter()
                .map(|name| of_package(Evidence::file(path), name))
                .collect(),
            format!(
                "Remove whichever of {owners} is not wanted, or reinstall the one whose {path} should win."
            ),
        ));
    }
    findings
}

#[cfg(test)]
mod tests {
    use doctor_core::Severity::Warning;

    use super::super::testing::{dpkg, installed, stanza, tuples};
    use super::*;
    use crate::apt::testing::Tree;

    const STATUS: &str = "/var/lib/dpkg/status";
    const R: &str = "1.0-1regolith-resolute";

    fn evidence(finding: &Finding) -> Vec<(Option<&str>, Option<u32>, Option<&str>)> {
        finding
            .evidence
            .iter()
            .map(|e| (e.path.as_deref(), e.line, e.package.as_deref()))
            .collect()
    }

    #[test]
    fn declared_conflicts_by_name_version_and_provides() {
        let tree = Tree::new();
        tree.file(
            STATUS,
            [
                dpkg(),
                installed("sway-regolith", R, &["Provides: sway", "Conflicts: sway"]),
                installed("sway", "1.11-1", &[]),
                installed("regolith-look-default", R, &["Conflicts: regolith-styles"]),
                installed("regolith-styles", R, &["Conflicts: regolith-look-default"]),
                installed(
                    "regolith-a",
                    R,
                    &["Breaks: old-thing (<< 2)", "Provides: x-session"],
                ),
                installed("old-thing", "2.0", &[]),
                installed("regolith-b", R, &["Conflicts: x-session"]),
                installed("other-a", "1", &["Conflicts: other-b"]),
                installed("other-b", "1", &[]),
                stanza(
                    "regolith-gone",
                    "deinstall ok config-files",
                    R,
                    &["Conflicts: sway"],
                ),
            ]
            .concat(),
        );
        let findings = tree.run(Conflicting);
        assert_eq!(
            tuples(&findings),
            [
                (Warning, STATUS.into(), Some(7), None, None),
                (Warning, STATUS.into(), Some(19), None, None),
                (Warning, STATUS.into(), Some(43), None, None),
            ]
        );
        let lines: Vec<Vec<Option<u32>>> = findings
            .iter()
            .map(|f| evidence(f).into_iter().map(|e| e.1).collect())
            .collect();
        // sway-regolith/sway, regolith-look-default/regolith-styles,
        // regolith-b/regolith-a (through what regolith-a provides).
        assert_eq!(
            lines,
            [
                vec![Some(7), Some(14)],
                vec![Some(19), Some(25)],
                vec![Some(43), Some(31)],
            ]
        );
    }

    #[test]
    fn shared_files_unless_a_diversion_explains_them() {
        let tree = Tree::new();
        tree.file(
            STATUS,
            [
                dpkg(),
                installed("regolith-session-common", R, &[]),
                installed("regolith-styles", R, &[]),
                installed("divtool", "1", &[]),
                installed("regolith-tool", R, &[]),
                installed("plain-a", "1", &[]),
                installed("plain-b", "1", &[]),
            ]
            .concat(),
        )
        .file(
            "/var/lib/dpkg/info/regolith-session-common.list",
            "/.\n/usr\n/usr/bin\n/usr/bin/regolith-look\n/usr/share/regolith/empty\n",
        )
        .file(
            "/var/lib/dpkg/info/regolith-styles.list",
            "/.\n/usr\n/usr/bin\n/usr/bin/regolith-look\n/usr/share/regolith/empty\n",
        )
        .file("/var/lib/dpkg/info/divtool.list", "/usr/bin/tool\n")
        .file("/var/lib/dpkg/info/regolith-tool.list", "/usr/bin/tool\n")
        .file("/var/lib/dpkg/info/plain-a.list", "/usr/bin/plain\n")
        .file("/var/lib/dpkg/info/plain-b.list", "/usr/bin/plain\n")
        .file(
            "/var/lib/dpkg/diversions",
            "/usr/bin/tool\n/usr/bin/tool.distrib\ndivtool\n",
        );
        std::fs::create_dir_all(tree.host("/usr/share/regolith/empty")).unwrap();
        let findings = tree.run(Conflicting);
        assert_eq!(findings.len(), 1);
        assert_eq!(
            evidence(&findings[0]),
            [
                (
                    Some("/usr/bin/regolith-look"),
                    None,
                    Some("regolith-session-common")
                ),
                (
                    Some("/usr/bin/regolith-look"),
                    None,
                    Some("regolith-styles")
                ),
            ]
        );
        // A diversion by a third package sends both copies to one place.
        tree.file(
            "/var/lib/dpkg/diversions",
            "/usr/bin/tool\n/usr/bin/tool.distrib\nplain-a\n",
        );
        assert_eq!(tree.run(Conflicting).len(), 2);
        // A link loop at a shared path does not fail the check.
        tree.link("/usr/bin/regolith-look", "regolith-look");
        assert_eq!(tree.run(Conflicting).len(), 2);
    }

    #[test]
    fn one_package_listed_twice_is_no_clash() {
        let tree = Tree::new();
        tree.file(
            STATUS,
            [
                dpkg(),
                installed("regolith-lib", R, &["Multi-Arch: same"]),
                "Package: regolith-lib\nStatus: install ok installed\nArchitecture: all\nVersion: 1.0-1regolith-resolute\n\n".to_owned(),
            ]
            .concat(),
        )
        .file(
            "/var/lib/dpkg/info/regolith-lib:amd64.list",
            "/usr/share/doc/regolith-lib/copyright\n",
        )
        .file(
            "/var/lib/dpkg/info/regolith-lib.list",
            "/usr/share/doc/regolith-lib/copyright\n",
        );
        assert!(tree.run(Conflicting).is_empty());
    }
}
