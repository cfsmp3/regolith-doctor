use serde_json::{Value, json};

use super::Tree;

const I3: &str = "/etc/regolith/i3/config";
const SWAY: &str = "/etc/regolith/sway/config";
const I3_PARTIAL: &str = "/usr/share/regolith/i3/config.d/40_next-workspace";
const SWAY_PARTIAL: &str = "/usr/share/regolith/sway/config.d/40_childe";
const USER_PARTIAL: &str = "/home/user/.config/regolith3/i3/config.d/40_next-workspace";
const RESOURCES: &str = "/home/user/.config/regolith3/Xresources";
const CHILDE: &str = "/usr/bin/childe";
const XRDB: &str = "/usr/bin/xrdb";
const MARKER: &str = "set_from_resource $wm.workspace.app_names wm.workspace.app_names no\n";
const ON: &str = "wm.workspace.app_names: yes\n";
const OFF: &str = "wm.workspace.app_names: no\n";

fn workspace_tree(name: &str) -> Tree {
    let tree = Tree::new(name);
    tree.file(I3, "include \"$(/usr/bin/regolith-wm-partials i3)\"\n")
        .file(SWAY, "include \"$(/usr/bin/regolith-wm-partials sway)\"\n")
        .file(I3_PARTIAL, MARKER)
        .file(SWAY_PARTIAL, MARKER)
        .file(RESOURCES, ON)
        .program(CHILDE)
        .file(CHILDE, "#!/bin/sh\n# --workspace-names\n")
        .program(XRDB);
    tree
}

fn findings(tree: &Tree, id: &str, session: &str) -> Vec<Value> {
    let (_, report) = tree.json(&["check", "--id", id, "--session", session]);
    assert_eq!(report["checks"], json!([id]), "{report}");
    assert!(report.get("failures").is_none(), "{report}");
    let rows = report["findings"].as_array().unwrap();
    for row in rows {
        assert_eq!(row["sessions"], json!([session]), "{row}");
    }
    rows.clone()
}

fn unshown_at(tree: &Tree, session: &str, kind: &str, path: &str) -> Value {
    let rows = findings(tree, "CFG-027", session);
    assert_eq!(rows.len(), 1, "{rows:?}");
    let row = &rows[0];
    assert_eq!(row["evidence"][0]["note"], kind, "{row}");
    assert_eq!(row["evidence"][1]["path"], path, "{row}");
    row.clone()
}

#[test]
fn exact_workspace_names_are_stranded_but_numbers_still_match() {
    let tree = workspace_tree("app-names-targets");
    let bindings = concat!(
        "set $ws2 \"2:work\"\n",
        "bindsym Mod4+2 workspace number $ws2\n",
        "assign [class=\"Editor\"] $ws2\n",
        "bindsym Mod4+w workspace \"2:work\"\n",
        "bindsym Mod4+m move container to workspace \"2:work\"\n",
        "bindsym Mod4+n move container to workspace number $ws2\n",
        "assign [class=\"Viewer\"] number $ws2\n",
        "bindsym Mod4+x workspace \"2:other\"\n",
        "workspace \"2:work\" output HDMI-1\n",
    );
    for session in ["i3", "sway"] {
        let partial = format!("/home/user/.config/regolith3/{session}/config.d/50_rules");
        tree.file(&partial, bindings);
        let rows = findings(&tree, "CFG-025", session);
        assert_eq!(rows.len(), 3, "{session}: {rows:?}");
        for (line, kind) in [(3, "duplicate"), (4, "missed"), (5, "duplicate")] {
            assert!(
                rows.iter().any(|row| {
                    row["evidence"][0]["note"] == kind
                        && row["evidence"][1]["path"] == partial
                        && row["evidence"][1]["line"] == line
                        && row["evidence"][2]["path"] == RESOURCES
                }),
                "{rows:?}"
            );
        }
    }
    tree.file(RESOURCES, OFF);
    for session in ["i3", "sway"] {
        assert!(findings(&tree, "CFG-025", session).is_empty());
    }
    tree.file(RESOURCES, ON).remove(CHILDE);
    for session in ["i3", "sway"] {
        assert!(findings(&tree, "CFG-025", session).is_empty());
    }
}

#[test]
fn labels_use_the_identifier_of_the_running_session() {
    let tree = workspace_tree("app-names-labels");
    let calculator = "/usr/share/applications/org.gnome.Calculator.desktop";
    let entry = "[Desktop Entry]\nType=Application\nName=Calculator\nExec=gnome-calculator\n";
    let resources = format!(
        "{ON}wm.workspace.icon.org.gnome.calculator: calc\nwm.workspace.icon.foot: term\nwm.workspace.icon.paintwindow: paint\nwm.workspace.icon.ghost: ghost\n"
    );
    tree.program("/usr/bin/gnome-calculator")
        .program("/usr/bin/foot")
        .program("/usr/bin/paint")
        .file(calculator, entry)
        .file(
            "/usr/share/applications/foot.desktop",
            "[Desktop Entry]\nType=Application\nName=Foot\nExec=foot\n",
        )
        .file(
            "/usr/share/applications/org.example.Paint.desktop",
            "[Desktop Entry]\nType=Application\nName=Paint\nExec=paint\nStartupWMClass=PaintWindow\n",
        )
        .file(
            "/usr/share/applications/org.example.Ghost.desktop",
            "[Desktop Entry]\nType=Application\nName=Ghost\nExec=ghost\nHidden=true\n",
        )
        .file(RESOURCES, &resources);
    let rows = findings(&tree, "CFG-026", "i3");
    assert_eq!(rows.len(), 2, "{rows:?}");
    for (line, detail) in [(2, "gnome-calculator"), (3, "has no key")] {
        assert!(
            rows.iter().any(|row| {
                row["evidence"][0]["note"] == "wrong-id"
                    && row["evidence"][1]["path"] == RESOURCES
                    && row["evidence"][1]["line"] == line
                    && row["evidence"][1]["note"]
                        .as_str()
                        .unwrap()
                        .contains(detail)
                    && row["evidence"][2]["path"] == RESOURCES
            }),
            "{rows:?}"
        );
    }
    assert!(findings(&tree, "CFG-026", "sway").is_empty());

    tree.file(
        RESOURCES,
        &format!("{ON}wm.workspace.icon.gnome-calculator: calc\n"),
    );
    let rows = findings(&tree, "CFG-026", "sway");
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["evidence"][0]["note"], "wrong-id");
    assert!(
        rows[0]["evidence"][1]["note"]
            .as_str()
            .unwrap()
            .contains("org.gnome.calculator")
    );
    assert!(findings(&tree, "CFG-026", "i3").is_empty());

    tree.file(RESOURCES, &resources.replacen(ON, OFF, 1));
    for session in ["i3", "sway"] {
        assert!(findings(&tree, "CFG-026", session).is_empty());
    }
}

#[test]
fn bad_opt_in_values_point_to_the_resource_definition() {
    let tree = workspace_tree("app-names-value");
    for value in ["1", "Yes", "true"] {
        tree.file(RESOURCES, &format!("wm.workspace.app_names: {value}\n"));
        for session in ["i3", "sway"] {
            let row = unshown_at(&tree, session, "bad-value", RESOURCES);
            assert_eq!(row["evidence"][1]["line"], 1);
            assert_eq!(
                row["evidence"][1]["note"],
                format!("wm.workspace.app_names: {value}")
            );
        }
    }
    tree.file(RESOURCES, ON);
    for session in ["i3", "sway"] {
        assert!(findings(&tree, "CFG-027", session).is_empty());
    }
}

#[test]
fn an_older_partial_does_not_read_the_opt_in() {
    let tree = workspace_tree("app-names-no-marker");
    tree.file(I3_PARTIAL, "# older workspace bindings\n")
        .remove(SWAY_PARTIAL);
    for (session, partial) in [("i3", I3_PARTIAL), ("sway", SWAY_PARTIAL)] {
        let row = unshown_at(&tree, session, "no-marker", partial);
        assert_eq!(row["evidence"][2]["path"], RESOURCES);
    }
    tree.file(RESOURCES, OFF);
    for session in ["i3", "sway"] {
        assert!(findings(&tree, "CFG-027", session).is_empty());
    }
}

#[test]
fn an_empty_or_disabled_user_partial_replaces_the_shipped_marker() {
    let tree = workspace_tree("app-names-replaced");
    tree.file(USER_PARTIAL, "");
    let row = unshown_at(&tree, "i3", "replaced-partial", USER_PARTIAL);
    assert_eq!(row["evidence"][2]["path"], RESOURCES);
    assert!(findings(&tree, "CFG-027", "sway").is_empty());

    tree.remove(USER_PARTIAL).link(USER_PARTIAL, "/dev/null");
    unshown_at(&tree, "i3", "replaced-partial", USER_PARTIAL);

    tree.remove(USER_PARTIAL).file(USER_PARTIAL, MARKER);
    assert!(findings(&tree, "CFG-027", "i3").is_empty());
}

#[test]
fn old_childe_is_reported_for_the_option_and_for_a_direct_start() {
    let tree = workspace_tree("app-names-old-childe");
    let local_childe = "/usr/local/bin/childe";
    tree.file(CHILDE, "#!/bin/sh\n# legacy\n");
    let row = unshown_at(&tree, "i3", "old-childe", CHILDE);
    assert_eq!(row["evidence"][2]["path"], RESOURCES);

    tree.file(RESOURCES, OFF)
        .program(local_childe)
        .file(SWAY, "exec /usr/local/bin/childe -w\n");
    let row = unshown_at(&tree, "sway", "old-childe", local_childe);
    assert_eq!(row["evidence"][2]["path"], SWAY);
    assert_eq!(row["evidence"][2]["line"], 1);
    tree.file(local_childe, "#!/bin/sh\n# --workspace-names\n");
    assert!(findings(&tree, "CFG-027", "sway").is_empty());
}

#[test]
fn missing_xrdb_has_distinct_findings_for_the_two_start_routes() {
    let tree = workspace_tree("app-names-no-xrdb");
    tree.remove(XRDB);
    let row = unshown_at(&tree, "i3", "no-xrdb", XRDB);
    assert_eq!(row["evidence"][2]["path"], RESOURCES);
    assert!(
        row["message"]
            .as_str()
            .unwrap()
            .contains("nothing gets renamed")
    );
    assert!(findings(&tree, "CFG-027", "sway").is_empty());

    tree.file(RESOURCES, OFF)
        .file(I3, "exec childe --workspace-names\n");
    let row = unshown_at(&tree, "i3", "no-xrdb", XRDB);
    assert_eq!(row["evidence"][2]["path"], I3);
    assert!(row["message"].as_str().unwrap().contains("bare identifier"));
    tree.program(XRDB);
    assert!(findings(&tree, "CFG-027", "i3").is_empty());
}

#[test]
fn competing_renamers_report_each_start_while_childe_runs() {
    let tree = workspace_tree("app-names-renamers");
    let desktop = "/home/user/.config/autostart/workstyle.desktop";
    let unit = "/home/user/.config/systemd/user/rename.service";
    let config =
        "exec_always --no-startup-id i3wsr\nexec childe -w\nexec childe --workspace-names\n";
    tree.file(RESOURCES, OFF)
        .file(I3, config)
        .program("/usr/bin/workstyle")
        .file(
            desktop,
            "[Desktop Entry]\nType=Application\nName=Workstyle\nExec=workstyle --flag\n",
        )
        .file(
            unit,
            "[Unit]\nDescription=Rename workspaces\n[Service]\nExecStart=/usr/bin/sworkstyle\n",
        )
        .link(
            "/home/user/.config/systemd/user/default.target.wants/rename.service",
            unit,
        );
    let rows = findings(&tree, "CFG-028", "i3");
    assert_eq!(rows.len(), 3, "{rows:?}");
    for (path, line, mechanism) in [
        (I3, 1, "window manager exec"),
        (desktop, 4, "session autostart"),
        (unit, 4, "enabled user unit"),
    ] {
        assert!(
            rows.iter().any(|row| {
                row["evidence"][0]["note"] == "second-renamer"
                    && row["evidence"][1]["path"] == path
                    && row["evidence"][1]["line"] == line
                    && row["evidence"][1]["note"]
                        .as_str()
                        .unwrap()
                        .starts_with(mechanism)
                    && row["evidence"][2]["line"] == 2
                    && row["evidence"][3]["line"] == 3
            }),
            "{rows:?}"
        );
    }
    assert!(findings(&tree, "CFG-028", "sway").is_empty());
    tree.file(I3, "exec_always --no-startup-id i3wsr\n");
    assert!(findings(&tree, "CFG-028", "i3").is_empty());
}
