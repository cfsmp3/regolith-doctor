use super::Tree;
use doctor_core::gvariant::{Type, Value};
use doctor_core::testutil::{Rpm, gvdb, rpm_database, variant};
use serde_json::{Value as Json, json};

const STATUS: &str = "/var/lib/dpkg/status";
const X11_SESSION: &str = "/usr/share/gnome-session/sessions/regolith-x11.session";
const FLASHBACK: &str = "/usr/bin/gnome-flashback";
const INPUTD: &str = "/usr/bin/regolith-inputd";
const SCHEMA: &str = "/usr/share/glib-2.0/schemas/input-methods.gschema.xml";
const OVERRIDE: &str = "/usr/share/glib-2.0/schemas/50-input-methods.gschema.override";
const DCONF: &str = "/home/user/.config/dconf/user";
const XRES: &str = "/home/user/.config/regolith3/Xresources";
const OPT_IN: &str = "regolith.experimental.ibus";
const I3: &str = "/home/user/.config/regolith3/i3/config";
const SWAY: &str = "/home/user/.config/regolith3/sway/config";
const UNIT: &str = "/usr/lib/systemd/user/org.freedesktop.IBus.session.GNOME.service";
const HOME_UNIT: &str =
    "/home/user/.config/systemd/user/org.freedesktop.IBus.session.GNOME.service";
const COMPONENT: &str = "/usr/share/ibus/component/hangul.xml";

fn input_methods(name: &str) -> Tree {
    let tree = Tree::new(name);
    tree.file(
        X11_SESSION,
        "[GNOME Session]\nRequiredComponents=gnome-flashback;regolith-x11;\n",
    )
    .file("/usr/share/glib-2.0/schemas/gschemas.compiled", "")
    .file(
        SCHEMA,
        "<schemalist>
  <schema id='org.gnome.gnome-flashback' path='/org/gnome/gnome-flashback/'>
    <key name='input-sources' type='b'><default>true</default></key>
  </schema>
  <schema id='org.gnome.desktop.input-sources' path='/org/gnome/desktop/input-sources/'>
    <key name='sources' type='a(ss)'><default>[]</default></key>
  </schema>
  <schema id='org.gnome.desktop.wm.keybindings' path='/org/gnome/desktop/wm/keybindings/'>
    <key name='switch-input-source' type='as'><default>['&lt;Alt&gt;&lt;Super&gt;BackSpace']</default></key>
    <key name='switch-input-source-backward' type='as'><default>['&lt;Shift&gt;&lt;Alt&gt;&lt;Super&gt;BackSpace']</default></key>
  </schema>
</schemalist>\n",
    );
    tree
}

fn install(tree: &Tree, packages: &[&str]) {
    let mut status = tree.read(STATUS).unwrap();
    for package in packages {
        status.push_str(&format!(
            "Package: {package}\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.0-1\n\n"
        ));
    }
    tree.file(STATUS, &status);
}

fn fedora(tree: &Tree, packages: &[Rpm]) {
    tree.remove(STATUS)
        .file("/etc/os-release", "ID=fedora\nVERSION_ID=45\n")
        .bytes(
            "/usr/lib/sysimage/rpm/rpmdb.sqlite",
            &rpm_database(packages),
        );
}

fn sources(tree: &Tree, entries: &str) {
    tree.file(
        OVERRIDE,
        &format!("[org.gnome.desktop.input-sources]\nsources={entries}\n"),
    );
}

fn hangul(tree: &Tree) {
    sources(tree, "[('ibus', 'hangul')]");
    tree.file(
        COMPONENT,
        "<component><engines><engine><name>hangul</name></engine></engines></component>",
    );
}

fn deb_unit(tree: &Tree) {
    tree.file(UNIT, "[Service]\nExecStart=/usr/bin/ibus-daemon\n")
        .file(
            &format!("{UNIT}.d/regolith-wayland.conf"),
            "[Unit]\nConditionEnvironment=!XDG_SESSION_DESKTOP=regolith-wayland\n",
        );
}

fn step_aside(tree: &Tree) {
    tree.file(
        &format!("{UNIT}.d/regolith-x11.conf"),
        "[Service]\nExecCondition=/bin/sh -c '! busctl --user status org.freedesktop.IBus >/dev/null'\n",
    );
}

fn findings(tree: &Tree, id: &str) -> Vec<Json> {
    let (_, report) = tree.json(&["check", "--id", id]);
    assert!(report.get("failures").is_none(), "{report}");
    report["findings"].as_array().unwrap().clone()
}

fn message(finding: &Json) -> &str {
    finding["message"].as_str().unwrap()
}

fn evidence(finding: &Json) -> Vec<(&str, Option<u64>)> {
    finding["evidence"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| (item["path"].as_str().unwrap(), item["line"].as_u64()))
        .collect()
}

#[test]
fn missing_ibus_is_reported_per_source_in_each_managed_session() {
    let tree = input_methods("input-method-missing-ibus");
    install(&tree, &["regolith-inputd"]);
    sources(
        &tree,
        "[('xkb', 'us'), ('ibus', 'hangul'), ('ibus', 'anthy')]",
    );
    let found = findings(&tree, "KBD-006");
    assert_eq!(found.len(), 4, "{found:?}");
    for session in ["i3", "sway"] {
        for engine in ["hangul", "anthy"] {
            assert_eq!(
                found
                    .iter()
                    .filter(|f| {
                        f["sessions"] == json!([session])
                            && f["severity"] == "warning"
                            && message(f).contains(engine)
                            && message(f).contains("the ibus package is not installed")
                            && evidence(f) == [(OVERRIDE, Some(2))]
                    })
                    .count(),
                1,
                "{found:?}",
            );
        }
    }

    tree.file(
        X11_SESSION,
        "[GNOME Session]\nRequiredComponents=regolith-x11;\n",
    );
    let found = findings(&tree, "KBD-006");
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(found.iter().all(|f| f["sessions"] == json!(["sway"])));
    tree.file(
        X11_SESSION,
        "[GNOME Session]\nRequiredComponents=gnome-flashback;regolith-x11;\n",
    )
    .file(
        "/usr/share/glib-2.0/schemas/60-flashback.gschema.override",
        "[org.gnome.gnome-flashback:GNOME-Flashback]\ninput-sources=false\n",
    );
    assert_eq!(findings(&tree, "KBD-006"), found);
    fedora(
        &tree,
        &[
            Rpm::new("rpm"),
            Rpm::regolith("regolith-session-flashback"),
            Rpm::regolith("regolith-session-sway"),
            Rpm::regolith("regolith-inputd"),
        ],
    );
    assert_eq!(findings(&tree, "KBD-006"), found);

    tree.bytes(
        "/usr/lib/sysimage/rpm/rpmdb.sqlite",
        &rpm_database(&[
            Rpm::new("rpm"),
            Rpm::regolith("regolith-session-flashback"),
            Rpm::regolith("regolith-session-sway"),
        ]),
    );
    assert!(findings(&tree, "KBD-006").is_empty());
}

#[test]
fn an_engine_missing_from_static_components_has_dconf_evidence() {
    let tree = input_methods("input-method-missing-engine");
    install(&tree, &["ibus"]);
    hangul(&tree);
    let selected = Value::Array(
        Type::parse("a(ss)").unwrap(),
        vec![Value::Tuple(vec![
            Value::String("ibus".into()),
            Value::String("anthy".into()),
        ])],
    );
    tree.bytes(
        DCONF,
        &gvdb(
            &[(
                "/org/gnome/desktop/input-sources/sources",
                variant(&selected),
            )],
            &[],
        ),
    );
    let found = findings(&tree, "KBD-006");
    let [finding] = found.as_slice() else {
        panic!("{found:?}")
    };
    assert_eq!(finding["sessions"], json!(["i3"]));
    assert!(message(finding).contains("anthy"));
    assert!(message(finding).contains("no installed IBus component"));
    assert_eq!(evidence(finding), [(DCONF, None)]);

    tree.file(
        "/usr/share/ibus/component/anthy.xml",
        "<component><engines exec='ibus-engine-anthy --xml'/></component>",
    );
    assert!(findings(&tree, "KBD-006").is_empty());
}

#[test]
fn the_ibus_unit_reports_missing_and_admin_masked_paths() {
    let tree = input_methods("input-method-unit-missing");
    install(&tree, &["ibus"]);
    hangul(&tree);
    tree.program(FLASHBACK);
    let admin = "/etc/systemd/user/org.freedesktop.IBus.session.GNOME.service";
    for (path, problem) in [(HOME_UNIT, "missing"), (admin, "masked")] {
        let found = findings(&tree, "KBD-007");
        let [finding] = found.as_slice() else {
            panic!("{found:?}")
        };
        assert_eq!(finding["severity"], "error");
        assert_eq!(finding["sessions"], json!(["i3"]));
        assert!(message(finding).contains(problem));
        assert_eq!(evidence(finding), [(path, None), (OVERRIDE, Some(2))]);
        let (_, plan) = tree.json(&["fix", "--dry-run", "--id", "KBD-007"]);
        assert_eq!(plan["changes"], json!([]), "{plan}");
        assert_eq!(plan["manual"][0]["id"], "KBD-007", "{plan}");
        deb_unit(&tree);
        tree.file(admin, "");
    }
}

#[test]
fn a_user_ibus_unit_mask_moves_as_a_file_or_link_and_undo_restores_it() {
    let tree = input_methods("input-method-unit-mask");
    install(&tree, &["ibus"]);
    hangul(&tree);
    deb_unit(&tree);
    tree.program(FLASHBACK);
    let disabled = format!("{HOME_UNIT}.disabled");
    for link in [false, true] {
        if link {
            tree.link(HOME_UNIT, "/dev/null");
        } else {
            tree.file(HOME_UNIT, "");
        }
        let found = findings(&tree, "KBD-007");
        let [finding] = found.as_slice() else {
            panic!("{found:?}")
        };
        assert_eq!(finding["severity"], "error");
        assert!(message(finding).contains("masked"));
        assert_eq!(evidence(finding), [(HOME_UNIT, None), (OVERRIDE, Some(2))]);
        let (code, applied) = tree.json(&["fix", "--yes", "--id", "KBD-007"]);
        assert_eq!(code, 0, "{applied}");
        assert_eq!(applied["applied"].as_array().unwrap().len(), 1, "{applied}");
        assert!(!tree.exists(HOME_UNIT));
        if link {
            assert_eq!(
                tree.host(&disabled).read_link().unwrap().to_str(),
                Some("/dev/null")
            );
        } else {
            assert!(!tree.is_link(&disabled));
            assert_eq!(tree.read(&disabled).as_deref(), Some(""));
        }
        assert!(findings(&tree, "KBD-007").is_empty());
        assert_eq!(tree.doctor(&["undo"]).status.code(), Some(0));
        assert!(!tree.exists(&disabled));
        if link {
            assert_eq!(
                tree.host(HOME_UNIT).read_link().unwrap().to_str(),
                Some("/dev/null")
            );
        } else {
            assert_eq!(tree.read(HOME_UNIT).as_deref(), Some(""));
            tree.remove(HOME_UNIT);
        }
    }
}

#[test]
fn the_user_drop_in_fix_moves_the_file_with_the_excluding_condition() {
    let tree = input_methods("input-method-user-condition");
    install(&tree, &["ibus"]);
    hangul(&tree);
    deb_unit(&tree);
    tree.program(FLASHBACK);
    let drop_in = format!("{HOME_UNIT}.d/10-off.conf");
    let content = "[Unit]\nConditionEnvironment=!XDG_SESSION_DESKTOP=regolith-x11\n";
    tree.file(&drop_in, content);
    let found = findings(&tree, "KBD-007");
    let [finding] = found.as_slice() else {
        panic!("{found:?}")
    };
    assert_eq!(finding["severity"], "error");
    assert!(message(finding).contains("excludes this session"));
    assert_eq!(
        evidence(finding),
        [(drop_in.as_str(), Some(2)), (OVERRIDE, Some(2))]
    );
    let (code, applied) = tree.json(&["fix", "--yes", "--id", "KBD-007"]);
    assert_eq!(code, 0, "{applied}");
    assert!(!tree.exists(&drop_in));
    assert_eq!(
        tree.read(&format!("{drop_in}.disabled")).as_deref(),
        Some(content)
    );
    assert!(findings(&tree, "KBD-007").is_empty());
}

#[test]
fn flashback_and_the_deb_unit_compete_until_the_x11_drop_in_is_installed() {
    let tree = input_methods("input-method-unit-starts");
    install(&tree, &["ibus"]);
    deb_unit(&tree);
    hangul(&tree);
    assert!(findings(&tree, "KBD-007").is_empty());
    tree.file(FLASHBACK, "Failed to launch ibus-daemon");
    let found = findings(&tree, "KBD-007");
    let [finding] = found.as_slice() else {
        panic!("{found:?}")
    };
    assert_eq!(finding["severity"], "info");
    assert!(message(finding).contains("same bus name"));
    assert_eq!(evidence(finding), [(UNIT, None), (OVERRIDE, Some(2))]);

    fedora(
        &tree,
        &[
            Rpm::new("rpm"),
            Rpm::regolith("regolith-session-flashback"),
            Rpm::regolith("regolith-session-sway"),
            Rpm::new("ibus"),
        ],
    );
    assert_eq!(findings(&tree, "KBD-007"), found);
    step_aside(&tree);
    assert!(findings(&tree, "KBD-007").is_empty());
    let flashback_settings = "/usr/share/glib-2.0/schemas/60-flashback.gschema.override";
    tree.remove(&format!("{UNIT}.d/regolith-x11.conf")).file(
        flashback_settings,
        "[org.gnome.gnome-flashback:GNOME-Flashback]\ninput-sources=false\n",
    );
    assert!(findings(&tree, "KBD-007").is_empty());
    tree.remove(flashback_settings);
    assert_eq!(findings(&tree, "KBD-007"), found);
    sources(&tree, "[]");
    assert!(findings(&tree, "KBD-007").is_empty());
}

#[test]
fn sway_opt_in_uses_the_resource_line_or_the_origin_of_sources() {
    let tree = input_methods("input-method-opt-in");
    install(&tree, &["ibus", "regolith-inputd"]);
    hangul(&tree);
    tree.file(INPUTD, OPT_IN);
    let found = findings(&tree, "KBD-008");
    let [finding] = found.as_slice() else {
        panic!("{found:?}")
    };
    assert_eq!(finding["severity"], "warning");
    assert_eq!(finding["sessions"], json!(["sway"]));
    assert!(message(finding).contains(OPT_IN));
    assert_eq!(evidence(finding), [(OVERRIDE, Some(2))]);

    for value in ["1", "yes"] {
        tree.file(XRES, &format!("! Input methods\n{OPT_IN}: {value}\n"));
        let found = findings(&tree, "KBD-008");
        let [finding] = found.as_slice() else {
            panic!("{value}: {found:?}")
        };
        assert_eq!(evidence(finding), [(XRES, Some(2))]);
        assert_eq!(finding["evidence"][0]["note"], format!("{OPT_IN}: {value}"));
    }
    for value in ["true", " TRUE "] {
        tree.file(XRES, &format!("{OPT_IN}: {value}\n"));
        assert!(findings(&tree, "KBD-008").is_empty(), "{value}");
    }
    tree.remove(XRES).program(INPUTD);
    assert!(findings(&tree, "KBD-008").is_empty());
    tree.file(INPUTD, OPT_IN);
    sources(&tree, "[('ibus', 'anthy')]");
    assert!(findings(&tree, "KBD-008").is_empty());
    assert_eq!(findings(&tree, "KBD-006").len(), 2);
    sources(&tree, "[('xkb', 'us')]");
    assert!(findings(&tree, "KBD-008").is_empty());
}

#[test]
fn sway_reports_each_ibus_start_line_and_a_started_autostart_once() {
    let tree = input_methods("input-method-sway-starts");
    let autostart = "/home/user/.config/autostart/ibus.desktop";
    tree.program("/usr/bin/ibus-daemon")
        .program("/usr/bin/ibus")
        .file(
            SWAY,
            "exec ibus-daemon -drx\nbindsym Mod4+i exec ibus start; exec_always ibus restart\n",
        )
        .file(
            autostart,
            "[Desktop Entry]\nType=Application\nName=IBus\nExec=ibus-daemon -d\n",
        );
    let found = findings(&tree, "KBD-009");
    assert_eq!(found.len(), 3, "{found:?}");
    for finding in &found {
        assert_eq!(finding["sessions"], json!(["sway"]));
        assert_eq!(finding["severity"], "warning");
        assert!(message(finding).contains("dead keys"));
    }
    let mut places: Vec<_> = found.iter().map(|finding| evidence(finding)).collect();
    places.sort_unstable();
    assert_eq!(
        places,
        [[(autostart, None)], [(SWAY, Some(1))], [(SWAY, Some(2))]]
    );
    tree.file(XRES, &format!("{OPT_IN}: true\n"));
    assert!(findings(&tree, "KBD-009").is_empty());
    tree.remove(XRES)
        .remove("/usr/bin/ibus-daemon")
        .remove("/usr/bin/ibus");
    assert!(findings(&tree, "KBD-009").is_empty());
}

#[test]
fn i3_ibus_starts_conflict_with_flashback_or_an_active_unit() {
    let tree = input_methods("input-method-i3-starts");
    tree.file(I3, "exec --no-startup-id ibus-daemon -d\n")
        .program("/usr/bin/ibus-daemon");
    assert!(findings(&tree, "KBD-009").is_empty());
    tree.file(FLASHBACK, "Failed to launch ibus-daemon");
    let found = findings(&tree, "KBD-009");
    let [finding] = found.as_slice() else {
        panic!("{found:?}")
    };
    assert_eq!(finding["sessions"], json!(["i3"]));
    assert!(message(finding).contains("competes for the bus name"));
    assert_eq!(evidence(finding), [(I3, Some(1))]);

    tree.program(FLASHBACK);
    deb_unit(&tree);
    assert_eq!(findings(&tree, "KBD-009"), found);
    step_aside(&tree);
    assert!(findings(&tree, "KBD-009").is_empty());
}

#[test]
fn fcitx_launches_name_the_command_then_the_ibus_sources() {
    let tree = input_methods("input-method-fcitx-starts");
    hangul(&tree);
    tree.program("/usr/bin/fcitx5")
        .file(I3, "exec fcitx5 -d\n")
        .file(SWAY, "exec fcitx5 -d\n");
    let found = findings(&tree, "KBD-009");
    assert_eq!(found.len(), 2, "{found:?}");
    for (session, path) in [("i3", I3), ("sway", SWAY)] {
        let finding = found
            .iter()
            .find(|f| f["sessions"] == json!([session]))
            .unwrap();
        assert!(message(finding).contains("fcitx launch"));
        assert_eq!(evidence(finding), [(path, Some(1)), (OVERRIDE, Some(2))]);
    }
    sources(&tree, "[('xkb', 'us')]");
    assert!(findings(&tree, "KBD-009").is_empty());
}

#[test]
fn im_config_selecting_installed_fcitx_is_reported_only_on_dpkg() {
    let tree = input_methods("input-method-im-config");
    hangul(&tree);
    let xinputrc = "/home/user/.xinputrc";
    tree.file(xinputrc, "run_im none\nrun_im fcitx5\n");
    assert!(findings(&tree, "KBD-009").is_empty());
    install(&tree, &["fcitx5"]);
    let found = findings(&tree, "KBD-009");
    let [finding] = found.as_slice() else {
        panic!("{found:?}")
    };
    assert_eq!(finding["sessions"], json!(["i3"]));
    assert!(message(finding).contains("im-config selects fcitx5"));
    assert_eq!(
        evidence(finding),
        [(xinputrc, Some(2)), (OVERRIDE, Some(2))]
    );

    fedora(
        &tree,
        &[
            Rpm::new("rpm"),
            Rpm::regolith("regolith-session-flashback"),
            Rpm::regolith("regolith-session-sway"),
            Rpm::new("fcitx5"),
        ],
    );
    assert!(findings(&tree, "KBD-009").is_empty());
}

#[test]
fn changed_settings_keys_report_each_direction_in_sway_binding_order() {
    let tree = input_methods("input-method-layout-keys");
    tree.file(XRES, "wm.mod: Mod4\nwm.alt: Mod1\n").file(
        SWAY,
        "set_from_resource $mod wm.mod Mod4\n\
         set_from_resource $alt wm.alt Mod1\n\
         bindcode $mod+$alt+22 input * xkb_switch_layout next\n\
         bindsym $mod+$alt+BackSpace input * xkb_switch_layout next\n\
         bindsym $mod+$alt+Shift+BackSpace input * xkb_switch_layout prev\n",
    );
    assert!(findings(&tree, "KBD-010").is_empty());

    let header = "[org.gnome.desktop.wm.keybindings:Regolith]\n";
    let next = "switch-input-source=['<Control>space']\n";
    let prev = "switch-input-source-backward=['<Shift><Control>space']\n";
    for (settings, direction, expected) in [
        (
            next,
            "next",
            vec![(SWAY, Some(3)), (SWAY, Some(4)), (OVERRIDE, Some(2))],
        ),
        (prev, "prev", vec![(SWAY, Some(5)), (OVERRIDE, Some(2))]),
    ] {
        tree.file(OVERRIDE, &format!("{header}{settings}"));
        let found = findings(&tree, "KBD-010");
        let [finding] = found.as_slice() else {
            panic!("{found:?}")
        };
        assert_eq!(finding["sessions"], json!(["sway"]));
        assert_eq!(finding["severity"], "info");
        assert!(message(finding).contains(&format!("{direction} layout")));
        assert_eq!(evidence(finding), expected);
    }
    tree.file(INPUTD, "nop regolith-inputd");
    assert!(findings(&tree, "KBD-010").is_empty());
    tree.remove(INPUTD)
        .file(
            STATUS,
            "Package: regolith-session-sway\nStatus: install ok installed\nVersion: 1.0-1\n",
        )
        .remove("/usr/share/xsessions/regolith-x11.desktop");
    assert!(findings(&tree, "KBD-010").is_empty());
}

#[test]
fn the_remaining_layout_key_is_checked_when_one_settings_key_is_missing() {
    let tree = input_methods("input-method-missing-layout-key");
    let schema = tree.read(SCHEMA).unwrap();
    let schema: String = schema
        .lines()
        .filter(|line| !line.contains("name='switch-input-source'"))
        .map(|line| format!("{line}\n"))
        .collect();
    tree.file(SCHEMA, &schema)
        .file(
            SWAY,
            "bindsym Mod4+n input * xkb_switch_layout next\nbindsym Mod4+p input * xkb_switch_layout prev\n",
        );

    let found = findings(&tree, "KBD-010");
    let [finding] = found.as_slice() else {
        panic!("{found:?}");
    };
    assert!(message(finding).contains("prev layout"));
    assert_eq!(evidence(finding)[0], (SWAY, Some(2)));
    assert_eq!(evidence(finding)[1].0, SCHEMA);
}

#[test]
fn the_ibus_resource_is_known_only_to_inputd_with_the_opt_in_gate() {
    let tree = input_methods("input-method-xresources");
    install(&tree, &["regolith-session-common", "regolith-inputd"]);
    tree.file(XRES, &format!("{OPT_IN}: true\n"))
        .program(INPUTD);
    let found = findings(&tree, "XRES-001");
    let [finding] = found.as_slice() else {
        panic!("{found:?}")
    };
    assert!(message(finding).contains(OPT_IN));
    assert_eq!(evidence(finding)[0], (XRES, Some(1)));
    tree.file(INPUTD, OPT_IN);
    assert!(findings(&tree, "XRES-001").is_empty());
}
