use doctor_core::gvariant::{Type, Value};
use doctor_core::testutil::{gvdb, variant};
use serde_json::{Value as Json, json};

use super::Tree;

const SWAY: &str = "/home/user/.config/regolith3/sway/config";
const I3: &str = "/home/user/.config/regolith3/i3/config";
const SCHEMA: &str = "/usr/share/glib-2.0/schemas/remaps.gschema.xml";
const OVERRIDE: &str = "/usr/share/glib-2.0/schemas/35_remaps.gschema.override";
const USER_DB: &str = "/home/user/.config/dconf/user";
const SITE_DB: &str = "/etc/dconf/db/remaps";
const OPTIONS: &str = "/org/gnome/desktop/input-sources/xkb-options";
const SOURCES: &str = "/org/gnome/desktop/input-sources/sources";
const FLASHBACK: &str = "/usr/share/gnome-session/sessions/regolith-x11.session";
const INPUTD: &str = "/usr/bin/regolith-inputd";

fn schemas(tree: &Tree, flashback: bool) {
    tree.file("/usr/share/glib-2.0/schemas/gschemas.compiled", "")
        .file(
            SCHEMA,
            &format!(
                "<schemalist>
  <schema id='org.gnome.desktop.input-sources' path='/org/gnome/desktop/input-sources/'>
    <key name='xkb-options' type='as'><default>[]</default></key>
    <key name='sources' type='a(ss)'><default>[]</default></key>
  </schema>
  <schema id='org.gnome.gnome-flashback' path='/org/gnome/gnome-flashback/'>
    <key name='input-sources' type='b'><default>{flashback}</default></key>
  </schema>
</schemalist>"
            ),
        );
}

fn strings(values: &[&str]) -> Vec<u8> {
    variant(&Value::Array(
        Type::parse("as").unwrap(),
        values.iter().map(|s| Value::String((*s).into())).collect(),
    ))
}

fn report(tree: &Tree, id: &str) -> Json {
    let (_, report) = tree.json(&["check", "--id", id]);
    assert!(report.get("failures").is_none(), "{report}");
    report
}

fn findings(tree: &Tree, id: &str) -> Vec<Json> {
    report(tree, id)["findings"].as_array().unwrap().clone()
}

fn source_lines(found: &[Json]) -> Vec<(&str, &str, Option<u64>)> {
    found
        .iter()
        .map(|f| {
            (
                f["sessions"][0].as_str().unwrap(),
                f["evidence"][0]["path"].as_str().unwrap(),
                f["evidence"][0]["line"].as_u64(),
            )
        })
        .collect()
}

#[test]
fn sway_options_follow_the_inputd_service_and_dconf_layers() {
    let tree = Tree::new("sway-option-layers");
    schemas(&tree, true);
    tree.file(
        SWAY,
        "include /etc/regolith/sway/keyboard-defaults
input * xkb_options shift:both_capslock,grp:rctrl_toggle
input type:keyboard xkb_options grp:rctrl_toggle,compose:ralt,compose:ralt
input 765:432:Orchard_Keys xkb_options lv3:rwin_switch
input type:touchpad xkb_options terminate:ctrl_alt_bksp
",
    )
    .file(
        "/etc/regolith/sway/keyboard-defaults",
        "input * xkb_options terminate:ctrl_alt_bksp\n",
    );
    assert!(findings(&tree, "KBD-011").is_empty());

    tree.with_input_mirrors();
    let found = findings(&tree, "KBD-011");
    assert_eq!(
        source_lines(&found),
        [
            ("sway", SWAY, Some(2)),
            ("sway", SWAY, Some(3)),
            ("sway", SWAY, Some(4))
        ]
    );
    assert!(found.iter().all(|f| f["severity"] == "info"));
    assert_eq!(found[0]["evidence"][1]["path"], SCHEMA);
    assert!(
        found[0]["evidence"][1]["note"]
            .as_str()
            .unwrap()
            .starts_with("schema default")
    );

    tree.file(
        OVERRIDE,
        "[org.gnome.desktop.input-sources]\nxkb-options=['grp:rctrl_toggle', 'shift:both_capslock']\n",
    );
    let found = findings(&tree, "KBD-011");
    assert_eq!(
        source_lines(&found),
        [("sway", SWAY, Some(3)), ("sway", SWAY, Some(4))]
    );
    assert!(found.iter().all(|f| f["severity"] == "warning"));
    assert_eq!(found[0]["evidence"][1]["path"], OVERRIDE);
    assert!(
        found[0]["message"]
            .as_str()
            .unwrap()
            .ends_with(": compose:ralt")
    );

    let user = [(OPTIONS, strings(&["compose:ralt", "grp:rctrl_toggle"]))];
    tree.bytes(USER_DB, &gvdb(&user, &[]));
    let found = findings(&tree, "KBD-011");
    assert_eq!(
        source_lines(&found),
        [("sway", SWAY, Some(2)), ("sway", SWAY, Some(4))]
    );
    assert_eq!(found[0]["evidence"][1]["path"], USER_DB);
    let (_, plan) = tree.json(&["fix", "--dry-run", "--id", "KBD-011"]);
    assert_eq!(plan["changes"], json!([]));
    let manual = plan["manual"].as_array().unwrap();
    assert_eq!(manual.len(), 2, "{plan}");
    let item = manual.iter().find(|item| item["line"] == 2).unwrap();
    assert_eq!(
        item["command"],
        r"gsettings set org.gnome.desktop.input-sources xkb-options '['\''compose:ralt'\'', '\''grp:rctrl_toggle'\'', '\''shift:both_capslock'\'']'"
    );
    assert_eq!(
        item["undo_command"],
        r"gsettings set org.gnome.desktop.input-sources xkb-options '['\''compose:ralt'\'', '\''grp:rctrl_toggle'\'']'"
    );

    let admin = [(OPTIONS, strings(&["lv3:rwin_switch"]))];
    tree.file(
        "/etc/dconf/profile/user",
        "user-db:user\nsystem-db:remaps\n",
    )
    .bytes(SITE_DB, &gvdb(&admin, &[OPTIONS]));
    let found = findings(&tree, "KBD-011");
    assert_eq!(
        source_lines(&found),
        [("sway", SWAY, Some(2)), ("sway", SWAY, Some(3))]
    );
    assert_eq!(found[0]["evidence"][1]["path"], SITE_DB);
    let (_, plan) = tree.json(&["fix", "--dry-run", "--id", "KBD-011"]);
    assert_eq!(plan["manual"].as_array().unwrap().len(), 2, "{plan}");
    assert!(
        plan["manual"].as_array().unwrap().iter().all(|item| {
            item["reason"] == "locked"
                && item["command"].is_null()
                && item["undo_command"].is_null()
        }),
        "{plan}"
    );
}

#[test]
fn keyboard_parity_names_the_options_each_login_actually_uses() {
    const DEFAULTS: &str = "/etc/default/keyboard";
    const KEYMAP: &str = "/home/user/.Xkbmap";
    const ENVIRONMENT: &str = "/home/user/.config/environment.d/45-remaps.conf";
    let tree = Tree::new("key-option-parity");
    schemas(&tree, true);
    tree.with_input_mirrors()
        .file(
            DEFAULTS,
            "# Console defaults\nXKBOPTIONS=shift:both_capslock\n",
        )
        .file(KEYMAP, "us -option shift:both_capslock\n")
        .file(ENVIRONMENT, "XKB_DEFAULT_OPTIONS=lv3:rwin_switch\n");
    let found = findings(&tree, "KBD-012");
    assert_eq!(found.len(), 2, "{found:?}");
    assert_eq!(found[0]["evidence"][0]["path"], KEYMAP);
    assert_eq!(found[0]["sessions"], json!(["i3"]));
    assert_eq!(found[1]["sessions"], json!(["i3", "sway"]));
    assert_eq!(found[1]["severity"], "warning");
    assert_eq!(found[1]["evidence"][0]["path"], SCHEMA);
    assert_eq!(found[1]["evidence"][1]["path"], ENVIRONMENT);
    assert!(
        found[1]["message"]
            .as_str()
            .unwrap()
            .contains("i3: [], sway: [lv3:rwin_switch]")
    );

    let user = [(OPTIONS, strings(&["lv3:rwin_switch"]))];
    tree.bytes(USER_DB, &gvdb(&user, &[]));
    let found = findings(&tree, "KBD-012");
    assert_eq!(found.len(), 2, "{found:?}");
    assert_eq!(found[1]["severity"], "info");
    assert_eq!(found[1]["evidence"][0]["path"], DEFAULTS);
    assert_eq!(found[1]["evidence"][0]["line"], 2);
    assert_eq!(found[1]["evidence"][1]["path"], USER_DB);

    schemas(&tree, false);
    let found = findings(&tree, "KBD-012");
    assert_eq!(found.len(), 2, "{found:?}");
    assert_eq!(found[0]["severity"], "warning");
    assert_eq!(found[0]["evidence"][0]["path"], DEFAULTS);
    assert_eq!(found[0]["evidence"][1]["path"], USER_DB);

    tree.remove(USER_DB).remove(ENVIRONMENT);
    let found = findings(&tree, "KBD-012");
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["evidence"].as_array().unwrap().len(), 1);
    assert_eq!(found[0]["evidence"][0]["path"], DEFAULTS);
    assert!(found[0]["message"].as_str().unwrap().contains("sway: []"));
}

#[test]
fn xmodmap_evidence_follows_login_files_and_loaded_commands() {
    const REMAP: &str = "/home/user/.Xmodmap";
    const KEYMAP: &str = "/home/user/.Xkbmap";
    const PROFILE: &str = "/home/user/.xprofile";
    const SESSION_RC: &str = "/home/user/.xsessionrc";
    const DESKTOP: &str = "/home/user/.config/autostart/keyboard-correction.desktop";
    let tree = Tree::new("xmodmap-sources");
    tree.with_input_mirrors()
        .file(REMAP, "keycode 63 = KP_Multiply\n")
        .file(
            PROFILE,
            "#setxkbmap gb\n xmodmap remaps\nxmodmap -pk\nxmodmap remaps\n",
        )
        .file(SESSION_RC, "xmodmap -pm -e 'clear Mod3'\n")
        .file(
            I3,
            "include /etc/regolith/i3/shortcut-defaults
exec --no-startup-id xmodmap i3-remaps
bindsym Mod4+F8 exec xmodmap -e 'clear Lock'
",
        )
        .file(
            "/etc/regolith/i3/shortcut-defaults",
            "exec xmodmap shipped\n",
        )
        .file(
            SWAY,
            "exec_always env DISPLAY=:0 xmodmap sway-remaps
bindsym Mod4+F9 exec xmodmap -
exec xmodmap -display :0 -pke
",
        )
        .file(
            DESKTOP,
            "[Desktop Entry]\nType=Application\nExec=xmodmap desktop-remaps\n",
        );
    schemas(&tree, true);
    assert!(findings(&tree, "KBD-003").is_empty());
    let found = findings(&tree, "KBD-013");
    assert_eq!(
        source_lines(&found),
        [
            ("i3", REMAP, None),
            ("i3", DESKTOP, Some(3)),
            ("sway", DESKTOP, Some(3)),
            ("i3", I3, Some(2)),
            ("i3", I3, Some(3)),
            ("sway", SWAY, Some(1)),
            ("sway", SWAY, Some(2)),
            ("i3", PROFILE, Some(4)),
            ("i3", SESSION_RC, Some(1)),
        ]
    );
    assert!(found.iter().all(|f| f["severity"] == "warning"));
    tree.file(KEYMAP, "gb\n")
        .file(SWAY, "xwayland disable\nexec xmodmap other-remaps\n");
    let found = findings(&tree, "KBD-013");
    assert_eq!(found.len(), 6, "{found:?}");
    assert!(found.iter().all(|f| f["sessions"] == json!(["i3"])));
    assert!(found[0]["message"].as_str().unwrap().contains("skipped"));
    assert_eq!(found[0]["evidence"][1]["path"], KEYMAP);

    schemas(&tree, false);
    let found = findings(&tree, "KBD-013");
    assert_eq!(source_lines(&found), [("i3", REMAP, None)]);
    tree.remove(KEYMAP);
    assert!(findings(&tree, "KBD-013").is_empty());
}

#[test]
fn x11_tools_name_the_key_programs_and_use_distro_advice() {
    let tree = Tree::new("x11-key-programs");
    tree.file(
        SWAY,
        "include /etc/regolith/sway/tool-defaults
exec xcape
exec xbindkeys; sxhkd
exec autokey-gtk
bindsym Mod4+F10 exec autokey-qt
exec xdotool search --name type windowactivate
exec xdotool windowactivate $window key F11
",
    )
    .file(
        "/etc/regolith/sway/tool-defaults",
        "exec xcape system-default\n",
    )
    .file(I3, "exec xcape native\n");
    let found = findings(&tree, "KBD-014");
    assert_eq!(
        source_lines(&found),
        [
            ("sway", SWAY, Some(2)),
            ("sway", SWAY, Some(3)),
            ("sway", SWAY, Some(4)),
            ("sway", SWAY, Some(5)),
            ("sway", SWAY, Some(7)),
        ]
    );
    for (f, program) in found.iter().zip([
        "xcape",
        "sxhkd, xbindkeys",
        "autokey-gtk",
        "autokey-qt",
        "xdotool",
    ]) {
        assert_eq!(
            f["message"],
            format!("{program} can only see or send keys in X11 under sway")
        );
        assert_eq!(f["severity"], "warning");
    }
    assert!(
        found[0]["fixes"][0]["summary"]
            .as_str()
            .unwrap()
            .contains("interception-tools")
    );
    assert_eq!(
        found[1]["fixes"][0]["summary"],
        "Use sway bindsym for hotkeys."
    );

    tree.remove("/var/lib/dpkg/status")
        .file("/etc/os-release", "ID=fedora\nVERSION_ID=45\n");
    let found = findings(&tree, "KBD-014");
    assert_eq!(found.len(), 5, "{found:?}");
    assert_eq!(
        found[0]["fixes"][0]["summary"],
        "Use sway bindsym for hotkeys."
    );

    tree.file(SWAY, "xwayland disable\nexec xcape\n");
    assert!(findings(&tree, "KBD-014").is_empty());
}

#[test]
fn running_autostarts_follow_the_gnome_session_generation() {
    const REMAP: &str = "/home/user/.config/autostart/toggle-key-layout.desktop";
    const TOOL: &str = "/home/user/.config/autostart/shortcut-palette.desktop";
    let tree = Tree::new("keyboard-autostart-generations");
    tree.with_input_mirrors()
        .file(
            REMAP,
            "[Desktop Entry]\nType=Application\nExec=xmodmap layout-fix\nAutostartCondition=GNOME3 if-session regolith-x11\n",
        )
        .file(
            TOOL,
            "[Desktop Entry]\nType=Application\nExec=xdotool key F12\nAutostartCondition=GNOME3 if-session regolith-x11\n",
        );
    schemas(&tree, true);
    assert_eq!(
        source_lines(&findings(&tree, "KBD-013")),
        [("i3", REMAP, Some(3)), ("sway", REMAP, Some(3))]
    );
    assert_eq!(
        source_lines(&findings(&tree, "KBD-014")),
        [("sway", TOOL, Some(3))]
    );

    tree.file("/usr/libexec/gnome-session-binary", "AutostartCondition");
    assert_eq!(
        source_lines(&findings(&tree, "KBD-013")),
        [("i3", REMAP, Some(3))]
    );
    assert!(findings(&tree, "KBD-014").is_empty());
    tree.file(FLASHBACK, "");
    assert!(findings(&tree, "KBD-013").is_empty());
}

#[test]
fn user_symbols_and_file_overrides_are_scoped_to_their_consumers() {
    const SYMBOLS: &str = "/home/user/.config/xkb/symbols/plateau";
    const SITE_SYMBOLS: &str = "/etc/xkb/symbols/moraine";
    const RULES: &str = "/home/user/.config/xkb/rules/evdev.extras.xml";
    let tree = Tree::new("user-keymap-consumers");
    tree.with_input_mirrors()
        .file(
            SYMBOLS,
            "// xkb_symbols \"unused\" {};\nxkb_symbols \"ridge\" {};\n",
        )
        .file(SITE_SYMBOLS, "default xkb_symbols \"basic\" {};\n")
        .file(
            SWAY,
            "input 765:432:Orchard_Keys xkb_file /home/user/.config/xkb/orchard.xkb
input type:keyboard xkb_file /home/user/.config/xkb/general.xkb
include /etc/regolith/sway/keymap-defaults
",
        )
        .file(
            "/etc/regolith/sway/keymap-defaults",
            "input type:keyboard xkb_file -\ninput 123:456:Shipped_Keys xkb_file /etc/xkb/default.xkb\n",
        );
    schemas(&tree, true);
    let pairs = [
        ("xkb", "plateau+ridge"),
        ("xkb", "plateau+unused"),
        ("xkb", "moraine"),
        ("ibus", "moraine"),
    ];
    let sources = variant(&Value::Array(
        Type::parse("a(ss)").unwrap(),
        pairs
            .iter()
            .map(|(kind, name)| {
                Value::Tuple(vec![
                    Value::String((*kind).into()),
                    Value::String((*name).into()),
                ])
            })
            .collect(),
    ));
    tree.bytes(
        USER_DB,
        &gvdb(
            &[(SOURCES, sources), (OPTIONS, strings(&["lv3:rwin_switch"]))],
            &[],
        ),
    );

    let found = findings(&tree, "KBD-015");
    assert_eq!(
        source_lines(&found),
        [
            ("i3", SITE_SYMBOLS, None),
            ("i3", SYMBOLS, None),
            ("sway", SWAY, Some(1)),
        ]
    );
    assert_eq!(found[0]["severity"], "error");
    assert_eq!(found[1]["severity"], "error");
    assert_eq!(found[2]["severity"], "warning");
    assert_eq!(found[2]["evidence"].as_array().unwrap().len(), 3);
    assert!(
        found[2]["message"]
            .as_str()
            .unwrap()
            .contains("Orchard_Keys")
    );
    assert!(
        found[2]["evidence"][1]["note"]
            .as_str()
            .unwrap()
            .contains("sources")
    );
    assert!(
        found[2]["evidence"][2]["note"]
            .as_str()
            .unwrap()
            .contains("xkb-options")
    );

    tree.file(INPUTD, "inputd: unknown layout or variant, skipping\n");
    let found = findings(&tree, "KBD-015");
    assert_eq!(
        source_lines(&found),
        [
            ("i3", SITE_SYMBOLS, None),
            ("i3", SYMBOLS, None),
            ("sway", SITE_SYMBOLS, None),
            ("sway", SWAY, Some(1)),
            ("sway", SYMBOLS, None),
        ]
    );
    assert_eq!(found[4]["severity"], "warning");
    assert_eq!(found[4]["evidence"][2]["path"], INPUTD);

    tree.file("/etc/xkb/rules/evdev.xml", "<malformed");
    tree.file(
        RULES,
        "<xkbConfigRegistry><layoutList>
      <layout><configItem><name>plateau</name></configItem><variantList>
        <variant><configItem><name>ridge</name></configItem></variant>
      </variantList></layout>
    </layoutList></xkbConfigRegistry>",
    );
    let found = findings(&tree, "KBD-015");
    assert_eq!(
        source_lines(&found),
        [
            ("i3", SITE_SYMBOLS, None),
            ("i3", SYMBOLS, None),
            ("sway", SITE_SYMBOLS, None),
            ("sway", SWAY, Some(1)),
        ]
    );
    schemas(&tree, false);
    assert_eq!(
        source_lines(&findings(&tree, "KBD-015")),
        [("sway", SITE_SYMBOLS, None), ("sway", SWAY, Some(1))]
    );
}

#[test]
fn keyboard_checks_run_without_a_home_or_keyboard_configuration() {
    let tree = Tree::new("keyboard-no-home");
    tree.with_input_mirrors();
    schemas(&tree, true);
    std::fs::remove_dir(tree.host(super::HOME)).unwrap();
    let (_, report) = tree.json(&["check", "--area", "kbd"]);
    let ids: Vec<_> = (1..=15).map(|id| format!("KBD-{id:03}")).collect();
    assert_eq!(report["checks"], json!(ids));
    assert_eq!(report["findings"], json!([]), "{report}");
    assert!(report.get("failures").is_none(), "{report}");
}

#[test]
fn an_unreadable_dconf_profile_leaves_command_checks_available() {
    const PROFILE: &str = "/etc/dconf/profile/user";
    let tree = Tree::new("keyboard-profile-error");
    tree.with_input_mirrors()
        .file(
            SWAY,
            "input type:keyboard xkb_options grp:sclk_toggle\nexec xcape\n",
        )
        .link(PROFILE, PROFILE);
    schemas(&tree, true);
    let (_, report) = tree.json(&["check", "--id", "KBD-011", "--id", "KBD-014"]);
    assert_eq!(report["failures"].as_array().unwrap().len(), 1, "{report}");
    assert_eq!(report["failures"][0]["id"], "KBD-011");
    let found = report["findings"].as_array().unwrap();
    assert_eq!(found.len(), 1, "{report}");
    assert_eq!(found[0]["id"], "KBD-014");
    assert_eq!(source_lines(found), [("sway", SWAY, Some(2))]);
}

#[test]
fn inputd_options_are_unjudged_for_builtin_sway() {
    let tree = Tree::builtin("builtin-keyboard-options", "0.9.6-1regolith-jammy");
    schemas(&tree, true);
    tree.with_sway_inputd("0.6.1-1regolith-jammy")
        .file(SWAY, "input type:keyboard xkb_options lv3:rwin_switch\n");
    let report = report(&tree, "KBD-011");
    assert_eq!(report["findings"], json!([]), "{report}");
    assert_eq!(
        report["skipped"],
        json!([{"id": "KBD-011", "reason": "needs-3.2-session"}]),
        "{report}"
    );
}

#[test]
fn fedora_keyboard_parity_uses_the_console_before_the_xorg_fallback() {
    const CONSOLE: &str = "/etc/vconsole.conf";
    const INPUT_CLASS: &str = "/etc/X11/xorg.conf.d/00-keyboard.conf";
    let tree = Tree::new("fedora-keyboard-defaults");
    tree.remove("/var/lib/dpkg/status")
        .file("/etc/os-release", "ID=fedora\nVERSION_ID=45\n")
        .file("/etc/default/keyboard", "XKBOPTIONS=ignored-on-fedora\n")
        .file(
            INPUT_CLASS,
            "Section \"InputClass\"\nOption \"XkbOptions\" \"lv3:rwin_switch\"\nEndSection\n",
        )
        .file(CONSOLE, "KEYMAP=us\n")
        .file(SWAY, "input * xkb_options shift:both_capslock\n")
        .file("/home/user/.xprofile", "xmodmap ignored-login-script\n");
    let found = findings(&tree, "KBD-012");
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["evidence"][0]["path"], INPUT_CLASS);
    assert_eq!(found[0]["evidence"][0]["line"], 2);
    assert_eq!(found[0]["evidence"][1]["path"], SWAY);

    tree.file(CONSOLE, "XKBOPTIONS=shift:both_capslock\n");
    assert!(findings(&tree, "KBD-012").is_empty());
    tree.file(CONSOLE, "XKBOPTIONS=compose:ralt\n");
    let found = findings(&tree, "KBD-012");
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["evidence"][0]["path"], CONSOLE);
    assert_eq!(found[0]["evidence"][0]["line"], 1);

    schemas(&tree, true);
    tree.file(
        FLASHBACK,
        "[GNOME Session]\nRequiredComponents=gnome-flashback;regolith-x11;\n",
    )
    .file("/home/user/.Xmodmap", "clear Mod4\n");
    assert_eq!(
        source_lines(&findings(&tree, "KBD-013")),
        [("i3", "/home/user/.Xmodmap", None)]
    );
}

#[test]
fn xinit_keymap_options_report_each_source_on_its_own_line() {
    const SYSTEM: &str = "/etc/X11/Xkbmap";
    const USER: &str = "/home/user/.Xkbmap";
    const XORG: &str = "/etc/X11/xorg.conf.d/00-keyboard.conf";
    let tree = Tree::new("xinit-option-origins");
    tree.remove("/var/lib/dpkg/status")
        .file("/etc/os-release", "ID=fedora\nVERSION_ID=45\n")
        .file("/etc/X11/xinit/xinitrc-common", "")
        .file(
            XORG,
            "Section \"InputClass\"\nOption \"XkbLayout\" \"us\"\nOption \"XkbOptions\" \"grp:ctrl_space_toggle\"\nEndSection\n",
        )
        .file(SYSTEM, "\n-layout fr -option grp:win_space_toggle,compose:ralt\n")
        .file(USER, "\n\n-option grp:alt_space_toggle\n")
        .file(
            I3,
            "bindsym Mod4+space exec xterm\nbindsym Mod1+space exec xterm\nbindsym Control+space exec xterm\n",
        );
    let found = findings(&tree, "KBD-001");
    assert_eq!(
        source_lines(&found),
        [
            ("i3", SYSTEM, Some(2)),
            ("i3", XORG, Some(3)),
            ("i3", USER, Some(3))
        ]
    );
    for (finding, (path, option)) in found.iter().zip([
        (SYSTEM, "grp:win_space_toggle"),
        (XORG, "grp:ctrl_space_toggle"),
        (USER, "grp:alt_space_toggle"),
    ]) {
        let message = finding["message"].as_str().unwrap();
        assert!(
            message.contains(path) && message.contains(option),
            "{finding}"
        );
    }
    assert_eq!(
        found[0]["evidence"][0]["note"],
        "-option grp:win_space_toggle,compose:ralt"
    );
    let out = tree.doctor(&["check", "--id", "KBD-001"]);
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains(&format!("XkbOptions in {XORG}")), "{text}");
    assert!(text.contains(&format!("{SYSTEM}:2")), "{text}");
    assert!(text.contains(&format!("{USER}:3")), "{text}");

    tree.file("/etc/vconsole.conf", "XKBMODEL=pc104\n")
        .file(USER, "-variant azerty\n");
    let found = findings(&tree, "KBD-001");
    assert_eq!(source_lines(&found), [("i3", SYSTEM, Some(2))]);
    let found = findings(&tree, "KBD-003");
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(source_lines(&found), [("i3", SYSTEM, Some(2))]);
    let origin = format!("fr(azerty) from xkbmap ({SYSTEM}:2)");
    assert!(found[0]["message"].as_str().unwrap().contains(&origin));
    let out = tree.doctor(&["check", "--id", "KBD-003"]);
    assert!(String::from_utf8(out.stdout).unwrap().contains(&origin));
}

#[test]
fn xinit_remap_checks_name_all_keymaps_and_ignore_stock_xmodmap() {
    const SYSTEM_MAP: &str = "/etc/X11/Xkbmap";
    const USER_MAP: &str = "/home/user/.Xkbmap";
    const SYSTEM_REMAP: &str = "/etc/X11/Xmodmap";
    const USER_REMAP: &str = "/home/user/.Xmodmap";
    let tree = Tree::new("xinit-remap-files");
    schemas(&tree, true);
    tree.remove("/var/lib/dpkg/status")
        .file("/etc/os-release", "ID=fedora\nVERSION_ID=45\n")
        .file("/etc/X11/xinit/xinitrc-common", "")
        .file(
            FLASHBACK,
            "[GNOME Session]\nRequiredComponents=gnome-flashback;regolith-x11;\n",
        )
        .file(
            SYSTEM_REMAP,
            "! Default Xmodmap\n\n  ! Add system mappings here\n",
        );
    assert!(findings(&tree, "KBD-013").is_empty());
    tree.file(USER_REMAP, "clear Mod4\n");
    assert_eq!(
        source_lines(&findings(&tree, "KBD-013")),
        [("i3", USER_REMAP, None)]
    );

    tree.file(SYSTEM_MAP, "fr\n").file(USER_MAP, "");
    let found = findings(&tree, "KBD-012");
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["evidence"][0]["path"], SYSTEM_MAP);
    assert_eq!(found[0]["evidence"][1]["path"], USER_MAP);
    let found = findings(&tree, "KBD-013");
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0]["message"]
            .as_str()
            .unwrap()
            .contains("skipped because .Xkbmap is present")
    );
    assert_eq!(found[0]["evidence"][0]["path"], USER_REMAP);
    assert_eq!(found[0]["evidence"][1]["path"], SYSTEM_MAP);
    assert_eq!(found[0]["evidence"][2]["path"], USER_MAP);

    tree.file(SYSTEM_REMAP, "! Default Xmodmap\nclear Lock\n");
    let found = findings(&tree, "KBD-013");
    assert_eq!(
        source_lines(&found),
        [("i3", SYSTEM_REMAP, None), ("i3", USER_REMAP, None)]
    );
    assert!(found.iter().all(|f| f["evidence"][1]["path"] == SYSTEM_MAP
        && f["evidence"][2]["path"] == USER_MAP));
}
