use super::Tree;
use doctor_core::gvariant::Value;
use doctor_core::testutil::{Rpm, gvdb, rpm_database, variant};
use serde_json::{Value as Json, json};

const STATUS: &str = "/var/lib/dpkg/status";
const RPM_DB: &str = "/usr/lib/sysimage/rpm/rpmdb.sqlite";
const UNIT: &str = "/usr/lib/systemd/user/regolith-init-inputd.service";
const WANTS: &str =
    "/usr/lib/systemd/user/regolith-wayland.target.wants/regolith-init-inputd.service";
const INPUTD: &str = "/usr/bin/regolith-inputd";
const SESSION: &str = "/usr/share/gnome-session/sessions/regolith-x11.session";
const SWAY: &str = "/home/user/.config/regolith3/sway/config";
const I3: &str = "/home/user/.config/regolith3/i3/config";
const SCHEMAS: &str = "/usr/share/glib-2.0/schemas/input.gschema.xml";
const USER: &str = "/home/user/.config/dconf/user";
const SYSTEM: &str = "/etc/dconf/db/local";
const FLASHBACK: &str = "/org/gnome/gnome-flashback/input-settings";

impl Tree {
    pub(super) fn with_input_mirrors(&self) -> &Self {
        self.file(
            SESSION,
            "[GNOME Session]\nRequiredComponents=gnome-flashback;regolith-x11;\n",
        )
        .with_sway_inputd("0.6.1-1regolith-resolute")
    }

    pub(super) fn with_sway_inputd(&self, version: &str) -> &Self {
        let status = self.read(STATUS).unwrap();
        self.file(
            STATUS,
            &format!(
                "{status}\nPackage: regolith-inputd\nStatus: install ok installed\nArchitecture: amd64\nVersion: {version}\n"
            ),
        )
        .with_inputd_unit()
    }

    fn with_inputd_unit(&self) -> &Self {
        self.file(UNIT, "[Service]\nExecStart=/usr/bin/regolith-inputd\n")
            .program(INPUTD)
            .link(WANTS, UNIT)
    }

    fn with_input_schemas(&self) -> &Self {
        self.file("/usr/share/glib-2.0/schemas/gschemas.compiled", "")
            .file(
                SCHEMAS,
                "<schemalist>
  <schema id='org.gnome.gnome-flashback' path='/org/gnome/gnome-flashback/'>
    <key name='input-settings' type='b'><default>true</default></key>
  </schema>
  <schema id='org.gnome.desktop.peripherals.touchpad' path='/org/gnome/desktop/peripherals/touchpad/'>
    <key name='tap-to-click' type='b'><default>true</default></key>
    <key name='two-finger-scrolling-enabled' type='b'><default>true</default></key>
    <key name='edge-scrolling-enabled' type='b'><default>false</default></key>
    <key name='disable-while-typing' type='b'><default>true</default></key>
    <key name='send-events' type='s'><default>'enabled'</default></key>
    <key name='tap-and-drag' type='b'><default>true</default></key>
    <key name='tap-and-drag-lock' type='b'><default>false</default></key>
    <key name='middle-click-emulation' type='b'><default>false</default></key>
    <key name='left-handed' type='s'><default>'mouse'</default></key>
    <key name='click-method' type='s'><default>'fingers'</default></key>
    <key name='speed' type='d'><default>0.0</default><range min='-1' max='1'/></key>
    <key name='natural-scroll' type='b'><default>false</default></key>
    <key name='accel-profile' type='s'><default>'adaptive'</default></key>
  </schema>
  <schema id='org.gnome.desktop.peripherals.mouse' path='/org/gnome/desktop/peripherals/mouse/'>
    <key name='left-handed' type='b'><default>false</default></key>
    <key name='speed' type='d'><default>0.0</default><range min='-1' max='1'/></key>
    <key name='natural-scroll' type='b'><default>false</default></key>
    <key name='accel-profile' type='s'><default>'default'</default></key>
  </schema>
  <schema id='org.gnome.desktop.peripherals.keyboard' path='/org/gnome/desktop/peripherals/keyboard/'>
    <key name='repeat' type='b'><default>true</default></key>
    <key name='repeat-interval' type='u'><default>40</default></key>
    <key name='delay' type='u'><default>500</default></key>
  </schema>
</schemalist>
",
            )
    }
}

fn check(tree: &Tree, id: &str) -> Json {
    let (_, report) = tree.json(&["check", "--id", id]);
    assert!(report.get("failures").is_none(), "{report}");
    report
}

fn findings(tree: &Tree, id: &str) -> Vec<Json> {
    check(tree, id)["findings"].as_array().unwrap().clone()
}

fn plan(tree: &Tree, id: &str) -> Vec<Json> {
    let (_, plan) = tree.json(&["fix", "--dry-run", "--id", id]);
    assert_eq!(plan["changes"], json!([]), "{plan}");
    plan["manual"].as_array().unwrap().clone()
}

fn lines(found: &[Json], path: &str, session: &str) -> Vec<u64> {
    found
        .iter()
        .map(|f| {
            assert_eq!(f["sessions"], json!([session]), "{f}");
            assert_eq!(f["severity"], "warning");
            assert_eq!(f["evidence"][0]["path"], path);
            f["evidence"][0]["line"].as_u64().unwrap()
        })
        .collect()
}

#[test]
fn sway_directives_name_the_settings_that_override_them() {
    let tree = Tree::new("input-sway");
    tree.with_input_mirrors().with_input_schemas().file(
        SWAY,
        "input type:touchpad {
    tap disabled
    scroll_method edge
    dwt disabled
    events disabled_on_external_mouse
    drag disabled
    drag_lock enabled
    middle_emulation enabled
    left_handed enabled
    click_method button_areas
    accel_profile flat
}
input * natural_scroll enabled
input 1:2:USB_Mouse pointer_accel 0.5
input type:pointer accel_profile flat
input type:keyboard repeat_rate 50
input 1:3:USB_Keyboard repeat_delay 300
input type:keyboard repeat_rate 400
input type:touchpad scroll_method on_button_down
input type:touchpad tap enabled
input type:touchpad pointer_accel 2
input type:touchpad accel_profile custom
input type:tablet_tool pointer_accel 0.5
",
    );
    let found = findings(&tree, "INPUT-002");
    assert_eq!(
        lines(&found, SWAY, "sway"),
        [2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 14, 16, 17, 18, 19]
    );
    assert_eq!(found[0]["evidence"][1]["path"], SCHEMAS);
    assert_eq!(
        found[0]["message"],
        "tap disabled is overridden by regolith-inputd, which applies enabled on touchpad"
    );
    assert!(
        found[10]["message"]
            .as_str()
            .unwrap()
            .contains("disabled on touchpad, disabled on pointer")
    );
    assert!(
        found[7]["evidence"].as_array().unwrap().iter().any(|e| {
            e["note"]
                .as_str()
                .unwrap_or_default()
                .contains("peripherals.mouse left-handed")
        }),
        "{}",
        found[7]
    );
    let manual = plan(&tree, "INPUT-002");
    for (line, key, value) in [(16, "repeat-interval", 20), (17, "delay", 300)] {
        let item = manual.iter().find(|f| f["line"] == line).unwrap();
        assert_eq!(
            item["command"],
            format!("gsettings set org.gnome.desktop.peripherals.keyboard {key} 'uint32 {value}'")
        );
        assert_eq!(
            item["undo_command"],
            format!("gsettings reset org.gnome.desktop.peripherals.keyboard {key}")
        );
    }
    for line in [18, 19] {
        let item = manual.iter().find(|f| f["line"] == line).unwrap();
        assert!(item["command"].is_null(), "{item}");
    }
}

#[test]
fn sway_pointer_evidence_and_repairs_follow_the_dconf_profile() {
    const TAP: &str = "/org/gnome/desktop/peripherals/touchpad/tap-to-click";
    const OVERRIDE: &str = "/usr/share/glib-2.0/schemas/20_touchpad.gschema.override";
    let tree = Tree::new("input-origins");
    tree.with_input_mirrors()
        .with_input_schemas()
        .file(SWAY, "input type:touchpad tap disabled\n")
        .file(
            OVERRIDE,
            "[org.gnome.desktop.peripherals.touchpad]\ntap-to-click=true\n",
        );
    assert_eq!(
        findings(&tree, "INPUT-002")[0]["evidence"][1]["path"],
        OVERRIDE
    );

    let values = [(TAP, variant(&Value::Bool(true)))];
    tree.bytes(USER, &gvdb(&values, &[]));
    assert_eq!(findings(&tree, "INPUT-002")[0]["evidence"][1]["path"], USER);
    assert_eq!(
        plan(&tree, "INPUT-002")[0]["undo_command"],
        "gsettings set org.gnome.desktop.peripherals.touchpad tap-to-click true"
    );

    tree.file("/etc/dconf/profile/user", "user-db:user\nsystem-db:local\n")
        .bytes(SYSTEM, &gvdb(&values, &[TAP]));
    let found = findings(&tree, "INPUT-002");
    assert_eq!(found[0]["evidence"][1]["path"], SYSTEM);
    assert!(
        found[0]["evidence"][1]["note"]
            .as_str()
            .unwrap()
            .ends_with("(locked)")
    );
    assert_eq!(plan(&tree, "INPUT-002")[0]["reason"], "locked");

    tree.file("/etc/dconf/profile/user", "system-db:local\n")
        .bytes(SYSTEM, &gvdb(&values, &[]));
    assert_eq!(
        findings(&tree, "INPUT-002")[0]["evidence"][1]["path"],
        SYSTEM
    );
    assert_eq!(plan(&tree, "INPUT-002")[0]["reason"], "locked");

    let found = findings(&tree, "INPUT-002");
    tree.file(
        SWAY,
        "input type:touchpad tap disabled\ninput * xkb_file /etc/xkb/pointer-keymap.xkb\n",
    );
    assert_eq!(findings(&tree, "INPUT-002"), found);
}

#[test]
fn sway_overrides_require_a_current_mirror_and_user_config() {
    const DIRECTIVE: &str = "input type:touchpad tap disabled\n";
    let tree = Tree::new("input-config-layers");
    tree.with_input_schemas()
        .with_input_mirrors()
        .file("/etc/xdg/regolith3/sway/config", DIRECTIVE);
    assert!(findings(&tree, "INPUT-002").is_empty());
    tree.remove("/etc/xdg/regolith3/sway/config")
        .file(
            "/etc/regolith/sway/config",
            "include /usr/share/regolith/sway/config.d/*\n",
        )
        .file("/usr/share/regolith/sway/config.d/70_input", DIRECTIVE);
    assert!(findings(&tree, "INPUT-002").is_empty());
    tree.file(SWAY, DIRECTIVE);
    assert_eq!(lines(&findings(&tree, "INPUT-002"), SWAY, "sway"), [1]);
    let status = tree
        .read(STATUS)
        .unwrap()
        .replace("0.6.1-1regolith", "0.4.9-1regolith");
    tree.file(STATUS, &status);
    assert!(findings(&tree, "INPUT-002").is_empty());
    assert!(findings(&tree, "INPUT-005").is_empty());
}

#[test]
fn flashback_overrides_libinput_options_and_quoted_xinput_commands() {
    const XORG: &str = "/etc/X11/xorg.conf.d/90-touchpad.conf";
    const LOGIN: &str = "/home/user/.xsessionrc";
    let tree = Tree::new("input-x11");
    tree.with_input_mirrors().with_input_schemas()
        .file(XORG, r#"Section "InputClass"
    MatchIsTouchpad "on"
    Driver "libinput"
    Option "Tapping" "off"
    Option "ScrollMethod" "none"
    Option "DisableWhileTyping" "false"
    Option "AccelSpeed" "-0.5"
    Option "AccelProfile" "flat"
    Option "LeftHanded" "yes"
    Option "ClickMethod" "buttonareas"
    Option "SendEventsMode" "disabled-on-external-mouse"
EndSection
Section "InputClass"
    MatchIsTouchpad "yes"
    Driver "synaptics"
    Option "Tapping" "off"
EndSection
"#)
        .file("/etc/X11/xorg.conf", "Section \"InputClass\"\nMatchIsPointer \"1\"\nOption \"NaturalScrolling\" \"on\"\nEndSection\n")
        .file(I3, r#"exec --no-startup-id xinput set-prop "Mouse" "libinput Natural Scrolling Enabled" 1
exec xinput set-prop Mouse "libinput Natural Scrolling Enabled" 1
exec xinput set-prop "Mouse" 123 1
"#)
        .file(LOGIN, r#"# Apply my touchpad settings at login.
xinput set-prop "Touchpad" "libinput Natural Scrolling Enabled" 1 # reversed
xinput set-float-prop "Mouse" "libinput Accel Speed" 0.5
"#);
    let found = findings(&tree, "INPUT-003");
    for (path, expected) in [
        (XORG, &[4, 5, 6, 7, 8, 9, 10, 11][..]),
        ("/etc/X11/xorg.conf", &[3][..]),
        (I3, &[1][..]),
        (LOGIN, &[2, 3][..]),
    ] {
        let at_path: Vec<_> = found
            .iter()
            .filter(|f| f["evidence"][0]["path"] == path)
            .cloned()
            .collect();
        assert_eq!(lines(&at_path, path, "i3"), expected);
    }
    assert_eq!(found.len(), 12, "{found:?}");
    tree.file("/etc/X11/xinit/xinitrc-common", "");
    let xinit = findings(&tree, "INPUT-003");
    let expected: Vec<_> = found
        .into_iter()
        .filter(|f| f["evidence"][0]["path"] != LOGIN)
        .collect();
    assert_eq!(xinit, expected);
    tree.dir("/etc/X11/Xsession.d");
    tree.bytes(
        USER,
        &gvdb(&[(FLASHBACK, variant(&Value::Bool(false)))], &[]),
    );
    assert!(findings(&tree, "INPUT-003").is_empty());
    tree.remove(USER)
        .file(SESSION, "[GNOME Session]\nRequiredComponents=i3;\n");
    assert!(findings(&tree, "INPUT-003").is_empty());
}

#[test]
fn x11_commands_and_touchpad_keys_are_reported_for_the_affected_session() {
    const LOCK: &str = "/org/gnome/desktop/peripherals/touchpad/tap-and-drag-lock";
    const MIDDLE: &str = "/org/gnome/desktop/peripherals/touchpad/middle-click-emulation";
    let tree = Tree::new("input-parity");
    tree.with_input_mirrors()
        .with_input_schemas()
        .file(
            SWAY,
            r#"exec xinput set-prop "Touchpad" "libinput Tapping Enabled" 1
exec xset r rate 300 50 && xinput list
exec xset m 2 4
exec synclient TapButton1=1
exec syndaemon -i 1
bindsym $mod+p nop; focus left; exec xinput list
exec xset q
bindswitch lid:on exec xinput list
bindsym $mod+q [app_id="unclosed" exec xinput list
"#,
        )
        .file("/etc/dconf/profile/user", "user-db:user\nsystem-db:local\n")
        .bytes(USER, &gvdb(&[(MIDDLE, variant(&Value::Bool(true)))], &[]))
        .bytes(
            SYSTEM,
            &gvdb(&[(LOCK, variant(&Value::Bool(true)))], &[LOCK]),
        );
    let found = findings(&tree, "INPUT-004");
    assert_eq!(found.len(), 8, "{found:?}");
    let commands: Vec<_> = found
        .iter()
        .filter(|f| f["severity"] == "warning")
        .cloned()
        .collect();
    assert_eq!(lines(&commands, SWAY, "sway"), [1, 2, 3, 4, 5, 6]);
    for (finding, advice) in commands.iter().zip([
        "GNOME tap-to-click key",
        "GNOME repeat, repeat-interval and delay keys",
        "GNOME speed key",
        "touchpad key, such as tap-to-click",
        "GNOME disable-while-typing key",
        "pointer key, such as speed or natural-scroll",
    ]) {
        assert!(
            finding["fixes"][0]["summary"]
                .as_str()
                .unwrap()
                .contains(advice),
            "{finding}"
        );
    }
    for (key, path, locked) in [
        ("tap-and-drag-lock", SYSTEM, true),
        ("middle-click-emulation", USER, false),
    ] {
        let info = found
            .iter()
            .find(|f| {
                f["message"]
                    .as_str()
                    .unwrap()
                    .starts_with(&format!("The touchpad's {key} "))
            })
            .unwrap();
        assert_eq!(info["severity"], "info");
        assert_eq!(info["sessions"], json!(["i3"]));
        assert_eq!(info["evidence"][0]["path"], path);
        assert_eq!(
            info["evidence"][0]["note"]
                .as_str()
                .unwrap()
                .ends_with("(locked)"),
            locked
        );
    }
    let schema = tree.read(SCHEMAS).unwrap();
    tree.file(
        SCHEMAS,
        &schema.replace(" path='/org/gnome/desktop/peripherals/touchpad/'", ""),
    );
    assert_eq!(
        lines(&findings(&tree, "INPUT-004"), SWAY, "sway"),
        [1, 2, 3, 4, 5, 6]
    );

    let status = tree.read(STATUS).unwrap().replace(
        "Package: regolith-session-flashback",
        "Package: other-session",
    );
    tree.file(STATUS, &status);
    assert!(findings(&tree, "INPUT-004").is_empty());
}

#[test]
fn builtin_sway_skips_mirror_checks_but_keeps_commands_and_flashback_findings() {
    for (name, version) in [
        ("input-builtin-30", "0.9.6-1regolith-jammy"),
        ("input-builtin-31", "1.0.5-1regolith-jammy"),
    ] {
        let tree = Tree::builtin(name, version);
        let session = "/usr/share/gnome-session/sessions/regolith.session";
        tree.with_input_schemas()
            .with_sway_inputd("0.6.1-1regolith-jammy")
            .file(
                SWAY,
                "input type:touchpad tap disabled\nexec xset r rate 300 50\n",
            )
            .file(
                I3,
                "exec xinput set-prop \"Mouse\" \"libinput Natural Scrolling Enabled\" 1\n",
            )
            .bytes(
                USER,
                &gvdb(
                    &[(
                        "/org/gnome/desktop/peripherals/touchpad/tap-and-drag",
                        variant(&Value::Bool(false)),
                    )],
                    &[],
                ),
            );
        for id in ["INPUT-002", "INPUT-005"] {
            let report = check(&tree, id);
            assert_eq!(
                report["skipped"],
                json!([{ "id": id, "reason": "needs-3.2-session" }])
            );
            assert_eq!(report["findings"], json!([]));
        }
        assert_eq!(lines(&findings(&tree, "INPUT-004"), SWAY, "sway"), [2]);
        assert_eq!(lines(&findings(&tree, "INPUT-003"), I3, "i3"), [1]);

        tree.file(session, "[GNOME Session]\nRequiredComponents=i3;\n");
        assert_eq!(lines(&findings(&tree, "INPUT-005"), session, "i3"), [2]);
    }
}

#[test]
fn modern_sway_is_judged_alongside_builtin_i3() {
    let tree = Tree::builtin("input-mixed-layout", "0.9.6-1regolith-jammy");
    let status = tree
        .read(STATUS)
        .unwrap()
        .replace(
            "Package: regolith-session-sway\nStatus: install ok installed\nArchitecture: amd64\nVersion: 0.9.6",
            "Package: regolith-session-sway\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.3.1",
        );
    tree.file(STATUS, &status)
        .file(
            "/usr/share/wayland-sessions/regolith-wayland.desktop",
            "[Desktop Entry]\nName=Regolith\nExec=/usr/bin/regolith-session-wayland-launch\n",
        )
        .with_sway_inputd("0.6.1-1regolith-jammy")
        .with_input_schemas()
        .file(SWAY, "input type:touchpad tap disabled\n");
    let report = check(&tree, "INPUT-002");
    assert!(report["skipped"] == json!([]), "{report}");
    assert_eq!(
        lines(report["findings"].as_array().unwrap(), SWAY, "sway"),
        [1]
    );
    assert!(findings(&tree, "INPUT-005").is_empty());
}

#[test]
fn sway_mirror_names_the_package_unit_or_wants_entry_that_stops_it() {
    const USER_UNIT: &str = "/home/user/.config/systemd/user/regolith-init-inputd.service";
    const ADMIN_UNIT: &str = "/etc/systemd/user/regolith-init-inputd.service";
    let tree = Tree::new("inputd-unit");
    tree.file(
        SESSION,
        "[GNOME Session]\nRequiredComponents=gnome-flashback;regolith-x11;\n",
    );
    let problem = |path: &str, message: &str| {
        let found = findings(&tree, "INPUT-005");
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0]["sessions"], json!(["sway"]));
        assert_eq!(found[0]["severity"], "warning");
        assert_eq!(found[0]["evidence"][0]["path"], path);
        assert!(
            found[0]["message"].as_str().unwrap().contains(message),
            "{found:?}"
        );
        found[0].clone()
    };
    problem(STATUS, "regolith-inputd is not installed");
    tree.with_sway_inputd("0.5.0-1regolith-resolute")
        .remove(UNIT);
    problem(UNIT, "unit file is missing");
    tree.dir(UNIT);
    problem(UNIT, "has no usable ExecStart");
    std::fs::remove_dir(tree.host(UNIT)).unwrap();
    tree.file(UNIT, "");
    problem(UNIT, "is masked");
    tree.file(UNIT, "[Unit]\nDescription=Apply GNOME input settings\n");
    problem(UNIT, "has no usable ExecStart");
    tree.file(UNIT, "[Service]\nExecStart=/usr/local/bin/missing-inputd\n");
    let missing = problem(UNIT, "program /usr/local/bin/missing-inputd");
    assert_eq!(missing["evidence"][0]["line"], 2);

    tree.file(UNIT, "[Service]\nExecStart=/usr/bin/regolith-inputd\n")
        .link(ADMIN_UNIT, "/dev/null");
    problem(ADMIN_UNIT, "is masked");
    assert!(plan(&tree, "INPUT-005")[0]["command"].is_null());
    tree.link(USER_UNIT, "/dev/null");
    problem(USER_UNIT, "is masked");
    let manual = plan(&tree, "INPUT-005");
    assert_eq!(
        manual[0]["command"],
        "systemctl --user unmask regolith-init-inputd.service"
    );
    assert_eq!(
        manual[0]["undo_command"],
        "systemctl --user mask regolith-init-inputd.service"
    );

    tree.remove(USER_UNIT).remove(ADMIN_UNIT).remove(WANTS);
    problem(
        "/etc/systemd/user/regolith-wayland.target.wants/regolith-init-inputd.service",
        "Nothing wants",
    );
    tree.file(
        "/etc/systemd/user/regolith-wayland.target.d/10-other.conf",
        "[Unit]\nWants=other.service\n",
    )
    .file(
        "/etc/systemd/user/regolith-wayland.target.d/20-input.conf",
        "[Unit]\n# Start the GNOME input mirror with this target.\nWants=regolith-init-inputd.service\n",
    );
    assert!(findings(&tree, "INPUT-005").is_empty());
}

#[test]
fn sway_mirror_uses_native_and_noarch_rpm_versions() {
    let tree = Tree::new("inputd-rpm");
    tree.remove(STATUS)
        .file("/etc/os-release", "ID=fedora\nVERSION_ID=45\n")
        .with_input_schemas()
        .with_inputd_unit()
        .file(SWAY, "input type:touchpad tap disabled\n");
    let mut packages = vec![Rpm::new("rpm"), Rpm::regolith("regolith-session-sway")];
    tree.bytes(RPM_DB, &rpm_database(&packages));
    let missing = findings(&tree, "INPUT-005");
    assert_eq!(missing.len(), 1, "{missing:?}");
    assert_eq!(missing[0]["evidence"][0]["path"], RPM_DB);
    packages.push(Rpm {
        version: "9.0".into(),
        arch: Some("aarch64".into()),
        ..Rpm::regolith("regolith-inputd")
    });
    tree.bytes(RPM_DB, &rpm_database(&packages));
    assert_eq!(findings(&tree, "INPUT-005"), missing);
    packages.push(Rpm {
        version: "0.4.9".into(),
        ..Rpm::regolith("regolith-inputd")
    });
    tree.bytes(RPM_DB, &rpm_database(&packages));
    assert!(findings(&tree, "INPUT-005").is_empty());
    assert!(findings(&tree, "INPUT-002").is_empty());
    packages.push(Rpm {
        version: "0.5.0".into(),
        arch: Some("noarch".into()),
        ..Rpm::regolith("regolith-inputd")
    });
    tree.bytes(RPM_DB, &rpm_database(&packages));
    assert_eq!(lines(&findings(&tree, "INPUT-002"), SWAY, "sway"), [1]);

    // Without rpm's own record there is no native architecture to filter by.
    packages.retain(|p| p.name != "rpm");
    tree.bytes(RPM_DB, &rpm_database(&packages));
    assert_eq!(lines(&findings(&tree, "INPUT-002"), SWAY, "sway"), [1]);
}

#[test]
fn flashback_input_settings_can_be_reset_only_from_the_user_database() {
    let tree = Tree::new("input-flashback-setting");
    tree.with_input_mirrors().with_input_schemas();
    let values = [(FLASHBACK, variant(&Value::Bool(false)))];
    tree.bytes(USER, &gvdb(&values, &[]));
    let found = findings(&tree, "INPUT-005");
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["sessions"], json!(["i3"]));
    assert_eq!(found[0]["evidence"][0]["path"], USER);
    assert_eq!(
        found[0]["message"],
        "GNOME Flashback input-settings is false in the user's database"
    );
    let manual = plan(&tree, "INPUT-005");
    assert_eq!(
        manual[0]["command"],
        "gsettings reset org.gnome.gnome-flashback input-settings"
    );
    assert_eq!(
        manual[0]["undo_command"],
        "gsettings set org.gnome.gnome-flashback input-settings false"
    );

    tree.remove(USER)
        .file("/etc/dconf/profile/user", "user-db:user\nsystem-db:local\n")
        .bytes(SYSTEM, &gvdb(&values, &[]));
    let found = findings(&tree, "INPUT-005");
    assert_eq!(found[0]["evidence"][0]["path"], SYSTEM);
    assert_eq!(
        found[0]["message"],
        "GNOME Flashback input-settings is false in a system database"
    );
    assert!(plan(&tree, "INPUT-005")[0]["command"].is_null());

    tree.bytes(SYSTEM, &gvdb(&values, &[FLASHBACK]));
    assert_eq!(
        findings(&tree, "INPUT-005")[0]["message"],
        "GNOME Flashback input-settings is false in a system database (locked)"
    );
    assert!(plan(&tree, "INPUT-005")[0]["command"].is_null());

    tree.bytes(SYSTEM, &gvdb(&[], &[]));
    assert!(findings(&tree, "INPUT-005").is_empty());
}

#[test]
fn sway_mirror_values_follow_other_keys_and_gnome_nicknames() {
    let tree = Tree::new("input-mirror-values");
    tree.with_input_mirrors().with_input_schemas().file(
        SWAY,
        "input type:touchpad scroll_method two_finger
input type:touchpad left_handed disabled
input type:touchpad click_method clickfinger
input type:touchpad events enabled
input type:touchpad accel_profile adaptive
input type:keyboard repeat_rate 50
input type:touchpad tap_button_map lrm
",
    );
    let overrides = "/usr/share/glib-2.0/schemas/30_input.gschema.override";
    tree.file(
        overrides,
        "[org.gnome.desktop.peripherals.touchpad]
two-finger-scrolling-enabled=false
edge-scrolling-enabled=true
left-handed='left'
click-method='areas'
send-events='disabled'
accel-profile='flat'

[org.gnome.desktop.peripherals.keyboard]
repeat=false
",
    );
    let found = findings(&tree, "INPUT-002");
    assert_eq!(lines(&found, SWAY, "sway"), [1, 2, 3, 4, 5, 6]);
    for (finding, effective) in
        found
            .iter()
            .zip(["edge", "enabled", "button_areas", "disabled", "flat", "0"])
    {
        assert!(
            finding["message"]
                .as_str()
                .unwrap()
                .contains(&format!("applies {effective} on ")),
            "{finding}"
        );
    }
    let manual = plan(&tree, "INPUT-002");
    for (line, change) in [
        (1, "two-finger-scrolling-enabled true"),
        (3, "click-method"),
        (6, "repeat true"),
    ] {
        let item = manual.iter().find(|f| f["line"] == line).unwrap();
        assert!(item["command"].as_str().unwrap().contains(change), "{item}");
    }

    tree.file(
        overrides,
        "[org.gnome.desktop.peripherals.touchpad]
two-finger-scrolling-enabled=false
left-handed='right'
click-method='none'
send-events='disabled-on-external-mouse'

[org.gnome.desktop.peripherals.keyboard]
repeat=false
",
    );
    let found = findings(&tree, "INPUT-002");
    assert_eq!(lines(&found, SWAY, "sway"), [1, 3, 4, 6]);
    for (finding, effective) in
        found
            .iter()
            .zip(["none", "none", "disabled_on_external_mouse", "0"])
    {
        assert!(
            finding["message"]
                .as_str()
                .unwrap()
                .contains(&format!("applies {effective} on ")),
            "{finding}"
        );
    }

    let schema = tree.read(SCHEMAS).unwrap();
    tree.file(
        SCHEMAS,
        &schema.replace(
            "    <key name='repeat-interval' type='u'><default>40</default></key>\n",
            "",
        ),
    );
    let manual = plan(&tree, "INPUT-002");
    let repeat = manual.iter().find(|f| f["line"] == 6).unwrap();
    assert!(repeat["command"].is_null(), "{repeat}");
}

#[test]
fn one_xinput_line_proposes_only_consistent_gsettings_changes() {
    let tree = Tree::new("input-conflicting-requests");
    tree.with_input_mirrors().with_input_schemas().file(
        "/home/user/.xprofile",
        r#"xinput set-float-prop "Mouse" "libinput Accel Speed" 0.5 && xinput set-float-prop "Mouse" "libinput Accel Speed" 0.5
xinput set-float-prop "Mouse" "libinput Accel Speed" 0.5 && xinput set-float-prop "Mouse" "libinput Accel Speed" -0.5
xinput set-float-prop "Mouse" "libinput Accel Speed" 1.5
xinput set-prop "Mouse" "libinput Accel Profile Enabled" 0 1
"#,
    );
    let found = findings(&tree, "INPUT-003");
    assert_eq!(lines(&found, "/home/user/.xprofile", "i3"), [1, 2, 3, 4]);
    assert!(
        found[3]["message"]
            .as_str()
            .unwrap()
            .contains("applies default on pointer")
    );
    let manual = plan(&tree, "INPUT-003");
    let first = manual.iter().find(|f| f["line"] == 1).unwrap();
    assert_eq!(
        first["command"],
        "gsettings set org.gnome.desktop.peripherals.mouse speed 0.5"
    );
    for line in [2, 3] {
        let item = manual.iter().find(|f| f["line"] == line).unwrap();
        assert!(item["command"].is_null(), "{item}");
    }
    tree.file("/etc/X11/xinit/xinitrc-common", "");
    assert!(findings(&tree, "INPUT-003").is_empty());
}

#[test]
fn unexpected_schema_values_leave_unmodelled_properties_alone() {
    let tree = Tree::new("input-schema-variants");
    tree.with_input_mirrors().with_input_schemas().file(
        SWAY,
        "input type:touchpad scroll_method edge
input type:touchpad left_handed enabled
input type:touchpad click_method clickfinger
input type:touchpad events enabled
input type:touchpad accel_profile adaptive
input type:touchpad tap disabled
input type:keyboard repeat_rate 50
",
    );
    let schema = tree.read(SCHEMAS).unwrap();
    tree.file(
        SCHEMAS,
        &schema
            .replace(
                "edge-scrolling-enabled' type='b'><default>false",
                "edge-scrolling-enabled' type='s'><default>'other'",
            )
            .replace(
                "tap-to-click' type='b'><default>true",
                "tap-to-click' type='s'><default>'other'",
            )
            .replace(
                "repeat-interval' type='u'><default>40",
                "repeat-interval' type='s'><default>'other'",
            )
            .replace("<default>'mouse'</default>", "<default>'other'</default>")
            .replace("<default>'fingers'</default>", "<default>'other'</default>")
            .replace("<default>'enabled'</default>", "<default>'other'</default>")
            .replace(
                "<default>'adaptive'</default>",
                "<default>'other'</default>",
            ),
    );
    assert!(findings(&tree, "INPUT-002").is_empty());

    tree.file(
        SCHEMAS,
        &schema.replace("type='b'><default>false", "type='s'><default>'other'"),
    );
    assert_eq!(lines(&findings(&tree, "INPUT-002"), SWAY, "sway"), [6, 7]);
}

#[test]
fn flashback_overrides_and_defaults_point_to_the_files_that_supply_them() {
    let tree = Tree::new("input-flashback-origins");
    let overrides = "/usr/share/glib-2.0/schemas/30_flashback.gschema.override";
    tree.with_input_mirrors().with_input_schemas().file(
        overrides,
        "[org.gnome.gnome-flashback]\ninput-settings=false\n",
    );
    for (path, origin) in [
        (overrides, "a vendor override"),
        (SCHEMAS, "the schema default"),
    ] {
        let found = findings(&tree, "INPUT-005");
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0]["evidence"][0]["path"], path);
        assert_eq!(
            found[0]["message"],
            format!("GNOME Flashback input-settings is false in {origin}")
        );
        assert!(plan(&tree, "INPUT-005")[0]["command"].is_null());
        if path == overrides {
            let schema = tree.read(SCHEMAS).unwrap().replace(
                "input-settings' type='b'><default>true",
                "input-settings' type='b'><default>false",
            );
            tree.remove(overrides).file(SCHEMAS, &schema);
        }
    }
}

#[test]
fn an_unreadable_login_script_fails_only_the_x11_override_check() {
    let tree = Tree::new("input-looped-xprofile");
    tree.with_input_mirrors()
        .with_input_schemas()
        .link("/home/user/.xprofile", ".xprofile");
    let (_, report) = tree.json(&["check", "--id", "INPUT-002", "--id", "INPUT-003"]);
    assert_eq!(report["findings"], json!([]));
    let failures = report["failures"].as_array().unwrap();
    assert_eq!(failures.len(), 1, "{report}");
    assert_eq!(failures[0]["id"], "INPUT-003");
    assert!(
        failures[0]["message"]
            .as_str()
            .unwrap()
            .contains("/home/user/.xprofile")
    );
}
