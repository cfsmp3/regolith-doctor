//! PKG-007: files of installed Regolith packages that are missing or no
//! longer match the MD5 dpkg recorded, like `dpkg --verify` does: the
//! conffiles of the `Conffiles:` field and every `.md5sums` entry, as long
//! as the package's file list still names the path. A file another package
//! took over (`Replaces`, `--force-overwrite`) leaves the old owner's list
//! but not its `.md5sums`, and dpkg no longer counts it as the old owner's.
//!
//! Files are looked for where dpkg put them (after diversions), through the
//! root's links. A path that resolves to anything but a regular file counts
//! as changed and is never opened.
//!
//! Paths that dpkg's `path-exclude` filters keep off the disk (see
//! [`dpkg::filter`]) are not checked: dpkg still lists them as the package's
//! files, but it never installs them, and a reinstall would not either.
//!
//! On rpm systems the check compares rpm's records instead, as `rpm -V`
//! does ([`super::rpm::verify`]).

use std::collections::BTreeSet;

use doctor_core::installed::{InstalledSet, PackageSystem};
use doctor_core::{CheckError, Context, Evidence, FileKind, Finding, FsError, Severity, dpkg, md5};

use super::{ChangedFiles, finding, is_regolith, is_rpm, of_package, read_status};

/// What is wrong with one file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Problem {
    Missing,
    Changed,
}

pub(super) fn run(cx: &Context) -> Result<Vec<Finding>, CheckError> {
    if is_rpm(cx)? {
        return super::rpm::verify::run(cx);
    }
    let packages = read_status(cx)?;
    let set = InstalledSet::new(&packages);
    let files = set.files(&cx.fs, |p| is_regolith(p.stanza))?;
    let filters = dpkg::filter::read_path_filters(&cx.fs)?;
    let mut findings = Vec::new();
    for (index, package) in set.packages().iter().enumerate() {
        if !is_regolith(package.stanza) {
            continue;
        }
        let listed: BTreeSet<&str> = files.of(index).iter().map(String::as_str).collect();
        let conffiles = package.stanza.conffiles();
        let mut checks: Vec<(String, String, bool)> = conffiles
            .iter()
            .filter(|c| c.is_checked() && listed.contains(c.path.as_str()))
            .map(|c| (c.path.clone(), c.hash.clone(), true))
            .collect();
        for entry in dpkg::read_md5sums(&cx.fs, package.stanza)?.unwrap_or_default() {
            if listed.contains(entry.path.as_str())
                && !conffiles.iter().any(|c| c.path == entry.path)
            {
                checks.push((entry.path, entry.hash, false));
            }
        }
        for (path, hash, conffile) in checks {
            if filters.excludes(&path) {
                continue;
            }
            let on_disk = files.locate(index, &path)?;
            let problem = match on_disk.kind {
                FileKind::Missing => Some(Problem::Missing),
                FileKind::File => {
                    let digest = match cx.fs.open(&on_disk.path)? {
                        Some(file) => md5::hex_digest(file).map_err(|source| FsError::Io {
                            path: on_disk.path.clone().into(),
                            source,
                        })?,
                        // Swapped for something else since it was examined.
                        None => String::new(),
                    };
                    (!digest.eq_ignore_ascii_case(&hash)).then_some(Problem::Changed)
                }
                FileKind::Dir | FileKind::Other => Some(Problem::Changed),
            };
            if let Some(problem) = problem {
                findings.push(report(
                    PackageSystem::Dpkg,
                    package.name(),
                    &path,
                    conffile,
                    problem,
                ));
            }
        }
    }
    Ok(findings)
}

/// The finding for one file of a package; the advice uses the system's
/// package manager.
pub(super) fn report(
    system: PackageSystem,
    name: &str,
    path: &str,
    conffile: bool,
    problem: Problem,
) -> Finding {
    let (severity, note, message, fix) = match (conffile, problem) {
        (true, Problem::Missing) => (
            Severity::Warning,
            "missing-conffile",
            format!(
                "the configuration file {path} of {name} has been deleted, and upgrades do not bring it back"
            ),
            match system {
                PackageSystem::Dpkg => format!(
                    "Restore it with `apt install --reinstall -o Dpkg::Options::=--force-confmiss {name}`."
                ),
                PackageSystem::Rpm => format!("Restore it with `sudo dnf reinstall {name}`."),
            },
        ),
        (true, Problem::Changed) => (
            Severity::Info,
            "changed-conffile",
            format!("the configuration file {path} of {name} has been edited"),
            match system {
                PackageSystem::Dpkg => format!(
                    "Keep the change if it is wanted; to return to the packaged {path}, move it aside and run `apt install --reinstall -o Dpkg::Options::=--force-confmiss {name}`."
                ),
                PackageSystem::Rpm => format!(
                    "Keep the change if it is wanted; to return to the packaged {path}, move it aside and run `sudo dnf reinstall {name}`."
                ),
            },
        ),
        (false, Problem::Missing) => (
            Severity::Warning,
            "missing",
            format!("{path} of {name} is missing"),
            match system {
                PackageSystem::Dpkg => format!("Restore it with `apt install --reinstall {name}`."),
                PackageSystem::Rpm => format!("Restore it with `sudo dnf reinstall {name}`."),
            },
        ),
        (false, Problem::Changed) => (
            Severity::Warning,
            "changed",
            format!(
                "{path} of {name} has been changed in place, so the next upgrade of {name} overwrites the change"
            ),
            match system {
                PackageSystem::Dpkg => format!(
                    "Move the change to your own configuration and restore {path} with `apt install --reinstall {name}`."
                ),
                PackageSystem::Rpm => format!(
                    "Move the change to your own configuration and restore {path} with `sudo dnf reinstall {name}`."
                ),
            },
        ),
    };
    finding(
        ChangedFiles::ID,
        ChangedFiles::FIX_CLASS,
        severity,
        message,
        vec![of_package(Evidence::file(path), name).with_note(note)],
        fix,
    )
}

#[cfg(test)]
mod tests {
    use doctor_core::Severity::{Info, Warning};

    use super::super::testing::{dpkg, installed, tuples};
    use super::*;
    use crate::apt::testing::Tree;

    fn md5_of(text: &str) -> String {
        let mut md5 = md5::Md5::new();
        md5.update(text.as_bytes());
        md5.finish_hex()
    }

    fn tuple(
        severity: Severity,
        path: &str,
        package: &str,
        note: &str,
    ) -> super::super::testing::Tuple {
        (
            severity,
            path.into(),
            None,
            Some(package.into()),
            Some(note.into()),
        )
    }

    #[test]
    fn missing_and_changed_files_and_conffiles() {
        let tree = Tree::new();
        let conffiles = [
            "Conffiles:".to_owned(),
            format!(" /etc/regolith/ok {}", md5_of("ok\n")),
            format!(" /etc/regolith/edited {}", md5_of("ok\n")),
            format!(" /etc/regolith/deleted {}", md5_of("ok\n")),
            format!(" /etc/regolith/old {} obsolete", md5_of("ok\n")),
            " /etc/regolith/new newconffile".to_owned(),
        ];
        let conffiles: Vec<&str> = conffiles.iter().map(String::as_str).collect();
        tree.file(
            "/var/lib/dpkg/status",
            [
                dpkg(),
                installed("regolith-wm-config", "4.13.1-1regolith-resolute", &conffiles),
                installed("i3-wm", "4.24-1", &[]),
            ]
            .concat(),
        )
        .file(
            "/var/lib/dpkg/info/regolith-wm-config.md5sums",
            format!(
                "{ok}  usr/share/regolith/ok\n{ok}  usr/share/regolith/edited\n{ok}  usr/share/regolith/deleted\n{ok}  usr/share/regolith/dir\n{ok}  usr/share/regolith/linked\n{ok}  usr/share/regolith/dangling\n{ok}  etc/regolith/edited\n",
                ok = md5_of("ok\n")
            ),
        )
        .file(
            "/var/lib/dpkg/info/regolith-wm-config.list",
            "/.\n/etc\n/etc/regolith\n/etc/regolith/ok\n/etc/regolith/edited\n/etc/regolith/deleted\n/etc/regolith/old\n/etc/regolith/new\n/usr\n/usr/share\n/usr/share/regolith\n/usr/share/regolith/ok\n/usr/share/regolith/edited\n/usr/share/regolith/deleted\n/usr/share/regolith/dir\n/usr/share/regolith/linked\n/usr/share/regolith/dangling\n",
        )
        .file("/var/lib/dpkg/info/i3-wm.md5sums", format!("{}  usr/bin/i3\n", md5_of("x")))
        .file("/var/lib/dpkg/info/i3-wm.list", "/usr/bin/i3\n")
        .file("/etc/regolith/ok", "ok\n")
        .file("/etc/regolith/edited", "mine\n")
        .file("/etc/regolith/old", "changed\n")
        .file("/usr/share/regolith/ok", "ok\n")
        .file("/usr/share/regolith/edited", "mine\n")
        .file("/srv/target", "ok\n")
        .link("/usr/share/regolith/linked", "/srv/target")
        .link("/usr/share/regolith/dangling", "/srv/none");
        std::fs::create_dir_all(tree.host("/usr/share/regolith/dir")).unwrap();
        let wm = "regolith-wm-config";
        assert_eq!(
            tuples(&tree.run(ChangedFiles)),
            [
                tuple(Info, "/etc/regolith/edited", wm, "changed-conffile"),
                tuple(Warning, "/etc/regolith/deleted", wm, "missing-conffile"),
                tuple(Warning, "/usr/share/regolith/dangling", wm, "missing"),
                tuple(Warning, "/usr/share/regolith/deleted", wm, "missing"),
                tuple(Warning, "/usr/share/regolith/dir", wm, "changed"),
                tuple(Warning, "/usr/share/regolith/edited", wm, "changed"),
            ]
        );
    }

    #[test]
    fn diverted_files_are_checked_where_dpkg_put_them() {
        let tree = Tree::new();
        tree.file(
            "/var/lib/dpkg/status",
            [
                dpkg(),
                installed("regolith-tool", "1.0-1regolith-resolute", &[]),
            ]
            .concat(),
        )
        .file(
            "/var/lib/dpkg/info/regolith-tool.md5sums",
            format!("{}  usr/bin/tool\n", md5_of("regolith\n")),
        )
        .file(
            "/var/lib/dpkg/info/regolith-tool.list",
            "/.\n/usr\n/usr/bin\n/usr/bin/tool\n",
        )
        .file(
            "/var/lib/dpkg/diversions",
            "/usr/bin/tool\n/usr/bin/tool.real\nother\n",
        )
        .file("/usr/bin/tool", "other\n")
        .file("/usr/bin/tool.real", "regolith\n");
        assert!(tree.run(ChangedFiles).is_empty());
        tree.file("/usr/bin/tool.real", "edited\n");
        assert_eq!(
            tuples(&tree.run(ChangedFiles)),
            [tuple(Warning, "/usr/bin/tool", "regolith-tool", "changed")]
        );
    }

    #[test]
    fn files_another_package_took_over_are_not_checked() {
        // dpkg removes a replaced file from the old owner's list but keeps
        // its `.md5sums` entry, and `dpkg --verify` follows the list.
        let tree = Tree::new();
        let conffiles = [
            "Conffiles:".to_owned(),
            format!(" /etc/regolith/taken {}", md5_of("regolith\n")),
        ];
        let conffiles: Vec<&str> = conffiles.iter().map(String::as_str).collect();
        tree.file(
            "/var/lib/dpkg/status",
            [
                dpkg(),
                installed("regolith-tool", "1.0-1regolith-resolute", &conffiles),
                installed("my-tweaks", "1.0", &[]),
            ]
            .concat(),
        )
        .file(
            "/var/lib/dpkg/info/regolith-tool.md5sums",
            format!(
                "{0}  usr/share/regolith/taken\n{0}  usr/share/regolith/own\n",
                md5_of("regolith\n")
            ),
        )
        .file(
            "/var/lib/dpkg/info/regolith-tool.list",
            "/usr/share/regolith\n/usr/share/regolith/own\n",
        )
        .file(
            "/var/lib/dpkg/info/my-tweaks.list",
            "/etc/regolith/taken\n/usr/share/regolith/taken\n",
        )
        .file("/etc/regolith/taken", "mine\n")
        .file("/usr/share/regolith/taken", "mine\n")
        .file("/usr/share/regolith/own", "edited\n");
        assert_eq!(
            tuples(&tree.run(ChangedFiles)),
            [tuple(
                Warning,
                "/usr/share/regolith/own",
                "regolith-tool",
                "changed"
            )]
        );
    }

    #[test]
    fn files_dpkg_path_filters_keep_off_the_disk_are_not_checked() {
        // The filters of Ubuntu's minimized and container images.
        let tree = Tree::new();
        let conffiles = [
            "Conffiles:".to_owned(),
            format!(" /etc/regolith/skipped {}", md5_of("ok\n")),
        ];
        let conffiles: Vec<&str> = conffiles.iter().map(String::as_str).collect();
        let paths = [
            "usr/bin/regolith-tool",
            "usr/share/doc/regolith-tool/README.md.gz",
            "usr/share/doc/regolith-tool/copyright",
            "usr/share/locale/de/LC_MESSAGES/regolith-tool.mo",
            "usr/share/locale/de/regolith-tool.txt",
            "usr/share/man/man1/regolith-tool.1.gz",
        ];
        let md5sums: String = paths
            .iter()
            .map(|p| format!("{}  {p}\n", md5_of("ok\n")))
            .collect();
        let list: String = paths
            .iter()
            .map(|p| format!("/{p}\n"))
            .chain(["/etc/regolith/skipped\n".to_owned()])
            .collect();
        tree.file(
            "/var/lib/dpkg/status",
            [
                dpkg(),
                installed("regolith-tool", "1.0-1regolith-resolute", &conffiles),
            ]
            .concat(),
        )
        .file("/var/lib/dpkg/info/regolith-tool.md5sums", md5sums)
        .file("/var/lib/dpkg/info/regolith-tool.list", list)
        .file("/usr/bin/regolith-tool", "ok\n")
        .file(
            "/etc/dpkg/dpkg.cfg.d/excludes",
            "# Drop all man pages\n\
             path-exclude=/usr/share/man/*\n\
             \n\
             # Drop all translations\n\
             path-exclude=/usr/share/locale/*/LC_MESSAGES/*.mo\n\
             \n\
             # Drop all documentation ...\n\
             path-exclude=/usr/share/doc/*\n\
             \n\
             # ... except copyright files ...\n\
             path-include=/usr/share/doc/*/copyright\n",
        )
        .file("/etc/dpkg/dpkg.cfg", "path-exclude=/etc/regolith/skipped\n");
        let tool = "regolith-tool";
        // What the filters keep is still checked, excluded files are not,
        // in whatever state they are.
        assert_eq!(
            tuples(&tree.run(ChangedFiles)),
            [
                tuple(
                    Warning,
                    "/usr/share/doc/regolith-tool/copyright",
                    tool,
                    "missing"
                ),
                tuple(
                    Warning,
                    "/usr/share/locale/de/regolith-tool.txt",
                    tool,
                    "missing"
                ),
            ]
        );
        tree.file("/usr/share/man/man1/regolith-tool.1.gz", "edited\n")
            .file("/etc/regolith/skipped", "edited\n");
        assert_eq!(tuples(&tree.run(ChangedFiles)).len(), 2);
        // Without the filters every file counts again.
        std::fs::remove_file(tree.host("/etc/dpkg/dpkg.cfg.d/excludes")).unwrap();
        std::fs::remove_file(tree.host("/etc/dpkg/dpkg.cfg")).unwrap();
        assert_eq!(tuples(&tree.run(ChangedFiles)).len(), 6);
    }
}
