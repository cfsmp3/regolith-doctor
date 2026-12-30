use doctor_core::gvariant::{Type, Value as Setting};
use doctor_core::testutil::{gvdb, variant};
use serde_json::{Value, json};

use super::{Tree, install};

const RFKILL: &str = "org.gnome.SettingsDaemon.Rfkill";
const MEDIA: &str = "org.gnome.SettingsDaemon.MediaKeys";
const I3_TARGET: &str = "/usr/lib/systemd/user/gnome-session@regolith-x11.target";
const SWAY_TARGET: &str = "/usr/lib/systemd/user/gnome-session@regolith-wayland.target";
const MEDIA_BINDINGS: &str = "/usr/share/regolith/sway/config.d/65_media_keybindings";
const HELPER: &str = "/usr/bin/regolith-sway-gsd-keys";
const BLUEZ: &str = "/usr/lib/systemd/system/bluetooth.service";
const BLUEZ_WANTS: &str = "/etc/systemd/system/bluetooth.target.wants/bluetooth.service";
const TLP: &str = "/usr/lib/systemd/system/tlp.service";
const TLP_WANTS: &str = "/etc/systemd/system/multi-user.target.wants/tlp.service";
const SCHEMA: &str =
    "/usr/share/glib-2.0/schemas/org.gnome.settings-daemon.plugins.media-keys.gschema.xml";

fn package(tree: &Tree, name: &str, version: &str) {
    let path = "/var/lib/dpkg/status";
    let previous = tree.read(path).unwrap();
    tree.file(
        path,
        &format!("{previous}Package: {name}\nStatus: install ok installed\nArchitecture: amd64\nVersion: {version}\n\n"),
    );
}

fn daemon(tree: &Tree, unit: &str, program: &str) {
    tree.program(program)
        .file(
            &format!("/usr/lib/systemd/user/{unit}.service"),
            &format!("[Service]\nExecStart={program}\n"),
        )
        .file(
            &format!("/usr/lib/systemd/user/{unit}.target"),
            &format!("[Unit]\nWants={unit}.service\n"),
        );
}

fn radios(name: &str) -> Tree {
    let tree = Tree::new(name);
    daemon(&tree, RFKILL, "/usr/libexec/gsd-rfkill");
    daemon(&tree, MEDIA, "/usr/libexec/gsd-media-keys");
    install(
        &tree,
        &[("regolith-sway-media-keys", &[MEDIA_BINDINGS, HELPER])],
    );
    tree.file(I3_TARGET, &format!("[Unit]\nWants={RFKILL}.target {MEDIA}.target\n"))
        .file(SWAY_TARGET, &format!("[Unit]\nWants={RFKILL}.target\n"))
        .file("/sys/class/rfkill/rfkill0/type", "wlan\n")
        .file("/sys/class/rfkill/rfkill1/type", "bluetooth\n")
        .file("/etc/regolith/sway/config", "include $(/usr/bin/regolith-wm-partials sway)\n")
        .file(MEDIA_BINDINGS, "\
bindsym XF86WLAN exec regolith-sway-gsd-keys rfkill\n\
bindsym XF86UWB exec regolith-sway-gsd-keys rfkill\n\
bindsym XF86RFKill exec regolith-sway-gsd-keys rfkill\n\
bindsym XF86Bluetooth exec regolith-sway-gsd-keys bluetooth\n")
        .program(HELPER)
        .file("/usr/share/glib-2.0/schemas/gschemas.compiled", "")
        .file(SCHEMA, r#"<schemalist>
  <schema id="org.gnome.settings-daemon.plugins.media-keys" path="/org/gnome/settings-daemon/plugins/media-keys/">
    <key name="rfkill-static" type="as"><default>['XF86WLAN', 'XF86UWB', 'XF86RFKill']</default></key>
    <key name="rfkill" type="as"><default>[]</default></key>
    <key name="rfkill-bluetooth-static" type="as"><default>['XF86Bluetooth']</default></key>
    <key name="rfkill-bluetooth" type="as"><default>[]</default></key>
  </schema>
</schemalist>"#);
    tree
}

fn findings(tree: &Tree, id: &str, session: Option<&str>) -> Vec<Value> {
    let mut args = vec!["check", "--id", id];
    if let Some(session) = session {
        args.extend(["--session", session]);
    }
    let (_, report) = tree.json(&args);
    assert_eq!(report["checks"], json!([id]), "{report}");
    assert!(report.get("failures").is_none(), "{report}");
    report["findings"].as_array().unwrap().clone()
}

fn kinds(rows: &[Value], expected: &[&str]) {
    let actual: Vec<_> = rows
        .iter()
        .map(|row| row["evidence"][0]["note"].as_str().unwrap())
        .collect();
    assert_eq!(actual, expected, "{rows:#?}");
}

fn message(row: &Value) -> &str {
    row["message"].as_str().unwrap()
}

#[test]
fn rfkill_hardware_controls_which_keys_are_checked() {
    let tree = radios("radio-switches");
    kinds(&findings(&tree, "SES-021", None), &[]);
    kinds(&findings(&tree, "SES-022", None), &[]);
    tree.remove("/usr/libexec/gsd-rfkill");
    let rows = findings(&tree, "SES-021", Some("i3"));
    kinds(&rows, &["no-rfkill"]);
    assert_eq!(rows[0]["sessions"], json!(["i3"]));
    assert!(message(&rows[0]).contains("XF86Bluetooth"));
    let rows = findings(&tree, "SES-022", Some("i3"));
    kinds(&rows, &["missing"]);
    assert_eq!(rows[0]["evidence"][1]["path"], "/usr/libexec/gsd-rfkill");

    tree.remove("/sys/class/rfkill/rfkill1/type");
    let rows = findings(&tree, "SES-021", Some("i3"));
    kinds(&rows, &["no-rfkill"]);
    assert!(message(&rows[0]).contains("XF86WLAN"));
    assert!(!message(&rows[0]).contains("XF86Bluetooth"));
    std::fs::remove_dir_all(tree.host("/sys/class/rfkill")).unwrap();
    kinds(&findings(&tree, "SES-021", None), &[]);
    kinds(&findings(&tree, "SES-022", None), &[]);
}

#[test]
fn flashback_reports_unavailable_media_keys_and_disabled_settings() {
    let tree = radios("radio-flashback");
    let service = format!("/usr/lib/systemd/user/{MEDIA}.service");
    let mask = format!("/etc/systemd/user/{MEDIA}.target");
    tree.file(&mask, "");
    let rows = findings(&tree, "SES-021", Some("i3"));
    kinds(&rows, &["no-handler"]);
    assert_eq!(rows[0]["evidence"][1]["path"], mask);
    tree.remove(&mask).remove(&service);
    let rows = findings(&tree, "SES-021", Some("i3"));
    kinds(&rows, &["no-handler"]);
    assert_eq!(rows[0]["evidence"][1]["path"], service);
    tree.remove("/usr/libexec/gsd-media-keys");
    let rows = findings(&tree, "SES-021", Some("i3"));
    kinds(&rows, &["no-handler"]);
    assert_eq!(
        rows[0]["evidence"][1]["path"],
        "/usr/libexec/gsd-media-keys"
    );
    daemon(&tree, MEDIA, "/usr/libexec/gsd-media-keys");

    tree.file(I3_TARGET, &format!("[Unit]\nWants={RFKILL}.target\n"));
    kinds(&findings(&tree, "SES-021", Some("i3")), &["no-handler"]);
    tree.file(
        I3_TARGET,
        &format!("[Unit]\nWants={RFKILL}.target {MEDIA}.target\n"),
    )
    .file(&format!("/usr/lib/systemd/user/{MEDIA}.target"), "[Unit]\n");
    let rows = findings(&tree, "SES-021", Some("i3"));
    kinds(&rows, &["no-handler"]);
    assert!(
        rows[0]["evidence"][1]["note"]
            .as_str()
            .unwrap()
            .contains("does not pull in")
    );
    daemon(&tree, MEDIA, "/usr/libexec/gsd-media-keys");

    tree.file(
        "/usr/share/glib-2.0/schemas/90-radio.gschema.override",
        "[org.gnome.settings-daemon.plugins.media-keys]\nrfkill-static=['xf86uwb']\nrfkill=@as []\n",
    );
    let rows = findings(&tree, "SES-021", Some("i3"));
    kinds(&rows, &["key-off"]);
    assert!(message(&rows[0]).contains("XF86WLAN, XF86RFKill."));
    assert!(!message(&rows[0]).contains("XF86UWB"));
    assert!(
        rows[0]["evidence"][1]["note"]
            .as_str()
            .unwrap()
            .contains("schema override")
    );
    tree.remove(SCHEMA);
    let rows = findings(&tree, "SES-021", Some("i3"));
    kinds(&rows, &["key-off"]);
    assert!(
        rows[0]["evidence"][1]["note"]
            .as_str()
            .unwrap()
            .contains("unavailable")
    );
}

#[test]
fn sway_reports_missing_helpers_and_overridden_bindings() {
    let tree = radios("radio-sway-bindings");
    tree.remove(HELPER);
    let rows = findings(&tree, "SES-021", Some("sway"));
    kinds(&rows, &["no-helper"]);
    assert_eq!(rows[0]["evidence"][1]["path"], MEDIA_BINDINGS);
    tree.program(HELPER);
    let replacement = "/home/user/.config/regolith3/sway/config.d/65_media_keybindings";
    tree.file(replacement, "");
    let rows = findings(&tree, "SES-021", Some("sway"));
    kinds(&rows, &["binding-off"]);
    assert_eq!(rows[0]["evidence"][1]["path"], replacement);
    tree.remove(replacement).link(replacement, "/dev/null");
    let rows = findings(&tree, "SES-021", Some("sway"));
    kinds(&rows, &["binding-off"]);
    assert_eq!(rows[0]["evidence"][1]["path"], replacement);
    tree.remove(replacement)
        .file(replacement, "bindsym XF86Bluetooth exec true\n");
    let rows = findings(&tree, "SES-021", Some("sway"));
    kinds(&rows, &["binding-off"]);
    assert!(
        rows[0]["evidence"]
            .as_array()
            .unwrap()
            .iter()
            .any(|source| source["path"] == replacement && source["line"] == 1)
    );
}

#[test]
fn flashback_key_settings_name_the_database_that_disabled_them() {
    let tree = radios("radio-key-databases");
    let key = "/org/gnome/settings-daemon/plugins/media-keys/rfkill-static";
    let empty = variant(&Setting::Array(Type::parse("as").unwrap(), vec![]));
    let system = "/etc/dconf/db/local";
    let user = "/home/user/.config/dconf/user";
    tree.file("/etc/dconf/profile/user", "user-db:user\nsystem-db:local\n")
        .bytes(system, &gvdb(&[(key, empty.clone())], &[]));
    for (path, origin) in [(system, "profile database"), (user, "user database")] {
        if path == user {
            tree.bytes(user, &gvdb(&[(key, empty.clone())], &[]));
        }
        let rows = findings(&tree, "SES-021", Some("i3"));
        kinds(&rows, &["key-off"]);
        assert!(
            rows[0]["evidence"]
                .as_array()
                .unwrap()
                .iter()
                .any(|source| source["path"] == path
                    && source["note"].as_str().unwrap().contains(origin))
        );
    }
}

#[test]
fn rfkill_detects_service_and_target_masks_in_user_and_system_paths() {
    let tree = radios("radio-mask-locations");
    for dir in ["/home/user/.config/systemd/user", "/etc/systemd/user"] {
        for suffix in ["service", "target"] {
            let path = format!("{dir}/{RFKILL}.{suffix}");
            for link in [false, true] {
                if link {
                    tree.link(&path, "/dev/null");
                } else {
                    tree.file(&path, "");
                }
                let rows = findings(&tree, "SES-022", Some("i3"));
                kinds(&rows, &["masked"]);
                assert_eq!(rows[0]["evidence"][1]["path"], path);
                assert_eq!(
                    rows[0]["fixes"][0]["class"],
                    if link && dir.starts_with("/home/") {
                        "guided"
                    } else {
                        "report-only"
                    }
                );
                tree.remove(&path);
            }
        }
    }
    tree.link(
        &format!("/home/user/.config/systemd/user/{RFKILL}.service"),
        &format!("/usr/lib/systemd/user/{RFKILL}.service"),
    );
    kinds(&findings(&tree, "SES-022", None), &[]);
}

#[test]
fn rfkill_reports_resets_and_incomplete_target_dependencies() {
    let tree = radios("radio-wants");
    let reset = "/etc/systemd/user/gnome-session@regolith-wayland.target.d/zz-reset.conf";
    tree.file(reset, "[Unit]\nWants=\nWants=sound.target\n");
    let rows = findings(&tree, "SES-022", None);
    kinds(&rows, &["not-wanted"]);
    assert_eq!(rows[0]["sessions"], json!(["sway"]));
    assert!(
        rows[0]["evidence"]
            .as_array()
            .unwrap()
            .iter()
            .any(|source| source["path"] == reset && source["line"] == 2)
    );
    tree.remove(reset);
    let target = format!("/usr/lib/systemd/user/{RFKILL}.target");
    let service = format!("/usr/lib/systemd/user/{RFKILL}.service");
    tree.remove(&target);
    let rows = findings(&tree, "SES-022", Some("sway"));
    kinds(&rows, &["not-wanted"]);
    assert_eq!(rows[0]["evidence"][1]["path"], target);
    tree.file(&target, "[Unit]\n").remove(&service);
    let rows = findings(&tree, "SES-022", Some("sway"));
    kinds(&rows, &["not-wanted"]);
    assert_eq!(rows[0]["evidence"][1]["path"], service);
    tree.file(&service, "[Service]\nExecStart=/usr/libexec/gsd-rfkill\n");
    let rows = findings(&tree, "SES-022", Some("sway"));
    kinds(&rows, &["not-wanted"]);
    assert!(
        rows[0]["evidence"][1]["note"]
            .as_str()
            .unwrap()
            .contains("does not pull in")
    );
}

fn desktop(tree: &Tree, name: &str, exec: &str) {
    tree.file(
        &format!("/etc/xdg/autostart/{name}.desktop"),
        &format!("[Desktop Entry]\nType=Application\nName={name}\nExec={exec}\n"),
    );
}

#[test]
fn rfkill_distinguishes_duplicate_launches_by_gnome_version() {
    let tree = radios("radio-duplicate");
    desktop(&tree, RFKILL, "/usr/libexec/gsd-rfkill");
    kinds(&findings(&tree, "SES-022", None), &[]);
    desktop(&tree, "rfkill-copy", "/usr/libexec/gsd-rfkill");
    tree.file("/etc/regolith/i3/config", "exec /usr/libexec/gsd-rfkill\n");
    tree.file(
        "/etc/regolith/sway/config",
        "exec /usr/libexec/gsd-rfkill\n",
    );
    let path = "/var/lib/dpkg/status";
    let original = tree.read(path).unwrap();
    for (version, text) in [
        (None, "On gnome-settings-daemon 46 the unit can fail"),
        (Some("46.6-1"), "46 the second copy never gets the name"),
        (Some("48.0-1"), "48 or newer the second copy quits"),
    ] {
        tree.file(path, &original);
        if let Some(version) = version {
            package(&tree, "gnome-settings-daemon", version);
        }
        let rows = findings(&tree, "SES-022", None);
        kinds(&rows, &["started-twice", "started-twice"]);
        for (row, wm) in rows.iter().zip(["i3", "sway"]) {
            assert_eq!(row["sessions"], json!([wm]));
            assert!(message(row).contains(text), "{row}");
            let paths: Vec<_> = row["evidence"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|source| source["path"].as_str())
                .collect();
            assert_eq!(
                paths,
                [
                    "/etc/xdg/autostart/rfkill-copy.desktop",
                    &format!("/etc/regolith/{wm}/config"),
                    &format!("/usr/lib/systemd/user/{RFKILL}.service"),
                ]
            );
        }
    }
}

fn adapter(tree: &Tree) {
    tree.dir("/sys/class/bluetooth/hci0")
        .program("/usr/libexec/bluetooth/bluetoothd")
        .file(BLUEZ, "[Unit]\nDescription=BlueZ\n")
        .link(BLUEZ_WANTS, BLUEZ);
}

#[test]
fn bluez_policy_defaults_change_at_5_77_and_need_an_adapter() {
    let tree = radios("radio-bluez-policy");
    let config = "/etc/bluetooth/main.conf";
    tree.file(config, "[General]\n\n[Policy]\nAutoEnable=false\n");
    kinds(&findings(&tree, "SES-023", None), &[]);
    adapter(&tree);
    let rows = findings(&tree, "SES-023", None);
    kinds(&rows, &["not-powered"]);
    assert_eq!(rows[0]["evidence"][1]["path"], config);
    assert_eq!(rows[0]["evidence"][1]["line"], 4);
    tree.file(config, "[Policy]\nAutoEnable=true\n");
    kinds(&findings(&tree, "SES-023", None), &[]);
    tree.file(config, "not a key file\n");
    kinds(&findings(&tree, "SES-023", None), &[]);
    tree.remove(config);
    kinds(&findings(&tree, "SES-023", None), &[]);

    let path = "/var/lib/dpkg/status";
    let original = tree.read(path).unwrap();
    package(&tree, "bluez", "5.76-1");
    let rows = findings(&tree, "SES-023", None);
    kinds(&rows, &["not-powered"]);
    assert_eq!(
        rows[0]["evidence"][1]["note"],
        "Missing main.conf on installed BlueZ 5.76-1 (before 5.77)"
    );
    tree.file(path, &original);
    package(&tree, "bluez", "5.77-1");
    kinds(&findings(&tree, "SES-023", None), &[]);
}

#[test]
fn bluez_saved_and_physical_blocks_have_distinct_evidence() {
    let tree = radios("radio-bluez-blocks");
    adapter(&tree);
    tree.file("/var/lib/systemd/rfkill/pci-0000:bluetooth", "1\n");
    kinds(&findings(&tree, "SES-023", None), &[]);
    tree.file("/var/lib/systemd/rfkill/pci-0001:wlan", "0\n")
        .file("/sys/class/rfkill/rfkill1/name", "hci0\n")
        .file("/sys/class/rfkill/rfkill1/soft", "0\n")
        .file("/sys/class/rfkill/rfkill1/hard", "1\n");
    let rows = findings(&tree, "SES-023", None);
    kinds(&rows, &["restored-off", "hardware"]);
    assert_eq!(
        rows[0]["evidence"][1]["path"],
        "/var/lib/systemd/rfkill/pci-0000:bluetooth"
    );
    assert_eq!(rows[1]["severity"], "info");
    assert_eq!(
        rows[1]["evidence"][1]["note"],
        "hci0 (bluetooth): hard=1, soft=0"
    );
    tree.link("/etc/systemd/system/systemd-rfkill.socket", "/dev/null")
        .remove("/sys/class/rfkill/rfkill1/name")
        .remove("/sys/class/rfkill/rfkill1/soft");
    let rows = findings(&tree, "SES-023", None);
    kinds(&rows, &["hardware"]);
    assert_eq!(
        rows[0]["evidence"][1]["note"],
        "rfkill1 (bluetooth): hard=1"
    );
}

#[test]
fn the_bound_ilia_panel_owns_the_bluetooth_unit_finding() {
    let tree = radios("radio-bluez-panel");
    adapter(&tree);
    tree.remove(BLUEZ_WANTS);
    let rows = findings(&tree, "SES-023", None);
    kinds(&rows, &["no-bluez"]);
    assert!(
        rows[0]["evidence"][1]["note"]
            .as_str()
            .unwrap()
            .contains("not enabled")
    );
    tree.program("/usr/bin/ilia").file(
        "/usr/bin/ilia",
        "ilia org.freedesktop.UPower.PowerProfiles\n",
    );
    kinds(&findings(&tree, "SES-023", None), &["no-bluez"]);
    tree.file(
        "/home/user/.config/regolith3/i3/config",
        "bindsym Mod4+b exec ilia -p bluetooth\n",
    );
    kinds(&findings(&tree, "SES-023", None), &[]);
    let rows = findings(&tree, "LNCH-007", None);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["sessions"], json!(["i3"]));
    assert!(message(&rows[0]).contains("bluetooth"));
}

#[test]
fn blueman_overlap_depends_on_both_a_launch_and_working_session_rfkill() {
    let tree = radios("radio-blueman");
    kinds(&findings(&tree, "SES-024", None), &[]);
    desktop(&tree, "blueman", "blueman-applet");
    let path = "/var/lib/dpkg/status";
    let original = tree.read(path).unwrap();
    for (version, text) in [
        (None, "Blueman 2.3 powers Bluetooth on at each launch"),
        (Some("2.3.5"), "Blueman 2.3 turns Bluetooth back on"),
        (Some("2.4.0"), "Blueman 2.4 respects an outside block"),
    ] {
        tree.file(path, &original);
        if let Some(version) = version {
            package(&tree, "blueman", version);
        }
        let rows = findings(&tree, "SES-024", None);
        kinds(&rows, &["blueman", "blueman"]);
        for row in &rows {
            assert!(message(row).contains(text), "{row}");
            assert_eq!(
                row["evidence"][1]["path"],
                "/etc/xdg/autostart/blueman.desktop"
            );
        }
    }
    tree.link(&format!("/etc/systemd/user/{RFKILL}.service"), "/dev/null");
    kinds(&findings(&tree, "SES-022", None), &["masked", "masked"]);
    kinds(&findings(&tree, "SES-024", None), &[]);
}

#[test]
fn user_radio_commands_are_reported_for_the_effective_bindings() {
    let tree = radios("radio-user-keys");
    let i3 = "/home/user/.config/regolith3/i3/config";
    let sway = "/home/user/.config/regolith3/sway/config.d/90_radio";
    tree.file(
        i3,
        "bindsym XF86Bluetooth exec --no-startup-id bluetoothctl power off\n",
    )
    .file(
        sway,
        "\
bindsym XF86WLAN exec rfkill toggle wlan\n\
bindsym XF86UWB exec nmcli --terse radio wifi off\n\
bindsym XF86RFKill exec nmcli device status\n",
    );
    let rows = findings(&tree, "SES-024", None);
    kinds(&rows, &["own-key", "own-key"]);
    assert_eq!(rows[0]["sessions"], json!(["i3"]));
    assert_eq!(
        rows[0]["evidence"][1]["note"],
        "XF86Bluetooth starts bluetoothctl power"
    );
    assert_eq!(rows[1]["sessions"], json!(["sway"]));
    assert_eq!(rows[1]["evidence"][1]["note"], "XF86WLAN starts rfkill");
    assert_eq!(rows[1]["evidence"][2]["note"], "XF86UWB starts nmcli radio");
    let rows = findings(&tree, "SES-021", Some("sway"));
    kinds(&rows, &["binding-off"]);
    assert!(message(&rows[0]).contains("XF86RFKill."));
    assert!(!message(&rows[0]).contains("XF86WLAN"));
}

#[test]
fn tlp_reports_only_active_startup_settings_and_versioned_restore() {
    let tree = radios("radio-tlp");
    let status = "/var/lib/dpkg/status";
    let original = tree.read(status).unwrap();
    let defaults = "/usr/share/tlp/defaults.conf";
    let config = "/etc/tlp.conf";
    tree.file(defaults, "DEVICES_TO_DISABLE_ON_STARTUP=wifi\n");
    kinds(&findings(&tree, "SES-024", None), &[]);
    package(&tree, "tlp", "1.10.1-1");
    tree.file(TLP, "[Unit]\nDescription=TLP\n");
    kinds(&findings(&tree, "SES-024", None), &[]);
    tree.link(TLP_WANTS, TLP);
    let rows = findings(&tree, "SES-024", None);
    kinds(&rows, &["tlp"]);
    assert_eq!(rows[0]["evidence"][1]["path"], defaults);
    tree.file(
        "/etc/tlp.d/20-append.conf",
        "DEVICES_TO_DISABLE_ON_STARTUP+=wwan\n",
    )
    .file(
        "/etc/tlp.d/10-replace.conf",
        "DEVICES_TO_DISABLE_ON_STARTUP=bluetooth unknown\n",
    )
    .file(config, "DEVICES_TO_DISABLE_ON_STARTUP+=wifi\n");
    let rows = findings(&tree, "SES-024", None);
    kinds(&rows, &["tlp"]);
    let notes: Vec<_> = rows[0]["evidence"]
        .as_array()
        .unwrap()
        .iter()
        .skip(1)
        .map(|source| source["note"].as_str().unwrap())
        .collect();
    assert_eq!(
        notes,
        [
            "DEVICES_TO_DISABLE_ON_STARTUP includes bluetooth",
            "DEVICES_TO_DISABLE_ON_STARTUP includes wwan",
            "DEVICES_TO_DISABLE_ON_STARTUP includes wifi",
        ]
    );
    tree.file(config, "TLP_ENABLE=0\n");
    kinds(&findings(&tree, "SES-024", None), &[]);
    tree.file(
        config,
        "DEVICES_TO_DISABLE_ON_STARTUP=\nRESTORE_DEVICE_STATE_ON_STARTUP=1\n",
    );
    let rows = findings(&tree, "SES-024", None);
    kinds(&rows, &["tlp"]);
    assert_eq!(rows[0]["evidence"][1]["line"], 2);
    tree.file(status, &original);
    package(&tree, "tlp", "1.11-1");
    kinds(&findings(&tree, "SES-024", None), &[]);
    tree.file(config, "DEVICES_TO_DISABLE_ON_STARTUP=wifi\n")
        .link("/etc/systemd/system/tlp.service", "/dev/null");
    kinds(&findings(&tree, "SES-024", None), &[]);
}
