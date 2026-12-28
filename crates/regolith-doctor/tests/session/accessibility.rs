use std::os::unix::fs::PermissionsExt;

use doctor_core::gvariant;
use doctor_core::testutil::{gvdb, variant};
use serde_json::{Value, json};

use super::Tree;

const SCHEMA: &str = "/usr/share/glib-2.0/schemas/accessibility.gschema.xml";
const OVERRIDE: &str = "/usr/share/glib-2.0/schemas/90-accessibility.gschema.override";
const USER_DB: &str = "/home/user/.config/dconf/user";
const SWAY: &str = "/usr/bin/sway";
const INPUTD: &str = "/usr/bin/regolith-inputd";
const FLASHBACK: &str = "/usr/bin/gnome-flashback";
const CONFIG: &str = "/etc/regolith/sway/config";
const PARTIAL: &str = "/home/user/.config/regolith3/sway/config.d/43_a11y_keyboard";
const I3_SESSION: &str = "/usr/share/gnome-session/sessions/regolith-x11.session";
const SWAY_SESSION: &str = "/usr/share/gnome-session/sessions/regolith-wayland.session";
const I3_DESKTOP: &str = "/usr/share/xsessions/regolith-x11.desktop";
const SWAY_DESKTOP: &str = "/usr/share/wayland-sessions/regolith-wayland.desktop";
const APPS: &str = "[org.gnome.desktop.a11y.applications]\n";
const KEYBOARD: &str = "[org.gnome.desktop.a11y.keyboard]\n";
const STICKY: &str = "[org.gnome.desktop.a11y.keyboard]\nstickykeys-enable=true\n";
const MIRROR: &str = "org.gnome.desktop.a11y.keyboard";

fn schemas(tree: &Tree) {
    tree.file("/usr/share/glib-2.0/schemas/gschemas.compiled", "")
        .file(
            SCHEMA,
            "<schemalist>
  <schema id='org.gnome.desktop.a11y.keyboard' path='/org/gnome/desktop/a11y/keyboard/'>
    <key name='stickykeys-enable' type='b'><default>false</default></key>
    <key name='stickykeys-two-key-off' type='b'><default>false</default></key>
    <key name='slowkeys-enable' type='b'><default>false</default></key>
    <key name='slowkeys-delay' type='i'><default>300</default></key>
    <key name='bouncekeys-enable' type='b'><default>false</default></key>
    <key name='bouncekeys-delay' type='i'><default>300</default></key>
    <key name='mousekeys-enable' type='b'><default>false</default></key>
    <key name='mousekeys-max-speed' type='i'><default>10</default></key>
    <key name='togglekeys-enable' type='b'><default>false</default></key>
    <key name='enable' type='b'><default>false</default></key>
  </schema>
  <schema id='org.gnome.desktop.a11y.mouse' path='/org/gnome/desktop/a11y/mouse/'>
    <key name='secondary-click-enabled' type='b'><default>false</default></key>
    <key name='dwell-click-enabled' type='b'><default>false</default></key>
  </schema>
  <schema id='org.gnome.desktop.interface' path='/org/gnome/desktop/interface/'>
    <key name='locate-pointer' type='b'><default>false</default></key>
    <key name='text-scaling-factor' type='d'><default>1.0</default></key>
  </schema>
  <schema id='org.gnome.gnome-flashback' path='/org/gnome/gnome-flashback/'>
    <key name='a11y-keyboard' type='b'><default>true</default></key>
    <key name='a11y-mouse' type='b'><default>true</default></key>
  </schema>
  <schema id='org.gnome.desktop.a11y.applications' path='/org/gnome/desktop/a11y/applications/'>
    <key name='screen-reader-enabled' type='b'><default>false</default></key>
    <key name='screen-magnifier-enabled' type='b'><default>false</default></key>
    <key name='screen-keyboard-enabled' type='b'><default>false</default></key>
  </schema>
</schemalist>\n",
        );
}

fn with_settings(name: &str, settings: &str) -> Tree {
    let tree = Tree::new(name);
    schemas(&tree);
    tree.file(OVERRIDE, settings);
    tree
}

fn findings(tree: &Tree, id: &str, session: &str) -> Vec<Value> {
    let (_, report) = tree.json(&["check", "--id", id, "--session", session]);
    assert_eq!(report["checks"], json!([id]), "{report:#}");
    assert!(report.get("failures").is_none(), "{report:#}");
    report["findings"].as_array().unwrap().clone()
}

fn message(finding: &Value) -> &str {
    finding["message"].as_str().unwrap()
}

#[test]
fn sway_typing_aids_require_markers_and_a_working_input_source() {
    let tree = with_settings(
        "a11y-typing-markers",
        &format!(
            "{KEYBOARD}stickykeys-enable=true\nslowkeys-enable=true\nslowkeys-delay=150\nbouncekeys-enable=true\nbouncekeys-delay=0\nmousekeys-enable=true\ntogglekeys-enable=true\nenable=true\n"
        ),
    );
    let get = || findings(&tree, "A11Y-001", "sway");
    let found = get();
    assert_eq!(found.len(), 1);
    for marker in [
        "sticky_keys",
        "slow_keys",
        "mouse_keys",
        "accessx_keyboard_toggles",
    ] {
        assert!(message(&found[0]).contains(&format!("sway lacks {marker}")));
    }
    assert!(!message(&found[0]).contains("bounce keys"));
    assert_eq!(found[0]["evidence"][0]["path"], OVERRIDE);
    assert_eq!(found[0]["evidence"][0]["line"], 2);
    assert_eq!(found[0]["evidence"][1]["path"], SWAY);

    tree.file(
        SWAY,
        "sticky_keys slow_keys mouse_keys accessx_keyboard_toggles",
    )
    .file(
        CONFIG,
        "input * sticky_keys disabled\ninput * slow_keys 0\n",
    );
    let found = get();
    assert_eq!(found.len(), 1);
    for aid in ["sticky keys", "slow keys", "mouse keys"] {
        assert!(message(&found[0]).contains(&format!("{aid}: regolith-inputd has no mirror")));
    }
    assert!(!message(&found[0]).contains("toggle keys"));
    assert_eq!(found[0]["evidence"][1]["path"], INPUTD);

    tree.file(CONFIG, "input * sticky_keys enabled\ninput type:keyboard slow_keys 100\ninput * mouse_keys enabled\n");
    assert!(get().is_empty());
    tree.file(CONFIG, "").file(INPUTD, MIRROR);
    assert!(get().is_empty());
}

#[test]
fn sway_typing_partial_is_created_and_undo_removes_it() {
    let tree = with_settings("a11y-typing-partial", STICKY);
    tree.file(SWAY, "sticky_keys").file(
        CONFIG,
        "include /home/user/.config/regolith3/sway/config.d/*\n",
    );
    let get = || findings(&tree, "A11Y-001", "sway");
    let (code, plan) = tree.json(&["fix", "--dry-run", "--id", "A11Y-001"]);
    assert_eq!(code, 1, "{plan:#}");
    assert_eq!(plan["changes"][0]["path"], PARTIAL);
    assert!(!tree.exists(PARTIAL));
    let (code, applied) = tree.json(&["fix", "--yes", "--id", "A11Y-001"]);
    assert_eq!(code, 0, "{applied:#}");
    assert_eq!(
        tree.read(PARTIAL).unwrap(),
        "# A11Y-001: restore typing aids in sway\ninput type:keyboard sticky_keys_two_key_off disabled\ninput type:keyboard sticky_keys enabled\n"
    );
    assert!(get().is_empty());
    let (code, undone) = tree.json(&["undo"]);
    assert_eq!(code, 0, "{undone:#}");
    assert!(!tree.exists(PARTIAL));
    assert_eq!(get().len(), 1);

    tree.file(PARTIAL, "# keep this file\n");
    assert!(message(&get()[0]).contains("already exists"));
    let (_, plan) = tree.json(&["fix", "--dry-run", "--id", "A11Y-001"]);
    assert_eq!(plan["changes"], json!([]));
    assert_eq!(tree.read(PARTIAL).unwrap(), "# keep this file\n");
    tree.remove(PARTIAL).link(PARTIAL, "/missing-target");
    assert!(message(&get()[0]).contains("already exists"));
    assert!(tree.is_link(PARTIAL));
}

#[test]
fn flashback_keyboard_command_tracks_the_user_value_and_respects_locks() {
    const KEY: &str = "/org/gnome/gnome-flashback/a11y-keyboard";
    const OVERRIDES: &str = "[org.gnome.gnome-flashback]\na11y-keyboard=false\n";
    let tree = with_settings("a11y-flashback-keyboard", &format!("{STICKY}{OVERRIDES}"));
    let get = || findings(&tree, "A11Y-001", "i3");
    assert!(get().is_empty());
    tree.file(
        I3_SESSION,
        "[GNOME Session]\nRequiredComponents=gnome-flashback;\n",
    );
    let found = get();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0]["severity"], "error");
    assert_eq!(found[0]["evidence"][1]["path"], OVERRIDE);
    let plan = || tree.json(&["fix", "--dry-run", "--id", "A11Y-001"]).1;
    let item = &plan()["manual"][0];
    assert_eq!(
        item["command"],
        "gsettings set org.gnome.gnome-flashback a11y-keyboard true"
    );
    assert_eq!(
        item["undo_command"],
        "gsettings reset org.gnome.gnome-flashback a11y-keyboard"
    );
    let user_value = |enabled| gvdb(&[(KEY, variant(&gvariant::Value::Bool(enabled)))], &[]);
    tree.bytes(USER_DB, &user_value(false));
    assert_eq!(
        plan()["manual"][0]["undo_command"],
        "gsettings set org.gnome.gnome-flashback a11y-keyboard false"
    );
    tree.bytes(USER_DB, &user_value(true));
    assert!(get().is_empty());

    tree.file("/etc/dconf/profile/user", "user-db:user\nsystem-db:site\n")
        .bytes(
            "/etc/dconf/db/site",
            &gvdb(&[(KEY, variant(&gvariant::Value::Bool(false)))], &[KEY]),
        );
    let found = get();
    assert!(message(&found[0]).contains("administrator has locked a11y-keyboard"));
    assert_eq!(found[0]["evidence"][1]["path"], "/etc/dconf/db/site");
    assert!(plan()["manual"][0]["command"].is_null());

    tree.file("/etc/dconf/profile/user", "system-db:site\n")
        .bytes("/etc/dconf/db/site", &user_value(false));
    assert!(message(&get()[0]).contains("writable home settings profile"));
    tree.file(OVERRIDE, OVERRIDES);
    assert!(get().is_empty());
}

#[test]
fn inputd_reports_overridden_user_lines_in_load_order() {
    let tree = with_settings(
        "a11y-input-overrides",
        &format!(
            "{STICKY}slowkeys-enable=true\nslowkeys-delay=120\nmousekeys-enable=true\nmousekeys-max-speed=2\n"
        ),
    );
    let user = "/home/user/.config/regolith3/sway/config.d/60_keyboard";
    tree.file(SWAY, "sticky_keys slow_keys mouse_keys").file(
        CONFIG,
        "include /home/user/.config/regolith3/sway/config.d/*\ninput * sticky_keys disabled\n",
    );
    let get = || findings(&tree, "A11Y-002", "sway");
    assert!(get().is_empty());
    tree.file(user, "input * sticky_keys disabled\ninput \"1:2:USB Keyboard\" {\n  slow_keys 20\n  mouse_keys_max_speed 5\n}\n");
    assert!(get().is_empty());
    tree.file(INPUTD, MIRROR);
    let found = get();
    assert_eq!(found.len(), 3, "{found:#?}");
    for (index, (option, value, line, setting_line)) in [
        ("sticky_keys", "enabled", 1, 2),
        ("slow_keys", "120", 3, 4),
        ("mouse_keys_max_speed", "2", 4, 6),
    ]
    .into_iter()
    .enumerate()
    {
        let finding = &found[index];
        assert!(message(finding).contains(&format!("{option} line with {value}")));
        assert_eq!(finding["evidence"][0]["path"], user);
        assert_eq!(finding["evidence"][0]["line"], line);
        assert_eq!(finding["evidence"][1]["path"], OVERRIDE);
        assert_eq!(finding["evidence"][1]["line"], setting_line);
    }
    tree.file(SWAY, "slow_keys mouse_keys");
    assert_eq!(get().len(), 2);
    tree.file(SWAY, "sticky_keys slow_keys mouse_keys")
        .file(user, "input * sticky_keys enabled\ninput type:keyboard slow_keys 0120\ninput * mouse_keys_max_speed 2\n");
    assert!(get().is_empty());
    tree.file(OVERRIDE, KEYBOARD)
        .file(user, "input * sticky_keys enabled\n");
    assert!(get().is_empty());
}

#[test]
fn pointing_aids_follow_their_session_modules_and_loaded_seats() {
    let settings = "[org.gnome.desktop.a11y.mouse]\nsecondary-click-enabled=true\ndwell-click-enabled=true\n[org.gnome.desktop.interface]\nlocate-pointer=true\n";
    let tree = with_settings("a11y-pointing", settings);
    let get = |session| findings(&tree, "A11Y-003", session);
    let i3 = get("i3");
    assert_eq!(i3.len(), 1);
    assert!(message(&i3[0]).contains("gnome-flashback lacks org.gnome.Flashback.MouseA11y"));
    assert_eq!(i3[0]["evidence"][1]["path"], FLASHBACK);
    let sway = get("sway");
    assert_eq!(sway.len(), 1);
    for option in ["secondary_click", "hover_click", "locate_pointer"] {
        assert!(message(&sway[0]).contains(&format!("lacks the {option} seat option")));
    }
    tree.file(FLASHBACK, "org.gnome.Flashback.MouseA11y")
        .file(SWAY, "secondary_click hover_click locate_pointer")
        .file(
            CONFIG,
            "seat guest {\n  secondary_click enabled\n  hover_click disabled\n}\n",
        );
    assert!(get("i3").is_empty());
    let sway = get("sway");
    assert!(!message(&sway[0]).contains("secondary click"));
    assert!(message(&sway[0]).contains("seat * hover_click enabled"));
    assert!(message(&sway[0]).contains("seat * locate_pointer enabled"));
    assert_eq!(sway[0]["evidence"][2]["path"], CONFIG);
    assert_eq!(sway[0]["evidence"][2]["line"], 3);
    tree.file(CONFIG, "seat guest {\n  secondary_click enabled\n  hover_click enabled\n}\nseat * locate_pointer enabled\n")
        .file(OVERRIDE, &format!("{settings}[org.gnome.gnome-flashback]\na11y-mouse=false\n"));
    assert!(get("sway").is_empty());
    let i3 = get("i3");
    assert!(message(&i3[0]).contains("a11y-mouse module is off"));
    assert_eq!(i3[0]["evidence"][2]["path"], OVERRIDE);
    assert_eq!(i3[0]["evidence"][2]["line"], 7);
    tree.file(OVERRIDE, settings);
    assert!(get("i3").is_empty());
}

#[test]
fn large_text_accepts_each_follower_and_describes_the_installed_sessions() {
    let tree = with_settings(
        "a11y-large-text",
        "[org.gnome.desktop.interface]\ntext-scaling-factor=1.25\n",
    );
    let partial = "/usr/share/regolith/sway/config.d/41_text_scale";
    let get = || findings(&tree, "A11Y-004", "sway");
    let found = get();
    assert_eq!(found.len(), 1);
    assert!(message(&found[0]).contains("1.25"));
    assert!(message(&found[0]).contains("Xft.dpi"));
    assert_eq!(found[0]["sessions"], json!(["sway"]));
    assert_eq!(found[0]["evidence"][0]["path"], OVERRIDE);
    assert_eq!(found[0]["evidence"][1]["path"], partial);
    assert_eq!(found[0]["evidence"][2]["path"], INPUTD);
    tree.file(partial, "# Large Text\n");
    assert!(get().is_empty());
    tree.remove(partial)
        .file(INPUTD, "regolith-inputd/text-scaling.json");
    assert!(get().is_empty());
    tree.remove(INPUTD).remove(I3_DESKTOP);
    let found = get();
    assert!(message(&found[0]).contains("sway draws its own titles and bar"));
    assert!(!message(&found[0]).contains("Xft.dpi"));
    tree.file(
        OVERRIDE,
        "[org.gnome.desktop.interface]\ntext-scaling-factor=1.0\n",
    );
    assert!(get().is_empty());
}

const ORCA: &str = "/usr/bin/orca";
const AUTOSTART: &str = "/etc/xdg/autostart/orca-autostart.desktop";
const ORCA_ENTRY: &str = "[Desktop Entry]\nType=Application\nName=Orca\nExec=/usr/bin/orca\n";

#[test]
fn assistive_programs_report_shell_switches_and_missing_orca_separately() {
    let tree = with_settings(
        "a11y-programs",
        &format!(
            "{APPS}screen-magnifier-enabled=true\nscreen-keyboard-enabled=true\nscreen-reader-enabled=true\n"
        ),
    );
    tree.file(AUTOSTART, ORCA_ENTRY);
    let get = || findings(&tree, "A11Y-005", "sway");
    let found = get();
    assert_eq!(found.len(), 2, "{found:#?}");
    let shell = found.iter().find(|f| f["severity"] == "info").unwrap();
    assert!(message(shell).contains("magnifier, on-screen keyboard"));
    assert_eq!(shell["evidence"][0]["path"], OVERRIDE);
    assert_eq!(shell["evidence"][1]["line"], 3);
    let reader = found.iter().find(|f| f["severity"] == "warning").unwrap();
    assert!(message(reader).contains("apt install orca"));
    assert_eq!(reader["evidence"][1]["path"], ORCA);
    tree.program(ORCA);
    assert_eq!(get().len(), 1);
    tree.file(OVERRIDE, APPS);
    assert!(get().is_empty());
}

#[test]
fn an_orca_autostart_exclusion_points_to_the_effective_entry() {
    let tree = with_settings(
        "a11y-orca-autostart",
        &format!("{APPS}screen-reader-enabled=true\n"),
    );
    tree.program(ORCA).file(AUTOSTART, ORCA_ENTRY);
    let get = || findings(&tree, "A11Y-005", "sway");
    let user = "/home/user/.config/autostart/orca-autostart.desktop";
    assert!(get().is_empty());
    for exclusion in [
        "Hidden=true",
        "X-GNOME-Autostart-enabled=false",
        "OnlyShowIn=KDE;",
        "NotShowIn=sway;",
        "X-GNOME-HiddenUnderSystemd=true",
    ] {
        tree.file(user, &format!("{ORCA_ENTRY}{exclusion}\n"));
        let found = get();
        assert_eq!(found.len(), 1, "{exclusion}: {found:#?}");
        assert!(message(&found[0]).contains(exclusion), "{found:#?}");
        assert_eq!(found[0]["evidence"][1]["path"], user);
        assert_eq!(found[0]["evidence"][1]["line"], 5);
        tree.remove(user);
        assert!(get().is_empty());
    }
    tree.file(user, "[Desktop Entry]\nType=Link\n")
        .remove(AUTOSTART);
    let found = get();
    assert!(message(&found[0]).contains("No eligible Orca autostart entry"));
    assert_eq!(found[0]["evidence"][1]["path"], user);
    tree.remove(user);
    assert_eq!(get()[0]["evidence"][1]["path"], AUTOSTART);
    tree.file(AUTOSTART, ORCA_ENTRY);
    assert!(get().is_empty());
}

#[test]
fn orca_systemd_start_requires_an_unmasked_unit_and_session_component() {
    let tree = with_settings(
        "a11y-orca-systemd",
        &format!("{APPS}screen-reader-enabled=true\n"),
    );
    let unit = "/usr/lib/systemd/user/orca.service";
    let mask = "/home/user/.config/systemd/user/orca.service";
    let component = "org.gnome.SettingsDaemon.A11ySettings";
    tree.program(ORCA)
        .file(AUTOSTART, &format!("{ORCA_ENTRY}X-systemd-skip=true\n"))
        .file(SWAY_SESSION, "[GNOME Session]\nRequiredComponents=sway;\n");
    let get = || findings(&tree, "A11Y-005", "sway");
    let found = get();
    assert_eq!(found.len(), 1);
    assert!(message(&found[0]).contains("orca.service is missing"));
    assert!(message(&found[0]).contains(&format!("RequiredComponents omits {component}")));
    assert_eq!(found[0]["evidence"][1]["path"], AUTOSTART);
    assert_eq!(found[0]["evidence"][1]["line"], 5);
    assert_eq!(found[0]["evidence"][2]["path"], SWAY_SESSION);
    assert_eq!(found[0]["evidence"][2]["line"], 2);

    tree.file(unit, "[Service]\nExecStart=/usr/bin/orca\n")
        .file(SWAY_SESSION, "[GNOME Session]\n");
    let found = get();
    assert!(!message(&found[0]).contains("orca.service is missing"));
    assert!(found[0]["evidence"][1]["line"].is_null());
    tree.file(
        SWAY_SESSION,
        &format!("[GNOME Session]\nRequiredComponents=sway;{component};\n"),
    );
    assert!(get().is_empty());
    tree.link(mask, "/dev/null");
    let found = get();
    assert!(message(&found[0]).contains("orca.service is masked"));
    assert_eq!(found[0]["evidence"][1]["path"], mask);
    tree.remove(mask);
    assert!(get().is_empty());
}

#[test]
fn orca_uses_the_effective_session_environment() {
    let tree = with_settings(
        "a11y-orca-environment",
        &format!("{APPS}screen-reader-enabled=true\n"),
    );
    let env = "/etc/environment.d/90-orca.conf";
    let user_env = "/home/user/.config/environment.d/91-orca.conf";
    tree.program(ORCA)
        .file(AUTOSTART, ORCA_ENTRY)
        .file(env, "NO_AT_BRIDGE=1\nGTK_A11Y=none\n");
    let get = || findings(&tree, "A11Y-005", "sway");
    let found = get();
    assert!(message(&found[0]).contains("NO_AT_BRIDGE=1 hides applications"));
    assert!(message(&found[0]).contains("GTK_A11Y=none hides applications"));
    for (index, line) in [(1, 1), (2, 2)] {
        assert_eq!(found[0]["evidence"][index]["path"], env);
        assert_eq!(found[0]["evidence"][index]["line"], line);
    }
    tree.file(user_env, "NO_AT_BRIDGE=0\n");
    assert!(!message(&get()[0]).contains("NO_AT_BRIDGE=1"));
    assert!(message(&get()[0]).contains("GTK_A11Y=none"));
    tree.file(user_env, "NO_AT_BRIDGE=0\nGTK_A11Y=enabled\n");
    assert!(get().is_empty());
}

#[test]
fn assistive_programs_keep_modern_findings_when_an_old_session_is_skipped() {
    let tree = Tree::builtin("a11y-mixed-session", "0.9.6-1regolith-jammy");
    schemas(&tree);
    tree.file(OVERRIDE, &format!("{APPS}screen-magnifier-enabled=true\n"));
    let report = || tree.json(&["check", "--id", "A11Y-005"]).1;
    let old = report();
    assert_eq!(old["findings"], json!([]));
    assert_eq!(old["skipped"][0]["reason"], "needs-3.2-session");
    tree.file(SWAY_DESKTOP, "[Desktop Entry]\nName=Regolith\nExec=/usr/bin/regolith-session-wayland-launch\n")
        .file("/var/lib/dpkg/status", "Package: regolith-session-flashback\nStatus: install ok installed\nArchitecture: amd64\nVersion: 0.9.6-1regolith-jammy\n\nPackage: regolith-session-sway\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.3.1-1regolith-jammy\n");
    let mixed = report();
    assert_eq!(mixed["findings"].as_array().unwrap().len(), 1, "{mixed:#}");
    assert_eq!(mixed["findings"][0]["sessions"], json!(["sway"]));
    assert_eq!(mixed["skipped"][0]["id"], "A11Y-005");
    assert_eq!(mixed["skipped"][0]["reason"], "needs-3.2-session");
}

#[test]
fn unreadable_sway_binary_only_fails_checks_that_read_its_markers() {
    let tree = with_settings("a11y-unreadable-sway", STICKY);
    std::fs::set_permissions(tree.host(SWAY), std::fs::Permissions::from_mode(0o000)).unwrap();
    let (_, report) = tree.json(&["check", "--area", "a11y", "--session", "sway"]);
    assert_eq!(
        report["failures"].as_array().unwrap().len(),
        1,
        "{report:#}"
    );
    assert_eq!(report["failures"][0]["id"], "A11Y-001");
    assert_eq!(report["findings"], json!([]));
}

#[test]
fn accessibility_area_uses_system_settings_without_a_home() {
    let tree = with_settings(
        "a11y-no-home",
        &format!("{STICKY}[org.gnome.gnome-flashback]\na11y-keyboard=false\n"),
    );
    tree.file(SWAY, "sticky_keys").file(
        I3_SESSION,
        "[GNOME Session]\nRequiredComponents=gnome-flashback;\n",
    );
    let run = |args: &[&str]| {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_regolith-doctor"))
            .arg("--root")
            .arg(&tree.0)
            .arg("--json")
            .args(args)
            .env_clear()
            .envs(std::env::var_os("LLVM_PROFILE_FILE").map(|v| ("LLVM_PROFILE_FILE", v)))
            .output()
            .unwrap();
        let report: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(report.get("failures").is_none(), "{report:#}");
        report
    };
    let area = run(&["check", "--area", "a11y"]);
    assert_eq!(
        area["checks"],
        json!(["A11Y-001", "A11Y-002", "A11Y-003", "A11Y-004", "A11Y-005"])
    );
    let found = area["findings"].as_array().unwrap();
    assert_eq!(found.len(), 2, "{area:#}");
    for (session, detail) in [
        ("i3", "writable home settings profile"),
        ("sway", "A home is needed to create a user sway partial"),
    ] {
        let finding = found
            .iter()
            .find(|f| f["sessions"] == json!([session]))
            .unwrap();
        assert_eq!(finding["id"], "A11Y-001");
        assert!(message(finding).contains(detail));
        assert_eq!(finding["evidence"][0]["path"], OVERRIDE);
        assert_eq!(finding["evidence"][0]["line"], 2);
    }
    let sway = run(&["check", "--area", "a11y", "--session", "sway"]);
    assert_eq!(
        sway["findings"],
        json!([found
            .iter()
            .find(|f| f["sessions"] == json!(["sway"]))
            .unwrap()])
    );
    tree.remove(SWAY_DESKTOP);
    let auto = run(&["check", "--area", "a11y"]);
    assert_eq!(auto["findings"].as_array().unwrap().len(), 1, "{auto:#}");
    assert_eq!(auto["findings"][0]["sessions"], json!(["i3"]));
    let installed = run(&["check", "--area", "a11y", "--session", "i3"]);
    assert_eq!(
        installed["checks"],
        json!(["A11Y-001", "A11Y-003", "A11Y-005"])
    );
    assert_eq!(installed["findings"][0]["sessions"], json!(["i3"]));
    tree.remove(I3_DESKTOP);
    let none = run(&["check", "--area", "a11y", "--session", "sway"]);
    assert_eq!(none["findings"], json!([]));
}
