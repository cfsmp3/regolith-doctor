//! systemd-coredump's crash records: the journal entries `coredumpctl`
//! lists, read from the journal files of the local machine
//! (`/var/log/journal/<machine-id>/` and `/run/log/journal/<machine-id>/`,
//! the files `coredumpctl` reads), without running it.
//!
//! systemd-coredump logs one entry per crash with the message id
//! [`MESSAGE_ID`] and `COREDUMP_*` fields: the executable, the process id,
//! the signal, the time, and the package of the executable when its ELF
//! package note names one (Fedora's builds carry such notes). A journal
//! file the user may not read is passed over, as `coredumpctl` passes it
//! over; members of `wheel`, `adm` and `systemd-journal` read the system
//! journal, everybody their own user journal.

use std::io::ErrorKind;

use crate::journal;
use crate::rootfs::{FsError, RootFs};

/// systemd's message id of a coredump entry (`SD_MESSAGE_COREDUMP`).
pub const MESSAGE_ID: &str = "fc2e22bc6ee647b6b90729ab34a250b1";

/// Where journald keeps persistent and volatile journals.
pub const JOURNAL_DIRS: [&str; 2] = ["/var/log/journal", "/run/log/journal"];

/// The fields read of each entry.
const FIELDS: [&str; 7] = [
    "COREDUMP_EXE",
    "COREDUMP_PID",
    "COREDUMP_SIGNAL",
    "COREDUMP_SIGNAL_NAME",
    "COREDUMP_TIMESTAMP",
    "COREDUMP_PACKAGE_NAME",
    "COREDUMP_PACKAGE_VERSION",
];

/// One crash systemd-coredump recorded.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Coredump {
    /// The journal file the entry is in.
    pub journal: String,
    /// When the process crashed, in microseconds since the Unix epoch:
    /// `COREDUMP_TIMESTAMP`, else when the entry was written.
    pub time: u64,
    /// `COREDUMP_EXE`.
    pub executable: Option<String>,
    /// `COREDUMP_PID`.
    pub pid: Option<String>,
    /// `COREDUMP_SIGNAL_NAME` (`SIGSEGV`), else `COREDUMP_SIGNAL`.
    pub signal: Option<String>,
    /// `COREDUMP_PACKAGE_NAME`, from the executable's package note.
    pub package_name: Option<String>,
    /// `COREDUMP_PACKAGE_VERSION`, from the executable's package note.
    pub package_version: Option<String>,
}

/// The journal files of the local machine, by path.
pub fn journal_files(fs: &RootFs) -> Result<Vec<String>, FsError> {
    let machine = fs
        .read_to_string("/etc/machine-id")?
        .map(|id| id.trim().to_owned())
        .filter(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()));
    let Some(machine) = machine else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for dir in JOURNAL_DIRS {
        let dir = format!("{dir}/{machine}");
        let mut names: Vec<String> = fs
            .read_dir(&dir)?
            .into_iter()
            .filter(|n| n.ends_with(".journal"))
            .collect();
        names.sort();
        out.extend(names.into_iter().map(|n| format!("{dir}/{n}")));
    }
    Ok(out)
}

/// Every coredump entry of the journal files the run may read, oldest
/// first.
pub fn coredumps(fs: &RootFs) -> Result<Vec<Coredump>, FsError> {
    let mut out = Vec::new();
    for path in journal_files(fs)? {
        let file = match fs.open(&path) {
            Ok(Some(file)) => file,
            Ok(None) => continue,
            Err(FsError::Io { source, .. }) if source.kind() == ErrorKind::PermissionDenied => {
                continue;
            }
            Err(e) => return Err(e),
        };
        let entries =
            journal::matching(file, "MESSAGE_ID", MESSAGE_ID, &FIELDS).map_err(|source| {
                FsError::Io {
                    path: path.clone().into(),
                    source,
                }
            })?;
        for entry in entries {
            let field = |name: &str| entry.field(name).map(str::to_owned);
            out.push(Coredump {
                journal: path.clone(),
                time: entry
                    .field("COREDUMP_TIMESTAMP")
                    .and_then(|t| t.parse().ok())
                    .unwrap_or(entry.realtime),
                executable: field("COREDUMP_EXE"),
                pid: field("COREDUMP_PID"),
                signal: field("COREDUMP_SIGNAL_NAME").or_else(|| field("COREDUMP_SIGNAL")),
                package_name: field("COREDUMP_PACKAGE_NAME"),
                package_version: field("COREDUMP_PACKAGE_VERSION"),
            });
        }
    }
    out.sort_by_key(|c| c.time);
    Ok(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::testutil::{TempTree, journal_file};

    const MACHINE: &str = "9c3b3d5554084989a752c32291c948bd";

    fn crash(time: u64, exe: &str, pid: &str) -> (u64, Vec<(&'static str, String)>) {
        (
            time + 5,
            vec![
                ("MESSAGE_ID", MESSAGE_ID.to_owned()),
                ("COREDUMP_EXE", exe.to_owned()),
                ("COREDUMP_PID", pid.to_owned()),
                ("COREDUMP_SIGNAL", "11".to_owned()),
                ("COREDUMP_SIGNAL_NAME", "SIGSEGV".to_owned()),
                ("COREDUMP_TIMESTAMP", time.to_string()),
                ("COREDUMP_PACKAGE_NAME", "i3".to_owned()),
                ("COREDUMP_PACKAGE_VERSION", "4.25.1-1.fc44".to_owned()),
            ],
        )
    }

    #[test]
    fn reads_the_local_machines_journals() {
        let tree = TempTree::new();
        let fs = RootFs::new(tree.root()).unwrap();
        assert!(coredumps(&fs).unwrap().is_empty());
        tree.file("/etc/machine-id", format!("{MACHINE}\n"))
            .file(
                &format!("/var/log/journal/{MACHINE}/system.journal"),
                journal_file(&[crash(3_000, "/usr/bin/i3", "42")], true, &[]),
            )
            .file(
                &format!("/run/log/journal/{MACHINE}/user-1000.journal"),
                journal_file(&[crash(2_000, "/usr/bin/sway", "7")], false, &[]),
            )
            .file(
                &format!("/var/log/journal/{MACHINE}/system.journal~"),
                journal_file(&[crash(1_000, "/usr/bin/x", "1")], true, &[]),
            )
            .file(
                "/var/log/journal/00000000000000000000000000000000/system.journal",
                journal_file(&[crash(1_000, "/usr/bin/y", "1")], true, &[]),
            );
        let found = coredumps(&fs).unwrap();
        assert_eq!(found.len(), 2, "{found:#?}");
        assert_eq!(
            found[0],
            Coredump {
                journal: format!("/run/log/journal/{MACHINE}/user-1000.journal"),
                time: 2_000,
                executable: Some("/usr/bin/sway".into()),
                pid: Some("7".into()),
                signal: Some("SIGSEGV".into()),
                package_name: Some("i3".into()),
                package_version: Some("4.25.1-1.fc44".into()),
            }
        );
        assert_eq!(found[1].executable.as_deref(), Some("/usr/bin/i3"));
        assert_eq!(
            journal_files(&fs).unwrap(),
            [
                format!("/var/log/journal/{MACHINE}/system.journal"),
                format!("/run/log/journal/{MACHINE}/user-1000.journal"),
            ]
        );
    }

    /// Takes every permission off a path; false when the run can read it
    /// anyway (as root), and a test of unreadable files proves nothing.
    pub(crate) fn unreadable(path: &std::path::Path) -> bool {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o000)).unwrap();
        std::fs::read_dir(path).is_err() && std::fs::read(path).is_err()
    }

    #[test]
    fn journals_the_user_may_not_read_or_that_are_not_files() {
        let tree = TempTree::new();
        let fs = RootFs::new(tree.root()).unwrap();
        let dir = format!("/var/log/journal/{MACHINE}");
        tree.file("/etc/machine-id", MACHINE)
            .file(
                &format!("{dir}/system.journal"),
                journal_file(&[crash(1_000, "/usr/bin/i3", "1")], true, &[]),
            )
            .file(
                &format!("{dir}/user-1000.journal"),
                journal_file(&[crash(2_000, "/usr/bin/sway", "2")], true, &[]),
            )
            .dir(&format!("{dir}/odd.journal"));
        // The system journal belongs to root and systemd-journal (mode
        // 0640): a user outside that group reads only their own.
        if unreadable(&tree.path(&format!("{dir}/system.journal"))) {
            let found = coredumps(&fs).unwrap();
            let exes: Vec<Option<&str>> = found.iter().map(|c| c.executable.as_deref()).collect();
            assert_eq!(exes, [Some("/usr/bin/sway")]);
        }
        // A machine id that is not one (`uninitialized` before the first
        // boot) names no journal.
        tree.file("/etc/machine-id", "uninitialized\n");
        assert!(journal_files(&fs).unwrap().is_empty());
        // A link loop where a journal should be fails the read.
        tree.file("/etc/machine-id", MACHINE)
            .link(&format!("{dir}/loop.journal"), "loop.journal");
        assert!(matches!(coredumps(&fs), Err(FsError::TooManyLinks(_))));
    }
}
