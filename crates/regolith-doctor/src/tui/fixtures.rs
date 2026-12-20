//! Trees for the console's unit tests: an Ubuntu 26.04 system with
//! Regolith, a source line that needs its suite changed (a fix applied
//! without asking), one with `trusted=yes` (a guided fix), and a user's
//! resource file with an old prefix (a fix in the home's store).

use std::sync::Arc;

use doctor_core::probe::Probes;
use doctor_core::testutil::TempTree;

use super::app::{App, Scan};
use crate::cli::Global;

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

/// The options of a run on `tree`, with the user's home.
pub fn global(tree: &TempTree) -> Global {
    Global {
        root: tree.root().to_owned(),
        home: Some("/home/user".into()),
        user: None,
        snapshot: None,
        json: false,
        no_color: false,
    }
}

/// A scan of `tree`, as the console makes one.
pub fn scan(tree: &TempTree) -> Scan {
    super::scan(&global(tree), &Arc::new(Probes::off()))
}

/// The console after its first scan of `tree`.
pub fn app(tree: &TempTree) -> App {
    let mut app = App::new(None);
    app.scanned(scan(tree));
    app
}
