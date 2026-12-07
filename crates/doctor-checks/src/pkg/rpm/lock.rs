//! PKG-003 on rpm systems: Regolith packages dnf's versionlock holds, the
//! counterpart of a hold set with `apt-mark hold`.
//!
//! dnf5 keeps its locks in [`VERSIONLOCK`]: one `[[packages]]` table per
//! entry, with the package `name` and `[[packages.conditions]]` tables of
//! `key`, `comparator` and `value` (`evr = 4.13.1-1.fc44` for `dnf
//! versionlock add`, `evr != …` for `dnf versionlock exclude`). `dnf
//! upgrade` then installs only versions that meet the conditions.
//!
//! The file is read as dnf5 reads it: it counts only with `version =
//! "1.0"`; an entry's `name` is a glob; an entry without a name or
//! without conditions locks nothing, and conditions dnf rejects are
//! skipped, so an entry whose conditions are all rejected lets every
//! version through; several entries for one name allow the versions any
//! of them allows (`dnf versionlock add 'regolith-*'` writes one entry per
//! available version). Each installed Regolith package the locks hold
//! back is reported once. A file that is not valid TOML stops every dnf
//! command, and is reported as such.

use std::collections::BTreeSet;

use doctor_core::installed;
use doctor_core::{CheckError, Context, Evidence, Finding, FixClass, RootFs, Severity};

use super::super::{KeptBack, finding, of_package};
use super::is_regolith;
use crate::dnf::model::glob_match;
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
            // An entry is open here, so it has a slot.
            match out.last_mut() {
                Some(slot) if key == "name" => {
                    slot.get_or_insert(i as u32 + 1);
                }
                _ => {}
            }
        }
    }
    out
}

/// The versionlock configuration's text and table, or the TOML parser's
/// message when it is not valid TOML.
type Read = Result<(String, toml::Table), String>;

/// The versionlock configuration; `None` when it does not exist.
fn read_table(fs: &RootFs) -> Result<Option<Read>, CheckError> {
    let Some(text) = fs.read_to_string(VERSIONLOCK)? else {
        return Ok(None);
    };
    Ok(Some(match toml::from_str::<toml::Table>(&text) {
        Ok(table) => Ok((text, table)),
        Err(e) => Err(e.to_string()),
    }))
}

/// The versionlock file format dnf5 reads; a file of another version, or
/// of none, is ignored.
const FORMAT: &str = "1.0";

/// One `[[packages]]` entry that locks something, as dnf5 applies it.
struct Lock {
    /// `name`, a glob dnf matches against package names.
    name: String,
    /// The valid conditions, `key comparator value`, repeats left out;
    /// empty when the entry has conditions but none valid, which lets
    /// every version of the name through.
    conditions: Vec<String>,
    /// The line of its `name`.
    line: Option<u32>,
}

/// Whether dnf5 accepts a condition: key `epoch` (with an unsigned
/// integer value), `evr` or `arch` (with `=` or `!=` only), one of its
/// comparators, and a value.
fn valid_condition(key: &str, comparator: &str, value: &str) -> bool {
    const COMPARATORS: [&str; 8] = ["=", "==", "<", "<=", ">", ">=", "<>", "!="];
    !value.is_empty()
        && COMPARATORS.contains(&comparator)
        && match key {
            "epoch" => value.parse::<u64>().is_ok(),
            "evr" => true,
            "arch" => matches!(comparator, "=" | "==" | "<>" | "!="),
            _ => false,
        }
}

/// The entries of the versionlock configuration that lock something, as
/// dnf5's `load_versionlock_excludes` reads them: none unless `version`
/// is `1.0`; an entry without a name or without conditions locks
/// nothing; conditions dnf rejects are skipped.
fn locks(text: &str, table: &toml::Table) -> Vec<Lock> {
    if table.get("version").and_then(|v| v.as_str()) != Some(FORMAT) {
        return Vec::new();
    }
    let lines = name_lines(text);
    let entries = table
        .get("packages")
        .and_then(|p| p.as_array())
        .cloned()
        .unwrap_or_default();
    let mut out = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        let name = entry
            .get("name")
            .and_then(|n| n.as_str())
            .unwrap_or_default();
        let given = entry
            .get("conditions")
            .and_then(|c| c.as_array())
            .cloned()
            .unwrap_or_default();
        if name.is_empty() || given.is_empty() {
            continue;
        }
        let mut conditions: Vec<String> = Vec::new();
        for condition in &given {
            let word = |k: &str| {
                condition
                    .get(k)
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
            };
            let (key, comparator, value) = (word("key"), word("comparator"), word("value"));
            let text = format!("{key} {comparator} {value}");
            if valid_condition(key, comparator, value) && !conditions.contains(&text) {
                conditions.push(text);
            }
        }
        out.push(Lock {
            name: name.to_owned(),
            conditions,
            line: lines.get(index).copied().flatten(),
        });
    }
    out
}

/// What restricts one package: the locks whose name matches it, each with
/// its conditions; `None` when no lock holds it back, because none
/// matches or one of them lets every version through.
fn restriction<'a>(locks: &'a [Lock], package: &str) -> Option<Vec<&'a Lock>> {
    let matching: Vec<&Lock> = locks
        .iter()
        .filter(|l| glob_match(&l.name, package))
        .collect();
    if matching.is_empty() || matching.iter().any(|l| l.conditions.is_empty()) {
        return None;
    }
    Some(matching)
}

/// The installed packages dnf's versionlock holds back, whatever their
/// vendor; none without the file, or when dnf would ignore it.
pub(in crate::pkg) fn locked(fs: &RootFs) -> Result<BTreeSet<String>, CheckError> {
    let Some(read) = read_table(fs)? else {
        return Ok(BTreeSet::new());
    };
    let (text, table) =
        read.map_err(|e| CheckError::Other(format!("{VERSIONLOCK} is not valid TOML: {e}")))?;
    let locks = locks(&text, &table);
    let packages = installed::rpm_packages(fs)?.unwrap_or_default();
    Ok(packages
        .iter()
        .filter(|p| restriction(&locks, &p.name).is_some())
        .map(|p| p.name.clone())
        .collect())
}

pub(in crate::pkg) fn run(cx: &Context) -> Result<Vec<Finding>, CheckError> {
    let Some(read) = read_table(&cx.fs)? else {
        return Ok(Vec::new());
    };
    let (text, table) = match read {
        Ok(read) => read,
        Err(e) => {
            // dnf5 stops at the file: every command that loads the
            // package sets fails until it is fixed.
            let mut evidence = Evidence::file(VERSIONLOCK).with_note("not-toml");
            evidence.line = toml_error_line(&e);
            return Ok(vec![finding(
                KeptBack::ID,
                FixClass::ReportOnly,
                Severity::Error,
                format!(
                    "dnf cannot read {VERSIONLOCK}, so `dnf upgrade` and every other dnf command that reads the package sets fails: {}",
                    first_line(&e)
                ),
                vec![evidence],
                format!(
                    "Fix the TOML syntax of {VERSIONLOCK}, or move it away to drop every lock."
                ),
            )]);
        }
    };
    let Some(packages) = installed::rpm_packages(&cx.fs)? else {
        return Ok(Vec::new());
    };
    let locks = locks(&text, &table);
    let mut findings = Vec::new();
    for package in packages.iter().filter(|p| is_regolith(p)) {
        let Some(matching) = restriction(&locks, &package.name) else {
            continue;
        };
        let name = &package.name;
        let conditions = matching
            .iter()
            .map(|l| l.conditions.join(", "))
            .collect::<Vec<_>>()
            .join(" or ");
        let evidence = matching
            .iter()
            .map(|l| {
                let mut evidence = Evidence::file(VERSIONLOCK).with_note("versionlock");
                evidence.line = l.line;
                of_package(evidence, name)
            })
            .collect();
        findings.push(finding(
            KeptBack::ID,
            KeptBack::FIX_CLASS,
            Severity::Warning,
            format!(
                "dnf's versionlock restricts {name} to {conditions}, so `dnf upgrade` leaves out the Regolith updates of it that do not match; installed is {}",
                package.evr()
            ),
            evidence,
            format!(
                "Remove the lock with `sudo dnf versionlock delete {0}`; `sudo dnf versionlock add {0}` locks it again at the installed version.",
                shell_word(name)
            ),
        ));
    }
    Ok(findings)
}

/// The first line of a parser message.
fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or_default()
}

/// The line a TOML parser message names (`TOML parse error at line 3,
/// column 1`).
fn toml_error_line(message: &str) -> Option<u32> {
    let rest = message.split("at line ").nth(1)?;
    let digits = rest.split(|c: char| !c.is_ascii_digit()).next();
    digits.unwrap_or_default().parse().ok()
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
    }

    #[test]
    fn dpkg_systems_do_not_read_dnfs_locks() {
        let tree = fedora();
        tree.file(VERSIONLOCK, LOCKS)
            .file("/etc/os-release", "ID=ubuntu\n");
        assert!(run(&tree).is_empty());
    }

    #[test]
    fn every_locked_installed_package_whatever_its_vendor() {
        let tree = fedora();
        let fs = RootFs::new(tree.root()).unwrap();
        assert!(locked(&fs).unwrap().is_empty());
        tree.file(VERSIONLOCK, LOCKS);
        assert_eq!(
            locked(&fs).unwrap().into_iter().collect::<Vec<_>>(),
            ["i3", "regolith-powerd", "regolith-wm-config"]
        );
        tree.file(VERSIONLOCK, "[[packages\n");
        assert!(locked(&fs).is_err());
    }

    /// A Fedora 44 system with these Regolith packages installed and the
    /// versionlock configuration `locks`.
    fn with_locks(packages: &[(&str, &str)], locks: &str) -> TempTree {
        let tree = TempTree::new();
        let rpms: Vec<Rpm> = packages
            .iter()
            .map(|(name, release)| {
                let mut p = Rpm::regolith(name);
                p.version = "4.13.1".into();
                p.release = (*release).into();
                p
            })
            .collect();
        tree.file("/etc/os-release", "ID=fedora\nVERSION_ID=44\n")
            .file(rpmdb::PATHS[0], rpm_database(&rpms))
            .file(VERSIONLOCK, locks);
        tree
    }

    fn messages(tree: &TempTree) -> Vec<String> {
        run(tree).into_iter().map(|f| f.message).collect()
    }

    #[test]
    fn locks_dnf_versionlock_add_wrote_for_every_available_version() {
        // `dnf versionlock add 'regolith-*'` on Fedora 44 (dnf5 5.4.6)
        // writes one entry per version the repositories offer, and
        // `dnf versionlock exclude` repeats its condition: an excerpt of
        // the file it wrote.
        let real =
            include_str!("../../../../../tests/fixtures/dnf/fedora-44/etc/dnf/versionlock.toml");
        let tree = with_locks(
            &[(
                "regolith-wm-user-programs",
                "1.20261206.014614git0af59d7.fc44",
            )],
            real,
        );
        let found = run(&tree);
        assert_eq!(found.len(), 1, "one finding for the seven entries");
        assert!(found[0].message.starts_with(
            "dnf's versionlock restricts regolith-wm-user-programs to evr = 4.13.1-1.20261120.193158git93f1ff7.fc44 or evr = 4.13.1-1.20261120.203818git0fd5dbd.fc44 or "
        ));
        assert!(found[0].message.ends_with(
            "or evr = 4.13.1-1.20261206.014614git0af59d7.fc44, so `dnf upgrade` leaves out the Regolith updates of it that do not match; installed is 4.13.1-1.20261206.014614git0af59d7.fc44"
        ));
        let lines: Vec<Option<u32>> = found[0].evidence.iter().map(|e| e.line).collect();
        assert_eq!(
            lines,
            [
                Some(27),
                Some(36),
                Some(45),
                Some(54),
                Some(63),
                Some(72),
                Some(81)
            ]
        );
        // jq and oniguruma are locked too, but are not Regolith's; the
        // exclude's repeated condition counts once.
        let fs = RootFs::new(tree.root()).unwrap();
        assert_eq!(
            locked(&fs).unwrap().into_iter().collect::<Vec<_>>(),
            ["regolith-wm-user-programs"]
        );
        let text = real.to_owned();
        let table: toml::Table = toml::from_str(&text).unwrap();
        let read = locks(&text, &table);
        assert_eq!(read[1].name, "oniguruma");
        assert_eq!(read[1].conditions, ["evr != 6.9.10-4.fc44"]);
    }

    #[test]
    fn files_dnf_ignores_and_entries_that_lock_nothing() {
        let entry = "[[packages]]\nname = \"regolith-wm-config\"\n[[packages.conditions]]\nkey = \"evr\"\ncomparator = \"=\"\nvalue = \"4.13.1-1.fc44\"\n";
        let installed = [("regolith-wm-config", "2.fc44")];
        // No version, or another one: dnf5 reads no lock from the file.
        assert!(messages(&with_locks(&installed, entry)).is_empty());
        let other = format!("version = \"2.0\"\n{entry}");
        assert!(messages(&with_locks(&installed, &other)).is_empty());
        let good = format!("version = \"1.0\"\n{entry}");
        assert_eq!(messages(&with_locks(&installed, &good)).len(), 1);
        // An entry without conditions locks nothing.
        let bare = "version = \"1.0\"\n[[packages]]\nname = \"regolith-wm-config\"\n[[packages]]\n[[packages.conditions]]\nkey = \"evr\"\ncomparator = \"=\"\nvalue = \"1\"\n";
        assert!(messages(&with_locks(&installed, bare)).is_empty());
        // Conditions dnf rejects are skipped; an entry with nothing but
        // rejected conditions lets every version through, whatever the
        // other entries for the name say.
        let condition = |key: &str, comparator: &str, value: &str| {
            format!(
                "[[packages.conditions]]\nkey = \"{key}\"\ncomparator = \"{comparator}\"\nvalue = \"{value}\"\n"
            )
        };
        let mixed = format!(
            "version = \"1.0\"\n[[packages]]\nname = \"regolith-wm-config\"\n{}{}{}{}{}",
            condition("evr", "~", "1"),
            condition("arch", "<", "x86_64"),
            condition("epoch", "=", "one"),
            condition("evr", "=", ""),
            condition("arch", "=", "x86_64"),
        );
        assert_eq!(
            messages(&with_locks(&installed, &mixed)),
            [
                "dnf's versionlock restricts regolith-wm-config to arch = x86_64, so `dnf upgrade` leaves out the Regolith updates of it that do not match; installed is 4.13.1-2.fc44"
            ]
        );
        let rejected = format!(
            "{good}[[packages]]\nname = \"regolith-wm-config\"\n{}",
            condition("version", "=", "1")
        );
        assert!(messages(&with_locks(&installed, &rejected)).is_empty());
        let epoch = format!(
            "version = \"1.0\"\n[[packages]]\nname = \"regolith-wm-config\"\n{}",
            condition("epoch", ">=", "1")
        );
        assert_eq!(messages(&with_locks(&installed, &epoch)).len(), 1);
    }

    #[test]
    fn a_name_is_a_glob() {
        let locks = "version = \"1.0\"\n[[packages]]\nname = \"regolith-wm-*\"\n[[packages.conditions]]\nkey = \"evr\"\ncomparator = \"<\"\nvalue = \"5\"\n";
        let tree = with_locks(
            &[
                ("regolith-wm-config", "1.fc44"),
                ("regolith-wm-ftue", "1.fc44"),
                ("regolith-powerd", "1.fc44"),
            ],
            locks,
        );
        let packages: Vec<Option<String>> = run(&tree)
            .iter()
            .map(|f| f.evidence[0].package.clone())
            .collect();
        assert_eq!(
            packages,
            [
                Some("regolith-wm-config".to_owned()),
                Some("regolith-wm-ftue".to_owned())
            ]
        );
    }

    #[test]
    fn a_file_dnf_cannot_parse_stops_dnf() {
        let tree = with_locks(
            &[("regolith-wm-config", "1.fc44")],
            "version = \"1.0\"\n\n[[packages]\nname = \"x\"\n",
        );
        let found = run(&tree);
        assert_eq!(found.len(), 1);
        let f = &found[0];
        assert_eq!(f.severity, Severity::Error);
        assert!(f.message.starts_with("dnf cannot read /etc/dnf/versionlock.toml, so `dnf upgrade` and every other dnf command that reads the package sets fails: "), "{}", f.message);
        assert_eq!(f.evidence[0].note.as_deref(), Some("not-toml"));
        assert_eq!(f.evidence[0].line, Some(3));
        assert_eq!(toml_error_line("no line here"), None);
        assert_eq!(first_line(""), "");
    }

    #[test]
    fn locks_without_an_rpm_database() {
        let tree = TempTree::new();
        tree.file("/etc/os-release", "ID=fedora\nVERSION_ID=44\n")
            .file(VERSIONLOCK, LOCKS);
        assert!(run(&tree).is_empty());
        let fs = RootFs::new(tree.root()).unwrap();
        assert!(locked(&fs).unwrap().is_empty());
    }
}
