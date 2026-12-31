use super::Tree;
use doctor_core::gvariant::{Type, Value};
use doctor_core::testutil::{Rpm, gvdb, rpm_database, variant};
use serde_json::{Value as Json, json};

const FLASHBACK: &str = "/usr/bin/gnome-flashback";
const INPUTD: &str = "/usr/bin/regolith-inputd";
const TABLET_MARKER: &str = "/org/gnome/desktop/peripherals/tablets/";
const TOUCH_MARKER: &str = "org.gnome.desktop.peripherals.touchscreen";
const TRACKBALL_MARKER: &str = "org.gnome.desktop.peripherals.trackball";
const FORK_MARKER: &str = "org.gnome.desktop.peripherals.tablet.stylus";
const USER_DB: &str = "/home/user/.config/dconf/user";
const SYSTEM_DB: &str = "/etc/dconf/db/site";
const PROFILE: &str = "/etc/dconf/profile/user";
const I3: &str = "/home/user/.config/regolith3/i3/config";
const SWAY: &str = "/home/user/.config/regolith3/sway/config";
const STATUS: &str = "/var/lib/dpkg/status";
const TOUCH_A: &str = "/org/gnome/desktop/peripherals/touchscreens/056a:0378/output";
const TOUCH_B: &str = "/org/gnome/desktop/peripherals/touchscreens/01c9:0002/output";
const TABLET: &str = "/org/gnome/desktop/peripherals/tablets/056a:0378/output";
const PAD_ACTION: &str = "/org/gnome/desktop/peripherals/tablets/056a:0378/buttonA/action";
const PAD_BINDING: &str = "/org/gnome/desktop/peripherals/tablets/056a:0378/buttonA/keybinding";
const STYLUS: &str = "/org/gnome/desktop/peripherals/stylus/7e4c/eraser-button-action";
const DEFAULT_STYLUS: &str =
    "/org/gnome/desktop/peripherals/stylus/default-056a:0378/button-keybinding";
const SCHEMAS: &str = "/usr/share/glib-2.0/schemas/devices.gschema.xml";
const INPUT_IDS: [&str; 4] = ["INPUT-006", "INPUT-007", "INPUT-008", "INPUT-009"];

fn device_schemas(tree: &Tree, eraser: bool) {
    let eraser_key = if eraser {
        "<key name='eraser-button-action' type='s'><default>'default'</default></key>"
    } else {
        ""
    };
    tree.file("/usr/share/glib-2.0/schemas/gschemas.compiled", "")
        .file(
            SCHEMAS,
            &format!(
                "<schemalist>
  <schema id='org.gnome.gnome-flashback' path='/org/gnome/gnome-flashback/'>
    <key name='input-settings' type='b'><default>true</default></key>
  </schema>
  <schema id='org.gnome.desktop.peripherals.tablet'>
    <key name='output' type='as'><default>['', '', '']</default></key>
    <key name='keep-aspect' type='b'><default>false</default></key>
  </schema>
  <schema id='org.gnome.desktop.peripherals.tablet.pad-button'>
    <key name='action' type='s'><default>'none'</default></key>
    <key name='keybinding' type='s'><default>''</default></key>
  </schema>
  <schema id='org.gnome.desktop.peripherals.tablet.stylus'>
    <key name='button-keybinding' type='s'><default>''</default></key>
    {eraser_key}
  </schema>
  <schema id='org.gnome.desktop.peripherals.touchscreen'>
    <key name='output' type='as'><default>['', '', '']</default></key>
  </schema>
  <schema id='org.gnome.desktop.peripherals.trackball' path='/org/gnome/desktop/peripherals/trackball/'>
    <key name='scroll-wheel-emulation-button' type='u'><default>0</default></key>
    <key name='scroll-wheel-emulation-button-lock' type='b'><default>false</default></key>
    <key name='middle-click-emulation' type='b'><default>false</default></key>
    <key name='accel-profile' type='s'><default>'default'</default></key>
  </schema>
  <schema id='org.gnome.desktop.peripherals.mouse' path='/org/gnome/desktop/peripherals/mouse/'>
    <key name='accel-profile' type='s'><default>'default'</default></key>
  </schema>
</schemalist>"
            ),
        );
}

fn tree(name: &str) -> Tree {
    let tree = Tree::new(name);
    tree.with_input_mirrors().program(FLASHBACK);
    device_schemas(&tree, true);
    tree
}

fn inputd(tree: &Tree, markers: &[&str]) {
    tree.file(INPUTD, &format!("#!/bin/sh\n# {}\n", markers.join(" ")));
}

fn driver(tree: &Tree, installed: bool) {
    let status = tree.read(STATUS).unwrap();
    let status = status
        .split("\nPackage: xserver-xorg-input-wacom")
        .next()
        .unwrap();
    let driver = if installed {
        "\nPackage: xserver-xorg-input-wacom\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.2\n"
    } else {
        ""
    };
    tree.file(STATUS, &format!("{status}{driver}"));
}

fn strings(values: &[&str]) -> Vec<u8> {
    variant(&Value::Array(
        Type::parse("as").unwrap(),
        values
            .iter()
            .map(|value| Value::String((*value).into()))
            .collect(),
    ))
}

fn setting(value: &str) -> Vec<u8> {
    variant(&Value::String(value.into()))
}

fn findings(tree: &Tree, id: &str) -> Vec<Json> {
    let (_, report) = tree.json(&["check", "--id", id]);
    assert!(report.get("failures").is_none(), "{report}");
    report["findings"].as_array().unwrap().clone()
}

fn evidence(finding: &Json, path: &str, text: &str) -> bool {
    finding["evidence"].as_array().unwrap().iter().any(|item| {
        item["path"] == path
            && item["note"]
                .as_str()
                .is_some_and(|note| note.contains(text))
    })
}

fn by_session<'a>(rows: &'a [Json], session: &str) -> Vec<&'a Json> {
    rows.iter()
        .filter(|row| row["sessions"] == json!([session]))
        .collect()
}

#[test]
fn tablet_warnings_follow_the_mirrors_and_the_effective_device_settings() {
    let tree = tree("tablet-mirrors");
    tree.file(PROFILE, "user-db:user\nsystem-db:site\n")
        .bytes(
            USER_DB,
            &gvdb(
                &[
                    (TABLET, strings(&["ACME", "Panel", "42"])),
                    (PAD_ACTION, setting("switch-monitor")),
                    (PAD_BINDING, setting("<Super>m")),
                    (STYLUS, setting("middle")),
                    (
                        "/org/gnome/desktop/peripherals/tablets/056a:0378/keep-aspect",
                        variant(&Value::Bool(false)),
                    ),
                    (
                        "/org/gnome/desktop/peripherals/tablets/056A:0378/output",
                        strings(&["ignored", "Panel", "1"]),
                    ),
                    (
                        "/org/gnome/desktop/peripherals/stylus/not-a-serial/button-keybinding",
                        setting("<Super>n"),
                    ),
                ],
                &[],
            ),
        )
        .bytes(
            SYSTEM_DB,
            &gvdb(&[(DEFAULT_STYLUS, setting("<Super>p"))], &[]),
        );
    let rows = findings(&tree, "INPUT-006");
    assert_eq!(by_session(&rows, "i3").len(), 4, "{rows:?}");
    assert_eq!(by_session(&rows, "sway").len(), 4, "{rows:?}");
    tree.file(
        SWAY,
        "input type:keyboard xkb_file /etc/xkb/tablet-station.xkb\n",
    );
    assert_eq!(findings(&tree, "INPUT-006"), rows);
    assert!(rows.iter().all(|row| row["severity"] == "warning"));
    assert!(
        by_session(&rows, "i3")
            .iter()
            .any(|row| evidence(row, FLASHBACK, "absent") && evidence(row, USER_DB, "output ="))
    );
    assert!(by_session(&rows, "sway").iter().any(|row| evidence(
        row,
        SYSTEM_DB,
        "default-056a:0378"
    ) && evidence(row, INPUTD, "event thread")));
    assert!(
        rows.iter()
            .all(|row| !evidence(row, USER_DB, "keep-aspect"))
    );

    tree.file(FLASHBACK, FORK_MARKER);
    inputd(&tree, &[TABLET_MARKER]);
    let rows = findings(&tree, "INPUT-006");
    let x11 = by_session(&rows, "i3");
    assert_eq!(x11.len(), 2, "{rows:?}");
    assert!(x11.iter().any(|row| evidence(
        row,
        STATUS,
        "xserver-xorg-input-wacom is not installed"
    ) && evidence(row, USER_DB, "keybinding")));
    assert!(
        x11.iter()
            .any(|row| evidence(row, USER_DB, "eraser-button-action"))
    );
    let sway = by_session(&rows, "sway");
    assert_eq!(sway.len(), 3, "{rows:?}");
    assert!(sway.iter().all(|row| evidence(row, INPUTD, "event thread")));

    inputd(&tree, &[TABLET_MARKER, TOUCH_MARKER]);
    driver(&tree, true);
    let rows = findings(&tree, "INPUT-006");
    let x11 = by_session(&rows, "i3");
    assert_eq!(x11.len(), 2, "{rows:?}");
    let pad = x11
        .iter()
        .find(|row| evidence(row, STATUS, "xserver-xorg-input-wacom is installed"))
        .unwrap();
    assert!(evidence(pad, USER_DB, "action ="));
    assert!(!evidence(pad, USER_DB, "keybinding"));
    assert!(
        by_session(&rows, "sway")
            .iter()
            .all(|row| !evidence(row, INPUTD, "event thread"))
    );
    device_schemas(&tree, false);
    assert_eq!(by_session(&findings(&tree, "INPUT-006"), "i3").len(), 1);

    tree.remove(FLASHBACK);
    let rows = findings(&tree, "INPUT-006");
    assert!(
        by_session(&rows, "i3")
            .iter()
            .all(|row| evidence(row, FLASHBACK, "absent"))
    );
}

#[test]
fn fork_pad_and_tool_commands_name_the_fedora_driver() {
    let tree = tree("tablet-rpm-driver");
    tree.file("/etc/os-release", "ID=fedora\nVERSION_ID=45\n")
        .file(FLASHBACK, FORK_MARKER)
        .file(I3, "exec xsetwacom set 16 Button 1 2\n")
        .bytes(
            USER_DB,
            &gvdb(
                &[
                    (PAD_ACTION, setting("keybinding")),
                    (PAD_BINDING, setting("<Super>p")),
                ],
                &[],
            ),
        );
    let rpm_db = "/usr/lib/sysimage/rpm/rpmdb.sqlite";
    tree.bytes(
        rpm_db,
        &rpm_database(&[Rpm::regolith("regolith-session-flashback")]),
    );
    for id in ["INPUT-006", "INPUT-009"] {
        let rows = findings(&tree, id);
        let x11 = by_session(&rows, "i3");
        assert_eq!(x11.len(), 1, "{rows:?}");
        assert!(evidence(
            x11[0],
            rpm_db,
            "xorg-x11-drv-wacom is not installed"
        ));
    }
}

#[test]
fn touchscreen_outputs_use_the_installed_handler_and_decimal_identifiers() {
    let tree = tree("touchscreen-selectors");
    tree.bytes(
        USER_DB,
        &gvdb(
            &[
                (TOUCH_A, strings(&["ACME", "Panel", "42", "HDMI-A-1"])),
                (TOUCH_B, strings(&["ACME", "Panel", "74"])),
            ],
            &[],
        ),
    );
    let rows = findings(&tree, "INPUT-007");
    assert_eq!(by_session(&rows, "i3").len(), 1, "{rows:?}");
    assert_eq!(by_session(&rows, "sway").len(), 2, "{rows:?}");
    assert!(evidence(by_session(&rows, "i3")[0], USER_DB, "056a:0378"));
    assert!(
        by_session(&rows, "sway")
            .iter()
            .all(|row| evidence(row, INPUTD, "event thread"))
    );

    tree.file(FLASHBACK, FORK_MARKER).file(
        SWAY,
        "input 1386:888:Drawing_Display map_to_output HDMI-A-2\n\
         input 0457:2:Other_Display map_to_region 0 0 1200 900\n\
         input 056a:0378:Drawing_Display map_to_output HDMI-A-3\n\
         input 66922:888:Drawing_Display map_to_output HDMI-A-4\n\
         input type:touch map_to_output DP-2\n\
         input * map_to_region 20 10 800 600\n",
    );
    inputd(&tree, &[TOUCH_MARKER]);
    let rows = findings(&tree, "INPUT-007");
    assert_eq!(rows.len(), 4, "{rows:?}");
    assert!(rows.iter().all(|row| row["sessions"] == json!(["sway"])));
    let at_line = |line| {
        rows.iter()
            .find(|row| row["evidence"][0]["line"] == line)
            .unwrap()
    };
    assert!(evidence(at_line(1), USER_DB, "056a:0378"));
    assert!(!evidence(at_line(1), USER_DB, "01c9:0002"));
    assert!(evidence(at_line(2), USER_DB, "01c9:0002"));
    assert!(!evidence(at_line(2), USER_DB, "056a:0378"));
    for line in [5, 6] {
        assert!(evidence(at_line(line), USER_DB, "056a:0378"));
        assert!(evidence(at_line(line), USER_DB, "01c9:0002"));
    }
}

#[test]
fn touchscreen_guidance_resets_and_restores_only_writable_user_output() {
    let tree = tree("touchscreen-guided");
    inputd(&tree, &[TOUCH_MARKER]);
    tree.file(SWAY, "input type:touch map_to_output HDMI-A-2\n");
    let value = strings(&["ACME", "Panel", "42"]);
    let db = gvdb(&[(TOUCH_A, value.clone())], &[]);
    tree.bytes(USER_DB, &db);
    let (_, plan) = tree.json(&["fix", "--dry-run", "--id", "INPUT-007"]);
    assert_eq!(plan["changes"], json!([]), "{plan}");
    let manual = plan["manual"].as_array().unwrap();
    let [step] = manual.as_slice() else {
        panic!("{plan}")
    };
    let key = "org.gnome.desktop.peripherals.touchscreen:/org/gnome/desktop/peripherals/touchscreens/056a:0378/ output";
    assert_eq!(step["command"], format!("gsettings reset {key}"));
    let monitor = "['ACME', 'Panel', '42']".replace('\'', "'\\''");
    assert_eq!(
        step["undo_command"],
        format!("gsettings set {key} '{monitor}'")
    );
    assert_eq!(
        findings(&tree, "INPUT-007")[0]["fixes"][0]["class"],
        "guided"
    );

    let (_, applied) = tree.json(&["fix", "--yes", "--id", "INPUT-007"]);
    assert!(applied["transaction"].is_null(), "{applied}");
    assert_eq!(std::fs::read(tree.host(USER_DB)).unwrap(), db);
    let undo = tree.doctor(&["undo"]);
    assert!(!undo.status.success(), "{undo:?}");
    assert_eq!(std::fs::read(tree.host(USER_DB)).unwrap(), db);
    // GSettings commands are guidance. Reflect the user's reset and undo in the offline tree.
    tree.bytes(USER_DB, &gvdb(&[], &[]));
    assert!(findings(&tree, "INPUT-007").is_empty());
    tree.bytes(USER_DB, &db);
    assert_eq!(findings(&tree, "INPUT-007").len(), 1);

    tree.file(PROFILE, "user-db:user\nsystem-db:site\n");
    for locks in [&[TOUCH_A][..], &[]] {
        if locks.is_empty() {
            tree.remove(USER_DB);
        }
        tree.bytes(SYSTEM_DB, &gvdb(&[(TOUCH_A, value.clone())], locks));
        let rows = findings(&tree, "INPUT-007");
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert!(evidence(&rows[0], SYSTEM_DB, "output ="));
        assert_eq!(rows[0]["fixes"][0]["class"], "report-only");
        let (_, plan) = tree.json(&["fix", "--dry-run", "--id", "INPUT-007"]);
        assert!(plan["manual"][0]["command"].is_null(), "{plan}");
        assert!(plan["manual"][0]["undo_command"].is_null(), "{plan}");
    }
}

#[test]
fn automatic_touchscreen_mapping_follows_order_across_blocks_and_includes() {
    let tree = tree("touchscreen-mapping-order");
    let include = "/etc/sway/touchscreen.conf";
    inputd(&tree, &[TOUCH_MARKER]);
    tree.bytes(USER_DB, &gvdb(&[(TOUCH_A, strings(&["", "", ""]))], &[]))
        .file(
            SWAY,
            "input 1386:888:Drawing_Display {\n  map_to_output DP-1\n}\n\
             include /etc/sway/touchscreen.conf\n\
             input 1386:888:Drawing_Display map_to_output\n\
             input 1386:888:Drawing_Display map_to_region 0 0 0 900\n",
        )
        .file(
            include,
            "input 1386:888:Drawing_Display map_to_region -10 +0 1200 900\n",
        );
    let rows = findings(&tree, "INPUT-007");
    let [row] = rows.as_slice() else {
        panic!("{rows:?}")
    };
    assert_eq!(row["evidence"][0]["path"], SWAY);
    assert_eq!(row["evidence"][0]["line"], 2);
    assert_eq!(row["evidence"][1]["path"], include);
    assert_eq!(row["evidence"][1]["line"], 1);
    assert!(evidence(row, USER_DB, "automatic"));

    tree.bytes(
        USER_DB,
        &gvdb(&[(TOUCH_A, strings(&["ACME", "Panel", "42"]))], &[]),
    );
    let rows = findings(&tree, "INPUT-007");
    assert!(!rows.is_empty());
    assert!(rows.iter().all(|row| {
        row["message"]
            .as_str()
            .unwrap()
            .contains("overridden by GNOME")
    }));
}

#[test]
fn trackball_reports_name_limits_and_profile_inheritance() {
    let tree = tree("trackball-profile");
    let values = [
        (
            "/org/gnome/desktop/peripherals/trackball/scroll-wheel-emulation-button",
            variant(&Value::Uint32(8)),
        ),
        (
            "/org/gnome/desktop/peripherals/trackball/scroll-wheel-emulation-button-lock",
            variant(&Value::Bool(true)),
        ),
        (
            "/org/gnome/desktop/peripherals/trackball/middle-click-emulation",
            variant(&Value::Bool(true)),
        ),
    ];
    tree.bytes(USER_DB, &gvdb(&values, &[]));
    let rows = findings(&tree, "INPUT-008");
    assert_eq!(
        by_session(&rows, "i3")
            .iter()
            .map(|row| row["severity"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["warning", "info"]
    );
    assert!(evidence(by_session(&rows, "sway")[0], INPUTD, "absent"));

    inputd(&tree, &[TRACKBALL_MARKER]);
    tree.file(
        SWAY,
        "input 0457:8:Desk_TrackBall scroll_button 9\n\
         input type:pointer scroll_method on_button_down\n\
         input * scroll_button_lock disabled\n\
         input 01c9:8:Desk_TrackBall middle_emulation disabled\n\
         input 457:8:Desk_Mouse scroll_button 9\n\
         input 457:8:Desk_TrackBall accel_profile flat\n",
    );
    let rows = findings(&tree, "INPUT-008");
    assert_eq!(by_session(&rows, "sway").len(), 3, "{rows:?}");
    let mut inherited = values.to_vec();
    inherited.push((
        "/org/gnome/desktop/peripherals/mouse/accel-profile",
        setting("adaptive"),
    ));
    tree.bytes(USER_DB, &gvdb(&inherited, &[]));
    let rows = findings(&tree, "INPUT-008");
    let sway = by_session(&rows, "sway");
    let mut actual: Vec<_> = sway
        .iter()
        .map(|row| {
            (
                row["evidence"][0]["line"].as_u64().unwrap(),
                row["severity"].as_str().unwrap(),
            )
        })
        .collect();
    actual.sort_unstable();
    assert_eq!(
        actual,
        [(1, "warning"), (2, "info"), (3, "info"), (6, "warning")]
    );
    let profile = sway
        .iter()
        .find(|row| row["evidence"][0]["line"] == 6)
        .unwrap();
    assert!(evidence(profile, USER_DB, "mouse accel-profile ="));
}

#[test]
fn touch_mapping_and_trackball_emulation_use_their_own_directives() {
    let tree = tree("mixed-device-directives");
    inputd(&tree, &[TOUCH_MARKER, TRACKBALL_MARKER]);
    tree.bytes(
        USER_DB,
        &gvdb(&[(TOUCH_A, strings(&["ORIEL", "Foldout", "d271"]))], &[]),
    )
    .file(
        SWAY,
        "input type:pointer middle_emulation enabled\n\
         input 1386:888:Studio_Trackball middle_emulation enabled\n\
         input type:touch map_to_output DVI-D-7\n\
         input type:touch\n",
    );
    let touch = findings(&tree, "INPUT-007");
    assert_eq!(touch.len(), 1, "{touch:?}");
    assert_eq!(touch[0]["evidence"][0]["line"], 3);
    let trackball = findings(&tree, "INPUT-008");
    assert_eq!(trackball.len(), 1, "{trackball:?}");
    assert_eq!(trackball[0]["evidence"][0]["line"], 2);
    assert!(evidence(&trackball[0], SCHEMAS, "middle-click-emulation"));

    let sway = tree.read(SWAY).unwrap();
    tree.file(
        SWAY,
        &format!("{sway}input type:keyboard xkb_file /etc/xkb/panel-keymap.xkb\n"),
    );
    assert_eq!(findings(&tree, "INPUT-007"), touch);
    assert_eq!(findings(&tree, "INPUT-008"), trackball);
}

#[test]
fn pen_command_findings_skip_system_autostart_and_read_only_invocations() {
    let tree = tree("command-source-filters");
    driver(&tree, true);
    tree.program("/usr/bin/xinput")
        .file(
            "/etc/xdg/autostart/panel-route-system.desktop",
            "[Desktop Entry]\nType=Application\nName=Panel Route System\nExec=xinput map-to-output 43 DVI-D-7\n",
        )
        .file(
            I3,
            "exec xsetwacom get 46 PressureCurve\n\
             exec xinput list-props 43\n\
             exec xinput map-to-output 43 DVI-D-7\n",
        );
    let rows = findings(&tree, "INPUT-009");
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!(evidence(&rows[0], I3, "xinput map-to-output 43 DVI-D-7"));
    assert_eq!(rows[0]["evidence"][0]["line"], 3);
    tree.file(SWAY, "input * xkb_file /etc/xkb/stylus-station.xkb\n");
    assert_eq!(findings(&tree, "INPUT-009"), rows);
}

#[test]
fn pen_commands_use_effective_bindings_login_and_autostart_once_per_place() {
    const PROFILE: &str = "/home/user/.xprofile";
    const RC: &str = "/home/user/.xsessionrc";
    const STARTUP: &str = "/home/user/.config/autostart/glass-panel-alignment.desktop";
    let tree = tree("pen-command-places");
    driver(&tree, true);
    tree.program("/usr/bin/xinput")
        .file(PROFILE, "xinput map-to-output 17 HDMI-A-1\n")
        .file(RC, "xinput set-float-prop 17 'Coordinate Transformation Matrix' 1 0 0 0 1 0 0 0 1\n")
        .file(STARTUP, "[Desktop Entry]\nType=Application\nName=Glass Panel Alignment\nExec=xinput map-to-output 17 DP-1\nOnlyShowIn=GNOME;\n")
        .file(I3, "exec xsetwacom set 17 Rotate half\n")
        .file(
            SWAY,
            "exec xinput set-prop 17 'Coordinate Transformation Matrix' 1 0 0 0 1 0 0 0 1\n\
             bindsym Mod4+F3 exec xinput map-to-output 17 DP-1\n\
             bindcode 65 exec xsetwacom set 17 Rotate half\n\
             bindswitch lid:on exec xinput map-to-output 17 DP-2\n\
             bindswitch lid:off exec xinput map-to-output 17 DP-3\n\
             unbindswitch lid:off\n\
             bindgesture swipe:3:left exec xinput map-to-output 17 DP-4\n\
             bindsym Mod4+Shift+F9 exec xinput map-to-output 17 DP-5; exec xinput map-to-output 17 DP-6\n",
        );
    let rows = findings(&tree, "INPUT-009");
    let x11 = by_session(&rows, "i3");
    assert_eq!(x11.len(), 3, "{rows:?}");
    for path in [PROFILE, RC, STARTUP] {
        assert!(
            x11.iter().any(|row| evidence(row, path, "xinput")),
            "{rows:?}"
        );
    }
    let sway = by_session(&rows, "sway");
    let mut lines: Vec<_> = sway
        .iter()
        .map(|row| {
            assert!(evidence(row, SWAY, "xinput") || evidence(row, SWAY, "xsetwacom"));
            assert!(row["message"].as_str().unwrap().contains("Xwayland"));
            row["evidence"][0]["line"].as_u64().unwrap()
        })
        .collect();
    lines.sort_unstable();
    assert_eq!(lines, [1, 2, 3, 4, 8], "{rows:?}");

    tree.file("/etc/X11/xinit/xinitrc-common", "");
    let xinit = findings(&tree, "INPUT-009");
    let x11 = by_session(&xinit, "i3");
    assert_eq!(x11.len(), 1, "{xinit:?}");
    assert!(evidence(x11[0], STARTUP, "xinput"));
    assert_eq!(by_session(&xinit, "sway"), sway);
    tree.dir("/etc/X11/Xsession.d");

    tree.file(FLASHBACK, FORK_MARKER);
    let rows = findings(&tree, "INPUT-009");
    let x11 = by_session(&rows, "i3");
    assert_eq!(x11.len(), 1, "{rows:?}");
    assert!(evidence(x11[0], I3, "Rotate"));
    tree.bytes(
        USER_DB,
        &gvdb(&[(TOUCH_A, strings(&["ACME", "Panel", "42"]))], &[]),
    );
    let rows = findings(&tree, "INPUT-009");
    let x11 = by_session(&rows, "i3");
    assert_eq!(x11.len(), 4, "{rows:?}");
    assert!(x11.iter().any(|row| evidence(row, USER_DB, "056a:0378")));
    driver(&tree, false);
    let rows = findings(&tree, "INPUT-009");
    assert!(by_session(&rows, "i3").iter().any(|row| evidence(
        row,
        STATUS,
        "wacom is not installed"
    )));
}

#[test]
fn device_checks_are_documented_and_selected_in_each_session() {
    let tree = tree("input-device-registration");
    for id in INPUT_IDS {
        let output = tree.doctor(&["explain", id]);
        assert!(output.status.success(), "{output:?}");
        let page = String::from_utf8(output.stdout).unwrap();
        assert!(page.starts_with(&format!("# {id}:")), "{page}");
        assert!(page.contains("implemented"), "{page}");
    }
    for session in ["i3", "sway"] {
        let (_, report) = tree.json(&["check", "--area", "input", "--session", session]);
        for id in INPUT_IDS {
            assert!(
                report["checks"].as_array().unwrap().contains(&json!(id)),
                "{report}"
            );
        }
    }
    for (name, version) in [
        ("early30", "0.8.0-1regolith-jammy"),
        ("early31", "0.9.6-1regolith-jammy"),
    ] {
        let tree = Tree::builtin(name, version);
        let (_, report) = tree.json(&["check", "--area", "input", "--session", "sway"]);
        let ids: Vec<_> = report["skipped"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["reason"] == "needs-3.2-session")
            .map(|row| row["id"].as_str().unwrap())
            .filter(|id| INPUT_IDS.contains(id))
            .collect();
        assert_eq!(ids, INPUT_IDS, "{report}");
    }
}
