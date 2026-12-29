use std::fs::{Permissions, set_permissions};
use std::os::unix::fs::PermissionsExt;

use doctor_core::gvariant::{Type, Value as Setting};
use doctor_core::testutil::{Rpm, gvdb, variant};
use serde_json::{Value, json};

use super::{Tree, fedora, install};

const I3: &str = "/etc/regolith/i3/config";
const SWAY: &str = "/etc/regolith/sway/config";
const USER_SWAY: &str = "/home/user/.config/regolith3/sway/config.d/90_keyboard";
const STOCK_KEYS: &str = "/usr/share/regolith/sway/config.d/66_keyboard_backlight";
const GSD: &str = "/usr/libexec/gsd-power";
const MEDIA: &str = "/usr/libexec/gsd-media-keys";
const POWERD: &str = "/usr/bin/regolith-powerd";
const POWERD_UNIT: &str = "/usr/lib/systemd/user/regolith-init-powerd.service";
const IDLE_UNIT: &str = "/usr/lib/systemd/user/regolith-swayidle.service";
const UPOWERD: &str = "/usr/libexec/upowerd";
const LED: &str = "tpacpi::kbd_backlight";
const LED_DIR: &str = "/sys/class/leds/tpacpi::kbd_backlight";
const LED_WRITE: &str = "/sys/class/leds/tpacpi::kbd_backlight/brightness";
const MEDIA_SCHEMA: &str = "org.gnome.settings-daemon.plugins.media-keys";

fn upower(tree: &Tree, version: &str) {
    let status = "/var/lib/dpkg/status";
    let installed = tree.read(status).unwrap();
    tree.file(
        status,
        &format!("{installed}Package: upower\nStatus: install ok installed\nArchitecture: amd64\nVersion: {version}\n\n"),
    );
}

fn led(tree: &Tree, name: &str, max: &str) {
    tree.file(&format!("/sys/class/leds/{name}/max_brightness"), max);
}

fn i3_power(tree: &Tree) {
    tree.program(GSD).program(MEDIA).file(
        "/usr/share/gnome-session/sessions/regolith-x11.session",
        "[GNOME Session]\nRequiredComponents=org.gnome.SettingsDaemon.Power;org.gnome.SettingsDaemon.MediaKeys;\n",
    );
}

fn sway_power(tree: &Tree) {
    install(tree, &[("regolith-powerd", &[POWERD, POWERD_UNIT])]);
    tree.program(POWERD)
        .file(POWERD, "org.regolith.powerd.KeyboardIdle")
        .file(
            POWERD_UNIT,
            "[Service]\nExecStart=/usr/bin/regolith-powerd\n",
        )
        .link(
            "/etc/systemd/user/regolith-wayland.target.wants/regolith-init-powerd.service",
            POWERD_UNIT,
        );
}

fn keyboard(name: &str) -> Tree {
    let tree = Tree::new(name);
    upower(&tree, "1.91.4");
    led(&tree, LED, "3\n");
    i3_power(&tree);
    sway_power(&tree);
    tree
}

fn report(tree: &Tree, id: &str, session: Option<&str>) -> Vec<Value> {
    let mut args = vec!["check", "--id", id];
    if let Some(session) = session {
        args.extend(["--session", session]);
    }
    let (_, report) = tree.json(&args);
    assert_eq!(report["checks"], json!([id]), "{report}");
    assert!(report.get("failures").is_none(), "{report}");
    assert!(
        report.get("skipped").is_none_or(|rows| rows == &json!([])),
        "{report}"
    );
    let rows = report["findings"].as_array().unwrap();
    if let Some(session) = session {
        for row in rows {
            assert_eq!(row["sessions"], json!([session]), "{row}");
        }
    }
    rows.clone()
}

fn kinds(rows: &[Value], expected: &[&str]) {
    let actual: Vec<_> = rows
        .iter()
        .map(|row| row["evidence"][0]["note"].as_str().unwrap())
        .collect();
    assert_eq!(actual, expected, "{rows:#?}");
}

fn origin(row: &Value, path: &str, line: u64) {
    assert_eq!(row["evidence"][1]["path"], path, "{row}");
    assert_eq!(row["evidence"][1]["line"], line, "{row}");
}

fn selector_tree(name: &str) -> Tree {
    let tree = keyboard(name);
    tree.program("/usr/bin/gnome-flashback")
        .file(MEDIA, "screen-brightness")
        .file(
            "/usr/lib/systemd/user/org.gnome.SettingsDaemon.Power.service",
            "[Service]\nExecStart=/usr/libexec/gsd-power\n",
        )
        .program("/usr/bin/brightnessctl")
        .file("/usr/bin/brightnessctl", "org.freedesktop.login1")
        .file("/sys/class/backlight/intel_backlight/max_brightness", "255")
        .file("/sys/class/backlight/intel_backlight/type", "raw");
    tree
}

fn selector(tree: &Tree, options: &str) {
    tree.file(
        I3,
        &format!("# Brightness keys\nexec brightnessctl {options} set 0\n"),
    );
}

#[test]
fn keyboard_selector_is_handled_by_the_keyboard_writer_check() {
    let tree = selector_tree("keyboard-led-selector");
    for options in [
        "-d tpacpi::kbd_backlight",
        "--device tpacpi::kbd_backlight",
        "--device=tpacpi::kbd_backlight",
    ] {
        selector(&tree, options);
        kinds(&report(&tree, "PWR-020", Some("i3")), &[]);
        kinds(&report(&tree, "PWR-021", Some("i3")), &[]);
        let rows = report(&tree, "PWR-025", Some("i3"));
        kinds(&rows, &["stale-restore"]);
        origin(&rows[0], I3, 2);
        assert_eq!(rows[0]["evidence"][2]["path"], LED_DIR);
    }
}

fn assert_screen_finding(tree: &Tree) {
    assert_eq!(
        report(tree, "PWR-021", Some("i3")),
        [json!({
            "id": "PWR-021",
            "severity": "warning",
            "sessions": ["i3"],
            "message": "brightnessctl can step a raw panel to zero brightness.",
            "evidence": [
                {"note": "brightnessctl"},
                {"path": I3, "line": 2},
                {"path": "/usr/bin/brightnessctl", "note": "brightnessctl keeps zero unless -n is given"},
                {"path": "/sys/class/backlight/intel_backlight", "note": "intel_backlight (raw, max 255, no connector)"},
                {"note": "Legacy gsd and the Flashback service keep MAX(1, max_brightness / 100), or 0 on raw hardware below 99. Powerd's brightness service keeps at least 1 above 0%. brightnessctl -n keeps 1, or -nN keeps N raw."}
            ],
            "fixes": [{
                "class": "report-only",
                "summary": "Configure a positive minimum for the helper or use the session brightness service."
            }]
        })]
    );
    kinds(&report(tree, "PWR-025", Some("i3")), &[]);
}

#[test]
fn explicit_screen_selector_keeps_the_raw_panel_finding() {
    let tree = selector_tree("keyboard-explicit-screen");
    selector(&tree, "--device=intel_backlight");
    assert_screen_finding(&tree);
}

#[test]
fn default_selector_keeps_the_raw_panel_finding() {
    let tree = selector_tree("keyboard-default-screen");
    selector(&tree, "");
    assert_screen_finding(&tree);
}

#[test]
fn keyboard_checks_explain_and_stay_quiet_without_lights() {
    let tree = Tree::new("keyboard-check-pages");
    for (id, page) in [
        (
            "PWR-022",
            include_str!("../../../../docs/checks/PWR-022.md"),
        ),
        (
            "PWR-023",
            include_str!("../../../../docs/checks/PWR-023.md"),
        ),
        (
            "PWR-024",
            include_str!("../../../../docs/checks/PWR-024.md"),
        ),
        (
            "PWR-025",
            include_str!("../../../../docs/checks/PWR-025.md"),
        ),
    ] {
        let out = tree.doctor(&["explain", id]);
        assert!(out.status.success(), "{out:?}");
        assert_eq!(out.stdout, page.as_bytes());
        kinds(&report(&tree, id, None), &[]);
    }
}

#[test]
fn keyboard_keys_need_upower_and_unmasked_plugins() {
    let tree = Tree::new("keyboard-missing-upower");
    led(&tree, LED, "3");
    let rows = report(&tree, "PWR-022", None);
    kinds(&rows, &["no-upower", "no-upower"]);
    assert_eq!(rows[0]["evidence"][1]["path"], "/var/lib/dpkg/status");
    assert_eq!(rows[1]["sessions"], json!(["sway"]));
    upower(&tree, "1.91.4");
    let system_mask = "/etc/systemd/system/upower.service";
    tree.link(system_mask, "/dev/null");
    let rows = report(&tree, "PWR-022", Some("i3"));
    kinds(&rows, &["no-upower"]);
    assert_eq!(rows[0]["evidence"][1]["path"], system_mask);
    tree.remove(system_mask);
    let rows = report(&tree, "PWR-022", Some("i3"));
    kinds(&rows, &["no-handler", "no-handler"]);
    assert_eq!(rows[0]["evidence"][1]["path"], MEDIA);
    assert_eq!(rows[1]["evidence"][1]["path"], GSD);

    i3_power(&tree);
    let user_mask = "/home/user/.config/systemd/user/org.gnome.SettingsDaemon.MediaKeys.service";
    let power_mask = "/etc/systemd/user/org.gnome.SettingsDaemon.Power.target";
    tree.link(user_mask, "/dev/null")
        .link(power_mask, "/dev/null");
    let rows = report(&tree, "PWR-022", Some("i3"));
    kinds(&rows, &["no-handler", "no-handler"]);
    assert_eq!(rows[0]["evidence"][1]["path"], user_mask);
    assert_eq!(rows[0]["fixes"][0]["class"], "guided");
    assert_eq!(rows[1]["evidence"][1]["path"], power_mask);
    assert_eq!(rows[1]["fixes"][0]["class"], "report-only");
    tree.remove(user_mask).remove(power_mask);
    kinds(&report(&tree, "PWR-022", None), &[]);
}

#[test]
fn clearing_an_i3_static_shortcut_requires_a_regular_replacement() {
    let tree = keyboard("keyboard-static-shortcuts");
    let db = "/home/user/.config/dconf/user";
    let schema = "/usr/share/glib-2.0/schemas/keyboard.gschema.xml";
    let up = "/org/gnome/settings-daemon/plugins/media-keys/keyboard-brightness-up";
    let static_up = "/org/gnome/settings-daemon/plugins/media-keys/keyboard-brightness-up-static";
    let strings = Type::parse("as").unwrap();
    let empty = variant(&Setting::Array(strings.clone(), vec![]));
    let regular = variant(&Setting::Array(
        strings,
        vec![Setting::String("XF86KbdBrightnessUp".into())],
    ));
    tree.file("/usr/share/glib-2.0/schemas/gschemas.compiled", "")
        .file(schema, &format!(
            r#"<schemalist><schema id="{MEDIA_SCHEMA}" path="/org/gnome/settings-daemon/plugins/media-keys/">
            <key name="keyboard-brightness-up" type="as"><default>['']</default></key>
            <key name="keyboard-brightness-up-static" type="as"><default>['XF86KbdBrightnessUp']</default></key>
            </schema></schemalist>"#
        ));
    kinds(&report(&tree, "PWR-022", Some("i3")), &[]);
    tree.bytes(db, &gvdb(&[(static_up, empty.clone())], &[]));
    let rows = report(&tree, "PWR-022", Some("i3"));
    kinds(&rows, &["key-off"]);
    assert_eq!(rows[0]["evidence"][1]["path"], db);
    tree.bytes(db, &gvdb(&[(static_up, empty), (up, regular)], &[]));
    kinds(&report(&tree, "PWR-022", Some("i3")), &[]);
}

#[test]
fn sway_keyboard_keys_follow_effective_bindings_and_write_access() {
    let tree = keyboard("keyboard-sway-bindings");
    tree.file(
        SWAY,
        &format!("include {STOCK_KEYS}\ninclude {USER_SWAY}\n"),
    );
    tree.file(
        STOCK_KEYS,
        "bindsym XF86KbdBrightnessUp exec regolith-quick-toggle keyboard-backlight up\n",
    );
    let rows = report(&tree, "PWR-022", Some("sway"));
    kinds(&rows, &["no-helper"]);
    origin(&rows[0], STOCK_KEYS, 1);

    install(&tree, &[("regolith-wm-quick-toggles", &[])]);
    kinds(&report(&tree, "PWR-022", Some("sway")), &[]);
    tree.file(USER_SWAY, "bindsym XF86KbdBrightnessUp nop\n");
    let rows = report(&tree, "PWR-022", Some("sway"));
    kinds(&rows, &["binding-off"]);
    origin(&rows[0], USER_SWAY, 1);

    tree.file(LED_WRITE, "1");
    set_permissions(tree.host(LED_WRITE), Permissions::from_mode(0o444)).unwrap();
    for (command, reason) in [
        (
            "sudo brightnessctl --device=tpacpi::kbd_backlight set 1",
            "sudo invocation has no terminal",
        ),
        (
            "light -s sysfs/leds/tpacpi::kbd_backlight -S 1",
            "writer lacks access",
        ),
    ] {
        tree.file(
            USER_SWAY,
            &format!("bindsym XF86KbdBrightnessUp exec {command}\n"),
        );
        let rows = report(&tree, "PWR-022", Some("sway"));
        kinds(&rows, &["no-access"]);
        origin(&rows[0], USER_SWAY, 1);
        assert!(rows[0]["message"].as_str().unwrap().contains(reason));
        assert_eq!(rows[0]["evidence"][2]["path"], LED_DIR);
    }
    set_permissions(tree.host(LED_WRITE), Permissions::from_mode(0o666)).unwrap();
    kinds(&report(&tree, "PWR-022", Some("sway")), &[]);
}

#[test]
fn upower_markers_override_versions_and_device_findings_have_no_session() {
    let tree = Tree::new("keyboard-upower-markers");
    upower(&tree, "1.90.0-1");
    for (name, max) in [
        (LED, "3"),
        ("platform::kbd_backlight", "10"),
        ("lp5523:kb1", "2"),
        ("vendor::thinklight", "1"),
        ("keyboard::capslock", "1"),
        ("tpacpi::thinkvantage", "1"),
        ("broken::kbd_backlight", "invalid"),
    ] {
        led(&tree, name, max);
    }
    for text in [
        "",
        "max brightness not yet available\ncannot find a keyboard backlight",
    ] {
        tree.file(UPOWERD, text);
        let rows = report(&tree, "PWR-023", None);
        kinds(&rows, &["unnamed", "unnamed", "one-driven"]);
        assert!(
            rows[2]["message"]
                .as_str()
                .unwrap()
                .contains("platform::kbd_backlight, tpacpi::kbd_backlight")
        );
        assert!(
            rows.iter().all(|row| row["sessions"] == json!([])),
            "{rows:?}"
        );
    }
    tree.file(UPOWERD, "max brightness not yet available");
    let rows = report(&tree, "PWR-023", None);
    kinds(&rows, &["unnamed", "composite"]);
    assert_eq!(rows[1]["severity"], "info");
    assert_eq!(
        rows[1]["message"],
        "UPower drives these keyboard lights together with a ceiling of 2"
    );
    assert_eq!(rows[1]["evidence"][1]["path"], UPOWERD);
    assert!(rows.iter().all(|row| row["sessions"] == json!([])));
}

#[test]
fn rpm_upower_version_and_legacy_marker_choose_the_device_generation() {
    let tree = Tree::new("keyboard-rpm-upower");
    led(&tree, LED, "3");
    led(&tree, "lp5523:kb1", "2");
    fedora(&tree, vec![]);
    let rows = report(&tree, "PWR-022", Some("sway"));
    kinds(&rows, &["no-upower"]);
    assert_eq!(
        rows[0]["evidence"][1]["path"],
        "/usr/lib/sysimage/rpm/rpmdb.sqlite"
    );
    for (version, expected) in [("1.90.0", "unnamed"), ("1.91.4", "composite")] {
        let mut package = Rpm::new("upower");
        package.version = version.into();
        fedora(&tree, vec![package]);
        kinds(&report(&tree, "PWR-023", None), &[expected]);
    }
    tree.file(UPOWERD, "cannot find a keyboard backlight");
    let rows = report(&tree, "PWR-023", None);
    kinds(&rows, &["unnamed"]);
    assert_eq!(rows[0]["sessions"], json!([]));
    assert_eq!(rows[0]["evidence"][1]["path"], UPOWERD);
}

#[test]
fn keyboard_service_reports_missing_endpoints_and_lid_sleep_behavior() {
    let tree = keyboard("keyboard-services");
    let rows = report(&tree, "PWR-024", None);
    kinds(&rows, &["lid-sleep"]);
    assert_eq!(rows[0]["sessions"], json!(["sway"]));
    assert_eq!(rows[0]["evidence"][1]["path"], POWERD);

    tree.file(POWERD, "build without keyboard idle");
    let rows = report(&tree, "PWR-024", None);
    kinds(&rows, &["no-service"]);
    assert_eq!(rows[0]["severity"], "warning");
    assert_eq!(rows[0]["sessions"], json!(["sway"]));
    assert_eq!(rows[0]["evidence"][1]["path"], POWERD);

    tree.remove(GSD)
        .remove("/etc/systemd/user/regolith-wayland.target.wants/regolith-init-powerd.service");
    let rows = report(&tree, "PWR-024", None);
    kinds(&rows, &["no-service", "no-service"]);
    assert_eq!(rows[0]["severity"], "info");
    assert_eq!(rows[0]["evidence"][1]["path"], GSD);
    assert_eq!(rows[1]["severity"], "info");
    sway_power(&tree);
    let session = "/usr/share/gnome-session/sessions/regolith-x11.session";
    tree.file(session, "[GNOME Session]\nRequiredComponents=i3;\n");
    let rows = report(&tree, "PWR-024", None);
    kinds(&rows, &["no-service"]);
    assert_eq!(rows[0]["severity"], "warning");
    assert_eq!(rows[0]["evidence"][1]["path"], session);
}

#[test]
fn sway_reports_user_launches_and_activation_files_that_compete_for_power() {
    let tree = keyboard("keyboard-power-name");
    let desktop = "/home/user/.config/autostart/power.desktop";
    let bus = "/home/user/.local/share/dbus-1/services";
    tree.file(
        SWAY,
        &format!("exec /usr/libexec/gsd-power\ninclude {USER_SWAY}\n"),
    );
    tree.file(
        USER_SWAY,
        "exec env MODE=test /usr/libexec/gsd-power\nbindsym Mod4+p exec /usr/libexec/gsd-power\n",
    )
    .file(desktop, "[Desktop Entry]\nType=Application\nName=Power\nExec=/usr/libexec/gsd-power\n")
    .file("/home/user/.config/autostart/hidden.desktop", "[Desktop Entry]\nType=Application\nName=Hidden\nExec=gsd-power\nHidden=true\n")
    .file("/home/user/.config/autostart/other.desktop", "[Desktop Entry]\nType=Application\nName=Other\nExec=other\n")
    .file(&format!("{bus}/power.service"), "[D-BUS Service]\nName=org.gnome.SettingsDaemon.Power\nExec=/usr/libexec/gsd-power\n")
    .file(&format!("{bus}/unit.service"), "[D-BUS Service]\nName=org.gnome.SettingsDaemon.Power\nSystemdService=override-power.service\n")
    .file(&format!("{bus}/other.service"), "[D-BUS Service]\nName=org.example.Other\nExec=/usr/libexec/gsd-power\n")
    .file(&format!("{bus}/README"), "not an activation file");
    let rows = report(&tree, "PWR-024", Some("sway"));
    kinds(
        &rows,
        &[
            "name-taken",
            "name-taken",
            "name-taken",
            "name-taken",
            "name-taken",
            "lid-sleep",
        ],
    );
    for (row, path, line) in [
        (&rows[0], desktop, 4),
        (&rows[1], USER_SWAY, 1),
        (&rows[2], USER_SWAY, 2),
        (&rows[3], &format!("{bus}/power.service"), 2),
        (&rows[4], &format!("{bus}/unit.service"), 2),
    ] {
        origin(row, path, line);
    }
}

#[test]
fn i3_detects_competing_writers_in_bindings_startup_and_lockers() {
    let tree = keyboard("keyboard-i3-writers");
    tree.file("/usr/bin/brightnessctl", "org.freedesktop.login1")
        .file(LED_WRITE, "2");
    set_permissions(tree.host(LED_WRITE), Permissions::from_mode(0o666)).unwrap();
    tree.file(I3, &format!(concat!(
        "bindsym Mod4+a exec --no-startup-id brightnessctl -d 'tpacpi::kbd_backligh?' set 1\n",
        "bindsym Mod4+a exec brightnessctl -d tpacpi::kbd_backlight set 2\n",
        "exec sh -c 'echo 0 > {write}'\n",
        "exec printf '%s' 1 >> {write}\n",
        "exec tee {write} < /dev/null\n",
        "exec xss-lock --notifier /usr/bin/notify -- light -s sysfs/leds/tpacpi::kbd_backlight -S 0\n",
        "exec xss-lock -s seat0 --transfer-sleep-lock 'echo 0 > {write}'\n",
        "exec xautolock -time 2 -locker 'brightnessctl -d tpacpi::kbd_backlight set 0'\n",
        "exec xidlehook --timer 10 'echo 0 > {write}' 'echo 2 > {write}'\n",
        "exec brightnessctl -c backlight -d tpacpi::kbd_backlight set 0\n",
        "exec brightnessctl -d 'absent::*' set 0\n",
        "exec brightnessctl -d tpacpi::kbd_backlight get\n",
        "exec cat < {write}\n",
    ), write = LED_WRITE));
    let rows = report(&tree, "PWR-025", Some("i3"));
    kinds(
        &rows,
        &[
            "double-dim",
            "double-dim",
            "double-dim",
            "double-dim",
            "stale-restore",
            "stale-restore",
            "stale-restore",
            "stale-restore",
        ],
    );
    for (index, row) in rows.iter().enumerate() {
        origin(row, I3, [6, 7, 8, 9, 1, 3, 4, 5][index]);
    }
    assert_eq!(
        rows[4]["evidence"][1]["note"],
        "brightnessctl device pattern tpacpi::kbd_backligh?"
    );
    set_permissions(tree.host(LED_WRITE), Permissions::from_mode(0o444)).unwrap();
    let rows = report(&tree, "PWR-025", Some("i3"));
    kinds(&rows, &["double-dim", "stale-restore"]);
    origin(&rows[0], I3, 8);
}

#[test]
fn sway_startup_and_the_latest_binding_report_direct_writes() {
    let tree = keyboard("keyboard-sway-writers");
    tree.file("/usr/bin/brightnessctl", "org.freedesktop.login1");
    tree.file(
        SWAY,
        concat!(
            "bindsym Mod4+a exec brightnessctl -d tpacpi::kbd_backlight set 0\n",
            "bindsym Mod4+a nop\n",
            "exec_always env TEST=1 brightnessctl --device=tpacpi::kbd_backlight set 1\n",
            "bindsym Mod4+b nop\n",
            "bindsym Mod4+b exec brightnessctl -d tpacpi::kbd_backlight restore\n",
            "exec sudo brightnessctl --device=tpacpi::kbd_backlight set 0\n",
        ),
    );
    let rows = report(&tree, "PWR-025", Some("sway"));
    kinds(&rows, &["stale-restore", "stale-restore"]);
    origin(&rows[0], SWAY, 3);
    origin(&rows[1], SWAY, 5);
}

#[test]
fn swayidle_default_file_keeps_effective_timeout_and_lock_commands() {
    let tree = keyboard("keyboard-idle-default");
    let default = "/home/user/.config/swayidle/config";
    tree.file("/usr/bin/brightnessctl", "org.freedesktop.login1");
    tree.file(default, concat!(
        "lock 'brightnessctl -d tpacpi::kbd_backlight set 1'\n",
        "lock 'swaylock'\n",
        "timeout 10 'brightnessctl -d tpacpi::kbd_backlight set 0' resume 'brightnessctl -d tpacpi::kbd_backlight set 3'\n",
        "before-sleep 'brightnessctl -d tpacpi::kbd_backlight set 0'\n",
        "after-resume 'brightnessctl -d tpacpi::kbd_backlight set 3'\n",
        "unlock 'brightnessctl -d tpacpi::kbd_backlight set 3'\n",
        "idlehint 10\n",
    ));
    let rows = report(&tree, "PWR-025", Some("sway"));
    kinds(&rows, &["double-dim", "double-dim", "double-dim"]);
    for (row, line) in rows.iter().zip([3, 4, 5]) {
        origin(row, default, line);
    }
    tree.file(default, "unrecognized event\n");
    kinds(&report(&tree, "PWR-025", Some("sway")), &[]);
}

#[test]
fn turning_off_the_shipped_sway_partial_leaves_the_keys_unbound() {
    let tree = keyboard("keyboard-sway-partial");
    let user_partial = "/home/user/.config/regolith3/sway/config.d/66_keyboard_backlight";
    install(&tree, &[("regolith-wm-quick-toggles", &[])]);
    tree.file(SWAY, "include $(/usr/bin/regolith-wm-partials sway)\n")
        .file(
            STOCK_KEYS,
            "bindsym XF86KbdBrightnessUp exec regolith-quick-toggle keyboard-backlight up\n",
        );
    kinds(&report(&tree, "PWR-022", Some("sway")), &[]);
    tree.link(user_partial, "/dev/null");
    let rows = report(&tree, "PWR-022", Some("sway"));
    kinds(&rows, &["binding-off", "binding-off", "binding-off"]);
    for row in &rows {
        assert_eq!(row["evidence"][1]["path"], user_partial);
    }
    tree.remove(user_partial).file(
        user_partial,
        "bindsym XF86KbdBrightnessUp exec regolith-quick-toggle screen-brightness up\n",
    );
    let rows = report(&tree, "PWR-022", Some("sway"));
    kinds(&rows, &["binding-off", "binding-off", "binding-off"]);
    let up = rows
        .iter()
        .find(|row| {
            row["message"]
                .as_str()
                .unwrap()
                .starts_with("XF86KbdBrightnessUp")
        })
        .unwrap();
    origin(up, user_partial, 1);
}

#[test]
fn unoffered_leds_do_not_imply_missing_session_handlers_or_writers() {
    let tree = Tree::new("keyboard-unoffered");
    led(&tree, "vendor::keyboard", "5");
    for id in ["PWR-022", "PWR-024", "PWR-025"] {
        kinds(&report(&tree, id, None), &[]);
    }
    upower(&tree, "1.91.4");
    for id in ["PWR-022", "PWR-024", "PWR-025"] {
        kinds(&report(&tree, id, None), &[]);
    }
    kinds(&report(&tree, "PWR-023", None), &["unnamed"]);
}

#[test]
fn keyboard_writers_are_quiet_without_a_session_daemon() {
    let tree = keyboard("keyboard-no-daemons");
    tree.file("/usr/bin/brightnessctl", "org.freedesktop.login1")
        .file(I3, "exec brightnessctl -d tpacpi::kbd_backlight set 0\n")
        .file(SWAY, "exec brightnessctl -d tpacpi::kbd_backlight set 0\n");
    kinds(
        &report(&tree, "PWR-025", None),
        &["stale-restore", "stale-restore"],
    );
    tree.remove(GSD).file(POWERD, "build without keyboard idle");
    kinds(&report(&tree, "PWR-025", None), &[]);
}

#[test]
fn swayidle_units_and_extra_launches_resolve_their_own_file_and_arguments() {
    let tree = keyboard("keyboard-idle-unit");
    let default = "/home/user/.config/swayidle/config";
    let own = "/run/user/1000/keyboard.conf";
    let custom = "/home/user/.config/keyboard.conf";
    let write = "brightnessctl -d tpacpi::kbd_backlight set 0";
    tree.file("/usr/bin/brightnessctl", "org.freedesktop.login1")
        .program("/usr/bin/swayidle")
        .file(default, &format!("timeout 9 '{write}'\n"))
        .file(own, &format!("before-sleep '{write}'\n"))
        .file(custom, &format!("timeout 8 '{write}'\n"))
        .file(IDLE_UNIT, &format!(
            "[Service]\nExecStart=/usr/bin/swayidle -w -C %t/keyboard.conf -- timeout 0 '{write}' resume '{write}' timeout 10 'true' resume '{write}' unlock '{write}' idlehint 15\n"
        ));
    let rows = report(&tree, "PWR-025", Some("sway"));
    kinds(&rows, &["double-dim", "double-dim"]);
    origin(&rows[0], own, 1);
    origin(&rows[1], IDLE_UNIT, 2);
    tree.file(IDLE_UNIT, &format!("[Service]\nExecStart=/usr/bin/swayidle -w lock '{write}'\n"))
        .file(SWAY, &format!(concat!(
            "exec swayidle -wC.config/keyboard.conf before-sleep '{0}' after-resume '{0}' lock '{0}'\n",
            "exec swayidle -S seat0 timeout 15 'true' resume '{0}'\n",
            "exec swayidle -C /home/user/absent timeout 15 'true'\n",
            "exec swayidle -C /home/user/absent unknown '{0}'\n",
        ), write));
    let rows = report(&tree, "PWR-025", Some("sway"));
    kinds(
        &rows,
        &[
            "double-dim",
            "double-dim",
            "double-dim",
            "double-dim",
            "double-dim",
        ],
    );
    for (row, (path, line)) in rows.iter().zip([
        (SWAY, 1),
        (SWAY, 2),
        (custom, 1),
        (default, 1),
        (IDLE_UNIT, 2),
    ]) {
        origin(row, path, line);
    }
    set_permissions(tree.host(custom), Permissions::from_mode(0o000)).unwrap();
    assert_eq!(report(&tree, "PWR-025", Some("sway")).len(), 4);
    tree.link(
        "/home/user/.config/systemd/user/regolith-swayidle.service",
        "/dev/null",
    )
    .file(SWAY, "");
    kinds(&report(&tree, "PWR-025", Some("sway")), &[]);
}
