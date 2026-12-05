//! PKG-007 on rpm systems: files of installed Regolith packages that are
//! missing or no longer match what rpm recorded, as `rpm -V` finds them,
//! without running rpm.
//!
//! For each file of the package's header: a regular file must be a
//! regular file whose digest (in the package's digest algorithm) is the
//! recorded one; a symbolic link must be a link with the recorded target.
//! The path itself is not followed, as rpm looks at it with `lstat`;
//! links in the directories above it are. Like `rpm -V`, the doctor skips
//! `%ghost` files, files rpm did not install (`--excludedocs`,
//! `%_install_langs`, netshared paths), a missing `%config(missingok)`
//! file, and for a file another package's file replaced or one of the
//! other architecture of a multilib pair it only checks that it exists.
//! Directories, devices and modes, owners and times are not compared,
//! as `dpkg --verify` compares contents only.
//!
//! Beside each `%config` file the check also looks for what rpm leaves
//! when an update meets an edited configuration file, the counterparts of
//! dpkg's `.dpkg-dist` and `.dpkg-old`: `<file>.rpmnew`, the packaged
//! version an update brought and did not put in force because the file
//! was edited (`%config(noreplace)`), and `<file>.rpmsave`, the edited
//! file an update set aside to put its own in force (`%config`). A
//! `.rpmnew` stands for the edited file's finding, which it explains.

use doctor_core::installed::PackageSystem;
use doctor_core::rpmdb::{self, DigestAlgo, FILE_GHOST, FILE_MISSINGOK, RpmFile};
use doctor_core::{
    CheckError, Context, Evidence, FileKind, Finding, FsError, Severity, md5, sha256,
};

use super::super::verify::{Problem, report};
use super::super::{ChangedFiles, finding, of_package};
use super::is_regolith;

pub(in crate::pkg) fn run(cx: &Context) -> Result<Vec<Finding>, CheckError> {
    let mut findings = Vec::new();
    for (package, algo, files) in rpmdb::read_files(&cx.fs, is_regolith)? {
        for file in &files {
            let mut pending = false;
            if file.is_config() && file.flags & FILE_GHOST == 0 {
                for (suffix, found) in [("rpmnew", true), ("rpmsave", false)] {
                    let aside = format!("{}.{suffix}", file.path);
                    if cx.fs.kind(&aside)? == FileKind::File {
                        findings.push(set_aside(&package.name, &file.path, &aside, found));
                        pending |= found;
                    }
                }
            }
            if let Some(problem) = problem(cx, algo, file)? {
                if pending && problem == Problem::Changed {
                    continue;
                }
                findings.push(report(
                    PackageSystem::Rpm,
                    &package.name,
                    &file.path,
                    file.is_config(),
                    problem,
                ));
            }
        }
    }
    Ok(findings)
}

/// The finding for a configuration file rpm set aside: the packaged
/// version an update did not put in force (`.rpmnew`), or the edited
/// file it replaced (`.rpmsave`).
fn set_aside(name: &str, path: &str, aside: &str, rpmnew: bool) -> Finding {
    let (severity, note, message, fix) = if rpmnew {
        (
            Severity::Warning,
            "rpmnew",
            format!(
                "{aside} holds the {path} an update of {name} brought, and it is not in force: {path} had been edited, so rpm kept the edited one"
            ),
            format!(
                "Compare the two with `diff -u {path} {aside}`, merge what you need into {path}, then remove {aside}."
            ),
        )
    } else {
        (
            Severity::Info,
            "rpmsave",
            format!(
                "{aside} holds an edited {path} that an update of {name} set aside to put its own in force"
            ),
            format!(
                "Move the changes you still want from {aside} into {path} or your own configuration, then remove {aside}."
            ),
        )
    };
    finding(
        ChangedFiles::ID,
        ChangedFiles::FIX_CLASS,
        severity,
        message,
        vec![of_package(Evidence::file(aside), name).with_note(note)],
        fix,
    )
}

/// What is wrong with one recorded file, as `rpm -V` judges it.
fn problem(cx: &Context, algo: DigestAlgo, file: &RpmFile) -> Result<Option<Problem>, CheckError> {
    let fs = &cx.fs;
    // Not installed, netshared: rpm put nothing there.
    if file.flags & FILE_GHOST != 0 || matches!(file.state, 2 | 3) {
        return Ok(None);
    }
    if !(file.is_regular() || file.is_link()) {
        return Ok(None);
    }
    if !fs.entry_exists(&file.path)? {
        let may_miss = file.flags & FILE_MISSINGOK != 0;
        return Ok((!may_miss).then_some(Problem::Missing));
    }
    // Replaced by another package's file, or of the other architecture:
    // rpm checks only that it exists.
    if matches!(file.state, 1 | 4) {
        return Ok(None);
    }
    let link = fs.link_target(&file.path)?;
    if file.is_link() {
        let same = link.is_some_and(|target| target.as_os_str() == file.link.as_str());
        return Ok((!same).then_some(Problem::Changed));
    }
    if link.is_some() || fs.kind(&file.path)? != FileKind::File {
        return Ok(Some(Problem::Changed));
    }
    let digest = match algo {
        DigestAlgo::Md5 => match fs.open(&file.path)? {
            Some(handle) => md5::hex_digest(handle).map_err(|source| FsError::Io {
                path: file.path.clone().into(),
                source,
            })?,
            None => String::new(),
        },
        DigestAlgo::Sha256 => match fs.read(&file.path) {
            Ok(Some(bytes)) => sha256::hex(&bytes),
            Ok(None) => String::new(),
            // Larger than any file the doctor reads: not judged.
            Err(FsError::TooLarge(_)) => return Ok(None),
            Err(e) => return Err(e.into()),
        },
        // A digest the doctor cannot compute: only presence counts.
        DigestAlgo::Other(_) => return Ok(None),
    };
    Ok((!digest.eq_ignore_ascii_case(&file.digest)).then_some(Problem::Changed))
}

#[cfg(test)]
mod tests {
    use doctor_core::Severity::{Info, Warning};
    use doctor_core::testutil::{Rpm, RpmFile, TempTree, rpm_database};
    use doctor_core::{Check, Context, RootFs};

    use super::super::super::ChangedFiles;
    use super::super::super::testing::{Tuple, tuples};
    use super::*;

    fn tuple(severity: doctor_core::Severity, path: &str, package: &str, note: &str) -> Tuple {
        (
            severity,
            path.into(),
            None,
            Some(package.into()),
            Some(note.into()),
        )
    }

    fn fedora(packages: &[Rpm]) -> TempTree {
        let tree = TempTree::new();
        tree.file("/etc/os-release", "ID=fedora\nVERSION_ID=44\n")
            .file(rpmdb::PATHS[0], rpm_database(packages));
        tree
    }

    fn run(tree: &TempTree) -> Vec<Finding> {
        let cx = Context::new(RootFs::new(tree.root()).unwrap());
        ChangedFiles.run(&cx).unwrap()
    }

    #[test]
    fn missing_and_changed_files_as_rpm_verify_finds_them() {
        let wm = Rpm::regolith("regolith-i3-root-config").with_files(vec![
            RpmFile::dir("/etc/regolith/i3"),
            RpmFile::config("/etc/regolith/i3/config", "ok\n"),
            RpmFile::config("/etc/regolith/i3/edited", "ok\n"),
            RpmFile::config("/etc/regolith/i3/deleted", "ok\n"),
            RpmFile::config("/etc/regolith/i3/optional", "ok\n").with_flags(1 | 8 | 16),
            RpmFile::regular("/usr/share/regolith/ok", "ok\n"),
            RpmFile::regular("/usr/share/regolith/edited", "ok\n"),
            RpmFile::regular("/usr/share/regolith/deleted", "ok\n"),
            RpmFile::regular("/usr/share/regolith/now-a-dir", "ok\n"),
            RpmFile::regular("/usr/share/regolith/now-a-link", "ok\n"),
            RpmFile::link("/usr/bin/regolith-link", "regolith-tool"),
            RpmFile::link("/usr/bin/regolith-moved", "regolith-tool"),
            RpmFile::regular("/usr/share/doc/regolith/README", "ok\n").with_state(2),
            RpmFile::regular("/usr/share/regolith/replaced", "ok\n").with_state(1),
            RpmFile::regular("/var/lib/regolith/state", "").with_flags(FILE_GHOST),
        ]);
        // Not a Regolith package: not judged.
        let i3 = Rpm::new("i3").with_files(vec![RpmFile::regular("/usr/bin/i3", "i3")]);
        let tree = fedora(&[wm, i3]);
        tree.file("/etc/regolith/i3/config", "ok\n")
            .file("/etc/regolith/i3/edited", "mine\n")
            .file("/usr/share/regolith/ok", "ok\n")
            .file("/usr/share/regolith/edited", "mine\n")
            .file("/usr/share/regolith/replaced", "another package's\n")
            .file("/srv/target", "ok\n")
            .link("/usr/share/regolith/now-a-link", "/srv/target")
            .link("/usr/bin/regolith-link", "regolith-tool")
            .link("/usr/bin/regolith-moved", "/opt/regolith-tool")
            .dir("/usr/share/regolith/now-a-dir");
        let wm = "regolith-i3-root-config";
        assert_eq!(
            tuples(&run(&tree)),
            [
                tuple(Info, "/etc/regolith/i3/edited", wm, "changed-conffile"),
                tuple(Warning, "/etc/regolith/i3/deleted", wm, "missing-conffile"),
                tuple(Warning, "/usr/bin/regolith-moved", wm, "changed"),
                tuple(Warning, "/usr/share/regolith/deleted", wm, "missing"),
                tuple(Warning, "/usr/share/regolith/edited", wm, "changed"),
                tuple(Warning, "/usr/share/regolith/now-a-dir", wm, "changed"),
                tuple(Warning, "/usr/share/regolith/now-a-link", wm, "changed"),
            ]
        );
        let fixes: Vec<String> = run(&tree)
            .iter()
            .map(|f| f.fixes[0].summary.clone())
            .collect();
        assert!(
            fixes.contains(
                &"Restore it with `sudo dnf reinstall regolith-i3-root-config`.".to_owned()
            )
        );
        assert!(fixes.contains(&"Keep the change if it is wanted; to return to the packaged /etc/regolith/i3/edited, move it aside and run `sudo dnf reinstall regolith-i3-root-config`.".to_owned()));
        assert!(fixes.contains(&"Move the change to your own configuration and restore /usr/share/regolith/edited with `sudo dnf reinstall regolith-i3-root-config`.".to_owned()));
        // A replaced file must still exist.
        std::fs::remove_file(tree.path("/usr/share/regolith/replaced")).unwrap();
        assert_eq!(run(&tree).len(), 8);
    }

    #[test]
    fn md5_digests_of_old_packages_and_unknown_algorithms() {
        let mut old = Rpm::regolith("regolith-old")
            .with_files(vec![RpmFile::regular("/usr/share/regolith/old", "x")]);
        old.files[0].digest = {
            let mut md5 = md5::Md5::new();
            md5.update(b"ok\n");
            md5.finish_hex()
        };
        old.digest_algo = None;
        let mut sha512 = Rpm::regolith("regolith-new")
            .with_files(vec![RpmFile::regular("/usr/share/regolith/new", "ok\n")]);
        sha512.digest_algo = Some(10);
        let tree = fedora(&[old, sha512]);
        tree.file("/usr/share/regolith/old", "ok\n")
            .file("/usr/share/regolith/new", "edited\n");
        assert!(run(&tree).is_empty());
        tree.file("/usr/share/regolith/old", "edited\n");
        assert_eq!(
            tuples(&run(&tree)),
            [tuple(
                Warning,
                "/usr/share/regolith/old",
                "regolith-old",
                "changed"
            )]
        );
        // Presence still counts for an algorithm the doctor cannot compute.
        std::fs::remove_file(tree.path("/usr/share/regolith/new")).unwrap();
        assert_eq!(run(&tree).len(), 2);
    }

    #[test]
    fn dpkg_systems_keep_reading_dpkg() {
        let wm = Rpm::regolith("regolith-wm-config")
            .with_files(vec![RpmFile::regular("/usr/share/regolith/x", "ok\n")]);
        let tree = fedora(&[wm]);
        assert_eq!(run(&tree).len(), 1);
        tree.file("/etc/os-release", "ID=ubuntu\nID_LIKE=debian\n");
        assert!(run(&tree).is_empty());
        let cx = Context::new(RootFs::new(tree.root()).unwrap());
        assert_eq!(ChangedFiles.package_system(), None);
        assert!(ChangedFiles.run(&cx).unwrap().is_empty());
    }

    #[test]
    fn configuration_rpm_set_aside_on_update() {
        let wm = Rpm::regolith("regolith-i3-root-config").with_files(vec![
            RpmFile::config("/etc/regolith/i3/config", "packaged\n"),
            RpmFile::config("/etc/regolith/sway/config", "packaged\n"),
            RpmFile::config("/etc/regolith/picom/config", "packaged\n"),
            RpmFile::regular("/usr/share/regolith/data", "packaged\n"),
        ]);
        let tree = fedora(&[wm]);
        tree.file("/etc/regolith/i3/config", "edited\n")
            .file("/etc/regolith/i3/config.rpmnew", "packaged\n")
            .file("/etc/regolith/sway/config", "packaged\n")
            .file("/etc/regolith/sway/config.rpmsave", "edited\n")
            .file("/etc/regolith/picom/config", "edited\n")
            .file("/usr/share/regolith/data", "packaged\n")
            // Only configuration files count.
            .file("/usr/share/regolith/data.rpmnew", "x\n")
            // A directory is no file rpm left.
            .dir("/etc/regolith/picom/config.rpmsave");
        let wm = "regolith-i3-root-config";
        // The edited i3 config is explained by its .rpmnew; the edited
        // picom config has none.
        assert_eq!(
            tuples(&run(&tree)),
            [
                tuple(Info, "/etc/regolith/picom/config", wm, "changed-conffile"),
                tuple(Info, "/etc/regolith/sway/config.rpmsave", wm, "rpmsave"),
                tuple(Warning, "/etc/regolith/i3/config.rpmnew", wm, "rpmnew"),
            ]
        );
        let found = run(&tree);
        let rpmnew = found
            .iter()
            .find(|f| f.severity == Warning)
            .expect("the .rpmnew finding");
        assert_eq!(
            rpmnew.message,
            "/etc/regolith/i3/config.rpmnew holds the /etc/regolith/i3/config an update of regolith-i3-root-config brought, and it is not in force: /etc/regolith/i3/config had been edited, so rpm kept the edited one"
        );
        assert_eq!(
            rpmnew.fixes[0].summary,
            "Compare the two with `diff -u /etc/regolith/i3/config /etc/regolith/i3/config.rpmnew`, merge what you need into /etc/regolith/i3/config, then remove /etc/regolith/i3/config.rpmnew."
        );
        // Merged and removed: nothing left to report.
        tree.file("/etc/regolith/i3/config", "packaged\n");
        std::fs::remove_file(tree.path("/etc/regolith/i3/config.rpmnew")).unwrap();
        std::fs::remove_file(tree.path("/etc/regolith/sway/config.rpmsave")).unwrap();
        assert_eq!(run(&tree).len(), 1);
        // A deleted configuration file is reported even beside a .rpmnew.
        std::fs::remove_file(tree.path("/etc/regolith/i3/config")).unwrap();
        tree.file("/etc/regolith/i3/config.rpmnew", "packaged\n");
        let notes: Vec<Option<String>> = tuples(&run(&tree)).into_iter().map(|t| t.4).collect();
        assert_eq!(
            notes,
            [
                Some("changed-conffile".to_owned()),
                Some("missing-conffile".to_owned()),
                Some("rpmnew".to_owned()),
            ]
        );
    }
}
