use std::os::unix::fs::MetadataExt;

use super::Tree;
use doctor_core::testutil::{Rpm, rpm_database};
use serde_json::{Value, json};

const STATUS: &str = "/var/lib/dpkg/status";
const I3_PACKAGE: &str = "regolith-i3-touchpad-gestures";
const SWAY_PACKAGE: &str = "regolith-sway-touchpad-gestures";
const I3_PARTIAL: &str = "/usr/share/regolith/i3/config.d/61_touchpad_gestures";
const SWAY_PARTIAL: &str = "/usr/share/regolith/sway/config.d/61_touchpad_guestures";
const I3_CONFIG: &str = "/etc/regolith/i3/config";
const SWAY_CONFIG: &str = "/etc/regolith/sway/config";
const I3_HOME: &str = "/home/user/.config/regolith3/i3/config";
const SWAY_HOME: &str = "/home/user/.config/regolith3/sway/config";
const HELPER: &str = "exec_always regolith-i3-touchpad-gestures\n";

fn install(tree: &Tree, names: &[&str]) {
    let mut packages = tree.read(STATUS).unwrap();
    for package in names {
        packages.push_str(&format!(
            "Package: {package}\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.0-1\n\n"
        ));
    }
    tree.file(STATUS, &packages);
}

fn with_gestures(name: &str) -> Tree {
    let tree = Tree::new(name);
    install(&tree, &[I3_PACKAGE, SWAY_PACKAGE]);
    tree.file(I3_PARTIAL, HELPER)
        .file(
            SWAY_PARTIAL,
            "bindgesture --exact swipe:4:left focus left\n",
        )
        .file(I3_CONFIG, &format!("include {I3_PARTIAL}\n"))
        .file(SWAY_CONFIG, &format!("include {SWAY_PARTIAL}\n"));
    tree
}

fn with_launcher_swipes(name: &str) -> Tree {
    let tree = with_gestures(name);
    tree.file(
            I3_PARTIAL,
            "set_from_resource $open wm.guesture.swipe.three_up exec ilia -p apps -t $ilia.stylesheet\n\
             set_from_resource $close wm.guesture.swipe.three_down exec ilia -p windows -t $ilia.stylesheet\n\
             exec_always regolith-i3-touchpad-gestures --variable=open=$open --variable=close=$close swipe:3:up=$open swipe:3:down=$close\n",
        )
        .file(
            SWAY_PARTIAL,
            "set_from_resource $open wm.guesture.swipe.three_up exec ilia -p apps\n\
             set_from_resource $close wm.guesture.swipe.three_down exec ilia -p windows\n",
        );
    tree
}

const SWAY_CHECK: [&str; 5] = ["check", "--id", "INPUT-011", "--session", "sway"];

fn assert_no_look(tree: &Tree) {
    let (_, loaded) = tree.json(&SWAY_CHECK);
    let findings = loaded["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1, "{loaded:#}");
    assert_eq!(findings[0]["severity"], "info");
    assert_eq!(findings[0]["evidence"][0]["note"], "no-look");
    assert_eq!(findings[0]["evidence"][1]["path"], SWAY_PARTIAL);
    for (index, line) in [(2, 1), (3, 2)] {
        assert_eq!(findings[0]["evidence"][index]["path"], SWAY_PARTIAL);
        assert_eq!(findings[0]["evidence"][index]["line"], line);
    }
}

#[test]
fn sway_does_not_report_an_unused_gesture_partial() {
    let tree = with_launcher_swipes("sway-unused-gesture-partial");
    assert_no_look(&tree);
    tree.file(SWAY_CONFIG, "set $mod Mod4\n");
    let (code, unused) = tree.json(&SWAY_CHECK);
    assert_eq!(unused["findings"], serde_json::json!([]), "{unused:#}");
    assert_eq!(code, 0);
}

#[test]
fn sway_launcher_comparison_requires_the_packaged_i3_start() {
    let tree = with_launcher_swipes("sway-launcher-i3-start");
    assert_no_look(&tree);
    tree.file(I3_CONFIG, "exec_always regolith-i3-touchpad-gestures\n");
    let (code, unused) = tree.json(&SWAY_CHECK);
    assert_eq!(unused["findings"], serde_json::json!([]), "{unused:#}");
    assert_eq!(code, 0);
}

#[test]
fn sway_launcher_comparison_requires_both_i3_stylesheets() {
    let tree = with_launcher_swipes("sway-launcher-single-style");
    assert_no_look(&tree);
    let i3 = tree
        .read(I3_PARTIAL)
        .unwrap()
        .replacen(" -t $ilia.stylesheet", "", 1);
    tree.file(I3_PARTIAL, &i3);
    assert!(findings(&tree, "INPUT-011", "sway").is_empty());
}

fn findings(tree: &Tree, id: &str, session: &str) -> Vec<Value> {
    let (_, report) = tree.json(&["check", "--id", id, "--session", session]);
    assert_eq!(report["checks"], json!([id]), "{report:#}");
    assert!(report.get("failures").is_none(), "{report:#}");
    report["findings"].as_array().unwrap().clone()
}

fn kinds(found: &[Value]) -> Vec<&str> {
    found
        .iter()
        .map(|f| f["evidence"][0]["note"].as_str().unwrap())
        .collect()
}

#[test]
fn input_area_selects_gesture_checks_for_their_sessions() {
    let tree = with_gestures("gesture-check-selection");
    for (session, ids) in [
        ("i3", ["INPUT-010", "INPUT-012", "INPUT-013"]),
        ("sway", ["INPUT-011", "INPUT-012", "INPUT-013"]),
    ] {
        let (_, report) = tree.json(&["check", "--area", "input", "--session", session]);
        let selected: Vec<_> = report["checks"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .filter(|id| id.starts_with("INPUT-01"))
            .collect();
        assert_eq!(selected, ids, "{report:#}");
        for id in ids {
            assert!(findings(&tree, id, session).is_empty());
        }
    }
}

#[test]
fn i3_handler_start_reports_missing_package_and_inactive_rwm() {
    let tree = Tree::new("i3-handler-start");
    install(&tree, &[SWAY_PACKAGE]);
    let get = || findings(&tree, "INPUT-010", "i3");
    let missing = get();
    assert_eq!(kinds(&missing), ["not-started"]);
    assert_eq!(missing[0]["evidence"][2]["path"], SWAY_PARTIAL);

    install(&tree, &[I3_PACKAGE]);
    tree.file(I3_CONFIG, &format!("include {I3_PARTIAL}\n"))
        .file(I3_PARTIAL, "exec_always rwm gestures\n");
    let marker = get();
    assert_eq!(kinds(&marker), ["not-started"]);
    assert_eq!(marker[0]["evidence"][1]["path"], I3_PARTIAL);
    assert_eq!(marker[0]["evidence"][2]["path"], "/usr/bin/rwm");

    tree.file(
        "/usr/bin/rwm",
        "Usage: rwm gestures [--variable NAME=VALUE]",
    );
    let no_setting = get();
    assert_eq!(kinds(&no_setting), ["not-started"]);
    assert_eq!(
        no_setting[0]["evidence"][2]["note"],
        "No active drop-in enables the gestures module"
    );

    let setting = "/etc/regolith/rwm/conf.d/73-laptop-swipes.toml";
    tree.file(setting, "[gestures]\nenabled = false\n")
        .file("/usr/lib/xorg/Xorg", "Xorg without gesture support");
    let disabled = get();
    assert_eq!(kinds(&disabled), ["not-started"]);
    assert_eq!(disabled[0]["evidence"][2]["path"], setting);
    assert_eq!(disabled[0]["evidence"][2]["line"], 2);
    tree.file(setting, "[gestures]\nenabled = true\n");
    assert_eq!(kinds(&get()), ["old-server"]);
    tree.file("/usr/lib/xorg/Xorg", "InitGestureClassDeviceStruct");
    assert!(get().is_empty());
    tree.file(I3_CONFIG, "set $mod Mod4\n");
    assert!(get().is_empty());
}

#[test]
fn i3_reports_an_old_server_and_orders_held_starts_by_config() {
    let tree = with_gestures("i3-old-server-held");
    let server = "/usr/lib/xorg/Xorg";
    tree.file(server, "Xorg without gesture support")
        .file(I3_PARTIAL, &format!("exec_always rwm gestures\n{HELPER}"))
        .file(
            "/usr/bin/rwm",
            "Usage: rwm gestures [--variable NAME=VALUE]",
        )
        .file(
            "/usr/share/regolith/rwm/conf.d/97-trackpad.toml",
            "[gestures]\nenabled = true\n",
        );
    let found = findings(&tree, "INPUT-010", "i3");
    assert_eq!(kinds(&found), ["held", "old-server"]);
    assert_eq!(found[1]["evidence"][2]["path"], server);
    for (index, line, note) in [(1, 1, "rwm gestures"), (2, 2, I3_PACKAGE)] {
        assert_eq!(found[0]["evidence"][index]["path"], I3_PARTIAL);
        assert_eq!(found[0]["evidence"][index]["line"], line);
        assert_eq!(found[0]["evidence"][index]["note"], note);
    }
    tree.file(server, "InitGestureClassDeviceStruct");
    assert_eq!(kinds(&findings(&tree, "INPUT-010", "i3")), ["held"]);
    tree.file(
        I3_CONFIG,
        &format!("include {I3_PARTIAL}\nexec /usr/bin/fusuma\n"),
    );
    for marker in [
        "Xorg without gesture support",
        "InitGestureClassDeviceStruct",
    ] {
        tree.file(server, marker);
        assert_eq!(
            kinds(&findings(&tree, "INPUT-013", "i3")),
            ["second-handler"]
        );
    }
}

#[test]
fn i3_reports_the_replacement_partial_that_drops_its_start() {
    let tree = with_gestures("i3-swipe-partial-replacement");
    let replacement = "/home/user/.config/regolith3/i3/config.d/61_touchpad_gestures";
    tree.file(
        I3_CONFIG,
        "include $(/usr/bin/regolith-wm-partials i3)\nexec /usr/bin/fusuma\n",
    )
    .file(replacement, "set $mod Mod4\n");
    let found = findings(&tree, "INPUT-010", "i3");
    assert_eq!(kinds(&found), ["not-started"]);
    assert_eq!(found[0]["evidence"][1]["path"], replacement);
    assert!(findings(&tree, "INPUT-012", "i3").is_empty());
    assert!(findings(&tree, "INPUT-013", "i3").is_empty());

    tree.file(
        I3_CONFIG,
        &format!("include $(/usr/bin/regolith-wm-partials i3)\n{HELPER}exec /usr/bin/fusuma\n"),
    );
    assert!(findings(&tree, "INPUT-010", "i3").is_empty());
    assert_eq!(
        kinds(&findings(&tree, "INPUT-013", "i3")),
        ["second-handler"]
    );
}

#[test]
fn fedora_uses_its_xorg_path_and_native_touchpad_driver_names() {
    let tree = with_gestures("fedora-gesture-drivers");
    let server = "/usr/libexec/Xorg";
    tree.remove(STATUS)
        .file("/etc/os-release", "ID=fedora\nVERSION_ID=45\n")
        .file(server, "Xorg without gesture support");
    tree.bytes(
        "/usr/lib/sysimage/rpm/rpmdb.sqlite",
        &rpm_database(&[
            Rpm::new("rpm"),
            Rpm::regolith("regolith-session-flashback"),
            Rpm::regolith("regolith-session-sway"),
            Rpm::regolith(I3_PACKAGE),
            Rpm::regolith(SWAY_PACKAGE),
            Rpm::new("xorg-x11-drv-evdev"),
            Rpm::new("xorg-x11-drv-synaptics-legacy"),
        ]),
    );
    let found = findings(&tree, "INPUT-010", "i3");
    assert_eq!(kinds(&found), ["old-server"]);
    assert_eq!(found[0]["evidence"][2]["path"], server);
    for (driver, package) in [
        ("evdev", "xorg-x11-drv-evdev"),
        ("synaptics", "xorg-x11-drv-synaptics-legacy"),
    ] {
        tree.file("/etc/X11/xorg.conf", &touchpad_class(driver));
        let found = findings(&tree, "INPUT-001", "i3");
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0]["message"].as_str().unwrap().contains(package));
    }
}

fn touchpad_class(driver: &str) -> String {
    format!("Section \"InputClass\"\nMatchIsTouchpad \"on\"\nDriver \"{driver}\"\nEndSection\n")
}

#[test]
fn xorg_touchpad_driver_uses_the_last_matching_source() {
    let tree = Tree::new("touchpad-driver-sources");
    let vendor = "/usr/share/X11/xorg.conf.d/88-oem-pad.conf";
    let admin = "/etc/X11/xorg.conf.d/44-trackpad.conf";
    let main = "/etc/X11/xorg.conf";
    let get = || findings(&tree, "INPUT-001", "i3");
    install(
        &tree,
        &["xserver-xorg-input-synaptics", "xserver-xorg-input-evdev"],
    );
    tree.file(
        "/usr/share/X11/xorg.conf.d/40-libinput.conf",
        &touchpad_class("libinput"),
    )
    .file(
        "/etc/X11/xorg.conf.d/93-touchpad.conf.disabled",
        &touchpad_class("libinput"),
    );
    for driver in ["synaptics", "evdev"] {
        for path in [vendor, admin, main] {
            tree.file(path, &touchpad_class(driver));
            let found = get();
            assert_eq!(found.len(), 1, "{found:?}");
            assert_eq!(found[0]["evidence"][0]["path"], path);
            assert_eq!(found[0]["evidence"][0]["line"], 3);
            let message = found[0]["message"].as_str().unwrap();
            assert!(message.contains(&format!("xserver-xorg-input-{driver}")));
            assert!(!message.contains("Swipes from"));
            tree.remove(path);
        }
    }
    tree.file(vendor, &touchpad_class("synaptics"))
        .file(admin, &touchpad_class("libinput"));
    assert!(get().is_empty());
    tree.remove(admin);
    let before = get();
    install(&tree, &[I3_PACKAGE]);
    let with_helper = get();
    assert_eq!(
        with_helper[0]["message"].as_str().unwrap(),
        format!(
            "{}. Swipes from {I3_PACKAGE} also fail in the i3 session because the handler needs libinput",
            before[0]["message"].as_str().unwrap()
        )
    );
    tree.file(main, &touchpad_class("evdev"));
    let status = tree.read(STATUS).unwrap().replace(
        "Package: xserver-xorg-input-evdev",
        "Package: unrelated-input-provider",
    );
    tree.file(STATUS, &status);
    let missing = get();
    assert_eq!(missing.len(), 1, "{missing:?}");
    assert!(
        missing[0]["message"]
            .as_str()
            .unwrap()
            .contains("selects the evdev driver")
    );
    assert_eq!(
        missing[0]["fixes"][0]["summary"],
        format!("Review the touchpad Driver in {main}.")
    );
}

#[test]
fn sway_device_and_later_exact_bindings_beat_packaged_swipes() {
    let tree = with_gestures("sway-swipes-priority");
    tree.file(
        SWAY_PARTIAL,
        "bindgesture --exact swipe:4:left focus left\n\
         bindgesture --exact swipe:4:up focus up\n\
         bindgesture --exact swipe:4:down focus down\n",
    )
    .file(
        SWAY_HOME,
        &format!(
            "include {SWAY_CONFIG}\n\
             bindgesture --input-device=7:9:StudioPad swipe:4:left nop\n\
             bindgesture --exact swipe:4:up nop\n\
             bindgesture swipe:4:down nop\n"
        ),
    );
    let found = findings(&tree, "INPUT-011", "sway");
    assert_eq!(kinds(&found), ["overridden", "overridden", "no-effect"]);
    for (finding, (line, swipe)) in found.iter().zip([(2, "left"), (3, "up"), (4, "down")]) {
        assert_eq!(finding["evidence"][1]["path"], SWAY_HOME);
        assert_eq!(finding["evidence"][1]["line"], line);
        assert_eq!(finding["evidence"][2]["note"], format!("swipe:4:{swipe}"));
    }
}

#[test]
fn parity_reports_expansion_refusal_and_home_only_swipes() {
    let tree = with_gestures("gesture-command-parity");
    tree.file(
        I3_PARTIAL,
        &format!(
            "{HELPER}\
             set_from_resource $launch wm.guesture.swipe.four_left exec ilia\n\
             set_from_resource $style wm.guesture.swipe.three_up exec ilia -p apps\n\
             set_from_resource $broken wm.guesture.swipe.four_up definitely_invalid_gesture_command\n"
        ),
    )
    .file(
        SWAY_PARTIAL,
        "set $drawer ilia\n\
         set $ilia.stylesheet /etc/regolith/styles/desktop.css\n\
         set_from_resource $launch wm.guesture.swipe.four_left exec ilia\n\
         set_from_resource $style wm.guesture.swipe.three_up exec ilia -p apps\n\
         set_from_resource $broken wm.guesture.swipe.four_up definitely_invalid_gesture_command\n",
    )
    .file(
        I3_HOME,
        &format!(
            "include {I3_CONFIG}\nexec_always regolith-i3-touchpad-gestures swipe:5:right=\"focus right\"\n"
        ),
    )
    .file(
        SWAY_HOME,
        &format!("include {SWAY_CONFIG}\nbindgesture swipe:5:down focus down\n"),
    )
    .file(
        "/home/user/.config/regolith3/Xresources",
        "wm.guesture.swipe.four_left: exec $drawer\n\
         wm.guesture.swipe.three_up: exec ilia -p apps -t $ilia.stylesheet\n",
    );
    for session in ["i3", "sway"] {
        let found = findings(&tree, "INPUT-012", session);
        assert_eq!(found.len(), 3, "{found:#?}");
        let find = |kind| {
            found
                .iter()
                .find(|f| f["evidence"][0]["note"] == kind)
                .unwrap()
        };
        let variable = find("variable");
        let refused = find("refused");
        let one_session = find("one-session");
        assert_eq!(variable["evidence"][1]["note"], "swipe:4:left");
        assert_eq!(variable["evidence"][3]["note"], "$drawer");
        assert_eq!(refused["sessions"], json!([session]));
        assert_eq!(refused["evidence"][1]["note"], "swipe:4:up");
        assert_eq!(one_session["sessions"], json!([session]));
        assert_eq!(
            one_session["evidence"][2]["path"],
            if session == "i3" { I3_HOME } else { SWAY_HOME }
        );
    }
    tree.file(SWAY_HOME, "bindgesture swipe:5:down focus down\n");
    assert!(findings(&tree, "INPUT-012", "sway").is_empty());
}

#[test]
fn enabled_rwm_can_supply_parity_without_the_i3_helper_package() {
    let tree = Tree::new("gesture-rwm-parity");
    install(&tree, &[SWAY_PACKAGE]);
    tree.file(I3_CONFIG, "exec_always rwm gestures\n")
        .file(SWAY_CONFIG, &format!("include {SWAY_PARTIAL}\n"))
        .file(
            SWAY_PARTIAL,
            "set_from_resource $broken wm.guesture.swipe.three_right definitely_invalid_gesture_command\n",
        )
        .file("/usr/bin/rwm", "Usage: rwm gestures [--variable NAME=VALUE]");
    assert!(findings(&tree, "INPUT-012", "sway").is_empty());
    tree.file(
        "/etc/regolith/rwm/conf.d/47-gesture-client.toml",
        "[gestures]\nenabled = true\n",
    );
    let found = findings(&tree, "INPUT-012", "sway");
    assert_eq!(kinds(&found), ["refused"]);
    assert!(findings(&tree, "INPUT-010", "i3").is_empty());
    let status = tree.read(STATUS).unwrap();
    tree.file(STATUS, &status.replace(SWAY_PACKAGE, "other-input-tools"));
    assert!(findings(&tree, "INPUT-012", "sway").is_empty());
}

#[test]
fn parity_defers_launchers_reported_by_keyboard_and_xwayland_checks() {
    let tree = with_gestures("swipe-launcher-diagnostics");
    tree.file(
        I3_PARTIAL,
        &format!("{HELPER}set_from_resource $open wm.guesture.swipe.four_right exec ilia\n"),
    )
    .file(
        SWAY_PARTIAL,
        "set $program xcape\n\
         set_from_resource $open wm.guesture.swipe.four_right exec ilia\n",
    )
    .file(
        "/home/user/.config/regolith3/Xresources",
        "wm.guesture.swipe.four_right: exec $program\n",
    )
    .program("/usr/bin/xcape")
    .program("/usr/bin/wmctrl");
    assert_eq!(kinds(&findings(&tree, "INPUT-012", "sway")), ["variable"]);

    let desktop = "/home/user/.config/autostart/keyboard-bridge.desktop";
    tree.file(
        desktop,
        "[Desktop Entry]\nType=Application\nName=Keyboard bridge\nExec=xcape\n",
    );
    assert_eq!(findings(&tree, "KBD-014", "sway").len(), 1);
    assert!(findings(&tree, "INPUT-012", "sway").is_empty());
    tree.file(
        SWAY_CONFIG,
        &format!("include {SWAY_PARTIAL}\nxwayland disable\n"),
    );
    assert!(findings(&tree, "KBD-014", "sway").is_empty());
    tree.remove(desktop).file(
        SWAY_PARTIAL,
        "set $program wmctrl\n\
         set_from_resource $open wm.guesture.swipe.four_right exec ilia\n",
    );
    tree.file(
        SWAY_CONFIG,
        &format!("include {SWAY_PARTIAL}\nxwayland disable\n"),
    );
    assert_eq!(kinds(&findings(&tree, "INPUT-012", "sway")), ["variable"]);
    tree.file(
        SWAY_CONFIG,
        &format!("include {SWAY_PARTIAL}\nxwayland disable\nexec wmctrl\n"),
    );
    assert_eq!(findings(&tree, "XWL-002", "sway").len(), 1);
    assert!(findings(&tree, "INPUT-012", "sway").is_empty());
}

#[test]
fn parity_cites_the_partial_when_the_swipe_uses_its_default() {
    let tree = with_gestures("swipe-default-variable-origin");
    let resource =
        "set_from_resource $workspace wm.guesture.swipe.three_right workspace $gallery\n";
    tree.file(I3_PARTIAL, &format!("{HELPER}{resource}"))
        .file(SWAY_PARTIAL, &format!("{resource}set $gallery gallery\n"));
    let found = findings(&tree, "INPUT-012", "sway");
    assert_eq!(kinds(&found), ["variable"]);
    let evidence = &found[0]["evidence"];
    assert_eq!(evidence[2]["path"], SWAY_PARTIAL);
    assert_eq!(evidence[2]["line"], 1);
    assert_eq!(evidence[3]["note"], "$gallery");
}

#[test]
fn paired_home_swipes_stay_quiet_in_both_sessions() {
    let tree = with_gestures("paired-home-swipes");
    tree.file(
        I3_HOME,
        &format!(
            "include {I3_CONFIG}\nexec_always {I3_PACKAGE} 'swipe:5:down=workspace next' 'swipe:4:right=focus right'\n"
        ),
    )
    .file(
        SWAY_HOME,
        &format!(
            "include {SWAY_CONFIG}\nbindgesture swipe:5:down workspace next\nbindgesture swipe:4:right focus right\n"
        ),
    );
    for session in ["i3", "sway"] {
        assert!(findings(&tree, "INPUT-012", session).is_empty());
    }
    assert!(findings(&tree, "INPUT-011", "sway").is_empty());
}

#[test]
fn swipe_commands_and_key_bindings_use_the_same_sway_modes() {
    let tree = with_gestures("sway-swipe-command-modes");
    let commands = "bindsym Mod4+F8 mode sketch\n\
                    set_from_resource $sketch wm.guesture.swipe.three_left mode sketch\n";
    tree.file(SWAY_HOME, &format!("include {SWAY_CONFIG}\n{commands}"));
    assert_eq!(findings(&tree, "CFG-018", "sway").len(), 1);
    assert_eq!(kinds(&findings(&tree, "INPUT-012", "sway")), ["refused"]);
    tree.file(
        SWAY_HOME,
        &format!("include {SWAY_CONFIG}\nmode sketch {{\n}}\n{commands}"),
    );
    assert!(findings(&tree, "CFG-018", "sway").is_empty());
    assert!(findings(&tree, "INPUT-012", "sway").is_empty());
}

#[test]
fn second_handlers_preserve_launcher_evidence_and_session_rules() {
    let tree = with_gestures("other-gesture-launchers");
    let config = "exec /usr/bin/fusuma\nexec touchegg\nexec libinput-gestures-setup start\n\
                  exec libinput-gestures-setup status\nbindsym Mod4+g exec gebaar\n\
                  bindsym Mod4+F1 focus left\nbindsym Mod4+F2 exec ilia\n";
    let desktop = "/home/user/.config/autostart/swipe-listener.desktop";
    let unit = "/home/user/.config/systemd/user/gesture-listener.service";
    let link = "/home/user/.config/systemd/user/default.target.wants/gesture-listener.service";
    let touchegg = "/usr/lib/systemd/system/touchegg.service";
    let wants = "/etc/systemd/system/multi-user.target.wants/touchegg.service";
    tree.file(I3_CONFIG, &format!("include {I3_PARTIAL}\n{config}"))
        .file(SWAY_CONFIG, &format!("include {SWAY_PARTIAL}\n{config}"))
        .file(
            desktop,
            "[Desktop Entry]\nType=Application\nName=Swipe listener\nExec=fusuma\n",
        )
        .file(unit, "[Service]\nExecStart=/usr/bin/lisgd\n")
        .link(link, unit);
    for (session, wm_config, expected) in [("i3", I3_CONFIG, 5), ("sway", SWAY_CONFIG, 4)] {
        let found = findings(&tree, "INPUT-013", session);
        assert_eq!(found.len(), expected, "{found:?}");
        assert_eq!(kinds(&found), vec!["second-handler"; expected]);
        for (index, (program, path)) in [
            ("fusuma", desktop),
            ("gebaar", wm_config),
            ("libinput-gestures", wm_config),
            ("lisgd", link),
        ]
        .into_iter()
        .enumerate()
        {
            assert!(
                found[index]["message"]
                    .as_str()
                    .unwrap()
                    .starts_with(program)
            );
            assert_eq!(found[index]["evidence"][1]["path"], path);
        }
        assert_eq!(found[0]["evidence"][2]["path"], wm_config);
        assert_eq!(
            found[1]["evidence"][1]["note"],
            "Window manager exec binding"
        );
        assert_eq!(found[2]["evidence"].as_array().unwrap().len(), 2);
        assert_eq!(found[3]["evidence"][2]["path"], unit);
    }
    let duplicate = findings(&tree, "AUTO-002", "sway");
    assert_eq!(duplicate.len(), 1, "{duplicate:#?}");
    assert!(duplicate[0]["message"].as_str().unwrap().contains("fusuma"));
    let setup = format!("{config}exec libinput-gestures-setup autostart\n");
    tree.file(SWAY_CONFIG, &format!("include {SWAY_PARTIAL}\n{setup}"));
    let found = findings(&tree, "INPUT-013", "sway");
    assert_eq!(found[2]["evidence"].as_array().unwrap().len(), 3);
    tree.file(touchegg, "[Service]\nExecStart=touchegg --daemon\n");
    assert_eq!(findings(&tree, "INPUT-013", "i3").len(), 4);
    tree.link(wants, touchegg);
    let found = findings(&tree, "INPUT-013", "i3");
    assert_eq!(found.len(), 5, "{found:?}");
    assert_eq!(found[4]["evidence"][2]["path"], wants);
    let (_, plan) = tree.json(&["fix", "--dry-run", "--id", "INPUT-013"]);
    assert_eq!(plan["changes"], json!([]), "{plan:#}");
    assert!(!plan["manual"].as_array().unwrap().is_empty(), "{plan:#}");

    tree.file(unit, "[Service]\nExecStart=/usr/bin/touchegg\n");
    tree.file(I3_CONFIG, &format!("include {I3_PARTIAL}\n"));
    let found = findings(&tree, "INPUT-013", "i3");
    assert_eq!(found.len(), 1, "{found:#?}");
    assert!(found[0]["message"].as_str().unwrap().starts_with("fusuma"));

    tree.file(I3_CONFIG, config).file(SWAY_CONFIG, config);
    for session in ["i3", "sway"] {
        assert!(findings(&tree, "INPUT-013", session).is_empty());
    }
}

#[test]
fn rwm_dropins_use_the_session_config_home() {
    let tree = with_gestures("rwm-session-config-home");
    tree.file(I3_PARTIAL, "exec_always rwm gestures\n").file(
        "/usr/bin/rwm",
        "Usage: rwm gestures [--variable NAME=VALUE]",
    );
    let config = "/home/user/.config/regolith/rwm/conf.d/86-gesture-settings.toml";
    let alternate = "/home/user/laptop-settings/regolith/rwm/conf.d/86-gesture-settings.toml";
    tree.file(config, "[gestures]\nenabled = true\n")
        .file(alternate, "[gestures]\nenabled = false\n");
    tree.file(
        "/etc/environment",
        "XDG_CONFIG_HOME=/home/user/laptop-settings\n",
    );
    let found = findings(&tree, "INPUT-010", "i3");
    assert_eq!(kinds(&found), ["not-started"]);
    assert_eq!(found[0]["evidence"][2]["path"], alternate);
    tree.file("/etc/environment", "XDG_CONFIG_HOME=laptop-settings\n");
    assert!(findings(&tree, "INPUT-010", "i3").is_empty());
}

#[test]
fn libinput_gestures_reports_the_numeric_home_owners_group_membership() {
    let tree = with_gestures("gesture-input-group");
    tree.file("/home/user/.config/pad-owner", "")
        .file(I3_PARTIAL, &format!("{HELPER}exec libinput-gestures\n"));
    let uid = std::fs::metadata(tree.0.join("home/user")).unwrap().uid();
    tree.file(
        "/etc/passwd",
        &format!("trackpad:x:{uid}:972::/srv/desk-account:/bin/sh\n"),
    );
    for (group, kind) in [
        ("input:x:973:someone-else\n", "not-in-input-group"),
        ("input:x:972:\n", "second-handler"),
        ("input:x:973:trackpad\n", "second-handler"),
    ] {
        tree.file("/etc/group", group);
        assert_eq!(kinds(&findings(&tree, "INPUT-013", "i3")), [kind]);
    }
}

#[test]
fn second_handler_is_quiet_when_rwm_gestures_is_disabled() {
    let tree = with_gestures("second-handler-disabled-rwm");
    tree.file(
        I3_PARTIAL,
        "exec_always rwm gestures\nexec /usr/bin/fusuma\n",
    )
    .file(
        "/usr/bin/rwm",
        "Usage: rwm gestures [--variable NAME=VALUE]",
    )
    .file(
        "/etc/regolith/rwm/conf.d/92-internal-pad.toml",
        "[gestures]\nenabled = true\n",
    );
    assert_eq!(
        kinds(&findings(&tree, "INPUT-013", "i3")),
        ["second-handler"]
    );
    let setting = "/etc/regolith/rwm/conf.d/92-internal-pad.toml";
    tree.file(setting, "[gestures]\nenabled = false\n");
    assert_eq!(kinds(&findings(&tree, "INPUT-010", "i3")), ["not-started"]);
    assert!(findings(&tree, "INPUT-013", "i3").is_empty());

    tree.file(setting, "[gestures]\nenabled = true\n")
        .file("/usr/bin/rwm", "rwm without the gestures client");
    assert_eq!(kinds(&findings(&tree, "INPUT-010", "i3")), ["not-started"]);
    assert!(findings(&tree, "INPUT-013", "i3").is_empty());
}

#[test]
fn parity_is_quiet_when_the_only_i3_start_is_disabled() {
    let tree = with_gestures("parity-inactive-i3-handler");
    tree.file(
        SWAY_PARTIAL,
        "set_from_resource $bad wm.guesture.swipe.four_down rejected_swipe_command\n",
    );
    assert_eq!(kinds(&findings(&tree, "INPUT-012", "sway")), ["refused"]);
    tree.file(I3_PARTIAL, "exec_always rwm gestures\n").file(
        "/usr/bin/rwm",
        "Usage: rwm gestures [--variable NAME=VALUE]",
    );
    assert_eq!(kinds(&findings(&tree, "INPUT-010", "i3")), ["not-started"]);
    assert!(findings(&tree, "INPUT-012", "sway").is_empty());
}

#[test]
fn parity_compares_an_enabled_rwm_against_sway_without_an_uninstalled_helper() {
    let tree = Tree::new("parity-rwm-without-helper");
    install(&tree, &[SWAY_PACKAGE]);
    tree.file(
        I3_HOME,
        "exec_always rwm gestures\n\
         exec_always regolith-i3-touchpad-gestures swipe:5:right=\"focus right\" swipe:5:up=\"focus up\"\n",
    )
    .file(SWAY_CONFIG, &format!("include {SWAY_PARTIAL}\n"))
    .file(SWAY_PARTIAL, "bindgesture --exact swipe:4:left focus left\n")
    .file(
        SWAY_HOME,
        &format!("include {SWAY_CONFIG}\nbindgesture swipe:5:right focus right\n"),
    )
    .file("/usr/bin/rwm", "Usage: rwm gestures [--variable NAME=VALUE]")
    .file(
        "/etc/regolith/rwm/conf.d/96-replacement-client.toml",
        "[gestures]\nenabled = true\n",
    );
    assert!(findings(&tree, "INPUT-010", "i3").is_empty());
    assert!(findings(&tree, "INPUT-012", "i3").is_empty());
    let found = findings(&tree, "INPUT-012", "sway");
    assert_eq!(kinds(&found), ["one-session"]);
    assert_eq!(found[0]["evidence"][1]["note"], "swipe:5:right");
}
