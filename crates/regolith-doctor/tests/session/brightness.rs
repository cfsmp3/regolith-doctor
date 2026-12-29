use std::fs::{File, FileTimes, Permissions, set_permissions};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::time::{Duration, UNIX_EPOCH};

use doctor_core::gvariant::Value as Setting;
use doctor_core::testutil::{Rpm, RpmFile, gvdb, variant};
use serde_json::{Value, json};

use super::{Tree, fedora, install};

const I3: &str = "/etc/regolith/i3/config";
const SWAY: &str = "/etc/regolith/sway/config";
const GSD: &str = "/usr/libexec/gsd-power";
const FLASHBACK: &str = "/usr/bin/gnome-flashback";
const POWERD: &str = "/usr/bin/regolith-powerd";
const POWERD_UNIT: &str = "/usr/lib/systemd/user/regolith-init-powerd.service";
const LIGHT: &str = "/usr/bin/light";
const BRIGHTNESSCTL: &str = "/usr/bin/brightnessctl";
const LIGHTCTL: &str = "/usr/bin/lightctl";
const XBACKLIGHT: &str = "/usr/bin/xbacklight";
const SCREEN: &str = "org.gnome.SettingsDaemon.Power.Screen";
const SERVICE: &str = "org.gnome.Shell.Brightness";
const POWER: &str = "org.gnome.settings-daemon.plugins.power";
const SCHEMA: &str = "/usr/share/glib-2.0/schemas/brightness.gschema.xml";
const DCONF: &str = "/home/user/.config/dconf/user";
const IDS: [&str; 4] = ["PWR-018", "PWR-019", "PWR-020", "PWR-021"];

fn x11_writer(tree: &Tree) {
    tree.program(GSD)
        .program(FLASHBACK)
        .file(
            "/usr/share/gnome-session/sessions/regolith-x11.session",
            "[GNOME Session]\nRequiredComponents=org.gnome.SettingsDaemon.Power;\n",
        )
        .file(
            "/usr/lib/systemd/user/org.gnome.SettingsDaemon.Power.service",
            "[Service]\nExecStart=/usr/libexec/gsd-power\n",
        );
}

fn sway_writer(tree: &Tree, marker: &str) {
    install(tree, &[("regolith-powerd", &[POWERD, POWERD_UNIT])]);
    tree.program(POWERD)
        .file(POWERD, marker)
        .file(
            POWERD_UNIT,
            "[Service]\nExecStart=/usr/bin/regolith-powerd\n",
        )
        .link(
            "/etc/systemd/user/regolith-wayland.target.wants/regolith-init-powerd.service",
            POWERD_UNIT,
        );
}

fn backlight(tree: &Tree, name: &str, target: &str, kind: &str, maximum: u64) {
    tree.file(&format!("{target}/max_brightness"), &maximum.to_string())
        .file(&format!("{target}/type"), kind)
        .link(&format!("/sys/class/backlight/{name}"), target);
}

fn settings(tree: &Tree, dim: bool, ambient: bool, delay: u32) {
    tree.file("/usr/share/glib-2.0/schemas/gschemas.compiled", "");
    tree.file(
        SCHEMA,
        &format!(
            r#"<schemalist>
  <schema id="{POWER}" path="/org/gnome/settings-daemon/plugins/power/">
    <key name="idle-dim" type="b"><default>{dim}</default></key>
    <key name="ambient-enabled" type="b"><default>{ambient}</default></key>
    <key name="idle-brightness" type="i"><default>40</default></key>
  </schema>
  <schema id="org.gnome.desktop.session" path="/org/gnome/desktop/session/">
    <key name="idle-delay" type="u"><default>{delay}</default></key>
  </schema>
</schemalist>"#
        ),
    );
}

fn checked(tree: &Tree, id: &str, session: Option<&str>) -> Vec<Value> {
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

fn kind(row: &Value) -> &str {
    row["evidence"][0]["note"].as_str().unwrap()
}

fn has_path(row: &Value, path: &str) -> bool {
    row["evidence"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["path"] == path)
}

fn only(rows: &[Value], expected: &str) {
    assert_eq!(
        rows.iter().map(kind).collect::<Vec<_>>(),
        [expected],
        "{rows:?}"
    );
}

#[test]
fn brightness_checks_explain_and_stay_quiet_on_builtin_sessions() {
    let pages = [
        include_str!("../../../../docs/checks/PWR-018.md"),
        include_str!("../../../../docs/checks/PWR-019.md"),
        include_str!("../../../../docs/checks/PWR-020.md"),
        include_str!("../../../../docs/checks/PWR-021.md"),
    ];
    let modern = Tree::new("brightness-selection");
    for (id, page) in IDS.into_iter().zip(pages) {
        let out = modern.doctor(&["explain", id]);
        assert!(out.status.success(), "{out:?}");
        assert_eq!(out.stdout, page.as_bytes());
    }
    let (_, report) = modern.json(&["check", "--area", "pwr"]);
    assert_eq!(
        report["checks"],
        json!((1..=25).map(|n| format!("PWR-{n:03}")).collect::<Vec<_>>())
    );

    for version in ["3.0.0", "3.1.0"] {
        let tree = Tree::builtin(&format!("brightness-{version}"), version);
        x11_writer(&tree);
        sway_writer(&tree, "light -S");
        backlight(&tree, "panel", "/sys/devices/panel", "raw", 200);
        backlight(&tree, "firmware", "/sys/devices/firmware", "firmware", 10);
        tree.file(FLASHBACK, SERVICE)
            .program(BRIGHTNESSCTL)
            .file(I3, "exec xrandr --brightness 0.5\n")
            .file(SWAY, "exec brightnessctl set 0\n");
        for id in IDS {
            assert!(checked(&tree, id, None).is_empty(), "{version} {id}");
        }
    }
}

#[test]
fn x11_requires_a_brightness_service_only_for_enabled_settings() {
    let tree = Tree::new("brightness-x11-service");
    backlight(&tree, "panel", "/sys/devices/panel", "raw", 200);
    assert!(checked(&tree, "PWR-018", Some("i3")).is_empty());
    x11_writer(&tree);
    settings(&tree, true, false, 60);
    let rows = checked(&tree, "PWR-018", Some("i3"));
    only(&rows, "no-service");
    assert!(has_path(&rows[0], GSD));
    assert!(rows[0]["evidence"].as_array().unwrap().iter().any(|e| {
        e["note"]
            .as_str()
            .is_some_and(|n| n.contains("idle-dim = true (schema default)"))
    }));

    settings(&tree, false, false, 60);
    assert!(checked(&tree, "PWR-018", Some("i3")).is_empty());
    tree.bytes(
        DCONF,
        &gvdb(
            &[(
                "/org/gnome/settings-daemon/plugins/power/ambient-enabled",
                variant(&Setting::Bool(true)),
            )],
            &[],
        ),
    );
    let rows = checked(&tree, "PWR-018", Some("i3"));
    only(&rows, "no-service");
    assert!(has_path(&rows[0], DCONF));
    tree.file(GSD, SCREEN);
    assert!(checked(&tree, "PWR-018", Some("i3")).is_empty());
    tree.file(GSD, "").file(FLASHBACK, SERVICE);
    assert!(checked(&tree, "PWR-018", Some("i3")).is_empty());
}

#[test]
fn sway_light_dimmer_requires_a_writer_for_an_active_delay() {
    let tree = Tree::new("brightness-sway-writer");
    backlight(&tree, "panel", "/sys/devices/panel", "raw", 200);
    backlight(&tree, "other", "/sys/devices/other", "raw", 200);
    settings(&tree, true, false, 0);
    assert!(checked(&tree, "PWR-018", Some("sway")).is_empty());
    sway_writer(&tree, "light -S");
    let rows = checked(&tree, "PWR-018", Some("sway"));
    only(&rows, "no-writer");
    assert!(has_path(&rows[0], "/sys/class/backlight/panel"));
    assert!(has_path(&rows[0], "/sys/class/backlight/other"));
    assert!(
        rows[0]["evidence"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["note"] == "light is missing")
    );

    settings(&tree, true, false, 19);
    assert!(checked(&tree, "PWR-018", Some("sway")).is_empty());
    settings(&tree, true, false, 20);
    tree.program(LIGHT)
        .file("/sys/devices/panel/brightness", "50");
    let brightness = tree.host("/sys/devices/panel/brightness");
    set_permissions(&brightness, Permissions::from_mode(0o444)).unwrap();
    let rows = checked(&tree, "PWR-018", Some("sway"));
    only(&rows, "no-writer");
    assert!(
        rows[0]["evidence"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| { e["note"] == "light is not setuid root and no auto candidate is writable" })
    );
    tree.remove("/etc/passwd").file(SWAY, "exec light -U 5\n");
    assert!(checked(&tree, "PWR-018", Some("sway")).is_empty());
    assert!(checked(&tree, "PWR-020", Some("sway")).is_empty());
    let owner = brightness.metadata().unwrap();
    let uid = owner.uid().wrapping_add(1);
    tree.file(
        "/etc/passwd",
        &format!(
            "user:x:{uid}:{}:U:/home/user:/bin/bash\n",
            owner.gid().wrapping_add(1)
        ),
    )
    .file("/etc/group", &format!("video:x:{}:user\n", owner.gid()));
    set_permissions(&brightness, Permissions::from_mode(0o464)).unwrap();
    assert!(checked(&tree, "PWR-018", Some("sway")).is_empty());
    let signed_delay = tree.read(SCHEMA).unwrap().replace(
        "name=\"idle-delay\" type=\"u\"",
        "name=\"idle-delay\" type=\"i\"",
    );
    tree.file(SCHEMA, &signed_delay);
    set_permissions(&brightness, Permissions::from_mode(0o444)).unwrap();
    assert!(checked(&tree, "PWR-018", Some("sway")).is_empty());

    tree.remove(LIGHT)
        .file(POWERD, "brightnessctl -q -c backlight set");
    settings(&tree, true, false, 20);
    assert!(checked(&tree, "PWR-018", Some("sway")).is_empty());
    tree.file(POWERD, SERVICE);
    assert!(checked(&tree, "PWR-018", Some("sway")).is_empty());
}

#[test]
fn sway_ambient_setting_requires_an_unmasked_proxy_and_an_illuminance_sensor() {
    let tree = Tree::new("brightness-sway-ambient");
    let sensor = "/sys/bus/iio/devices/iio:device1/in_illuminance_raw";
    let mask = "/etc/systemd/system/iio-sensor-proxy.service";
    backlight(&tree, "panel", "/sys/devices/panel", "raw", 200);
    sway_writer(&tree, "brightnessctl -q -c backlight set");
    tree.file(sensor, "42\n");
    assert!(checked(&tree, "PWR-018", Some("sway")).is_empty());
    install(&tree, &[("iio-sensor-proxy", &[])]);
    tree.remove(sensor)
        .file("/sys/bus/iio/devices/iio:device0/in_accel_x_raw", "1\n");
    assert!(checked(&tree, "PWR-018", Some("sway")).is_empty());
    tree.file(sensor, "42\n");
    let rows = checked(&tree, "PWR-018", Some("sway"));
    only(&rows, "ambient-ignored");
    assert!(has_path(&rows[0], sensor));
    tree.link(mask, "/dev/null");
    assert!(checked(&tree, "PWR-018", Some("sway")).is_empty());
    tree.remove(mask).file(POWERD, SERVICE);
    assert!(checked(&tree, "PWR-018", Some("sway")).is_empty());
    tree.file(POWERD, "unknown build");
    only(&checked(&tree, "PWR-018", Some("sway")), "ambient-ignored");
    settings(&tree, true, false, 60);
    assert!(checked(&tree, "PWR-018", Some("sway")).is_empty());
}

fn mismatch(tree: &Tree, i3: &str, sway: &str, severity: &str) {
    let rows = checked(tree, "PWR-019", None);
    only(&rows, "mismatch");
    assert_eq!(rows[0]["severity"], severity);
    assert_eq!(rows[0]["sessions"], json!(["sway"]));
    assert_eq!(
        rows[0]["message"],
        format!("The i3 writer selects {i3}, while the sway dimmer would select {sway}.")
    );
    for name in [i3, sway] {
        assert!(has_path(&rows[0], &format!("/sys/class/backlight/{name}")));
    }
}

#[test]
fn legacy_and_service_backlight_order_can_disagree() {
    let tree = Tree::new("brightness-writer-order");
    x11_writer(&tree);
    tree.file(GSD, SCREEN);
    sway_writer(&tree, SERVICE);
    backlight(
        &tree,
        "z-firmware",
        "/sys/devices/pci/panel",
        "firmware",
        20,
    );
    backlight(
        &tree,
        "a-firmware",
        "/sys/devices/pci-extra/panel",
        "firmware",
        20,
    );
    backlight(
        &tree,
        "platform",
        "/sys/devices/platform/panel",
        "platform",
        50,
    );
    backlight(&tree, "raw", "/sys/devices/raw/panel", "raw", 500);
    mismatch(&tree, "z-firmware", "a-firmware", "info");
    assert!(checked(&tree, "PWR-019", Some("i3")).is_empty());
    only(&checked(&tree, "PWR-019", Some("sway")), "mismatch");
    tree.remove("/sys/class/backlight/a-firmware");
    assert!(checked(&tree, "PWR-019", None).is_empty());
    tree.remove("/sys/class/backlight/z-firmware");
    assert!(checked(&tree, "PWR-019", None).is_empty());

    tree.remove("/sys/class/backlight/platform");
    backlight(&tree, "enabled", "/sys/devices/enabled/panel", "raw", 300);
    tree.file("/sys/devices/enabled/panel/device/enabled", "enabled\n")
        .file("/sys/devices/raw/panel/device/enabled", "disabled\n");
    tree.file(POWERD, "light -S");
    settings(&tree, true, false, 0);
    mismatch(&tree, "enabled", "raw", "warning");
    tree.file("/sys/devices/raw/panel/max_brightness", "300\n");
    assert!(checked(&tree, "PWR-019", None).is_empty());
    tree.file(POWERD, "brightnessctl -q -c backlight set");
    assert!(checked(&tree, "PWR-019", None).is_empty());
    tree.file(POWERD, "");
    assert!(checked(&tree, "PWR-019", None).is_empty());
    tree.file(POWERD, "light -S");
    settings(&tree, true, false, 19);
    assert!(checked(&tree, "PWR-019", None).is_empty());
}

#[test]
fn flashback_uses_an_enabled_builtin_drm_panel() {
    let tree = Tree::new("brightness-flashback-panel");
    x11_writer(&tree);
    sway_writer(&tree, SERVICE);
    tree.file(FLASHBACK, SERVICE);
    for (name, connector, state) in [
        ("z-panel", "card0-eDP-1", "enabled"),
        ("a-external", "card0-HDMI-A-1", "enabled"),
        ("b-panel", "card0-eDP-2", "disabled"),
    ] {
        let panel = format!("/sys/devices/gpu/{connector}");
        let target = format!("{panel}/backlight/{name}");
        backlight(&tree, name, &target, "raw", 200);
        tree.file(&format!("{panel}/enabled"), state)
            .link(&format!("{panel}/subsystem"), "/sys/class/drm")
            .link(&format!("{target}/device"), &panel)
            .link(&format!("/sys/class/drm/{connector}"), &panel);
    }
    mismatch(&tree, "z-panel", "a-external", "info");
    tree.file("/sys/devices/gpu/card0-eDP-1/enabled", "disabled\n");
    assert!(checked(&tree, "PWR-019", None).is_empty());
    tree.file(FLASHBACK, "");
    assert!(checked(&tree, "PWR-019", None).is_empty());
}

#[test]
fn x11_brightness_keys_and_the_loaded_bar_use_their_own_interfaces() {
    let tree = Tree::new("brightness-x11-controls");
    x11_writer(&tree);
    backlight(&tree, "panel", "/sys/devices/panel", "raw", 200);
    only(&checked(&tree, "PWR-020", Some("i3")), "unhandled");
    let media = "/usr/libexec/gsd-media-keys";
    let keys = "/usr/share/glib-2.0/schemas/org.gnome.gnome-flashback.keybindings.gschema.xml";
    tree.file(media, "screen-brightness");
    assert!(checked(&tree, "PWR-020", Some("i3")).is_empty());
    tree.remove(media)
        .file(keys, "<key name=\"screen-brightness-up\"/>");
    assert!(checked(&tree, "PWR-020", Some("i3")).is_empty());
    tree.remove(keys).file(
        I3,
        "bindsym XF86MonBrightnessUp nop\nbindsym XF86MonBrightnessDown nop\n",
    );
    assert!(checked(&tree, "PWR-020", Some("i3")).is_empty());
    let block = "/usr/share/i3xrocks/conf.d/80_brightness";
    tree.file("/usr/share/i3xrocks/scripts/brightness", SCREEN)
        .file("/usr/share/i3xrocks/conf.d/01_setup", "interval=1\n")
        .file(block, "[brightness]\ninterval=2\n")
        .file(media, "screen-brightness");
    assert!(checked(&tree, "PWR-020", Some("i3")).is_empty());
    tree.file(
        I3,
        &format!(
            "bar {{\n status_command {}\n}}\n",
            doctor_checks::bar::I3_STATUS_COMMAND
        ),
    );
    let rows = checked(&tree, "PWR-020", Some("i3"));
    only(&rows, "no-interface");
    assert!(has_path(&rows[0], block));
    let invalid = "/usr/share/i3xrocks/conf.d/81_invalid";
    tree.file(invalid, "[missing closing bracket\n");
    assert!(checked(&tree, "PWR-020", Some("i3")).is_empty());
    tree.remove(invalid);
    tree.file(GSD, SCREEN);
    assert!(checked(&tree, "PWR-020", Some("i3")).is_empty());
}

#[test]
fn lightctl_distinguishes_a_missing_helper_from_an_led_fallback() {
    let tree = Tree::new("brightness-wrapper-controls");
    tree.file(SWAY, "bindsym XF86MonBrightnessDown exec lightctl -\n");
    only(&checked(&tree, "PWR-020", Some("sway")), "no-tool");
    tree.program(BRIGHTNESSCTL)
        .dir("/sys/class/leds/input0::capslock");
    let rows = checked(&tree, "PWR-020", Some("sway"));
    only(&rows, "led");
    assert!(has_path(&rows[0], "/sys/class/leds/input0::capslock"));
    tree.file(LIGHTCTL, "brightnessctl -c backlight set 5%-");
    assert!(checked(&tree, "PWR-020", Some("sway")).is_empty());
}

#[test]
fn randr_ownership_and_the_newest_xorg_log_decide_whether_xbacklight_works() {
    let tree = Tree::new("brightness-randr");
    x11_writer(&tree);
    tree.file(I3, "exec xbacklight -dec 5\n")
        .file(SWAY, "exec xbacklight -dec 5\n")
        .program(XBACKLIGHT);
    for session in ["i3", "sway"] {
        assert!(checked(&tree, "PWR-020", Some(session)).is_empty());
    }
    install(&tree, &[("acpilight", &[XBACKLIGHT])]);
    assert!(checked(&tree, "PWR-020", Some("sway")).is_empty());
    tree.remove("/var/lib/dpkg/info/acpilight.list");
    install(&tree, &[("xbacklight", &[XBACKLIGHT])]);
    only(
        &checked(&tree, "PWR-020", Some("sway")),
        "no-randr-backlight",
    );
    assert!(checked(&tree, "PWR-020", Some("i3")).is_empty());
    let old = "/var/log/Xorg.0.log";
    let new = "/home/user/.local/share/xorg/Xorg.1.log";
    tree.file(old, "(II) modeset(0): Output eDP-1 connected\n")
        .file(new, "(II) intel(0): Output eDP-1 connected\n");
    for (path, seconds) in [(old, 100), (new, 200)] {
        File::open(tree.host(path))
            .unwrap()
            .set_times(FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(seconds)))
            .unwrap();
    }
    assert!(checked(&tree, "PWR-020", Some("i3")).is_empty());
    tree.file(
        new,
        "X.Org X Server\n(II) modeset(0): Output eDP-1 connected\n",
    );
    let rows = checked(&tree, "PWR-020", Some("i3"));
    only(&rows, "no-randr-backlight");
    assert_eq!(rows[0]["evidence"][3]["path"], new);
    assert_eq!(rows[0]["evidence"][3]["line"], 2);
    fedora(
        &tree,
        vec![Rpm::regolith("xbacklight").with_files(vec![RpmFile::regular(XBACKLIGHT, "")])],
    );
    only(
        &checked(&tree, "PWR-020", Some("sway")),
        "no-randr-backlight",
    );
}

#[test]
fn brightness_control_access_and_gamma_findings_keep_the_command_origin() {
    let tree = Tree::new("brightness-command-locations");
    backlight(&tree, "panel", "/sys/devices/panel", "raw", 200);
    tree.dir("/sys/class/leds/input0::capslock")
        .file(SWAY, concat!(
            "bindsym XF86MonBrightnessDown exec --no-startup-id env PATH=/usr/bin brightnessctl set 5%-, exec brightnessctl set 3%-\n",
            "exec xrandr --brightness 0.5 > brightness.log, xrandr --brightness 0.8\n",
            "exec xrandr --output eDP-1 --auto\n",
            "bindsym Mod4+x [app_id=\"unclosed\" exec xrandr --brightness 0.1\n",
        ));
    only(&checked(&tree, "PWR-020", Some("sway")), "gamma-only");
    tree.program(BRIGHTNESSCTL).program(LIGHT);
    let rows = checked(&tree, "PWR-020", Some("sway"));
    assert_eq!(
        rows.iter().map(kind).collect::<Vec<_>>(),
        ["no-access", "gamma-only"],
        "{rows:?}"
    );
    for (row, line) in rows.iter().zip([1, 2]) {
        assert_eq!(row["evidence"][1]["path"], SWAY);
        assert_eq!(row["evidence"][1]["line"], line);
    }
    assert!(has_path(&rows[0], "/sys/class/leds/input0::capslock"));
    tree.file(BRIGHTNESSCTL, "SetBrightness");
    only(&checked(&tree, "PWR-020", Some("sway")), "gamma-only");
    tree.file(SWAY, "exec light -U 5\n");
    only(&checked(&tree, "PWR-020", Some("sway")), "no-access");
    tree.file("/sys/devices/panel/brightness", "50\n");
    set_permissions(
        tree.host("/sys/devices/panel/brightness"),
        Permissions::from_mode(0o666),
    )
    .unwrap();
    assert!(checked(&tree, "PWR-020", Some("sway")).is_empty());
}

#[test]
fn brightnessctl_and_its_wrapper_need_a_floor_on_high_resolution_raw_panels() {
    let tree = Tree::new("brightness-zero-brightnessctl");
    x11_writer(&tree);
    tree.program(BRIGHTNESSCTL)
        .file(LIGHTCTL, "brightnessctl -c backlight set 5%-\n")
        .file(I3, "exec brightnessctl set 0\n")
        .file(
            SWAY,
            concat!(
                "exec lightctl -\n",
                "exec brightnessctl set 5%-, brightnessctl set 2%-\n",
                "exec brightnessctl -n set 5%-\n",
                "exec brightnessctl -n4 set 5%-\n",
                "exec brightnessctl set 5%+\n",
                "exec lightctl +\n",
            ),
        );
    backlight(&tree, "panel", "/sys/devices/panel", "raw", 100);
    only(&checked(&tree, "PWR-021", Some("i3")), "brightnessctl");
    let rows = checked(&tree, "PWR-021", Some("sway"));
    assert_eq!(
        rows.iter().map(kind).collect::<Vec<_>>(),
        ["brightnessctl", "lightctl"],
        "{rows:?}"
    );
    assert!(has_path(&rows[1], LIGHTCTL));
    assert_eq!(rows[0]["evidence"][1]["line"], 2);
    tree.file(LIGHTCTL, "brightnessctl -c backlight -n set 5%-\n");
    only(&checked(&tree, "PWR-021", Some("sway")), "brightnessctl");
    tree.file("/sys/devices/panel/max_brightness", "99");
    assert!(checked(&tree, "PWR-021", Some("sway")).is_empty());
    tree.file("/sys/devices/panel/max_brightness", "200")
        .file("/sys/devices/panel/type", "firmware");
    assert!(checked(&tree, "PWR-021", Some("sway")).is_empty());
}

#[test]
fn light_minimum_follows_the_selected_target_and_config_home() {
    let tree = Tree::new("brightness-zero-light");
    backlight(&tree, "panel", "/sys/devices/panel", "raw", 200);
    backlight(&tree, "other", "/sys/devices/other", "firmware", 99);
    tree.program(LIGHT).file(
        SWAY,
        concat!(
            "exec light -S 0\n",
            "exec light -s sysfs/backlight/panel -U 5\n",
            "exec light -d other -S 0\n",
            "exec light -s absent -U 5\n",
            "exec light -A 5\n",
            "exec lightctl -\n",
        ),
    );
    let auto = "/home/user/.config/light/targets/sysfs/backlight/auto/minimum";
    let named = "/home/user/.config/light/targets/sysfs/backlight/panel/minimum";
    let rows = checked(&tree, "PWR-021", Some("sway"));
    assert_eq!(
        rows.iter().map(kind).collect::<Vec<_>>(),
        ["light", "light", "lightctl"],
        "{rows:?}"
    );
    assert!(has_path(&rows[0], auto));
    assert!(has_path(&rows[1], named));
    assert!(has_path(&rows[2], auto));
    tree.file(auto, "1\n").file(named, "invalid\n");
    only(&checked(&tree, "PWR-021", Some("sway")), "light");
    tree.file(named, "2\n");
    assert!(checked(&tree, "PWR-021", Some("sway")).is_empty());

    tree.file("/etc/environment", "XDG_CONFIG_HOME=/home/user/settings\n");
    let rows = checked(&tree, "PWR-021", Some("sway"));
    assert_eq!(rows.len(), 3, "{rows:?}");
    for target in ["auto", "panel"] {
        let minimum = format!("/home/user/settings/light/targets/sysfs/backlight/{target}/minimum");
        assert!(rows.iter().any(|row| has_path(row, &minimum)));
        tree.file(&minimum, "3\n");
    }
    assert!(checked(&tree, "PWR-021", Some("sway")).is_empty());
}
