use super::{Tree, install};
use doctor_core::rpmdb;
use doctor_core::sqlite::Value::{Integer, Text};
use doctor_core::testutil::{Rpm, rpm_database, sqlite_table};
use serde_json::Value;

const DISPLAYD: &str = "/usr/bin/regolith-displayd";
const UNIT: &str = "/usr/lib/systemd/user/regolith-init-displayd.service";
const WANTS: &str =
    "/usr/lib/systemd/user/regolith-wayland.target.wants/regolith-init-displayd.service";
const SESSION: &str = "/usr/share/wayland-sessions/regolith-wayland.desktop";
const SWAY: &str = "/etc/regolith/sway/config";
const I3: &str = "/etc/regolith/i3/config";
const KANSHI: &str = "/home/user/.config/regolith3/kanshi/config";
const MONITORS: &str = "/home/user/.config/monitors.xml";
const MAPPING: &str = "/var/lib/colord/mapping.db";
const COLOR_MARKER: &str = "org.freedesktop.ColorManager";
const SENSOR_MARKER: &str = "net.hadess.SensorProxy";
const PRIMARY_MARKER: &str = "X primary output";
const SWAY_MARKER: &str = "Missing color_profile first argument.";

fn monitor_findings(tree: &Tree, id: &str, session: &str) -> Vec<Value> {
    let (_, report) = tree.json(&["check", "--id", id, "--session", session]);
    assert!(report.get("failures").is_none(), "{report}");
    report["findings"].as_array().unwrap().clone()
}

fn assert_monitor_evidence(
    finding: &Value,
    index: usize,
    path: &str,
    line: Option<u64>,
    note: &str,
) {
    let evidence = &finding["evidence"][index];
    assert_eq!(evidence["path"], path, "{finding}");
    assert_eq!(evidence["line"].as_u64(), line, "{finding}");
    assert_eq!(evidence["note"], note, "{finding}");
}

fn save_color_assignments(tree: &Tree, rows: &[(i64, &str, &str)]) {
    let rows = rows
        .iter()
        .map(|&(time, device, profile)| {
            vec![Integer(time), Text(device.into()), Text(profile.into())]
        })
        .collect();
    tree.bytes(MAPPING, &sqlite_table("mappings_v2", rows));
}

fn install_marked_displayd(tree: &Tree, markers: &str) {
    tree.program(DISPLAYD).file(DISPLAYD, markers);
}

fn displayd_unit(tree: &Tree) {
    tree.file(UNIT, "[Service]\nExecStart=/usr/bin/regolith-displayd\n");
}

#[test]
fn assignments_need_live_display_rows_and_a_working_colord() {
    let tree = Tree::new("assigned-display-rows");
    for session in ["i3", "sway"] {
        assert!(monitor_findings(&tree, "MON-001", session).is_empty());
    }
    tree.bytes(
        MAPPING,
        &sqlite_table("other_table", vec![vec![Integer(1)]]),
    );
    for session in ["i3", "sway"] {
        assert!(monitor_findings(&tree, "MON-001", session).is_empty());
    }
    save_color_assignments(
        &tree,
        &[
            (0, "xrandr-gallery", "withdrawn-profile"),
            (4, "cups-proofing", "paper"),
        ],
    );
    for session in ["i3", "sway"] {
        assert!(monitor_findings(&tree, "MON-001", session).is_empty());
    }

    save_color_assignments(
        &tree,
        &[
            (7, "xrandr-gallery", "gallery-corrected"),
            (2, "xrandr-gallery", "gallery-original"),
            (0, "xrandr-gallery", "gallery-deleted"),
        ],
    );
    for session in ["i3", "sway"] {
        let report = monitor_findings(&tree, "MON-001", session);
        assert_eq!(report.len(), 1, "{report:?}");
        assert_monitor_evidence(
            &report[0],
            0,
            MAPPING,
            None,
            "no-colord: xrandr-gallery -> gallery-corrected",
        );
        assert_eq!(report[0]["evidence"][1]["path"], "/var/lib/dpkg/status");
        assert_eq!(
            report[0]["evidence"][1]["note"],
            "the colord package is not installed"
        );
    }

    install(&tree, &[("colord", &[])]);
    let mask = "/etc/systemd/system/colord.service";
    tree.link(mask, "/dev/null");
    for session in ["i3", "sway"] {
        let report = monitor_findings(&tree, "MON-001", session);
        assert_eq!(report.len(), 1, "{report:?}");
        assert_monitor_evidence(
            &report[0],
            0,
            MAPPING,
            None,
            "no-colord: xrandr-gallery -> gallery-corrected",
        );
        assert_monitor_evidence(&report[0], 1, mask, None, "colord.service is masked");
    }
}

#[test]
fn assignments_name_the_fedora_rpm_database() {
    let tree = Tree::new("assigned-display-rpm");
    tree.file("/etc/os-release", "ID=fedora\nVERSION_ID=45\n")
        .remove("/var/lib/dpkg/status");
    save_color_assignments(&tree, &[(1, "xrandr-gallery", "gallery-corrected")]);
    let packages = [
        Rpm::regolith("regolith-session-flashback"),
        Rpm::regolith("regolith-session-sway"),
    ];
    for path in rpmdb::PATHS {
        tree.bytes(path, &rpm_database(&packages));
        for session in ["i3", "sway"] {
            let report = monitor_findings(&tree, "MON-001", session);
            assert_eq!(report.len(), 1, "{report:?}");
            assert_monitor_evidence(
                &report[0],
                0,
                MAPPING,
                None,
                "no-colord: xrandr-gallery -> gallery-corrected",
            );
            assert_monitor_evidence(
                &report[0],
                1,
                path,
                None,
                "the colord package is not installed",
            );
        }
        tree.remove(path);
    }
}

#[test]
fn assigned_profiles_follow_each_sessions_application_path() {
    let tree = Tree::new("profiles-application-paths");
    install(&tree, &[("colord", &[])]);
    save_color_assignments(&tree, &[(4, "xrandr-gallery", "gallery-corrected")]);
    let report = monitor_findings(&tree, "MON-001", "i3");
    assert_eq!(report.len(), 1, "{report:?}");
    assert_monitor_evidence(
        &report[0],
        0,
        MAPPING,
        None,
        "x11-unapplied: xrandr-gallery -> gallery-corrected",
    );
    tree.file(I3, "exec xiccd\n");
    assert!(monitor_findings(&tree, "MON-001", "i3").is_empty());

    let assert_blocker = |kind: &str, path: &str, note: &str| {
        let report = monitor_findings(&tree, "MON-001", "sway");
        assert_eq!(report.len(), 1, "{report:?}");
        assert_monitor_evidence(
            &report[0],
            0,
            MAPPING,
            None,
            &format!("{kind}: xrandr-gallery -> gallery-corrected"),
        );
        assert_eq!(report[0]["evidence"][1]["path"], path, "{report:?}");
        assert!(
            report[0]["evidence"][1]["note"]
                .as_str()
                .unwrap()
                .contains(note),
            "{report:?}"
        );
    };
    assert_blocker(
        "no-displayd-support",
        DISPLAYD,
        "the colour marker is missing",
    );
    install_marked_displayd(&tree, COLOR_MARKER);
    assert_blocker("displayd-off", UNIT, "is not installed");
    let mask = "/home/user/.config/systemd/user/regolith-init-displayd.service";
    tree.link(mask, "/dev/null");
    assert_blocker("displayd-off", mask, "masked");
    tree.remove(mask);
    displayd_unit(&tree);
    assert_blocker(
        "displayd-off",
        "/etc/systemd/user/regolith-wayland.target.wants/regolith-init-displayd.service",
        "no regolith-wayland.target.wants link",
    );
    tree.link(WANTS, UNIT);
    assert_blocker(
        "sway-too-old",
        "/usr/bin/sway",
        "the color_profile marker is missing",
    );
    tree.file("/usr/bin/sway", SWAY_MARKER);
    assert!(monitor_findings(&tree, "MON-001", "sway").is_empty());
}

#[test]
fn displayd_replaces_sway_profiles_once_per_source_line() {
    let tree = Tree::new("manual-sway-profiles");
    let partial = "/home/user/.config/regolith3/proof-output.conf";
    tree.file(SWAY, &format!("include {partial}\ninclude {partial}\n"))
        .file(partial, "output DP-29 color_profile srgb\noutput HDMI-A-29 {\n    color_profile icc /home/user/proof-panel.icc\n}\noutput DP-30 scale 2\n");
    assert!(monitor_findings(&tree, "MON-002", "sway").is_empty());
    install_marked_displayd(&tree, COLOR_MARKER);
    tree.file("/usr/bin/sway", SWAY_MARKER);
    assert!(monitor_findings(&tree, "MON-002", "sway").is_empty());
    displayd_unit(&tree);
    tree.link(WANTS, UNIT)
        .file("/usr/bin/sway", "no profile command");
    assert!(monitor_findings(&tree, "MON-002", "sway").is_empty());
    tree.file("/usr/bin/sway", SWAY_MARKER);
    let report = monitor_findings(&tree, "MON-002", "sway");
    assert_eq!(report.len(), 2, "{report:?}");
    assert_monitor_evidence(
        &report[0],
        0,
        partial,
        Some(1),
        "replaced: colour profile for DP-29",
    );
    assert_monitor_evidence(
        &report[1],
        0,
        partial,
        Some(3),
        "replaced: colour profile for HDMI-A-29",
    );
    tree.remove(SESSION);
    assert!(monitor_findings(&tree, "MON-002", "sway").is_empty());
}

#[test]
fn loaders_use_each_sessions_launch_sources_in_file_order() {
    let tree = Tree::new("profile-loader-sources");
    let desktop = "/etc/xdg/autostart/proof-ramp.desktop";
    let unit = "/usr/lib/systemd/user/proof-ramp.service";
    let xprofile = "/home/user/.xprofile";
    let xsessionrc = "/home/user/.xsessionrc";
    tree.program("/usr/bin/xiccd")
        .file(I3, "exec xiccd\n")
        .file(SWAY, "exec xiccd\n")
        .file(
            desktop,
            "[Desktop Entry]\nType=Application\nName=Proof ramp\nExec=dispwin -L\n",
        )
        .file(unit, "[Service]\nExecStart=xcalib proof-sheet.icm\n")
        .link(
            "/usr/lib/systemd/user/regolith-x11.target.wants/proof-ramp.service",
            unit,
        )
        .link(
            "/usr/lib/systemd/user/regolith-wayland.target.wants/proof-ramp.service",
            unit,
        )
        .link(
            "/home/user/.config/systemd/user/regolith-x11.target.wants/proof-ramp.service",
            unit,
        )
        .file(
            xprofile,
            "# colour setup\n  dispwin -I\nxcalib dusk-proof.icc\n",
        )
        .file(xsessionrc, "dispwin -X\n");

    let report = monitor_findings(&tree, "MON-003", "i3");
    assert_eq!(report.len(), 1, "{report:?}");
    assert_eq!(report[0]["evidence"].as_array().unwrap().len(), 5);
    assert_monitor_evidence(&report[0], 0, I3, Some(1), "two-loaders: starts xiccd");
    assert_monitor_evidence(&report[0], 1, desktop, Some(4), "starts dispwin");
    assert_monitor_evidence(&report[0], 2, xprofile, Some(3), "starts xcalib");
    assert_monitor_evidence(&report[0], 3, xsessionrc, Some(1), "starts dispwin");
    assert_monitor_evidence(&report[0], 4, unit, Some(2), "starts xcalib");

    let report = monitor_findings(&tree, "MON-003", "sway");
    assert_eq!(report.len(), 3, "{report:?}");
    assert_monitor_evidence(&report[0], 0, SWAY, Some(1), "xwayland-only: starts xiccd");
    assert_monitor_evidence(
        &report[1],
        0,
        desktop,
        Some(4),
        "xwayland-only: starts dispwin",
    );
    assert_monitor_evidence(&report[2], 0, unit, Some(2), "xwayland-only: starts xcalib");
    tree.file("/etc/X11/xinit/xinitrc-common", "");
    let report = monitor_findings(&tree, "MON-003", "i3");
    assert_eq!(report.len(), 1, "{report:?}");
    assert_eq!(report[0]["evidence"].as_array().unwrap().len(), 3);
    assert_monitor_evidence(&report[0], 0, I3, Some(1), "two-loaders: starts xiccd");
    assert_monitor_evidence(&report[0], 1, desktop, Some(4), "starts dispwin");
    assert_monitor_evidence(&report[0], 2, unit, Some(2), "starts xcalib");
}

fn set_monitor_schema_defaults(tree: &Tree, night_light: bool, orientation_lock: bool) {
    tree.file("/usr/share/glib-2.0/schemas/gschemas.compiled", "");
    tree.file(
        "/usr/share/glib-2.0/schemas/proofing.gschema.xml",
        &format!(
            r#"<schemalist>
<schema id="org.gnome.settings-daemon.plugins.color" path="/org/gnome/settings-daemon/plugins/color/">
  <key name="night-light-enabled" type="b"><default>{night_light}</default></key>
</schema>
<schema id="org.gnome.settings-daemon.peripherals.touchscreen" path="/org/gnome/settings-daemon/peripherals/touchscreen/">
  <key name="orientation-lock" type="b"><default>{orientation_lock}</default></key>
</schema>
</schemalist>"#,
        ),
    );
}

#[test]
fn flashback_overwrites_only_curve_loaders_with_night_light_active() {
    let tree = Tree::new("flashback-replaces-curves");
    let flashback = "/usr/bin/gnome-flashback";
    tree.file(I3, "exec dispwin -L\n");
    assert!(monitor_findings(&tree, "MON-003", "i3").is_empty());
    tree.file(
        "/usr/share/gnome-session/sessions/regolith-x11.session",
        "[GNOME Session]\nRequiredComponents=gnome-flashback;org.gnome.SettingsDaemon.Color;\n",
    );
    set_monitor_schema_defaults(&tree, true, false);
    assert!(monitor_findings(&tree, "MON-003", "i3").is_empty());
    tree.file(flashback, "GfColorManager");
    set_monitor_schema_defaults(&tree, false, false);
    assert!(monitor_findings(&tree, "MON-003", "i3").is_empty());
    set_monitor_schema_defaults(&tree, true, false);
    let report = monitor_findings(&tree, "MON-003", "i3");
    assert_eq!(report.len(), 1, "{report:?}");
    assert_monitor_evidence(&report[0], 0, I3, Some(1), "overwritten: starts dispwin");
    tree.file(I3, "exec xiccd\n");
    assert!(monitor_findings(&tree, "MON-003", "i3").is_empty());
}

fn monitor_spec(connector: &str) -> String {
    format!(
        "<monitorspec><connector>{connector}</connector><vendor>ACR</vendor><product>Studio</product><serial>G17</serial></monitorspec>"
    )
}

fn logical_monitor(connector: &str, x: u32, primary: bool) -> String {
    let primary = if primary {
        "<primary>yes</primary>\n"
    } else {
        ""
    };
    format!(
        "<logicalmonitor><x>{x}</x><y>0</y><scale>1</scale>\n{primary}<monitor>{}<mode><width>1920</width><height>1080</height><rate>60</rate></mode></monitor>\n</logicalmonitor>\n",
        monitor_spec(connector),
    )
}

#[test]
fn rotation_requires_an_unlocked_sensor_and_prefers_panel_sources_in_order() {
    let tree = Tree::new("rotation-panel-sources");
    let drm = "/sys/class/drm/card17-eDP-31";
    let sensor_mask = "/etc/systemd/system/iio-sensor-proxy.service";
    tree.dir(drm)
        .file(SWAY, "output eDP-32 scale 2\n")
        .file(KANSHI, "profile {\n    output LVDS-33 enable\n}\n")
        .file(
            MONITORS,
            &format!(
                "<monitors version=\"2\">\n<configuration>\n{}</configuration>\n</monitors>",
                logical_monitor("DSI-34", 0, true),
            ),
        );
    assert!(monitor_findings(&tree, "MON-004", "sway").is_empty());
    install(&tree, &[("iio-sensor-proxy", &[])]);
    tree.link(sensor_mask, "/dev/null");
    assert!(monitor_findings(&tree, "MON-004", "sway").is_empty());
    tree.remove(sensor_mask);
    set_monitor_schema_defaults(&tree, false, true);
    assert!(monitor_findings(&tree, "MON-004", "sway").is_empty());
    set_monitor_schema_defaults(&tree, false, false);
    assert!(monitor_findings(&tree, "MON-004", "i3").is_empty());

    let assert_panel = |path, line, note| {
        let report = monitor_findings(&tree, "MON-004", "sway");
        assert_eq!(report.len(), 1, "{report:?}");
        assert_monitor_evidence(
            &report[0],
            0,
            DISPLAYD,
            None,
            "not-in-sway: the accelerometer marker is missing",
        );
        assert_monitor_evidence(&report[0], 1, path, line, note);
    };
    assert_panel(drm, None, "built-in panel");
    std::fs::remove_dir(tree.host(drm)).unwrap();
    assert_panel(SWAY, Some(1), "built-in panel eDP-32");
    tree.remove(SWAY);
    assert_panel(KANSHI, Some(2), "built-in panel LVDS-33");
    tree.remove(KANSHI);
    assert_panel(MONITORS, Some(5), "DSI-34");

    install_marked_displayd(&tree, SENSOR_MARKER);
    let report = monitor_findings(&tree, "MON-004", "sway");
    assert_eq!(report.len(), 1, "{report:?}");
    assert_monitor_evidence(
        &report[0],
        0,
        UNIT,
        None,
        "not-in-sway: regolith-init-displayd.service is not installed",
    );
    assert_monitor_evidence(&report[0], 1, MONITORS, Some(5), "DSI-34");
    tree.remove(MONITORS);
    assert!(monitor_findings(&tree, "MON-004", "sway").is_empty());
}

#[test]
fn rotation_replaces_only_panel_transforms_once_per_file_and_line() {
    let tree = Tree::new("panel-transform-sources");
    let partial = "/home/user/.config/regolith3/proof-turn.conf";
    let profiles = "/home/user/.config/regolith3/kanshi/profiles";
    let profile = "/home/user/.config/regolith3/kanshi/profiles/studio-turn";
    install(
        &tree,
        &[("iio-sensor-proxy", &[]), ("regolith-displayd", &[])],
    );
    install_marked_displayd(&tree, SENSOR_MARKER);
    displayd_unit(&tree);
    tree.link(WANTS, UNIT)
        .file(SWAY, &format!("include {partial}\ninclude {partial}\n"))
        .file(
            partial,
            "output eDP-35 transform 90\noutput DP-35 transform 270\n",
        )
        .file(
            KANSHI,
            &format!("include {profiles}/*\ninclude {profiles}/*\n"),
        )
        .file(
            profile,
            "profile {\n    output eDP-36 transform 180\n    output DP-36 transform 90\n}\n",
        );
    let report = monitor_findings(&tree, "MON-004", "sway");
    assert_eq!(report.len(), 2, "{report:?}");
    assert_monitor_evidence(
        &report[0],
        0,
        profile,
        Some(2),
        "transform-replaced: transform for eDP-36",
    );
    assert_monitor_evidence(
        &report[1],
        0,
        partial,
        Some(1),
        "transform-replaced: transform for eDP-35",
    );
}

#[test]
fn primary_comments_need_multiple_outputs_and_an_enabled_xwayland() {
    let tree = Tree::new("saved-primary-comment");
    let comment = r#"# regolith-displayd: primary "Proof \"west\" \\ bay\u{21}""#;
    let single = format!("{comment}\nprofile {{\n    output DP-37 enable\n}}\n");
    tree.file(KANSHI, &single);
    assert!(monitor_findings(&tree, "MON-005", "sway").is_empty());

    for (comment, name) in [
        (
            r#"# regolith-displayd: primary "Proof bench""#,
            "Proof bench",
        ),
        (comment, "Proof \"west\" \\ bay!"),
        (
            r#"# regolith-displayd: primary "Proof "west" \ bay""#,
            "Proof \"west\" \\ bay",
        ),
    ] {
        tree.file(
            KANSHI,
            &format!(
                "{comment}\nprofile {{\n    output DP-37 enable\n    output HDMI-A-38 enable\n}}\n"
            ),
        );
        let report = monitor_findings(&tree, "MON-005", "sway");
        assert_eq!(report.len(), 1, "{report:?}");
        assert_monitor_evidence(
            &report[0],
            0,
            KANSHI,
            Some(1),
            &format!("no-x-primary: saved primary {name}"),
        );
        assert_monitor_evidence(
            &report[0],
            1,
            DISPLAYD,
            None,
            "the Xwayland primary marker is missing",
        );
    }
    assert!(monitor_findings(&tree, "MON-005", "i3").is_empty());
    tree.file(SWAY, "xwayland disable\n");
    assert!(monitor_findings(&tree, "MON-005", "sway").is_empty());
    tree.remove(SWAY);
    install_marked_displayd(&tree, PRIMARY_MARKER);
    let report = monitor_findings(&tree, "MON-005", "sway");
    assert_eq!(report.len(), 1, "{report:?}");
    assert_monitor_evidence(
        &report[0],
        1,
        UNIT,
        None,
        "regolith-init-displayd.service is not installed",
    );
    displayd_unit(&tree);
    tree.link(WANTS, UNIT);
    assert!(monitor_findings(&tree, "MON-005", "sway").is_empty());
}

#[test]
fn primary_falls_back_to_an_accepted_multi_monitor_xml_configuration() {
    let tree = Tree::new("saved-primary-monitors");
    let first = logical_monitor("DP-39", 0, true);
    let second = logical_monitor("HDMI-A-39", 1920, false);
    let document = |config: &str| format!("<monitors version=\"2\">\n{config}</monitors>");
    let layout = |contents: &str| format!("<configuration>\n{contents}</configuration>\n");
    tree.file(MONITORS, "<monitors");
    assert!(monitor_findings(&tree, "MON-005", "sway").is_empty());
    tree.file(MONITORS, &document(&layout(&first)));
    assert!(monitor_findings(&tree, "MON-005", "sway").is_empty());
    let valid = layout(&format!("{first}{second}"));
    tree.file(MONITORS, &document(&valid));
    let report = monitor_findings(&tree, "MON-005", "sway");
    assert_eq!(report.len(), 1, "{report:?}");
    assert_monitor_evidence(
        &report[0],
        0,
        MONITORS,
        Some(4),
        "no-x-primary: saved primary in monitors.xml",
    );
    let refused = layout(&format!(
        "{first}{}",
        logical_monitor("HDMI-A-39", 1920, true)
    ));
    tree.file(MONITORS, &document(&format!("{valid}{refused}")));
    assert!(monitor_findings(&tree, "MON-005", "sway").is_empty());
}
