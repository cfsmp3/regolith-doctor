use serde_json::{Value, json};

use super::{Tree, install};

const SYSTEM: &str = "/var/lib/flatpak";
const USER: &str = "/home/user/.local/share/flatpak";
const APP: &str = "org.example.Viewer";
const I3: &str = "/etc/regolith/i3/config";
const SWAY: &str = "/etc/regolith/sway/config";

fn app(tree: &Tree, installation: &str, id: &str, metadata: &str) {
    let app = format!("{installation}/app/{id}");
    let branch = format!("{app}/x86_64/stable");
    tree.file(&format!("{branch}/commit/metadata"), metadata)
        .link(&format!("{branch}/active"), "commit")
        .link(&format!("{app}/current"), "x86_64/stable");
}

fn rows(tree: &Tree, id: &str, session: &str) -> Vec<Value> {
    let (_, report) = tree.json(&["check", "--id", id, "--session", session]);
    assert_eq!(report["checks"], json!([id]), "{report}");
    assert!(report.get("failures").is_none(), "{report}");
    report["findings"].as_array().unwrap().clone()
}

fn expect_kinds(tree: &Tree, id: &str, session: &str, expected: &[&str]) {
    let rows = rows(tree, id, session);
    let mut actual: Vec<_> = rows
        .iter()
        .map(|row| row["evidence"][0]["note"].as_str().unwrap())
        .collect();
    actual.sort_unstable();
    assert_eq!(actual, expected, "{rows:#?}");
}

#[test]
fn flatpak_starts_resolve_in_the_installation_arch_and_branch_they_request() {
    let tree = Tree::new("flatpak-starts");
    install(&tree, &[("flatpak", &[])]);
    app(&tree, USER, APP, "[Application]\nname=org.example.Viewer\n");
    tree.file(
        I3,
        "exec flatpak run org.example.Viewer\n\
         exec flatpak --system run org.example.Viewer\n\
         exec flatpak run --arch=aarch64 org.example.Viewer\n\
         exec flatpak run --branch=beta org.example.Viewer\n\
         bindsym Mod4+e exec flatpak run org.example.Editor\n\
         bindsym Mod4+f focus left\n\
         exec /var/lib/flatpak/exports/bin/org.example.Missing\n\
         exec flatpak --installation=external run org.example.Unknown\n",
    )
    .file(
        "/home/user/.config/autostart/reader.desktop",
        "[Desktop Entry]\nType=Application\nName=Reader\nExec=flatpak run org.example.Reader\n",
    )
    .file(
        "/home/user/.config/autostart/browser.desktop",
        "[Desktop Entry]\nType=Application\nName=Browser\nExec=/usr/bin/browser\nX-Flatpak=org.example.Browser\n",
    )
    .file(
        "/home/user/.config/autostart/invalid.desktop",
        "[Desktop Entry]\nType=Application\nName=Invalid\nExec=/usr/bin/browser\nX-Flatpak=invalid/name\n",
    );
    expect_kinds(
        &tree,
        "FLAT-001",
        "i3",
        &[
            "missing",
            "missing",
            "missing",
            "missing",
            "missing",
            "other-arch",
            "other-branch",
            "other-installation",
        ],
    );
    tree.file(I3, "exec flatpak --user run org.example.Viewer\n")
        .remove("/home/user/.config/autostart/reader.desktop")
        .remove("/home/user/.config/autostart/browser.desktop");
    expect_kinds(&tree, "FLAT-001", "i3", &[]);
    tree.file(I3, "exec /var/lib/flatpak/exports/bin/org.example.Viewer\n");
    let findings = rows(&tree, "FLAT-001", "i3");
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0]["evidence"][0]["note"], "other-installation");
    assert!(
        findings[0]["message"]
            .as_str()
            .unwrap()
            .contains("the start file")
    );
}

#[test]
fn flatpak_display_depends_on_effective_sockets_and_xwayland() {
    let tree = Tree::new("flatpak-display");
    install(&tree, &[("flatpak", &[])]);
    app(&tree, SYSTEM, APP, "[Context]\nsockets=wayland;\n");
    app(
        &tree,
        SYSTEM,
        "org.example.Editor",
        "[Context]\nsockets=x11;\n",
    );
    app(&tree, SYSTEM, "org.example.Batch", "[Application]\n");
    app(&tree, SYSTEM, "org.example.Override", "[Application]\n");
    tree.file(
        I3,
        "exec flatpak run org.example.Viewer\nexec flatpak run org.example.Batch\nexec flatpak run org.example.Override\n",
    )
    .file(
        SWAY,
        "xwayland disable\nexec flatpak run org.example.Editor\nexec flatpak run org.example.Viewer\n",
    )
    .file(
        "/var/lib/flatpak/exports/share/applications/org.example.Editor.desktop",
        "[Desktop Entry]\nType=Application\nName=Editor\n",
    )
    .file(
        "/var/lib/flatpak/exports/share/applications/editor-alias.desktop",
        "[Desktop Entry]\nX-Flatpak=org.example.Editor\n",
    )
    .file(
        "/var/lib/flatpak/exports/share/applications/hidden.desktop",
        "[Desktop Entry]\nHidden=true\nX-Flatpak=org.example.Override\n",
    )
    .file(
        "/var/lib/flatpak/exports/share/applications/invalid.desktop",
        "[Desktop Entry]\nX-Flatpak=invalid/name\n",
    )
    .file(
        "/var/lib/flatpak/exports/share/applications/stale.desktop",
        "[Desktop Entry]\nX-Flatpak=org.example.Uninstalled\n",
    )
    .file(
        "/var/lib/flatpak/exports/share/applications/incomplete.desktop",
        "[Desktop Entry]\nX-Flatpak=org.example.Incomplete\n",
    )
    .link("/var/lib/flatpak/app/org.example.Incomplete/current", "x86_64/stable")
    .dir("/var/lib/flatpak/exports/share/applications/folder.desktop")
    .file("/var/lib/flatpak/exports/share/applications/README", "")
    .file(
        "/var/lib/flatpak/overrides/org.example.Editor",
        "[Context]\nsockets=!x11;wayland;\n",
    )
    .file(
        "/var/lib/flatpak/overrides/org.example.Override",
        "[Context]\nsockets=wayland;\n",
    );
    expect_kinds(
        &tree,
        "FLAT-002",
        "i3",
        &["no-display-i3", "no-display-i3", "override"],
    );
    expect_kinds(&tree, "FLAT-002", "sway", &[]);
    tree.remove("/var/lib/flatpak/overrides/org.example.Editor");
    expect_kinds(&tree, "FLAT-002", "sway", &["no-display-sway"]);
    tree.file(SWAY, "exec flatpak run org.example.Editor\n");
    expect_kinds(&tree, "FLAT-002", "sway", &[]);
    let mut status = tree.read("/var/lib/dpkg/status").unwrap();
    status = status.replace(
        "Package: flatpak\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.0-1",
        "Package: flatpak\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.18.0-1",
    );
    tree.file("/var/lib/dpkg/status", &status).file(
        "/var/lib/flatpak/overrides/org.example.Editor",
        "[Context]\nsockets=!x11;fallback-x11;\n",
    );
    expect_kinds(&tree, "FLAT-002", "sway", &["override"]);
    tree.file(
        "/var/lib/flatpak/app/org.example.Editor/x86_64/stable/commit/metadata",
        "[Context]\nsockets=fallback-x11;\n",
    )
    .remove("/var/lib/flatpak/overrides/org.example.Editor");
    expect_kinds(&tree, "FLAT-002", "sway", &["no-display-sway"]);
    tree.file(
        SWAY,
        "xwayland enable\nexec flatpak run org.example.Editor\n",
    );
    expect_kinds(&tree, "FLAT-002", "sway", &["no-display-sway"]);
}

#[test]
fn flatpak_and_snap_themes_must_be_visible_inside_the_sandbox() {
    let tree = Tree::new("flatpak-themes");
    let schema = "/usr/share/glib-2.0/schemas/org.gnome.desktop.interface.gschema.xml";
    install(
        &tree,
        &[
            ("flatpak", &[]),
            ("snapd", &[]),
            ("gsettings-desktop-schemas", &[schema]),
        ],
    );
    let metadata = "[Application]\nruntime=org.example.Platform/x86_64/1\n";
    app(&tree, SYSTEM, APP, metadata);
    app(&tree, SYSTEM, "org.example.Editor", "[Application]\n");
    app(
        &tree,
        SYSTEM,
        "org.example.Override",
        "[Environment]\nGTK_THEME=Contrast:dark\n",
    );
    let runtime = "/var/lib/flatpak/runtime/org.example.Platform/x86_64/1";
    tree.file(
        &format!("{runtime}/commit/metadata"),
        "[Extension org.example.Platform.Gtk3theme]\nversions=1;2;\n",
    )
    .link(&format!("{runtime}/active"), "commit")
    .file("/usr/share/glib-2.0/schemas/gschemas.compiled", "")
    .file(
        schema,
        r#"<schemalist><schema id="org.gnome.desktop.interface" path="/org/gnome/desktop/interface/">
          <key name="gtk-theme" type="s"><default>'Garden'</default></key>
          <key name="icon-theme" type="s"><default>'GardenIcons'</default></key>
          <key name="cursor-theme" type="s"><default>'GardenCursor'</default></key>
        </schema></schemalist>"#,
    )
    .file("/usr/share/themes/Garden/gtk-3.0/gtk.css", "")
    .file("/home/user/.icons/GardenIcons/index.theme", "[Icon Theme]\nName=Garden\n")
    .dir("/home/user/.icons/GardenCursor/cursors")
    .file(
        "/var/lib/snapd/desktop/applications/viewer_viewer.desktop",
        "[Desktop Entry]\nName=Viewer\n",
    )
    .file("/snap/viewer/12/meta/snap.yaml", "name: viewer\nconfinement: strict\n")
    .link("/snap/viewer/current", "12")
    .file("/var/lib/snapd/mount/snap.viewer.fstab", "# No theme mounts\n");
    expect_kinds(
        &tree,
        "FLAT-003",
        "sway",
        &[
            "gtk-theme-override",
            "icons-path",
            "icons-path",
            "icons-path",
            "icons-path",
            "icons-path",
            "icons-path",
            "snap-icons-path",
            "snap-theme-path",
            "theme-extension",
            "theme-path",
        ],
    );
    tree.file(
        "/var/lib/snapd/mount/snap.viewer.fstab",
        "/usr/share/themes/Garden /snap/viewer/12/data-dir/themes/Garden none bind,ro 0 0\n\
         /home/user/.icons/GardenIcons /snap/viewer/12/data-dir/icons/GardenIcons none bind,ro 0 0\n",
    )
    .file(
        "/var/lib/flatpak/overrides/global",
        "[Context]\nfilesystems=~/.icons:ro;~/.themes:ro;\n[Environment]\nGTK_THEME= \n",
    )
    .dir("/home/user/.themes/Garden/gtk-3.0")
    .remove("/var/lib/flatpak/app/org.example.Override/x86_64/stable/commit/metadata")
    .file(
        "/var/lib/flatpak/app/org.example.Override/x86_64/stable/commit/metadata",
        "[Application]\n",
    );
    expect_kinds(&tree, "FLAT-003", "sway", &[]);
    tree.file(
        "/usr/share/glib-2.0/schemas/90-local.gschema.override",
        "[org.gnome.desktop.interface]\ngtk-theme='Adwaita'\nicon-theme='hicolor'\ncursor-theme='default'\n",
    )
    .file(
        "/var/lib/flatpak/overrides/org.example.Override",
        "[Environment]\nGTK_THEME=Adwaita\n",
    );
    expect_kinds(&tree, "FLAT-003", "sway", &[]);
}

#[test]
fn flatpak_secrets_follow_the_portal_and_the_host_provider() {
    let tree = Tree::new("flatpak-secrets");
    install(&tree, &[("flatpak", &[])]);
    expect_kinds(&tree, "FLAT-004", "sway", &[]);
    app(&tree, SYSTEM, APP, "[Application]\n");
    let conf = "/usr/share/xdg-desktop-portal/regolith-wayland-portals.conf";
    let portal = "/usr/share/xdg-desktop-portal/portals/gnome-keyring.portal";
    let gnome = "/usr/share/dbus-1/services/org.freedesktop.secrets.service";
    let oo7 = "/usr/lib/systemd/user/oo7-daemon.service";
    tree.remove(conf);
    expect_kinds(&tree, "FLAT-004", "sway", &["no-backend"]);
    tree.file(conf, "[preferred]\n");
    expect_kinds(&tree, "FLAT-004", "sway", &["no-backend"]);
    tree.file(
        conf,
        "[preferred]\norg.freedesktop.impl.portal.Secret=none\n",
    );
    expect_kinds(&tree, "FLAT-004", "sway", &["no-backend"]);
    let grant = "/var/lib/flatpak/overrides/org.example.Viewer";
    tree.file(
        grant,
        "[Session Bus Policy]\norg.freedesktop.secrets=talk\n",
    );
    expect_kinds(&tree, "FLAT-004", "sway", &[]);
    tree.remove(grant).file(
        conf,
        "[preferred]\norg.freedesktop.impl.portal.Secret=gnome-keyring\n",
    );
    expect_kinds(&tree, "FLAT-004", "sway", &[]);
    assert!(
        rows(&tree, "PORT-001", "sway")
            .iter()
            .any(|row| { row["message"].as_str().unwrap().contains("Secret") })
    );
    tree.file(
        portal,
        "[portal]\nInterfaces=org.freedesktop.impl.portal.Secret;\n",
    );
    expect_kinds(&tree, "FLAT-004", "sway", &[]);
    tree.file(oo7, "[Service]\nExecStart=/usr/bin/oo7-daemon\n");
    expect_kinds(&tree, "FLAT-004", "sway", &["split-store"]);
    tree.file(
        gnome,
        "[D-BUS Service]\nName=org.freedesktop.secrets\nExec=/usr/bin/gnome-keyring-daemon\n",
    );
    expect_kinds(&tree, "FLAT-004", "sway", &[]);
    tree.remove(oo7);
    expect_kinds(&tree, "FLAT-004", "sway", &[]);
}
