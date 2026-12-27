use serde_json::{Value, json};

use super::Tree;

const SWAY_CONFIG: &str = "/etc/regolith/sway/config";
const I3_CONFIG: &str = "/etc/regolith/i3/config";
const GSD: &str = "/usr/share/regolith/sway/config.d/81_gsd_integrations";
const OVERRIDE: &str = "/home/user/.config/regolith3/sway/config.d/90_xwayland";
const MODE: &str = "/home/user/.config/regolith3/Xresources";
const XRES: &str = "/home/user/.Xresources";
const ADDITIVE: &str = "include /usr/share/regolith/sway/config.d/*\n\
    include ~/.config/regolith3/sway/config.d/*\n";
const SHIPPED_GUARD: &str = "set_from_resource $wm.xwayland.mode wm.xwayland.mode force\n\
    xwayland $wm.xwayland.mode\n\
    exec [ \"$wm.xwayland.mode\" = force ] && [ -n \"$DISPLAY\" ] && systemctl --user start gnome-session-x11-services-ready.target\n";

fn sway_config(tree: &Tree) -> &Tree {
    tree.file(SWAY_CONFIG, ADDITIVE).file(GSD, SHIPPED_GUARD)
}

fn xsettings_in_i3(tree: &Tree) -> &Tree {
    tree.file(
        "/usr/share/gnome-session/sessions/regolith-x11.session",
        "[GNOME Session]\nRequiredComponents=org.gnome.SettingsDaemon.XSettings;\n",
    )
}

fn check(tree: &Tree, id: &str) -> Value {
    let (_, report) = tree.json(&["check", "--id", id]);
    assert_eq!(report["checks"], json!([id]), "{report}");
    assert!(report.get("failures").is_none(), "{report}");
    report
}

fn findings(tree: &Tree, id: &str) -> Vec<Value> {
    check(tree, id)["findings"].as_array().unwrap().clone()
}

fn finding(tree: &Tree, id: &str, severity: &str, message: &str) -> Value {
    let findings = findings(tree, id);
    assert_eq!(findings.len(), 1, "{findings:?}");
    let finding = &findings[0];
    assert_eq!(finding["id"], id);
    assert_eq!(finding["severity"], severity);
    assert!(
        finding["message"].as_str().unwrap().contains(message),
        "{finding}"
    );
    finding.clone()
}

fn evidence(finding: &Value) -> Vec<(&str, Option<u64>)> {
    finding["evidence"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| (entry["path"].as_str().unwrap(), entry["line"].as_u64()))
        .collect()
}

#[test]
fn settings_reports_resource_modes_with_the_guard_as_second_evidence() {
    let tree = Tree::new("xwl-resource-mode");
    sway_config(&tree);
    assert!(findings(&tree, "XWL-001").is_empty());

    for (mode, severity, message) in [
        ("Force", "warning", "\"Force\" disables XWayland"),
        ("disable", "info", "X11 applications cannot start"),
        ("enable", "info", "fonts, text scaling and cursor settings"),
    ] {
        tree.file(
            MODE,
            &format!("! user settings\nwm.xwayland.mode: {mode}\n"),
        );
        let report = finding(&tree, "XWL-001", severity, message);
        assert_eq!(report["sessions"], json!(["sway"]));
        assert_eq!(evidence(&report), [(MODE, Some(2)), (GSD, Some(3))]);
    }
    tree.file(MODE, "wm.xwayland.mode:\n");
    assert!(findings(&tree, "XWL-001").is_empty());
}

#[test]
fn the_mode_and_the_startup_guard_expand_at_different_times() {
    let tree = Tree::new("xwl-expansion");
    sway_config(&tree).file(OVERRIDE, "# local configuration\nxwayland enable\n");
    let lazy = finding(
        &tree,
        "XWL-001",
        "warning",
        "starts with on-demand XWayland",
    );
    assert_eq!(evidence(&lazy), [(OVERRIDE, Some(2)), (GSD, Some(3))]);

    tree.file(OVERRIDE, "set $wm.xwayland.mode enable\n");
    let immediate = finding(
        &tree,
        "XWL-001",
        "warning",
        "startup guard leaves gsd-xsettings inactive",
    );
    assert_eq!(evidence(&immediate), [(GSD, Some(2)), (GSD, Some(3))]);
}

#[test]
fn an_empty_partial_masks_the_shipped_guard_in_the_replacement_model() {
    let tree = Tree::new("xwl-partials");
    let empty = "/home/user/.config/regolith3/sway/config.d/81_gsd_integrations";
    sway_config(&tree).file(empty, "");
    let replacement = "include \"$(/usr/bin/regolith-wm-partials sway)\"\n";
    tree.file(SWAY_CONFIG, replacement);
    let lazy = finding(
        &tree,
        "XWL-001",
        "info",
        "X11 applications lose the GNOME theme",
    );
    assert!(evidence(&lazy).is_empty());

    tree.file(SWAY_CONFIG, ADDITIVE);
    assert!(findings(&tree, "XWL-001").is_empty());
    tree.remove(GSD).file(OVERRIDE, "xwayland Force\n");
    assert!(findings(&tree, "XWL-001").is_empty());
}

#[test]
fn disabled_xwayland_reports_each_existing_x11_command_at_its_source() {
    let tree = Tree::new("xwl-commands");
    let autostart = "/etc/xdg/autostart/browser.desktop";
    let home_autostart = "/home/user/.config/autostart/clipboard.desktop";
    sway_config(&tree)
        .file(MODE, "wm.xwayland.mode: disable\n")
        .file(
            OVERRIDE,
            "exec env GDK_BACKEND=x11 xclip -o\n\
             exec_always QT_QPA_PLATFORM=xcb qt-app\n\
             bindsym Mod4+c exec env SDL_VIDEODRIVER=x11 sdl-app\n\
             exec systemd-run --user --scope /usr/bin/xdotool key Escape\n\
             exec /usr/bin/xsel\n\
             exec wmctrl\n\
             exec env GDK_BACKEND=wayland native-app\n\
             bindsym Mod4+r reload\n",
        )
        .file(
            "/usr/share/regolith/sway/config.d/85_polkit",
            "exec env GDK_BACKEND=x11 mate-polkit\nbindsym Mod4+p exec env GDK_BACKEND=x11 mate-polkit\n",
        )
        .file(
            autostart,
            "[Desktop Entry]\nType=Application\nName=Browser\nExec=browser --ozone-platform x11\n",
        )
        .file(
            "/etc/xdg/autostart/not-for-sway.desktop",
            "[Desktop Entry]\nType=Application\nName=Other desktop\nExec=xclip\nOnlyShowIn=XFCE;\n",
        )
        .file(
            home_autostart,
            "[Desktop Entry]\nType=Application\nName=Clipboard\nExec=xclip -o\n",
        );
    for program in [
        "xclip",
        "qt-app",
        "sdl-app",
        "xdotool",
        "native-app",
        "browser",
    ] {
        tree.program(&format!("/usr/bin/{program}"));
    }

    let results = findings(&tree, "XWL-002");
    assert_eq!(results.len(), 6, "{results:?}");
    for (path, line, program) in [
        (OVERRIDE, Some(1), "xclip"),
        (OVERRIDE, Some(2), "qt-app"),
        (OVERRIDE, Some(3), "sdl-app"),
        (OVERRIDE, Some(4), "xdotool"),
        (autostart, None, "browser"),
        (home_autostart, None, "xclip"),
    ] {
        let result = results
            .iter()
            .find(|result| evidence(result) == [(path, line)])
            .unwrap_or_else(|| panic!("missing {path}:{line:?} in {results:?}"));
        assert_eq!(result["severity"], "error");
        assert_eq!(result["sessions"], json!(["sway"]));
        assert!(
            result["message"]
                .as_str()
                .unwrap()
                .contains(&format!("runs {program},"))
        );
    }
    tree.file(MODE, "wm.xwayland.mode: enable\n");
    assert!(findings(&tree, "XWL-002").is_empty());
}

#[test]
fn x11_polkit_partials_require_xwayland_but_other_agents_still_count() {
    let tree = Tree::new("xwl-polkit");
    let polkit = "/usr/share/regolith/sway/config.d/85_polkit";
    sway_config(&tree)
        .program("/usr/bin/env")
        .program("/usr/bin/regolith-sway-polkit-agent");
    for program in ["mate-polkit", "regolith-sway-polkit-agent"] {
        tree.file(
            polkit,
            &format!("exec env GDK_BACKEND=x11 {program}; env GDK_BACKEND=x11 {program}\n"),
        )
        .file(MODE, "wm.xwayland.mode: disable\n");
        let report = finding(
            &tree,
            "SES-004",
            "error",
            "forces an X11 backend while XWayland is disabled",
        );
        assert_eq!(report["sessions"], json!(["sway"]));
        assert_eq!(evidence(&report), [(MODE, Some(1)), (polkit, Some(1))]);

        tree.file(MODE, "wm.xwayland.mode: force\n");
        assert!(findings(&tree, "SES-004").is_empty());
    }

    let native = "/usr/share/regolith/sway/config.d/86_polkit_native";
    tree.file(MODE, "wm.xwayland.mode: disable\n")
        .file(native, "exec mate-polkit\n");
    assert!(findings(&tree, "SES-004").is_empty());
    tree.remove(native).file(
        "/etc/xdg/autostart/polkit.desktop",
        "[Desktop Entry]\nType=Application\nName=Polkit agent\nExec=mate-polkit\n",
    );
    assert!(findings(&tree, "SES-004").is_empty());
}

#[test]
fn competing_startup_commands_are_reported_where_gnome_serves_xsettings() {
    let tree = Tree::new("xwl-managers");
    sway_config(&tree)
        .file(I3_CONFIG, "exec --no-startup-id xsettingsd\n")
        .file(
            OVERRIDE,
            "# sway startup\nexec_always xsettingsd\nexec /usr/bin/xfsettingsd\nexec env\n",
        )
        .program("/usr/bin/xsettingsd");
    xsettings_in_i3(&tree);
    let report = findings(&tree, "XWL-003");
    assert_eq!(report.len(), 2, "{report:?}");
    for (session, path, line) in [("i3", I3_CONFIG, 1), ("sway", OVERRIDE, 2)] {
        let result = report
            .iter()
            .find(|result| result["sessions"] == json!([session]))
            .unwrap();
        assert_eq!(result["severity"], "warning");
        assert_eq!(result["fixes"][0]["class"], "report-only");
        assert_eq!(evidence(result), [(path, Some(line))]);
    }

    tree.file(MODE, "wm.xwayland.mode: enable\n");
    let i3 = finding(
        &tree,
        "XWL-003",
        "warning",
        "starts xsettingsd in the i3 session",
    );
    assert_eq!(i3["sessions"], json!(["i3"]));
    tree.file("/usr/share/gnome-session/sessions/regolith-x11.session", "");
    assert!(findings(&tree, "XWL-003").is_empty());
}

#[test]
fn an_autostart_manager_shared_by_both_sessions_has_one_reversible_fix() {
    let tree = Tree::new("xwl-autostart-fix");
    let system = "/etc/xdg/autostart/xfsettingsd.desktop";
    let user = "/home/user/.config/autostart/xfsettingsd.desktop";
    let entry = "[Desktop Entry]\nType=Application\nName=XSettings\nExec=xfsettingsd\n";
    sway_config(&tree)
        .program("/usr/bin/xfsettingsd")
        .file(system, entry)
        .program("/usr/bin/xterm")
        .file(
            "/etc/xdg/autostart/xterm.desktop",
            "[Desktop Entry]\nType=Application\nName=XTerm\nExec=xterm\n",
        );
    xsettings_in_i3(&tree);

    let report = finding(&tree, "XWL-003", "warning", "in the i3 and sway sessions");
    assert_eq!(report["sessions"], json!(["i3", "sway"]));
    assert_eq!(evidence(&report), [(system, None)]);
    assert_eq!(report["fixes"][0]["class"], "auto");

    let (code, fix) = tree.json(&["fix", "--id", "XWL-003", "--yes"]);
    assert_eq!(code, 0, "{fix}");
    assert!(fix["transaction"].is_string(), "{fix}");
    assert_eq!(
        tree.read(user).as_deref(),
        Some("[Desktop Entry]\nType=Application\nName=XSettings\nExec=xfsettingsd\nHidden=true\n")
    );
    assert_eq!(tree.read(system).as_deref(), Some(entry));
    assert!(findings(&tree, "XWL-003").is_empty());
    assert!(tree.doctor(&["undo"]).status.success());
    assert!(!tree.exists(user));
    assert_eq!(findings(&tree, "XWL-003"), [report]);

    tree.file(user, entry);
    let report = finding(&tree, "XWL-003", "warning", "in the i3 and sway sessions");
    assert_eq!(evidence(&report), [(user, None)]);
    assert_eq!(report["fixes"][0]["class"], "guided");
    let (_, fix) = tree.json(&["fix", "--id", "XWL-003", "--yes"]);
    assert!(fix["transaction"].is_null(), "{fix}");
    assert_eq!(tree.read(user).as_deref(), Some(entry));
}

#[test]
fn application_classes_follow_includes_and_stop_at_a_missing_include() {
    let tree = Tree::new("xwl-resource-includes");
    let nearby = "/home/user/terminal-resources";
    let layered = "/home/user/.config/regolith3/Xresources.d/editor";
    tree.file(XRES, "! common settings\nXft.dpi: 120\nwm.gaps: 2\n");
    assert!(findings(&tree, "XWL-004").is_empty());

    tree.file(nearby, "Xft.dpi: 96\nURxvt.font: monospace\n")
        .file(layered, "Emacs.menuBar: off\nURxvt.foreground: white\n")
        .file(
            XRES,
            "! application settings\n#include \"terminal-resources\"\n#include <editor>\nXTerm*background: black\n?cursor: red\n#include \"missing\"\nIgnored.color: red\n",
        );
    let report = finding(&tree, "XWL-004", "info", "for URxvt, Emacs, XTerm, *");
    assert!(
        report["message"]
            .as_str()
            .unwrap()
            .ends_with("URxvt, Emacs, XTerm, *")
    );
    assert_eq!(evidence(&report), [(nearby, Some(2)), (XRES, None)]);

    tree.file(XRES, "#include <editor>\n");
    let report = finding(&tree, "XWL-004", "info", "for Emacs, URxvt");
    assert_eq!(evidence(&report), [(layered, Some(1)), (XRES, None)]);
}

#[test]
fn xwayland_resources_need_the_loader_force_and_both_programs() {
    let tree = Tree::new("xwl-resource-loader");
    let loader = "/usr/lib/regolith/regolith-load-xwayland-resources";
    tree.file(XRES, "XTerm*background: black\n")
        .file(MODE, "wm.xwayland.mode: force\n")
        .program("/usr/bin/xrdb")
        .program("/usr/bin/xrescat");
    let unloaded = finding(&tree, "XWL-004", "info", "for XTerm");
    assert_eq!(evidence(&unloaded), [(XRES, Some(1))]);

    tree.program(loader);
    assert!(findings(&tree, "XWL-004").is_empty());
    tree.remove(MODE);
    assert!(findings(&tree, "XWL-004").is_empty());
    tree.file(MODE, "wm.xwayland.mode: enable\n");
    assert_eq!(findings(&tree, "XWL-004"), std::slice::from_ref(&unloaded));

    tree.file(MODE, "wm.xwayland.mode: force\n");
    for program in ["/usr/bin/xrdb", "/usr/bin/xrescat"] {
        tree.remove(program);
        assert_eq!(
            findings(&tree, "XWL-004"),
            std::slice::from_ref(&unloaded),
            "{program}"
        );
        tree.program(program);
    }
}

#[test]
fn builtin_sway_still_reports_application_resources() {
    for (name, version) in [
        ("xwl-builtin-3-0", "0.9.6-1regolith-jammy"),
        ("xwl-builtin-3-1", "1.0.5-1regolith-jammy"),
    ] {
        let tree = Tree::builtin(name, version);
        sway_config(&tree)
            .file(OVERRIDE, "xwayland Force\nexec xdotool key Escape\n")
            .program("/usr/bin/xdotool")
            .file(XRES, "XTerm*background: black\n");
        for id in ["XWL-001", "XWL-002", "XWL-003"] {
            let report = check(&tree, id);
            assert_eq!(report["findings"], json!([]));
            let skips = report["skipped"].as_array().unwrap();
            assert_eq!(skips.len(), 1, "{report}");
            assert_eq!(skips[0]["id"], id);
            assert_eq!(skips[0]["reason"], "needs-3.2-session");
        }
        let report = finding(&tree, "XWL-004", "info", "for XTerm");
        assert_eq!(report["sessions"], json!(["sway"]));
        assert_eq!(evidence(&report), [(XRES, Some(1))]);
    }
}

#[test]
fn a_builtin_i3_session_does_not_hide_the_modern_sway_finding() {
    let tree = Tree::builtin("xwl-mixed", "0.9.6-1regolith-jammy");
    sway_config(&tree)
        .file(
            "/usr/share/wayland-sessions/regolith-wayland.desktop",
            "[Desktop Entry]\nName=Regolith\nExec=/usr/bin/regolith-session-wayland-launch\n",
        )
        .file(
            "/var/lib/dpkg/status",
            "Package: regolith-session-flashback\nStatus: install ok installed\nArchitecture: amd64\nVersion: 0.9.6-1regolith-jammy\n\n\
             Package: regolith-session-sway\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.3.1-1regolith-jammy\n",
        )
        .file(OVERRIDE, "exec xsettingsd\n")
        .program("/usr/bin/xsettingsd");
    xsettings_in_i3(&tree).file(I3_CONFIG, "exec xsettingsd\n");
    let report = check(&tree, "XWL-003");
    assert_eq!(report["findings"].as_array().unwrap().len(), 1, "{report}");
    assert_eq!(report["findings"][0]["sessions"], json!(["sway"]));
    assert_eq!(evidence(&report["findings"][0]), [(OVERRIDE, Some(1))]);
    assert_eq!(report["skipped"][0]["reason"], "needs-3.2-session");
}

#[test]
fn fix_ignores_an_unreadable_session_model_when_no_session_is_installed() {
    let tree = Tree::new("xwl-fix-gate");
    tree.remove("/usr/share/xsessions/regolith-x11.desktop")
        .remove("/usr/share/wayland-sessions/regolith-wayland.desktop")
        .remove("/var/lib/dpkg/status")
        .link("/var/lib/dpkg/status", "status");
    let (code, report) = tree.json(&["fix", "--id", "XWL-003", "--yes"]);
    assert_eq!(code, 0, "{report}");
    assert!(report["transaction"].is_null(), "{report}");
    assert!(!tree.exists("/home/user/.local/state/regolith-doctor"));
}
