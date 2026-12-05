//! PKG-003 on rpm systems: Regolith packages dnf's versionlock holds, the
//! counterpart of a hold set with `apt-mark hold`.
//!
//! dnf5 keeps its locks in [`VERSIONLOCK`]: one `[[packages]]` table per
//! entry, with the package `name` and `[[packages.conditions]]` tables of
//! `key`, `comparator` and `value` (`evr = 4.13.1-1.fc44` for `dnf
//! versionlock add`, `evr != …` for `dnf versionlock exclude`). `dnf
//! upgrade` then installs only versions that meet the conditions. Every
//! entry naming an installed Regolith package is reported.

use std::collections::BTreeSet;

use doctor_core::installed;
use doctor_core::{CheckError, Context, Evidence, Finding, RootFs, Severity};

use super::super::{KeptBack, finding, of_package};
use super::is_regolith;
use crate::settings::shell_word;

/// dnf5's versionlock configuration.
pub(in crate::pkg) const VERSIONLOCK: &str = "/etc/dnf/versionlock.toml";

/// The line of each `[[packages]]` entry's `name`, in entry order; `None`
/// where an entry has no `name` line.
fn name_lines(text: &str) -> Vec<Option<u32>> {
    let mut out: Vec<Option<u32>> = Vec::new();
    let mut in_entry = false;
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line == "[[packages]]" {
            out.push(None);
            in_entry = true;
        } else if line.starts_with('[') {
            in_entry = false;
        } else if in_entry {
            let key = line.split('=').next().unwrap_or_default().trim();
            if key == "name" {
                if let Some(slot) = out.last_mut() {
                    slot.get_or_insert(i as u32 + 1);
                }
            }
        }
    }
    out
}

/// The versionlock configuration as a table; `None` when it does not
/// exist.
fn read_table(fs: &RootFs) -> Result<Option<(String, toml::Table)>, CheckError> {
    let Some(text) = fs.read_to_string(VERSIONLOCK)? else {
        return Ok(None);
    };
    let table: toml::Table = toml::from_str(&text)
        .map_err(|e| CheckError::Other(format!("{VERSIONLOCK} is not valid TOML: {e}")))?;
    Ok(Some((text, table)))
}

/// The names of the `[[packages]]` entries of the versionlock
/// configuration, whatever their conditions; none without the file.
pub(in crate::pkg) fn locked(fs: &RootFs) -> Result<BTreeSet<String>, CheckError> {
    let Some((_, table)) = read_table(fs)? else {
        return Ok(BTreeSet::new());
    };
    Ok(table
        .get("packages")
        .and_then(|p| p.as_array())
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.get("name").and_then(|n| n.as_str()))
        .map(str::to_owned)
        .collect())
}

pub(in crate::pkg) fn run(cx: &Context) -> Result<Vec<Finding>, CheckError> {
    let Some((text, table)) = read_table(&cx.fs)? else {
        return Ok(Vec::new());
    };
    let Some(packages) = installed::rpm_packages(&cx.fs)? else {
        return Ok(Vec::new());
    };
    let lines = name_lines(&text);
    let entries = table
        .get("packages")
        .and_then(|p| p.as_array())
        .cloned()
        .unwrap_or_default();
    let mut findings = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        let Some(name) = entry.get("name").and_then(|n| n.as_str()) else {
            continue;
        };
        let conditions: Vec<String> = entry
            .get("conditions")
            .and_then(|c| c.as_array())
            .into_iter()
            .flatten()
            .filter_map(|c| {
                let word = |k: &str| c.get(k).and_then(|v| v.as_str());
                Some(format!(
                    "{} {} {}",
                    word("key")?,
                    word("comparator")?,
                    word("value")?
                ))
            })
            .collect();
        let conditions = if conditions.is_empty() {
            "any version".to_owned()
        } else {
            conditions.join(", ")
        };
        for package in packages.iter().filter(|p| p.name == name && is_regolith(p)) {
            let mut evidence = Evidence::file(VERSIONLOCK).with_note("versionlock");
            evidence.line = lines.get(index).copied().flatten();
            findings.push(finding(
                KeptBack::ID,
                KeptBack::FIX_CLASS,
                Severity::Warning,
                format!(
                    "dnf's versionlock restricts {name} to {conditions}, so `dnf upgrade` leaves out the Regolith updates of it that do not match; installed is {}",
                    package.evr()
                ),
                vec![of_package(evidence, name)],
                format!(
                    "Remove the lock with `sudo dnf versionlock delete {0}`; `sudo dnf versionlock add {0}` locks it again at the installed version.",
                    shell_word(name)
                ),
            ));
        }
    }
    Ok(findings)
}

#[cfg(test)]
mod tests {
    use doctor_core::testutil::{Rpm, TempTree, rpm_database};
    use doctor_core::{Check, Context, RootFs, rpmdb};

    use super::*;

    fn run(tree: &TempTree) -> Vec<Finding> {
        let cx = Context::new(RootFs::new(tree.root()).unwrap());
        KeptBack.run(&cx).unwrap()
    }

    const LOCKS: &str = "version = \"1.0\"\n\n\
        [[packages]]\nname = \"regolith-wm-config\"\ncomment = \"Added by 'versionlock add' command on 2026-12-05 02:36:38\"\n\n\
        [[packages.conditions]]\nkey = \"evr\"\ncomparator = \"=\"\nvalue = \"4.13.1-1.fc44\"\n\n\
        [[packages]]\nname = \"i3\"\n\n[[packages.conditions]]\nkey = \"evr\"\ncomparator = \"=\"\nvalue = \"4.25.1-1.fc44\"\n\n\
        [[packages]]\ncomment = \"excluded\"\nname = \"regolith-powerd\"\n\n\
        [[packages.conditions]]\nkey = \"evr\"\ncomparator = \"!=\"\nvalue = \"0.11.0-1.fc44\"\n\n\
        [[packages]]\nname = \"regolith-not-installed\"\n";

    fn fedora() -> TempTree {
        let tree = TempTree::new();
        let mut wm = Rpm::regolith("regolith-wm-config");
        wm.version = "4.13.1".into();
        tree.file("/etc/os-release", "ID=fedora\nVERSION_ID=44\n")
            .file(
                rpmdb::PATHS[0],
                rpm_database(&[wm, Rpm::new("i3"), Rpm::regolith("regolith-powerd")]),
            );
        tree
    }

    #[test]
    fn locked_regolith_packages() {
        let tree = fedora();
        assert!(run(&tree).is_empty());
        tree.file(VERSIONLOCK, LOCKS);
        let found = run(&tree);
        let got: Vec<(Option<u32>, Option<String>, String)> = found
            .iter()
            .map(|f| {
                let e = &f.evidence[0];
                assert_eq!(e.path.as_deref(), Some(VERSIONLOCK));
                assert_eq!(e.note.as_deref(), Some("versionlock"));
                (e.line, e.package.clone(), f.message.clone())
            })
            .collect();
        assert_eq!(
            got,
            [
                (
                    Some(4),
                    Some("regolith-wm-config".to_owned()),
                    "dnf's versionlock restricts regolith-wm-config to evr = 4.13.1-1.fc44, so `dnf upgrade` leaves out the Regolith updates of it that do not match; installed is 4.13.1-1.fc44".to_owned()
                ),
                (
                    Some(22),
                    Some("regolith-powerd".to_owned()),
                    "dnf's versionlock restricts regolith-powerd to evr != 0.11.0-1.fc44, so `dnf upgrade` leaves out the Regolith updates of it that do not match; installed is 1.0-1.fc44".to_owned()
                ),
            ]
        );
        assert_eq!(
            found[0].fixes[0].summary,
            "Remove the lock with `sudo dnf versionlock delete regolith-wm-config`; `sudo dnf versionlock add regolith-wm-config` locks it again at the installed version."
        );
        // What `dnf versionlock delete` leaves.
        tree.file(VERSIONLOCK, "packages = []\nversion = \"1.0\"\n");
        assert!(run(&tree).is_empty());
        tree.file(VERSIONLOCK, "[[packages]\n");
        let cx = Context::new(RootFs::new(tree.root()).unwrap());
        assert!(KeptBack.run(&cx).is_err());
    }

    #[test]
    fn dpkg_systems_do_not_read_dnfs_locks() {
        let tree = fedora();
        tree.file(VERSIONLOCK, LOCKS)
            .file("/etc/os-release", "ID=ubuntu\n");
        assert!(run(&tree).is_empty());
    }

    #[test]
    fn every_locked_name_whatever_its_conditions() {
        let tree = fedora();
        let fs = RootFs::new(tree.root()).unwrap();
        assert!(locked(&fs).unwrap().is_empty());
        tree.file(VERSIONLOCK, LOCKS);
        assert_eq!(
            locked(&fs).unwrap().into_iter().collect::<Vec<_>>(),
            [
                "i3",
                "regolith-not-installed",
                "regolith-powerd",
                "regolith-wm-config"
            ]
        );
        tree.file(VERSIONLOCK, "[[packages\n");
        assert!(locked(&fs).is_err());
    }
}
