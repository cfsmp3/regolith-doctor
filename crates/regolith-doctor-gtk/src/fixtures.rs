//! A tree for the window's tests: an Ubuntu 26.04 system with Regolith,
//! a source line on another release's suite (a fix applied without
//! asking), one with `trusted=yes` (a guided fix), and a user's resource
//! file with an old prefix (a fix in the home's store).

use doctor_core::testutil::TempTree;

pub const ARCHIVE: &str = "https://archive.regolith-desktop.com";
pub const LIST: &str = "/etc/apt/sources.list.d/regolith.list";
pub const TRUSTED: &str = "/etc/apt/sources.list.d/extra.list";
pub const USER_FILE: &str = "/home/user/.config/regolith3/Xresources";
/// The archive keyring both Regolith lines name, as the doctor carries it.
pub const KEYRING: &str = "/usr/share/keyrings/regolith-archive-keyring.gpg";

/// The system the tests scan.
pub fn tree() -> TempTree {
    let tree = TempTree::new();
    tree.file(
        "/etc/os-release",
        "ID=ubuntu\nVERSION_ID=\"26.04\"\nVERSION_CODENAME=resolute\n",
    )
    .file("/etc/regolith/version", "REGOLITH_VERSION=3.5\n")
    .file(
        "/var/lib/dpkg/status",
        "Package: dpkg\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.23.7\n\nPackage: regolith-session-common\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.3.1-1-1regolith-resolute\n",
    )
    .file(
        LIST,
        format!("deb [arch=amd64 signed-by={KEYRING}] {ARCHIVE}/ubuntu/stable plucky v3.5\n"),
    )
    .file(
        TRUSTED,
        format!("deb [trusted=yes signed-by={KEYRING}] {ARCHIVE}/ubuntu/stable resolute v3.5\n"),
    )
    .file(
        "/etc/regolith/i3/config",
        "set_from_resource $gaps wm.gaps.inner.size 5\n",
    )
    .file(
        "/usr/share/regolith-look/default/root",
        "regolith.look: default\n",
    )
    .file(USER_FILE, "i3-wm.gaps.inner.size: 8\n")
    .file(KEYRING, doctor_checks::data::ARCHIVE_KEYRING);
    tree
}

/// The contents of a file of `tree`.
pub fn read(tree: &TempTree, path: &str) -> String {
    std::fs::read_to_string(tree.path(path)).unwrap()
}
