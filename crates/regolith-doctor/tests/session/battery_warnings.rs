use super::{Tree, install};
use serde_json::{Value, json};

const UPOWER: &str = "/usr/libexec/upowerd";
const POLICY: &str = "/etc/UPower/UPower.conf";
const SLEEP: &str = "/etc/systemd/sleep.conf";
const X11_SESSION: &str = "/usr/share/gnome-session/sessions/regolith-x11.session";
const X11_CONFIG: &str = "/etc/regolith/i3/config";
const SWAY_CONFIG: &str = "/etc/regolith/sway/config";
const GSD: &str = "/usr/libexec/gsd-power";
const POWERD: &str = "/usr/bin/regolith-powerd";
const POWERD_UNIT: &str = "/usr/lib/systemd/user/regolith-init-powerd.service";
const POWERD_WANTS: &str =
    "/etc/systemd/user/regolith-wayland.target.wants/regolith-init-powerd.service";
const RISKY: &str = "AllowRiskyCriticalPowerAction";
const SLEEP_MARKER: &str = "Sleep() is not available, using PowerOff instead";
const FALLBACK_MARKER: &str = "is unavailable, falling back";
const BATTERY_MARKER: &str = "Battery warnings unavailable";
const DEVICE_MARKER: &str = "Connected device battery is low";
const VALID_THRESHOLDS: &str = "[UPower]\nPercentageLow=23\nPercentageCritical=9\nPercentageAction=3\nTimeLow=750\nTimeCritical=240\nTimeAction=75\n";

fn battery_tree(name: &str) -> Tree {
    let tree = Tree::new(name);
    tree.program(UPOWER).file(
        X11_SESSION,
        "[GNOME Session]\nRequiredComponents=org.gnome.SettingsDaemon.Power;\n",
    );
    tree
}

fn start_powerd(tree: &Tree) {
    install(tree, &[("regolith-powerd", &[POWERD, POWERD_UNIT])]);
    tree.program(POWERD)
        .file(POWERD, BATTERY_MARKER)
        .file(
            POWERD_UNIT,
            "[Service]\nExecStart=/usr/bin/regolith-powerd\n",
        )
        .link(POWERD_WANTS, POWERD_UNIT);
}

fn findings(tree: &Tree, id: &str, session: &str) -> Vec<Value> {
    let (_, report) = tree.json(&["check", "--id", id, "--session", session]);
    assert_eq!(report["checks"], json!([id]));
    assert!(report.get("failures").is_none(), "{report}");
    report["findings"].as_array().unwrap().clone()
}

#[test]
fn battery_checks_can_be_explained_and_require_upower() {
    let tree = battery_tree("battery-selection");
    start_powerd(&tree);
    tree.remove(UPOWER)
        .file(POLICY, "[UPower]\nCriticalPowerAction=PowerOn\n")
        .file(
            SWAY_CONFIG,
            "include /usr/share/regolith/common/config.d/82_rofication*\nexec /usr/local/bin/batsignal\n",
        );
    for (id, page) in [
        (
            "PWR-011",
            include_str!("../../../../docs/checks/PWR-011.md"),
        ),
        (
            "PWR-012",
            include_str!("../../../../docs/checks/PWR-012.md"),
        ),
        (
            "PWR-013",
            include_str!("../../../../docs/checks/PWR-013.md"),
        ),
    ] {
        let out = tree.doctor(&["explain", id]);
        assert!(out.status.success(), "{out:?}");
        assert_eq!(out.stdout, page.as_bytes());
        for session in ["i3", "sway"] {
            assert!(findings(&tree, id, session).is_empty());
        }
    }
    let (_, report) = tree.json(&["check", "--area", "pwr"]);
    assert_eq!(
        report["checks"],
        json!((1..=17).map(|n| format!("PWR-{n:03}")).collect::<Vec<_>>())
    );
    tree.program(UPOWER);
    assert_eq!(findings(&tree, "PWR-011", "sway").len(), 3);
    assert_eq!(findings(&tree, "PWR-012", "sway").len(), 1);
    assert_eq!(findings(&tree, "PWR-013", "i3").len(), 1);
}

#[test]
fn threshold_resets_are_reported_once_in_each_selected_session() {
    let tree = battery_tree("battery-threshold-sets");
    tree.file(
        POLICY,
        &VALID_THRESHOLDS
            .replace("PercentageLow=23", "PercentageLow=100")
            .replace("TimeAction=75\n", ""),
    );
    // An absent action is read as zero, which still makes this time set descend.
    let (_, report) = tree.json(&["check", "--id", "PWR-011"]);
    let all = report["findings"].as_array().unwrap();
    assert_eq!(all.len(), 2, "{report}");
    assert_eq!(all[0]["sessions"], json!(["i3"]));
    assert_eq!(all[1]["sessions"], json!(["sway"]));
    for finding in all {
        assert_eq!(finding["evidence"][0]["note"], "thresholds-reset");
        assert_eq!(finding["severity"], "warning");
        assert_eq!(
            finding["message"],
            "UPower resets the percentage thresholds to 20/5/2 (inactive)"
        );
    }
    tree.file(
        POLICY,
        &format!(
            "{}UsePercentageForPolicy=true\n",
            VALID_THRESHOLDS
                .replace("PercentageLow=23", "PercentageLow=23.8")
                .replace("TimeCritical=240\n", "")
        ),
    );
    for (markers, expected) in [
        (
            "",
            vec![
                "percentage thresholds to 20/5/2 (active)",
                "time thresholds to 1200/300/120 (inactive)",
            ],
        ),
        (RISKY, vec!["time thresholds to 1200/300/120 (inactive)"]),
    ] {
        tree.file(UPOWER, markers);
        for session in ["i3", "sway"] {
            let found = findings(&tree, "PWR-011", session);
            assert_eq!(found.len(), expected.len(), "{found:?}");
            for message in &expected {
                assert!(
                    found
                        .iter()
                        .any(|f| f["message"].as_str().unwrap().contains(message)),
                    "{found:?}"
                );
            }
        }
    }
}

#[test]
fn critical_battery_action_matches_the_installed_upower_rules() {
    let tree = battery_tree("battery-critical-action");
    for (build, markers) in [
        (1, String::new()),
        (2, RISKY.to_owned()),
        (3, format!("{RISKY}\0{SLEEP_MARKER}")),
        (4, format!("{RISKY}\0{SLEEP_MARKER}\0{FALLBACK_MARKER}")),
    ] {
        tree.file(UPOWER, &markers);
        for (action, allow, replaced) in [
            ("RebootSystem", None, true),
            ("Sleep", None, build != 3),
            ("Auto", None, build < 3),
            ("Suspend", Some("true"), build == 1),
            ("Suspend", Some("yes"), true),
            ("Ignore", Some("true"), build == 1),
            ("Ignore", None, true),
            ("PowerOff", None, false),
        ] {
            let mut policy = format!("{VALID_THRESHOLDS}CriticalPowerAction={action}\n");
            if let Some(allow) = allow {
                policy.push_str(&format!("{RISKY}={allow}\n"));
            }
            tree.file(POLICY, &policy);
            let found = findings(&tree, "PWR-011", "i3");
            if replaced {
                assert_eq!(found.len(), 1, "{build} {action} {found:?}");
                assert_eq!(found[0]["evidence"][0]["note"], "action-replaced");
                assert_eq!(
                    found[0]["message"],
                    format!("UPower replaces {action} with HybridSleep")
                );
            } else {
                assert!(found.is_empty(), "{build} {action} {found:?}");
            }
        }
    }
}

#[test]
fn critical_battery_action_falls_back_using_the_layered_sleep_policy() {
    let tree = battery_tree("battery-sleep-veto");
    let override_path = "/etc/systemd/sleep.conf.d/63-local-veto.conf";
    for (markers, action, restrictions, override_text, effective) in [
        (
            "".to_owned(),
            "HybridSleep",
            "AllowSuspend=off\n",
            "AllowSuspend=perhaps\n",
            "Hibernate",
        ),
        (
            RISKY.to_owned(),
            "Suspend",
            "AllowSuspend=off\n",
            "",
            "Hibernate",
        ),
        (
            format!("{RISKY}\0{SLEEP_MARKER}"),
            "Suspend",
            "AllowSuspend=no\nAllowHibernation=no\n",
            "",
            "PowerOff",
        ),
        (
            format!("{RISKY}\0{FALLBACK_MARKER}"),
            "Suspend",
            "AllowSuspend=no\nAllowHibernation=no\n",
            "AllowHybridSleep=yes\n",
            "HybridSleep",
        ),
        (
            format!("{RISKY}\0{FALLBACK_MARKER}"),
            "HybridSleep",
            "AllowHibernation=no\n",
            "AllowHybridSleep=off\n",
            "PowerOff",
        ),
    ] {
        tree.file(UPOWER, &markers)
            .file(
                POLICY,
                &format!("{VALID_THRESHOLDS}{RISKY}=1\nCriticalPowerAction={action}\n"),
            )
            .file(SLEEP, &format!("[Sleep]\n{restrictions}"))
            .file(override_path, &format!("[Sleep]\n{override_text}"));
        let found = findings(&tree, "PWR-011", "sway");
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0]["evidence"][0]["note"], "action-unavailable");
        assert_eq!(
            found[0]["message"],
            format!("Sleep policy forbids {action}; UPower selects {effective}")
        );
        let veto_path = if override_text == "AllowHybridSleep=off\n" {
            override_path
        } else {
            SLEEP
        };
        assert_eq!(found[0]["evidence"][1]["path"], veto_path);
    }
    tree.file(
        POLICY,
        &format!("{VALID_THRESHOLDS}CriticalPowerAction=PowerOff\n"),
    );
    assert!(findings(&tree, "PWR-011", "sway").is_empty());
}

#[test]
fn dropin_evidence_shows_precedence_and_the_winning_assignment() {
    let tree = battery_tree("battery-overlay-policy");
    let invalid = "/etc/UPower/UPower.conf.d/3-local.conf";
    let first = "/etc/UPower/UPower.conf.d/45-.conf";
    let upper = "/etc/UPower/UPower.conf.d/72-Zonal.conf";
    let lower = "/etc/UPower/UPower.conf.d/72-local.conf";
    let undecodable = "/etc/UPower/UPower.conf.d/88-binary.conf";
    tree.file(invalid, "[UPower]\nPercentageAction=20\n")
        .file(first, "[UPower]\nPercentageCritical=11\n")
        .file(upper, "[UPower]\nPercentageAction=4\n")
        .file(lower, "[UPower]\nFutureSetting=1\nPercentageAction=12\n")
        .bytes(undecodable, &[255])
        .dir("/etc/UPower/UPower.conf.d/86-directory.conf")
        .file("/etc/UPower/UPower.conf.d/90-local.txt", "not a drop-in");
    let expect_reasons = |expected: &[(&str, &str)]| {
        let found = findings(&tree, "PWR-011", "sway");
        let reasons: Vec<_> = found
            .iter()
            .filter(|f| f["evidence"][0]["note"] == "dropins-ignored")
            .map(|f| {
                (
                    f["evidence"][0]["path"].as_str().unwrap(),
                    f["evidence"][1]["note"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(reasons, expected, "{found:?}");
        found
    };
    expect_reasons(&[
        (invalid, "unsupported"),
        (first, "unsupported"),
        (upper, "unsupported"),
        (lower, "unsupported"),
        (undecodable, "unsupported"),
    ]);
    tree.file(UPOWER, "UPower.conf.d");
    expect_reasons(&[
        (invalid, "name"),
        (first, "no-main-file"),
        (upper, "no-main-file"),
        (lower, "no-main-file"),
        (undecodable, "no-main-file"),
    ]);
    tree.file(POLICY, VALID_THRESHOLDS);
    let found = expect_reasons(&[
        (invalid, "name"),
        (lower, "unset-key"),
        (undecodable, "unreadable"),
    ]);
    let unset = found
        .iter()
        .find(|f| f["evidence"][1]["note"] == "unset-key")
        .unwrap();
    assert_eq!(
        unset["evidence"][2],
        json!({"path": lower, "line": 2, "note": "FutureSetting"})
    );
    let reset = found
        .iter()
        .find(|f| f["evidence"][0]["note"] == "thresholds-reset")
        .unwrap();
    assert!(
        reset["evidence"]
            .as_array()
            .unwrap()
            .contains(&json!({"path": first, "line": 2, "note": "PercentageCritical = 11"}))
    );
    assert!(
        reset["evidence"]
            .as_array()
            .unwrap()
            .contains(&json!({"path": lower, "line": 3, "note": "PercentageAction = 12"}))
    );
}

#[test]
fn window_manager_and_desktop_notifiers_are_attributed_to_their_starts() {
    let tree = battery_tree("battery-wm-and-desktop");
    let desktop = "/home/user/.config/autostart/cell-indicator.desktop";
    tree.program(GSD)
        .program("/usr/bin/cbatticon")
        .file(
            desktop,
            "[Desktop Entry]\nType=Application\nName=Cell indicator\nExec=/usr/bin/cbatticon\n",
        )
        .file(
            X11_CONFIG,
            "include ../common.conf\ninclude /usr/share/regolith/common/config.d/82_rofication*\nexec /usr/bin/cbatticon\nexec /usr/bin/xfce4-power-manager\nexec wrapper batsignal\n",
        )
        .file(
            SWAY_CONFIG,
            "include ../common.conf\ninclude /usr/share/regolith/common/config.d/82_rofication*\nexec /usr/bin/mate-power-manager\nbindsym Mod4+F8 nop quiet, exec notify-send 'Check the BaTtErY level'\nbindsym Mod4+F9 exec notify-send 'Disk nearly full'\n",
        );
    assert!(findings(&tree, "PWR-012", "sway").is_empty());
    start_powerd(&tree);

    for (session, expected) in [
        (
            "i3",
            vec![
                ("cbatticon", X11_CONFIG),
                ("xfce4-power-manager", X11_CONFIG),
            ],
        ),
        (
            "sway",
            vec![
                ("cbatticon", desktop),
                ("mate-power-manager", SWAY_CONFIG),
                ("notify-send", SWAY_CONFIG),
            ],
        ),
    ] {
        let found = findings(&tree, "PWR-012", session);
        assert_eq!(found.len(), expected.len(), "{found:?}");
        for (program, path) in expected {
            let item = found
                .iter()
                .find(|f| f["evidence"][1]["note"] == program)
                .unwrap();
            assert_eq!(item["evidence"][0]["note"], "notifier");
            assert_eq!(item["evidence"][0]["path"], path);
            assert_eq!(item["sessions"], json!([session]));
            if matches!(program, "xfce4-power-manager" | "mate-power-manager") {
                let advice = item["fixes"][0]["summary"].as_str().unwrap();
                assert!(
                    advice.contains("PWR-001") && advice.contains("PWR-009"),
                    "{item}"
                );
            }
        }
        assert!(findings(&tree, "AUTO-002", session).is_empty());
    }
}

#[test]
fn enabled_notifier_units_respect_home_and_system_masks() {
    let tree = battery_tree("battery-user-units");
    let home = "/home/user/.config/systemd/user";
    let local = "/home/user/.local/share/systemd/user";
    let system = "/etc/systemd/user";
    tree.program(GSD);
    start_powerd(&tree);
    for (dir, target, name, exec) in [
        (home, "default", "cell-sentinel", "batsignal"),
        (local, "graphical-session", "cell-event", "poweralertd"),
        (system, "default", "cell-monitor", "i3-battery-popup"),
        (system, "default", "panel-refresh", "true"),
    ] {
        let unit = format!("{dir}/{name}.service");
        tree.file(&unit, &format!("[Service]\nExecStart=/usr/bin/{exec}\n"))
            .link(
                &format!("{dir}/{target}.target.wants/{name}.service"),
                &unit,
            );
    }
    let disabled = format!("{system}/default.target.wants/cell-mask.service");
    tree.link(&disabled, "/dev/null").file(
        &format!("{home}/default.target.wants/regular-file.service"),
        "",
    );
    let empty = format!("{local}/cell-metadata.service");
    tree.file(&empty, "[Unit]\nDescription=Cell metadata\n")
        .link(
            &format!("{local}/default.target.wants/cell-metadata.service"),
            &empty,
        )
        .link(
            &format!("{system}/default.target.wants/cell-retired.service"),
            &format!("{system}/cell-retired.service"),
        );
    let mask = format!("{home}/cell-monitor.service");
    for session in ["i3", "sway"] {
        let found = findings(&tree, "PWR-012", session);
        assert_eq!(found.len(), 3, "{found:?}");
        for (program, dir, unit) in [
            ("batsignal", home, "cell-sentinel"),
            ("poweralertd", local, "cell-event"),
            ("i3-battery-popup", system, "cell-monitor"),
        ] {
            let item = found
                .iter()
                .find(|f| f["evidence"][1]["note"] == program)
                .unwrap();
            assert_eq!(item["evidence"][0]["path"], format!("{dir}/{unit}.service"));
            assert_eq!(item["evidence"][0]["line"], 2);
        }
    }
    tree.link(&mask, "/dev/null");
    for session in ["i3", "sway"] {
        let found = findings(&tree, "PWR-012", session);
        let programs: Vec<_> = found
            .iter()
            .map(|f| f["evidence"][1]["note"].as_str().unwrap())
            .collect();
        assert_eq!(programs, ["batsignal", "poweralertd"]);
    }
}

#[test]
fn missing_sway_battery_warnings_identify_the_first_unusable_component() {
    let tree = battery_tree("battery-sway-component");
    let expect = |path: &str, note: &str| {
        let found = findings(&tree, "PWR-013", "sway");
        assert_eq!(found.len(), 1, "{found:?}");
        let item = &found[0];
        assert_eq!(item["sessions"], json!(["sway"]));
        assert_eq!(item["severity"], "warning");
        assert_eq!(item["evidence"][0]["note"], "sway");
        assert_eq!(item["evidence"][0]["path"], path);
        assert!(
            item["evidence"][1]["note"].as_str().unwrap().contains(note),
            "{item}"
        );
    };
    expect("/var/lib/dpkg/status", "not installed");
    start_powerd(&tree);
    assert!(findings(&tree, "PWR-013", "sway").is_empty());
    tree.remove(POWERD_WANTS);
    let found = findings(&tree, "PWR-013", "sway");
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["evidence"][0]["note"], "sway");
    assert!(
        found[0]["evidence"][1]["note"]
            .as_str()
            .unwrap()
            .contains("regolith-init-powerd"),
        "{found:?}"
    );
    let mask = "/etc/systemd/user/regolith-init-powerd.service";
    tree.link(POWERD_WANTS, POWERD_UNIT).link(mask, "/dev/null");
    expect(mask, "masked");
    tree.remove(mask).file(POWERD, "idle service");
    expect(POWERD, "no battery warning module");
}

#[test]
fn x11_battery_warnings_require_the_configured_gsd_component() {
    let tree = battery_tree("battery-x11-component");
    let service = "/home/user/.config/systemd/user/org.gnome.SettingsDaemon.Power.service";
    let target = "/etc/systemd/user/org.gnome.SettingsDaemon.Power.target";
    let expect = |path: &str| {
        let found = findings(&tree, "PWR-013", "i3");
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0]["severity"], "warning");
        assert_eq!(
            found[0]["evidence"][0],
            json!({"path": path, "note": "x11"})
        );
    };
    expect(GSD);
    tree.program(GSD);
    assert!(findings(&tree, "PWR-013", "i3").is_empty());
    tree.link(service, "/dev/null").file(target, "");
    expect(service);
    tree.remove(service);
    expect(target);
    tree.remove(GSD)
        .file(X11_SESSION, "[GNOME Session]\nName=Flashback\n");
    assert!(findings(&tree, "PWR-013", "i3").is_empty());
}

#[test]
fn sway_device_warning_coverage_uses_the_powerd_binary_and_power_supply_scope() {
    let tree = battery_tree("battery-device-scope");
    let internal = "/sys/class/power_supply/00-internal/scope";
    let accessory = "/sys/class/power_supply/81-peripheral/scope";
    tree.program(GSD).file(internal, "System\n");
    start_powerd(&tree);
    assert!(findings(&tree, "PWR-013", "sway").is_empty());
    tree.file(accessory, "Device\n");
    // The i3 warner must be in the same report for the cross-session comparison.
    let (_, report) = tree.json(&["check", "--id", "PWR-013"]);
    assert_eq!(report["findings"].as_array().unwrap().len(), 1, "{report}");
    let item = &report["findings"][0];
    assert_eq!(item["sessions"], json!(["sway"]));
    assert_eq!(item["severity"], "info");
    assert_eq!(
        item["evidence"][0],
        json!({"path": accessory, "note": "devices"})
    );
    assert_eq!(item["evidence"][1]["path"], POWERD);
    tree.file(POWERD, &format!("{BATTERY_MARKER}\0{DEVICE_MARKER}"));
    let (_, report) = tree.json(&["check", "--id", "PWR-013"]);
    assert_eq!(report["findings"], json!([]));

    tree.remove(accessory)
        .link(accessory, accessory)
        .file(POWERD, BATTERY_MARKER);
    let (_, report) = tree.json(&["check", "--id", "PWR-013"]);
    assert_eq!(report["findings"], json!([]));
    assert_eq!(report["failures"][0]["id"], "PWR-013");
    assert!(report["failures"][0].to_string().contains(accessory));
}

#[test]
fn notification_ownership_and_compatibility_take_precedence_over_battery_warnings() {
    let tree = battery_tree("battery-notification-priority");
    let partial = "/usr/share/regolith/common/config.d/82_rofication-ilia";
    assert_eq!(findings(&tree, "PWR-013", "i3").len(), 1);
    assert_eq!(findings(&tree, "PWR-013", "sway").len(), 1);
    tree.program("/usr/bin/dunst").file(
        "/usr/share/dbus-1/services/net.local.BatteryTest.service",
        "[D-BUS Service]\nName=org.freedesktop.Notifications\nExec=/usr/bin/dunst\n",
    );
    for session in ["i3", "sway"] {
        assert_eq!(findings(&tree, "NOTIF-001", session).len(), 1);
        assert!(findings(&tree, "PWR-013", session).is_empty());
    }
    tree.remove("/usr/share/dbus-1/services/net.local.BatteryTest.service")
        .program("/usr/bin/mako")
        .file(partial, "exec mako\n");
    assert_eq!(findings(&tree, "NOTIF-003", "i3").len(), 1);
    assert!(findings(&tree, "NOTIF-003", "sway").is_empty());
    assert!(findings(&tree, "PWR-013", "i3").is_empty());
    assert_eq!(findings(&tree, "PWR-013", "sway").len(), 1);
    tree.program(GSD)
        .file(partial, "exec /usr/bin/mako\nexec poweralertd\n");
    assert!(findings(&tree, "PWR-012", "i3").is_empty());
    tree.file(partial, "exec rofication-daemon\nexec poweralertd\n")
        .file(
            "/home/user/.config/autostart/local-notification-daemon.desktop",
            "[Desktop Entry]\nType=Application\nName=Notification daemon\nExec=/usr/bin/dunst\n",
        );
    assert_eq!(findings(&tree, "NOTIF-001", "i3").len(), 1);
    assert!(findings(&tree, "PWR-012", "i3").is_empty());
    tree.remove("/home/user/.config/autostart/local-notification-daemon.desktop");
    assert_eq!(findings(&tree, "PWR-012", "i3").len(), 1);
    tree.remove(partial);
    assert_eq!(findings(&tree, "NOTIF-001", "i3").len(), 1);
    assert!(findings(&tree, "PWR-013", "sway").is_empty());
}

#[test]
fn builtin_sessions_skip_battery_checks_even_when_upower_is_installed() {
    let tree = Tree::builtin("battery-builtin-layout", "0.9.6-1regolith-jammy");
    for upower in [false, true] {
        if upower {
            tree.program(UPOWER);
        }
        let (_, report) = tree.json(&[
            "check", "--id", "PWR-011", "--id", "PWR-012", "--id", "PWR-013",
        ]);
        assert_eq!(report["findings"], json!([]));
        let skipped: Vec<_> = report["skipped"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| {
                (
                    entry["id"].as_str().unwrap(),
                    entry["reason"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            skipped,
            [
                ("PWR-011", "needs-3.2-session"),
                ("PWR-012", "needs-3.2-session"),
                ("PWR-013", "needs-3.2-session"),
            ]
        );
    }
}

#[test]
fn duplicate_autostart_still_reads_home_units_without_reading_system_units() {
    let tree = battery_tree("battery-duplicates-shared-reader");
    let desktop = "/home/user/.config/autostart/panel-meter.desktop";
    let system_unit = "/etc/systemd/user/panel-meter.service";
    let home_wants = "/home/user/.config/systemd/user/default.target.wants/panel-meter.service";
    tree.program("/usr/bin/panel-meter")
        .file(
            desktop,
            "[Desktop Entry]\nType=Application\nName=Panel meter\nExec=panel-meter\n",
        )
        .file(system_unit, "[Service]\nExecStart=/usr/bin/panel-meter\n")
        .link(
            "/etc/systemd/user/default.target.wants/panel-meter.service",
            system_unit,
        );
    assert!(findings(&tree, "AUTO-002", "i3").is_empty());
    tree.link(home_wants, system_unit);
    let found = findings(&tree, "AUTO-002", "i3");
    assert_eq!(found.len(), 1, "{found:?}");
    let evidence = found[0]["evidence"].as_array().unwrap();
    for path in [desktop, system_unit, home_wants] {
        assert!(
            evidence.iter().any(|entry| entry["path"] == path),
            "{found:?}"
        );
    }
}

#[test]
fn an_unreadable_upower_binary_is_reported_by_each_battery_check() {
    let tree = battery_tree("battery-upower-link-cycle");
    tree.remove(UPOWER).link(UPOWER, UPOWER);
    let (_, report) = tree.json(&[
        "check", "--id", "PWR-011", "--id", "PWR-012", "--id", "PWR-013",
    ]);
    assert_eq!(report["findings"], json!([]));
    let ids: Vec<_> = report["failures"]
        .as_array()
        .unwrap()
        .iter()
        .map(|failure| failure["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["PWR-011", "PWR-012", "PWR-013"]);
}

#[test]
fn battery_policy_and_warner_read_failures_are_local_to_their_checks() {
    let tree = battery_tree("battery-independent-reads");
    start_powerd(&tree);
    tree.file(
        POLICY,
        &format!("{VALID_THRESHOLDS}CriticalPowerAction=Hibernate\n"),
    )
    .link(SLEEP, SLEEP)
    .link(GSD, GSD);
    for (id, path) in [("PWR-011", SLEEP), ("PWR-012", GSD), ("PWR-013", GSD)] {
        let (_, report) = tree.json(&["check", "--id", id]);
        assert_eq!(report["findings"], json!([]));
        let failures = report["failures"].as_array().unwrap();
        assert_eq!(failures.len(), 1, "{report}");
        assert_eq!(failures[0]["id"], id);
        assert!(failures[0].to_string().contains(path), "{report}");
    }
    tree.remove(SLEEP).remove(GSD).program(GSD);
    assert!(findings(&tree, "PWR-011", "i3").is_empty());
    assert!(findings(&tree, "PWR-013", "sway").is_empty());
}
