use doctor_core::testutil::Rpm;
use serde_json::{Value, json};

use super::{Tree, fedora, install};

const SWAY: &str = "/etc/regolith/sway/config";
const BINARY: &str = "/usr/bin/sway";
const MARKER: &str = "zwp_xwayland_keyboard_grab_manager_v1";

fn findings(tree: &Tree, id: &str) -> Vec<Value> {
    let (_, report) = tree.json(&["check", "--id", id, "--session", "sway"]);
    assert_eq!(report["checks"], json!([id]));
    assert!(report.get("failures").is_none(), "{report}");
    let rows = report["findings"].as_array().unwrap();
    for row in rows {
        assert_eq!(row["sessions"], json!(["sway"]), "{row}");
    }
    rows.clone()
}

fn kind(row: &Value) -> &str {
    row["evidence"][0]["note"].as_str().unwrap()
}

#[test]
fn keyboard_capture_pages_and_session_selection() {
    let tree = Tree::new("keyboard-capture-selection");
    for (id, page) in [
        (
            "XWL-005",
            include_str!("../../../../docs/checks/XWL-005.md"),
        ),
        (
            "XWL-006",
            include_str!("../../../../docs/checks/XWL-006.md"),
        ),
        (
            "XWL-007",
            include_str!("../../../../docs/checks/XWL-007.md"),
        ),
    ] {
        let out = tree.doctor(&["explain", id]);
        assert!(out.status.success(), "{out:?}");
        assert_eq!(out.stdout, page.as_bytes());
        assert!(findings(&tree, id).is_empty());
    }
    let (_, report) = tree.json(&["check", "--area", "xwl", "--session", "sway"]);
    assert_eq!(
        report["checks"],
        json!([
            "XWL-001", "XWL-002", "XWL-003", "XWL-004", "XWL-005", "XWL-006", "XWL-007"
        ])
    );
    let (_, report) = tree.json(&["check", "--area", "xwl", "--session", "i3"]);
    assert_eq!(report["checks"], json!(["XWL-003"]));

    tree.file(
        "/var/lib/dpkg/status",
        "Package: regolith-session-flashback\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.0\n\n",
    )
    .remove("/usr/share/wayland-sessions/regolith-wayland.desktop")
    .file(SWAY, "seat * shortcuts_inhibitor disable\nexec vncviewer\nbindsym --inhibited F1 nop\n");
    for id in ["XWL-005", "XWL-006", "XWL-007"] {
        assert!(findings(&tree, id).is_empty());
    }
}

#[test]
fn x11_grabs_cite_each_way_a_viewer_is_found() {
    let tree = Tree::new("keyboard-capture-sources");
    let launcher = "/usr/share/applications/vncviewer.desktop";
    let autostart = "/home/user/.config/autostart/vncviewer.desktop";
    install(&tree, &[("tigervnc-viewer", &["/usr/bin/vncviewer"])]);
    tree.program("/usr/bin/vncviewer")
        .file(
            launcher,
            "[Desktop Entry]\nType=Application\nName=VNC Viewer\nExec=vncviewer %U\n",
        )
        .file(
            autostart,
            "[Desktop Entry]\nType=Application\nName=Start VNC Viewer\nExec=vncviewer host\n",
        )
        .file(
            "/home/user/.config/autostart/disabled.desktop",
            "[Desktop Entry]\nType=Application\nName=Other desktop\nExec=rdesktop\nOnlyShowIn=XFCE;\n",
        )
        .file(
            SWAY,
            "exec /usr/bin/vncviewer host\nbindsym F7 exec env DISPLAY=:0 vncviewer host\n",
        );
    let rows = findings(&tree, "XWL-005");
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["severity"], "warning");
    assert_eq!(kind(&rows[0]), "grab-ignored");
    let evidence = rows[0]["evidence"].as_array().unwrap();
    assert_eq!(evidence.len(), 8, "{evidence:?}");
    for (path, line, note) in [
        (
            "/var/lib/dpkg/status",
            None,
            "Installed package tigervnc-viewer",
        ),
        (launcher, None, "Launcher runs vncviewer"),
        (SWAY, Some(1), "Configuration runs vncviewer"),
        (SWAY, Some(2), "Configuration runs vncviewer"),
        (autostart, None, "Autostart runs vncviewer"),
        (BINARY, None, "Xwayland keyboard grab marker: absent"),
    ] {
        assert!(
            evidence.iter().any(|item| item["path"] == path
                && item["line"] == json!(line)
                && item["note"] == note),
            "{evidence:?}"
        );
    }
}

#[test]
fn x11_grabs_require_xwayland_and_a_readable_build_without_the_marker() {
    let tree = Tree::new("keyboard-capture-grab-gates");
    tree.file(SWAY, "exec VirtualBoxVM\n");
    assert_eq!(findings(&tree, "XWL-005").len(), 1);
    tree.file(BINARY, MARKER);
    assert!(findings(&tree, "XWL-005").is_empty());
    tree.remove(BINARY);
    assert!(findings(&tree, "XWL-005").is_empty());
    tree.link(BINARY, BINARY);
    assert!(findings(&tree, "XWL-005").is_empty());
    tree.remove(BINARY).program(BINARY);
    tree.file(SWAY, "xwayland disable\nexec VirtualBoxVM\n");
    assert!(findings(&tree, "XWL-005").is_empty());
}

#[test]
fn freerdp_wayland_advice_accompanies_only_the_x11_warning() {
    let tree = Tree::new("keyboard-capture-freerdp");
    install(&tree, &[("freerdp3-wayland", &[])]);
    assert!(findings(&tree, "XWL-005").is_empty());
    install(&tree, &[("freerdp3-x11", &[])]);
    let rows = findings(&tree, "XWL-005");
    assert_eq!(
        rows.iter().map(kind).collect::<Vec<_>>(),
        ["grab-ignored", "wayland-mode"]
    );
    assert_eq!(rows[0]["severity"], "warning");
    assert_eq!(rows[1]["severity"], "info");
    assert_eq!(
        rows[1]["evidence"][2]["note"],
        "Installed package freerdp3-wayland"
    );
    tree.file(BINARY, MARKER);
    assert!(findings(&tree, "XWL-005").is_empty());

    let tree = Tree::new("keyboard-capture-fedora");
    fedora(&tree, vec![Rpm::regolith("freerdp")]);
    let rows = findings(&tree, "XWL-005");
    assert_eq!(
        rows.iter().map(kind).collect::<Vec<_>>(),
        ["grab-ignored", "wayland-mode"]
    );
    for row in rows {
        assert_eq!(
            row["evidence"][2]["path"],
            "/usr/lib/sysimage/rpm/rpmdb.sqlite"
        );
        assert_eq!(row["evidence"][2]["note"], "Installed package freerdp");
    }
}

#[test]
fn seat_policy_follows_config_order_and_needs_an_affected_viewer() {
    let tree = Tree::new("keyboard-capture-seats");
    let config = "seat seat0 shortcuts_inhibitor enable\nseat * {\n shortcuts_inhibitor disable\n}\nseat remote shortcuts_inhibitor enable\n";
    tree.file(SWAY, config);
    assert!(findings(&tree, "XWL-006").is_empty());
    install(&tree, &[("remmina", &[])]);
    let rows = findings(&tree, "XWL-006");
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(kind(&rows[0]), "seat");
    assert_eq!(rows[0]["evidence"][1]["line"], 3);
    assert_eq!(rows[0]["evidence"][2]["line"], 2);
    assert_eq!(rows[0]["evidence"][3]["note"], "Remmina");

    tree.file(
        SWAY,
        &format!("{config}seat seat0 shortcuts_inhibitor enable\n"),
    );
    assert!(findings(&tree, "XWL-006").is_empty());
    tree.file(SWAY, &format!("{config}for_window [app_id=\"Remmina\"] shortcuts_inhibitor disable, shortcuts_inhibitor enable\n"));
    assert!(findings(&tree, "XWL-006").is_empty());
    tree.file(
        SWAY,
        "seat * shortcuts_inhibitor enable\nseat seat0 {\n shortcuts_inhibitor disable\n}\n",
    );
    assert_eq!(
        findings(&tree, "XWL-006")[0]["evidence"][2]["note"],
        "seat seat0 {"
    );
    tree.file(
        SWAY,
        "seat remote {\n shortcuts_inhibitor disable\n}\nseat remote shortcuts_inhibitor disable\n",
    );
    assert!(findings(&tree, "XWL-006").is_empty());
}

#[test]
fn window_policy_follows_the_last_matching_command_even_for_an_absent_viewer() {
    let tree = Tree::new("keyboard-capture-windows");
    let rule = "for_window [app_id=\"Remmina\"]";
    tree.file(SWAY, &format!(
        "{rule} shortcuts_inhibitor enable\n{rule} shortcuts_inhibitor enable; shortcuts_inhibitor disable\n\
         for_window [app_id=\"Remm.*\"] shortcuts_inhibitor enable\n\
         for_window [app_id=\"wlfreerdp\" title=\"Remote\"] shortcuts_inhibitor disable\n"
    ));
    let rows = findings(&tree, "XWL-006");
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(kind(&rows[0]), "window");
    assert_eq!(rows[0]["evidence"][1]["note"], "Remmina");
    assert_eq!(rows[0]["evidence"][2]["line"], 2);
}

#[test]
fn x11_viewers_require_the_grab_protocol_for_seat_and_window_policy() {
    let tree = Tree::new("keyboard-capture-x11-policy");
    let config = "seat seat0 shortcuts_inhibitor disable\nfor_window [class=\"^Vncviewer$\"] shortcuts_inhibitor disable\n";
    tree.file(SWAY, config);
    install(&tree, &[("tigervnc-viewer", &[])]);
    assert!(findings(&tree, "XWL-006").is_empty());
    tree.file(BINARY, MARKER);
    let rows = findings(&tree, "XWL-006");
    assert_eq!(
        rows.iter().map(kind).collect::<Vec<_>>(),
        ["window", "seat"]
    );
    assert_eq!(rows[1]["evidence"][2]["note"], "TigerVNC viewer");
    tree.file(SWAY, &format!("xwayland disable\n{config}"));
    assert!(findings(&tree, "XWL-006").is_empty());
}

#[test]
fn inhibited_bindings_report_their_origins_and_the_grab_marker() {
    let tree = Tree::new("keyboard-capture-bindings");
    tree.file(SWAY, "bindsym --inhibited F1 focus next\n\
        bindcode --inhibited 42 seat custom shortcuts_inhibitor toggle; focus prev\n\
        bindsym --inhibited F2 seat seat0 shortcuts_inhibitor deactivate\n\
        bindcode --inhibited 43 seat custom shortcuts_inhibitor toggle, seat * shortcuts_inhibitor deactivate\n\
        bindsym F3 focus next\n\
        bindswitch --inhibited lid:on nop\n");
    let check = |marker| {
        let rows = findings(&tree, "XWL-007");
        assert_eq!(rows.len(), 2, "{rows:?}");
        for (row, line) in rows.iter().zip([1, 2]) {
            assert_eq!(kind(row), "inhibited-binding");
            assert_eq!(row["severity"], "info");
            assert_eq!(row["evidence"][1]["path"], SWAY);
            assert_eq!(row["evidence"][1]["line"], line);
            assert_eq!(row["evidence"][2]["path"], BINARY);
            assert_eq!(
                row["evidence"][2]["note"],
                format!("Xwayland keyboard grab marker: {marker}")
            );
        }
    };
    check("absent");
    tree.file(BINARY, MARKER);
    check("present");
    tree.remove(BINARY);
    check("unknown");
}
