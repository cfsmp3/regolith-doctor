//! ABRT's problem directories in `/var/spool/abrt`, Fedora's crash
//! reports.
//!
//! ABRT keeps each problem in a directory of one file per item: `type`
//! (`CCpp`, `Python3`, `Kerneloops` …), `executable`, `pid`, `time` (Unix
//! seconds), `reason`, `count`, and, once it has looked the executable up,
//! `pkg_name`, `pkg_epoch`, `pkg_version` and `pkg_release`. A directory
//! the user may not read (ABRT gives them to root and the `abrt` group) is
//! passed over.

use std::io::ErrorKind;

use crate::rootfs::{FsError, RootFs};

/// Where ABRT keeps problem directories (`DumpLocation`).
pub const SPOOL: &str = "/var/spool/abrt";

/// What the doctor reads of a problem.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Problem {
    /// The problem directory.
    pub dir: String,
    /// `type`.
    pub kind: Option<String>,
    /// `executable`.
    pub executable: Option<String>,
    /// `pid`.
    pub pid: Option<String>,
    /// `time`: the first occurrence, in seconds since the Unix epoch.
    pub time: Option<i64>,
    /// `last_occurrence`, in seconds since the Unix epoch.
    pub last_occurrence: Option<i64>,
    /// `count`: how often the problem happened.
    pub count: Option<u32>,
    /// `reason`.
    pub reason: Option<String>,
    /// `pkg_name`.
    pub package: Option<String>,
    /// `[pkg_epoch:]pkg_version-pkg_release`, when ABRT recorded them.
    pub version: Option<String>,
}

/// Reads one item of a problem directory, trimmed; `None` when it is
/// absent, empty or unreadable.
fn item(fs: &RootFs, dir: &str, name: &str) -> Result<Option<String>, FsError> {
    match fs.read_to_string(format!("{dir}/{name}")) {
        Ok(text) => Ok(text.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty())),
        Err(FsError::Io { source, .. }) if source.kind() == ErrorKind::PermissionDenied => Ok(None),
        Err(e) => Err(e),
    }
}

/// Every problem directory the run may read, sorted by path.
pub fn problems(fs: &RootFs) -> Result<Vec<Problem>, FsError> {
    let entries = match fs.entries(SPOOL) {
        Ok(Some(entries)) => entries,
        Ok(None) => return Ok(Vec::new()),
        Err(FsError::Io { source, .. }) if source.kind() == ErrorKind::PermissionDenied => {
            return Ok(Vec::new());
        }
        Err(e) => return Err(e),
    };
    let mut names: Vec<String> = entries
        .into_iter()
        .filter(|e| e.is_dir() && !e.name.starts_with('.'))
        .map(|e| e.name)
        .collect();
    names.sort();
    let mut out = Vec::new();
    for name in names {
        let dir = format!("{SPOOL}/{name}");
        let Some(kind) = item(fs, &dir, "type")?.or(item(fs, &dir, "analyzer")?) else {
            // Not a problem directory, or one the run may not read.
            continue;
        };
        let version = match (
            item(fs, &dir, "pkg_version")?,
            item(fs, &dir, "pkg_release")?,
        ) {
            (Some(version), Some(release)) => Some(match item(fs, &dir, "pkg_epoch")? {
                Some(epoch) if epoch != "0" => format!("{epoch}:{version}-{release}"),
                _ => format!("{version}-{release}"),
            }),
            _ => None,
        };
        out.push(Problem {
            kind: Some(kind),
            executable: item(fs, &dir, "executable")?,
            pid: item(fs, &dir, "pid")?,
            time: item(fs, &dir, "time")?.and_then(|t| t.parse().ok()),
            last_occurrence: item(fs, &dir, "last_occurrence")?.and_then(|t| t.parse().ok()),
            count: item(fs, &dir, "count")?.and_then(|c| c.parse().ok()),
            reason: item(fs, &dir, "reason")?,
            package: item(fs, &dir, "pkg_name")?,
            version,
            dir,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempTree;

    #[test]
    fn reads_problem_directories() {
        let tree = TempTree::new();
        let fs = RootFs::new(tree.root()).unwrap();
        assert!(problems(&fs).unwrap().is_empty());
        let dir = "/var/spool/abrt/ccpp-2026-12-04-10:38:19.123456-4242";
        for (name, value) in [
            ("type", "CCpp\n"),
            ("executable", "/usr/bin/i3"),
            ("pid", "4242"),
            ("time", "1764844699"),
            ("last_occurrence", "1764848299"),
            ("count", "2"),
            ("reason", "i3 killed by SIGSEGV"),
            ("pkg_name", "i3"),
            ("pkg_epoch", "0"),
            ("pkg_version", "4.25.1"),
            ("pkg_release", "1.fc44"),
        ] {
            tree.file(&format!("{dir}/{name}"), value);
        }
        tree.file("/var/spool/abrt/last-ccpp", "")
            .dir("/var/spool/abrt/empty")
            .file("/var/spool/abrt/python3-1/type", "Python3")
            .file("/var/spool/abrt/python3-1/pkg_epoch", "2")
            .file("/var/spool/abrt/python3-1/pkg_version", "1.0")
            .file("/var/spool/abrt/python3-1/pkg_release", "3");
        let found = problems(&fs).unwrap();
        assert_eq!(found.len(), 2, "{found:#?}");
        assert_eq!(
            found[0],
            Problem {
                dir: dir.into(),
                kind: Some("CCpp".into()),
                executable: Some("/usr/bin/i3".into()),
                pid: Some("4242".into()),
                time: Some(1_764_844_699),
                last_occurrence: Some(1_764_848_299),
                count: Some(2),
                reason: Some("i3 killed by SIGSEGV".into()),
                package: Some("i3".into()),
                version: Some("4.25.1-1.fc44".into()),
            }
        );
        assert_eq!(found[1].version.as_deref(), Some("2:1.0-3"));
        assert_eq!(found[1].executable, None);
    }

    #[test]
    fn spools_and_items_the_user_may_not_read() {
        use crate::session::coredump::tests::unreadable;
        let tree = TempTree::new();
        let fs = RootFs::new(tree.root()).unwrap();
        tree.file("/var/spool/abrt/ccpp-1/type", "CCpp")
            .file("/var/spool/abrt/ccpp-1/executable", "/usr/bin/i3")
            .file("/var/spool/abrt/ccpp-1/reason", "i3 killed by SIGSEGV");
        if unreadable(&tree.path("/var/spool/abrt/ccpp-1/reason")) {
            let found = problems(&fs).unwrap();
            assert_eq!(found[0].executable.as_deref(), Some("/usr/bin/i3"));
            assert_eq!(found[0].reason, None);
        }
        // ABRT keeps its spool for root and the abrt group (mode 0751 on
        // Fedora): a user who may not list it has no reports to read.
        let spool = tree.path("/var/spool/abrt");
        let listed = !unreadable(&spool) || problems(&fs).unwrap().is_empty();
        // Let the tree be removed again.
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&spool, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(listed);
    }

    #[test]
    fn link_loops_in_the_spool_fail_the_read() {
        let tree = TempTree::new();
        let fs = RootFs::new(tree.root()).unwrap();
        tree.link("/var/spool/abrt/ccpp-1/type", "type");
        tree.file("/var/spool/abrt/ccpp-1/executable", "/usr/bin/i3");
        assert!(matches!(problems(&fs), Err(FsError::TooManyLinks(_))));
        let tree = TempTree::new();
        let fs = RootFs::new(tree.root()).unwrap();
        tree.link("/var/spool/abrt", "abrt");
        assert!(matches!(problems(&fs), Err(FsError::TooManyLinks(_))));
    }
}
