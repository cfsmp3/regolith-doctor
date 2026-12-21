//! Trees for the session checks' unit tests: both Regolith sessions with
//! the files a Regolith 3.5 install has where the checks look, and a user
//! with an empty home.

use std::os::unix::fs::PermissionsExt;

use doctor_core::fix::Proposal;
use doctor_core::testutil::TempTree;
use doctor_core::{Check, Context, Finding, RootFs};

/// The user's home.
pub(crate) const HOME: &str = "/home/user";

/// Both sessions, the gtk and wlr backends with their services, Regolith's
/// two configuration files and an X11 session with gnome-flashback;
/// `extra` is appended to dpkg's status file.
pub(crate) fn regolith(extra: &str) -> TempTree {
    let tree = TempTree::new();
    let mut status = String::new();
    for package in [
        "regolith-session-flashback",
        "regolith-session-sway",
        "gnome-flashback",
    ] {
        status.push_str(&format!(
            "Package: {package}\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.0-1\n\n"
        ));
    }
    status.push_str(extra);
    tree.file("/var/lib/dpkg/status", status)
        .file("/etc/os-release", "ID=ubuntu\nVERSION_ID=\"26.04\"\nVERSION_CODENAME=resolute\n")
        .file("/etc/passwd", "user:x:1000:1000:U:/home/user:/bin/bash\n")
        .file(
            "/usr/share/xsessions/regolith-x11.desktop",
            "[Desktop Entry]\nName=Regolith\nDesktopNames=Regolith;GNOME-Flashback;GNOME\n",
        )
        .file(
            "/usr/share/wayland-sessions/regolith-wayland.desktop",
            "[Desktop Entry]\nName=Regolith\nDesktopNames=Regolith-Wayland;GNOME;sway\n",
        )
        .file("/etc/X11/Xsession.d/.keep", "")
        .file(
            "/usr/share/xdg-desktop-portal/regolith-portals.conf",
            "[preferred]\ndefault=gtk\norg.freedesktop.impl.portal.Settings=gtk;gnome\norg.freedesktop.impl.portal.Screenshot=gnome\norg.freedesktop.impl.portal.ScreenCast=none\n",
        )
        .file(
            "/usr/share/xdg-desktop-portal/regolith-wayland-portals.conf",
            "[preferred]\ndefault=gtk\norg.freedesktop.impl.portal.Settings=gtk;gnome\norg.freedesktop.impl.portal.Screenshot=wlr\norg.freedesktop.impl.portal.ScreenCast=wlr\n",
        )
        .file("/usr/share/applications/stock.desktop", app(""))
        .dir(HOME);
    backend(
        &tree,
        "gtk",
        "FileChooser;AppChooser;Settings;Inhibit;Print;Notification",
        Some("gnome"),
    );
    backend(&tree, "wlr", "Screenshot;ScreenCast", Some("wlroots;sway"));
    for program in ["/usr/bin/i3", "/usr/bin/sway"] {
        tree.file(program, "#!/bin/sh\n");
        std::fs::set_permissions(tree.path(program), std::fs::Permissions::from_mode(0o755))
            .unwrap();
    }
    tree
}

/// Both builtin sessions with the specified dpkg session package version.
pub(crate) fn builtin(version: &str) -> TempTree {
    let tree = regolith("");
    tree.file(
        "/etc/os-release",
        "ID=ubuntu\nVERSION_ID=22.04\nVERSION_CODENAME=jammy\n",
    )
    .file(
        "/var/lib/dpkg/status",
        [
            package("regolith-session-flashback", version),
            package("regolith-session-sway", version),
            package("gnome-flashback", "3.44.0-1"),
        ]
        .concat(),
    );
    builtin_desktop(
        &tree,
        "/usr/share/xsessions/regolith-x11.desktop",
        "/usr/share/xsessions/regolith.desktop",
        "/usr/bin/regolith-session",
    );
    builtin_desktop(
        &tree,
        "/usr/share/wayland-sessions/regolith-wayland.desktop",
        "/usr/share/wayland-sessions/regolith-sway.desktop",
        "/usr/bin/gnome-session --builtin --session=regolith-wayland",
    );
    tree.file(
        "/usr/share/gnome-session/sessions/regolith.session",
        "[GNOME Session]\nRequiredComponents=gnome-flashback;i3;\n",
    )
    .file(
        "/usr/share/gnome-session/sessions/regolith-wayland.session",
        "[GNOME Session]\nRequiredComponents=sway-regolith;\n",
    )
    .file("/etc/regolith/i3/config", "")
    .file("/etc/regolith/sway/config", "");
    for program in [
        "/usr/bin/gnome-session",
        "/usr/bin/regolith-session",
        "/usr/bin/regolith-session-init",
        "/usr/bin/regolith-session-wayland",
        "/usr/bin/sway-regolith",
    ] {
        tree.file(program, "#!/bin/sh\n");
        std::fs::set_permissions(tree.path(program), std::fs::Permissions::from_mode(0o755))
            .unwrap();
    }
    tree
}

fn builtin_desktop(tree: &TempTree, modern: &str, older: &str, exec: &str) {
    std::fs::remove_file(tree.path(modern)).unwrap();
    tree.file(
        older,
        format!("[Desktop Entry]\nType=Application\nName=Regolith\nExec={exec}\n"),
    );
}
/// An application's desktop entry with `extra` lines.
pub(crate) fn app(extra: &str) -> String {
    format!("[Desktop Entry]\nType=Application\nName=App\nExec=app\n{extra}")
}

/// A backend's `.portal` file (`UseIn` left out for `None`) and the D-Bus
/// service file that starts it.
pub(crate) fn backend(tree: &TempTree, name: &str, interfaces: &str, use_in: Option<&str>) {
    let bus = format!("org.freedesktop.impl.portal.desktop.{name}");
    let interfaces: String = interfaces
        .split(';')
        .map(|i| format!("org.freedesktop.impl.portal.{i};"))
        .collect();
    let use_in = use_in.map_or(String::new(), |u| format!("UseIn={u}\n"));
    tree.file(
        &format!("/usr/share/xdg-desktop-portal/portals/{name}.portal"),
        format!("[portal]\nDBusName={bus}\nInterfaces={interfaces}\n{use_in}"),
    )
    .file(
        &format!("/usr/share/dbus-1/services/{bus}.service"),
        format!("[D-BUS Service]\nName={bus}\nExec=/usr/libexec/xdg-desktop-portal-{name}\n"),
    );
}

/// A dpkg stanza.
pub(crate) fn package(name: &str, version: &str) -> String {
    format!(
        "Package: {name}\nStatus: install ok installed\nArchitecture: amd64\nVersion: {version}\n\n"
    )
}

/// The context of a tree, with the user's home.
pub(crate) fn context(tree: &TempTree) -> Context {
    let mut cx = Context::new(RootFs::new(tree.root()).unwrap());
    cx.home = Some(HOME.into());
    cx
}

/// A check's findings on a tree.
pub(crate) fn run(check: &dyn Check, tree: &TempTree) -> Vec<Finding> {
    check.run(&context(tree)).unwrap()
}

/// A check's fix proposals on a tree.
pub(crate) fn fixes(check: &dyn Check, tree: &TempTree) -> Vec<Proposal> {
    check.fixes(&context(tree)).unwrap()
}
