//! End-to-end tests of the `regolith-doctor` binary against fixture trees.

#![recursion_limit = "256"]

use std::path::PathBuf;
use std::process::{Command, Output};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/env-001")
        .join(name)
}

fn doctor(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_regolith-doctor"))
        .args(args)
        .output()
        .expect("binary runs")
}

fn check_json(root: &str) -> (i32, serde_json::Value) {
    let root = fixture(root);
    let out = doctor(&["--root", root.to_str().unwrap(), "--json", "check"]);
    let json = serde_json::from_slice(&out.stdout).expect("valid JSON on stdout");
    (out.status.code().unwrap(), json)
}

#[test]
fn accessibility_checks_are_all_available_through_explain() {
    for (id, title) in [
        ("A11Y-001", "Typing aids without an effect"),
        ("A11Y-002", "Typing-aid lines replaced by regolith-inputd"),
        ("A11Y-003", "Pointing aids without an effect"),
        ("A11Y-004", "Large Text ignored by sway's titles and bar"),
        ("A11Y-005", "Assistive programs unavailable or blocked"),
    ] {
        let out = doctor(&["--json", "explain", id]);
        assert!(out.status.success(), "{out:?}");
        let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(doc["id"], id);
        assert_eq!(doc["title"], title);
        assert_eq!(doc["implemented"], true);
        assert!(doc["text"].as_str().unwrap().contains("## Sources"));
    }
}

#[test]
fn package_checks_include_older_regolith_builds_and_obsolete_packages() {
    use doctor_core::testutil::TempTree;

    let tree = TempTree::new();
    let deleted_desktop = "/etc/regolith/i3/config";
    let deleted_gaps = "/etc/regolith/i3/gaps.conf";
    let leftover = "/etc/regolith/styles";
    let hash = "d41d8cd98f00b204e9800998ecf8427e";
    tree.file("/etc/os-release", "ID=ubuntu\nVERSION_CODENAME=resolute\n")
        .file("/var/lib/dpkg/status", format!(
            "Package: dpkg\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.23.7\n\n\
             Package: regolith-desktop\nStatus: hold ok installed\nArchitecture: amd64\nVersion: 4.3.0-1regolith\nConffiles:\n {deleted_desktop} {hash}\n\n\
             Package: i3-gaps-wm\nStatus: install ok installed\nArchitecture: amd64\nVersion: 2.3.6-1ubuntu1~ppa1\nConffiles:\n {deleted_gaps} {hash}\n\n\
             Package: regolith-styles\nStatus: deinstall ok config-files\nArchitecture: amd64\nConfig-Version: 1.0.11-1\nConffiles:\n {leftover} {hash}\n"
        ))
        .file("/var/lib/dpkg/info/regolith-desktop.list", format!("{deleted_desktop}\n"))
        .file("/var/lib/dpkg/info/i3-gaps-wm.list", format!("{deleted_gaps}\n"))
        .file(leftover, "");
    let out = doctor(&["--root", tree.root().to_str().unwrap(), "--json", "check"]);
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(report.get("failures").is_none(), "{}", report["failures"]);
    let findings = |id| {
        report["findings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|f| f["id"] == id)
            .collect::<Vec<_>>()
    };
    let deleted = findings("PKG-007");
    assert_eq!(deleted.len(), 2, "{deleted:?}");
    for (name, path) in [
        ("regolith-desktop", deleted_desktop),
        ("i3-gaps-wm", deleted_gaps),
    ] {
        assert!(
            deleted.iter().any(|f| {
                f["evidence"][0]["path"] == path
                    && f["evidence"][0]["package"] == name
                    && f["evidence"][0]["note"] == "missing-conffile"
            }),
            "{deleted:?}"
        );
    }
    let leftovers = findings("PKG-006");
    assert_eq!(leftovers.len(), 1, "{leftovers:?}");
    assert_eq!(leftovers[0]["evidence"][1]["path"], leftover);
    assert_eq!(leftovers[0]["evidence"][1]["package"], "regolith-styles");
    let held = findings("PKG-003");
    assert_eq!(held.len(), 1, "{held:?}");
    assert_eq!(held[0]["evidence"][0]["package"], "regolith-desktop");
    assert!(held[0]["message"].as_str().unwrap().contains("is held"));
}

#[test]
fn clean_system_exits_zero_with_an_empty_report() {
    let (code, json) = check_json("ubuntu-noble");
    assert_eq!(code, 0);
    assert_eq!(json["schema_version"], 1);
    assert_eq!(
        json["checks"],
        serde_json::json!(vec![
            "A11Y-001",
            "A11Y-002",
            "A11Y-003",
            "A11Y-004",
            "A11Y-005",
            "APT-001",
            "APT-002",
            "APT-003",
            "APT-004",
            "APT-005",
            "APT-006",
            "APT-007",
            "APT-008",
            "APT-009",
            "APT-010",
            "APT-011",
            "APT-012",
            "APT-013",
            "APT-014",
            "APT-015",
            "AUD-001",
            "AUD-002",
            "AUD-003",
            "AUD-004",
            "AUD-005",
            "AUTO-001",
            "AUTO-002",
            "AUTO-003",
            "BAR-001",
            "BAR-002",
            "BAR-003",
            "BAR-004",
            "BAR-005",
            "BAR-006",
            "BAR-007",
            "BAR-008",
            "BAR-009",
            "BAR-010",
            "BAR-011",
            "BAR-012",
            "BAR-013",
            "BAR-014",
            "BAR-015",
            "CAP-001",
            "CAP-002",
            "CAP-003",
            "CAP-004",
            "CAP-005",
            "CAP-006",
            "CAP-007",
            "CAP-008",
            "CFG-001",
            "CFG-002",
            "CFG-003",
            "CFG-004",
            "CFG-005",
            "CFG-006",
            "CFG-007",
            "CFG-009",
            "CFG-010",
            "CFG-011",
            "CFG-012",
            "CFG-013",
            "CFG-014",
            "CFG-015",
            "CFG-016",
            "CFG-017",
            "CFG-018",
            "CFG-019",
            "CFG-020",
            "CFG-021",
            "CFG-022",
            "CFG-023",
            "CFG-024",
            "CFG-025",
            "CFG-026",
            "CFG-027",
            "CFG-028",
            "COMP-001",
            "COMP-002",
            "COMP-003",
            "COMP-004",
            "COMP-005",
            "COMP-006",
            "COMP-007",
            "COMP-008",
            "DISP-001",
            "DISP-002",
            "DISP-003",
            "DISP-004",
            "DISP-005",
            "DISP-006",
            "DISP-007",
            "DISP-008",
            "DISP-009",
            "DISP-010",
            "DISP-011",
            "DISP-012",
            "DISP-013",
            "DISP-014",
            "DISP-015",
            "DISP-016",
            "DISP-017",
            "DISP-018",
            "DISP-019",
            "DISP-020",
            "DISP-021",
            "DISP-022",
            "DISP-023",
            "DISP-024",
            "DNF-001",
            "DNF-002",
            "DNF-003",
            "DNF-004",
            "DNF-005",
            "DNF-006",
            "ENV-001",
            "EXIT-001",
            "EXIT-002",
            "EXIT-003",
            "EXIT-004",
            "EXIT-005",
            "FLAT-001",
            "FLAT-002",
            "FLAT-003",
            "FLAT-004",
            "GPU-001",
            "GPU-002",
            "GPU-003",
            "GPU-004",
            "INPUT-001",
            "INPUT-002",
            "INPUT-003",
            "INPUT-004",
            "INPUT-005",
            "INPUT-006",
            "INPUT-007",
            "INPUT-008",
            "INPUT-009",
            "INPUT-010",
            "INPUT-011",
            "INPUT-012",
            "INPUT-013",
            "KBD-001",
            "KBD-002",
            "KBD-003",
            "KBD-004",
            "KBD-005",
            "KBD-006",
            "KBD-007",
            "KBD-008",
            "KBD-009",
            "KBD-010",
            "KBD-011",
            "KBD-012",
            "KBD-013",
            "KBD-014",
            "KBD-015",
            "LNCH-001",
            "LNCH-002",
            "LNCH-003",
            "LNCH-004",
            "LNCH-005",
            "LNCH-006",
            "LNCH-007",
            "LNCH-008",
            "LNCH-009",
            "LNCH-010",
            "LNCH-011",
            "LNCH-012",
            "LNCH-013",
            "LOC-001",
            "LOC-002",
            "LOC-003",
            "LOC-004",
            "LOOK-001",
            "LOOK-002",
            "LOOK-003",
            "LOOK-004",
            "LOOK-005",
            "LOOK-006",
            "LOOK-007",
            "LOOK-009",
            "LOOK-010",
            "LOOK-011",
            "LOOK-012",
            "MEDIA-001",
            "MEDIA-002",
            "MEDIA-003",
            "MEDIA-004",
            "MON-001",
            "MON-002",
            "MON-003",
            "MON-004",
            "MON-005",
            "NOTIF-001",
            "NOTIF-002",
            "NOTIF-003",
            "NOTIF-004",
            "NOTIF-005",
            "PKG-001",
            "PKG-002",
            "PKG-003",
            "PKG-004",
            "PKG-005",
            "PKG-006",
            "PKG-007",
            "PKG-008",
            "PKG-009",
            "PKG-010",
            "PKG-011",
            "PKG-012",
            "PKG-013",
            "PORT-001",
            "PORT-002",
            "PORT-003",
            "PORT-004",
            "PORT-005",
            "PWR-001",
            "PWR-002",
            "PWR-003",
            "PWR-004",
            "PWR-005",
            "PWR-006",
            "PWR-007",
            "PWR-008",
            "PWR-009",
            "PWR-010",
            "PWR-011",
            "PWR-012",
            "PWR-013",
            "PWR-014",
            "PWR-015",
            "PWR-016",
            "PWR-017",
            "PWR-018",
            "PWR-019",
            "PWR-020",
            "PWR-021",
            "PWR-022",
            "PWR-023",
            "PWR-024",
            "PWR-025",
            "SES-001",
            "SES-002",
            "SES-003",
            "SES-004",
            "SES-005",
            "SES-006",
            "SES-007",
            "SES-008",
            "SES-009",
            "SES-010",
            "SES-013",
            "SES-014",
            "SES-015",
            "SES-016",
            "SES-017",
            "SES-018",
            "SES-019",
            "SES-020",
            "SES-021",
            "SES-022",
            "SES-023",
            "SES-024",
            "START-001",
            "START-002",
            "START-003",
            "START-004",
            "START-005",
            "START-006",
            "XRES-001",
            "XRES-002",
            "XRES-003",
            "XRES-004",
            "XRES-005",
            "XRES-006",
            "XRES-007",
            "XRES-008",
            "XRES-009",
            "XWL-001",
            "XWL-002",
            "XWL-003",
            "XWL-004",
            "XWL-005",
            "XWL-006",
            "XWL-007",
        ])
    );
    assert_eq!(json["findings"], serde_json::json!([]));
    assert!(json.get("failures").is_none());
    // Another root has no session to ask and no programs to start: the
    // live checks and the checks that start programs are skipped. An
    // Ubuntu system keeps its packages with dpkg: the DNF checks are
    // skipped too.
    let skipped = |reason: &str| -> Vec<&str> {
        json["skipped"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|s| s["reason"] == reason)
            .map(|s| s["id"].as_str().unwrap())
            .collect()
    };
    assert_eq!(json["skipped"].as_array().unwrap().len(), 21);
    assert_eq!(
        skipped("needs-rpm"),
        [
            "DNF-001", "DNF-002", "DNF-003", "DNF-004", "DNF-005", "DNF-006"
        ]
    );
    assert_eq!(
        skipped("needs-session"),
        [
            "BAR-004",
            "CFG-015",
            "COMP-004",
            "DISP-003",
            "DISP-004",
            "DISP-005",
            "DISP-006",
            "NOTIF-002",
            "PORT-002",
            "XRES-009",
        ]
    );
    assert_eq!(
        skipped("needs-programs"),
        ["BAR-006", "CFG-011", "LOOK-004", "LOOK-007", "SES-005"]
    );
}

#[test]
fn unsupported_distribution_exits_two() {
    let (code, json) = check_json("arch");
    assert_eq!(code, 2);
    let finding = &json["findings"][0];
    assert_eq!(finding["id"], "ENV-001");
    assert_eq!(finding["severity"], "error");
    assert_eq!(finding["sessions"], serde_json::json!(["i3", "sway"]));
    assert_eq!(finding["evidence"][0]["path"], "/etc/os-release");
    assert_eq!(finding["fixes"][0]["class"], "report-only");
}

#[test]
fn wsl_exits_one() {
    let (code, json) = check_json("wsl");
    assert_eq!(code, 1);
    assert_eq!(json["findings"][0]["severity"], "warning");
}

#[test]
fn text_output_names_the_check_and_the_file() {
    let root = fixture("riscv64");
    let out = doctor(&["check", "--root", root.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(2));
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("ENV-001 error [i3, sway]:"), "{text}");
    assert!(text.contains("at /proc/sys/kernel/arch"), "{text}");
    assert!(
        text.contains("287 checks run: 1 error, 0 warnings, 0 info"),
        "{text}"
    );
}

#[test]
fn area_filter_runs_only_that_area() {
    let root = fixture("arch");
    let out = doctor(&["check", "--root", root.to_str().unwrap(), "--area", "apt"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(
        String::from_utf8(out.stdout)
            .unwrap()
            .contains("15 checks run: 0 errors, 0 warnings, 0 info")
    );
    let out = doctor(&["check", "--root", root.to_str().unwrap(), "--area", "env"]);
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn asking_for_a_planned_check_is_not_implemented() {
    let root = fixture("ubuntu-noble");
    let out = doctor(&["check", "--root", root.to_str().unwrap(), "--id", "CFG-008"]);
    assert_eq!(out.status.code(), Some(4));
    let out = doctor(&["check", "--root", root.to_str().unwrap(), "--id", "APT-999"]);
    assert_eq!(out.status.code(), Some(3));
}

#[test]
fn apt_checks_can_be_selected_by_id_and_session() {
    let root = fixture("ubuntu-noble");
    let root = root.to_str().unwrap();
    let out = doctor(&[
        "--json", "check", "--root", root, "--id", "apt-001", "--id", "APT-010",
    ]);
    assert_eq!(out.status.code(), Some(0));
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["checks"], serde_json::json!(["APT-001", "APT-010"]));
    // Sway-only checks: SES-003, SES-017, PWR-001, PWR-007, PWR-010, DISP-001,
    // DISP-007 through DISP-010, BAR-006, BAR-007, INPUT-002, KBD-008,
    // KBD-010, EXIT-002, MON-002, PORT-005, XWL-001, XWL-002, XWL-004 through XWL-007
    // and CFG-021 through CFG-024. DISP-018 through DISP-020 also run only in sway.
    // i3-only checks: COMP-001, COMP-003 through COMP-008, INPUT-001, INPUT-003,
    // BAR-001, CAP-004, DISP-005, DISP-011, CFG-003 and KBD-007.
    // CAP-001 to CAP-003, DISP-012, MON-001, MON-003 through MON-005 and XWL-003 run in both.
    // CAP-005 through CAP-008 also run in both.
    // LOOK-006 concerns GNOME.
    // All five AUD checks concern both sessions.
    // DISP-013, DISP-014 and DISP-016 run in both. DISP-015 runs only in i3.
    // DISP-017 runs in both.
    // DISP-021 and DISP-022 run only in sway; DISP-023 and DISP-024 run in both.
    // BAR-008 is i3-only and BAR-009 is sway-only. BAR-010 through BAR-015 run in both.
    // PWR-011 through PWR-025 run in both sessions.
    // INPUT-010 is i3-only and INPUT-011 is sway-only. INPUT-012 and INPUT-013 run in both.
    // LOOK-009 is sway-only. LOOK-010 through LOOK-012 run in both.
    // All four MEDIA checks and LNCH-010 through LNCH-013 run in both sessions.
    // CFG-025 through CFG-028 run in both sessions.
    // A11Y adds three checks in i3 and five in sway.
    // FLAT-001 through FLAT-004 run in both sessions.
    // APT-012 through APT-015 run in both sessions.
    // SES-021 through SES-024 run in both sessions.
    for (session, count) in [("i3", 242), ("sway", 267)] {
        let out = doctor(&["--json", "check", "--root", root, "--session", session]);
        let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(json["checks"].as_array().unwrap().len(), count, "{session}");
    }
}

#[test]
fn radio_checks_are_documented_and_selectable_by_area_and_session() {
    let root = doctor_core::testutil::TempTree::new();
    root.dir("/home/user");
    let ids = ["SES-021", "SES-022", "SES-023", "SES-024"];
    for id in ids {
        let out = doctor(&["explain", id]);
        assert_eq!(out.status.code(), Some(0), "{id}: {out:?}");
        let page = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/checks")
            .join(format!("{id}.md"));
        assert_eq!(out.stdout, std::fs::read(page).unwrap(), "{id}");
    }

    root.dir("/sys/class/bluetooth/hci0")
        .file("/etc/bluetooth/main.conf", "[Policy]\nAutoEnable=false\n")
        .file("/etc/os-release", "ID=ubuntu\n")
        .file(
            "/var/lib/dpkg/status",
            "Package: tlp\nStatus: install ok installed\nArchitecture: all\nVersion: 1.10-1\n\n",
        )
        .file(
            "/usr/lib/systemd/system/tlp.service",
            "[Unit]\nDescription=TLP\n",
        )
        .link(
            "/etc/systemd/system/multi-user.target.wants/tlp.service",
            "/usr/lib/systemd/system/tlp.service",
        )
        .file("/etc/tlp.conf", "DEVICES_TO_DISABLE_ON_STARTUP=wifi\n");
    let root_path = root.root().to_str().unwrap();
    let check = |selection: &[&str]| {
        let mut args = vec![
            "--json",
            "check",
            "--root",
            root_path,
            "--home",
            "/home/user",
        ];
        args.extend_from_slice(selection);
        let out = doctor(&args);
        let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(report.get("failures").is_none(), "{report}");
        report
    };
    let report = check(&["--area", "ses"]);
    let findings = report["findings"].as_array().unwrap();
    let kinds: Vec<_> = findings
        .iter()
        .map(|finding| {
            (
                finding["id"].as_str().unwrap(),
                finding["evidence"][0]["note"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        kinds,
        [
            ("SES-023", "no-bluez"),
            ("SES-023", "not-powered"),
            ("SES-024", "tlp")
        ]
    );

    root.file(
        "/usr/share/xsessions/regolith-x11.desktop",
        "[Desktop Entry]\nName=Regolith on X11\n",
    )
    .file(
        "/usr/share/wayland-sessions/regolith-wayland.desktop",
        "[Desktop Entry]\nName=Regolith on Wayland\n",
    );
    for session in [None, Some("i3"), Some("sway")] {
        let mut args = vec!["--area", "ses"];
        if let Some(session) = session {
            args.extend(["--session", session]);
        }
        let report = check(&args);
        let checks = report["checks"].as_array().unwrap();
        if session.is_none() {
            assert_eq!(checks.len(), 22, "{report}");
        }
        for id in ids {
            assert!(checks.iter().any(|check| check == id), "{id}: {report}");
        }
    }
}

#[test]
fn workspace_output_checks_are_documented_and_selectable_by_session() {
    let root = doctor_core::testutil::TempTree::new();
    root.file(
        "/usr/share/xsessions/regolith-x11.desktop",
        "[Desktop Entry]\nName=Regolith on X11\n",
    )
    .file(
        "/usr/share/wayland-sessions/regolith-wayland.desktop",
        "[Desktop Entry]\nName=Regolith on Wayland\n",
    )
    .dir("/home/user");
    for id in ["DISP-013", "DISP-014", "DISP-015", "DISP-016"] {
        let out = doctor(&["explain", id]);
        assert_eq!(out.status.code(), Some(0), "{id}: {out:?}");
        let page = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/checks")
            .join(format!("{id}.md"));
        assert_eq!(out.stdout, std::fs::read(page).unwrap(), "{id}");
        for session in ["i3", "sway"] {
            let out = doctor(&[
                "--json",
                "check",
                "--root",
                root.root().to_str().unwrap(),
                "--home",
                "/home/user",
                "--session",
                session,
                "--id",
                id,
            ]);
            assert_eq!(out.status.code(), Some(0), "{id} {session}: {out:?}");
            let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
            let expected: &[&str] = if id == "DISP-015" && session == "sway" {
                &[]
            } else {
                &[id]
            };
            assert_eq!(
                report["checks"],
                serde_json::json!(expected),
                "{id} {session}"
            );
            assert_eq!(report["findings"], serde_json::json!([]));
        }
    }
}

#[test]
fn monitor_split_checks_are_documented_and_selectable_by_session() {
    let root = doctor_core::testutil::TempTree::new();
    root.file(
        "/usr/share/xsessions/regolith-x11.desktop",
        "[Desktop Entry]\nName=Regolith on X11\n",
    )
    .file(
        "/usr/share/wayland-sessions/regolith-wayland.desktop",
        "[Desktop Entry]\nName=Regolith on Wayland\n",
    )
    .dir("/home/user");
    for id in ["DISP-017", "DISP-018", "DISP-019", "DISP-020"] {
        let out = doctor(&["explain", id]);
        assert_eq!(out.status.code(), Some(0), "{id}: {out:?}");
        let page = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/checks")
            .join(format!("{id}.md"));
        assert_eq!(out.stdout, std::fs::read(page).unwrap(), "{id}");
        for session in ["i3", "sway"] {
            let out = doctor(&[
                "--json",
                "check",
                "--root",
                root.root().to_str().unwrap(),
                "--home",
                "/home/user",
                "--session",
                session,
                "--id",
                id,
            ]);
            assert_eq!(out.status.code(), Some(0), "{id} {session}: {out:?}");
            let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
            let expected: &[&str] = if id == "DISP-017" || session == "sway" {
                &[id]
            } else {
                &[]
            };
            assert_eq!(
                report["checks"],
                serde_json::json!(expected),
                "{id} {session}"
            );
            assert_eq!(report["findings"], serde_json::json!([]));
        }
    }
}

#[test]
fn app_scaling_checks_are_documented_and_selectable_by_session() {
    let root = doctor_core::testutil::TempTree::new();
    root.file(
        "/usr/share/xsessions/regolith-x11.desktop",
        "[Desktop Entry]\nName=Regolith on X11\n",
    )
    .file(
        "/usr/share/wayland-sessions/regolith-wayland.desktop",
        "[Desktop Entry]\nName=Regolith on Wayland\n",
    )
    .dir("/home/user");
    for id in ["DISP-021", "DISP-022", "DISP-023", "DISP-024"] {
        let out = doctor(&["explain", id]);
        assert_eq!(out.status.code(), Some(0), "{id}: {out:?}");
        let page = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/checks")
            .join(format!("{id}.md"));
        assert_eq!(out.stdout, std::fs::read(page).unwrap(), "{id}");
        for session in ["i3", "sway"] {
            let out = doctor(&[
                "--json",
                "check",
                "--root",
                root.root().to_str().unwrap(),
                "--home",
                "/home/user",
                "--session",
                session,
                "--id",
                id,
            ]);
            assert_eq!(out.status.code(), Some(0), "{id} {session}: {out:?}");
            let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
            let expected: &[&str] = if session == "sway" || matches!(id, "DISP-023" | "DISP-024") {
                &[id]
            } else {
                &[]
            };
            assert_eq!(
                report["checks"],
                serde_json::json!(expected),
                "{id} {session}"
            );
            assert_eq!(report["findings"], serde_json::json!([]));
        }
    }
}

#[test]
fn flatpak_checks_are_documented_and_selectable_by_session() {
    let root = doctor_core::testutil::TempTree::new();
    root.file(
        "/usr/share/xsessions/regolith-x11.desktop",
        "[Desktop Entry]\nName=Regolith on X11\n",
    )
    .file(
        "/usr/share/wayland-sessions/regolith-wayland.desktop",
        "[Desktop Entry]\nName=Regolith on Wayland\n",
    )
    .dir("/home/user");
    let ids = ["FLAT-001", "FLAT-002", "FLAT-003", "FLAT-004"];
    for id in ids {
        let out = doctor(&["explain", id]);
        assert_eq!(out.status.code(), Some(0), "{id}: {out:?}");
        let page = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/checks")
            .join(format!("{id}.md"));
        assert_eq!(out.stdout, std::fs::read(page).unwrap(), "{id}");
    }
    for session in [None, Some("i3"), Some("sway")] {
        let mut args = vec![
            "--json",
            "check",
            "--root",
            root.root().to_str().unwrap(),
            "--home",
            "/home/user",
            "--area",
            "flat",
        ];
        if let Some(session) = session {
            args.extend(["--session", session]);
        }
        let out = doctor(&args);
        assert_eq!(out.status.code(), Some(0), "{session:?}: {out:?}");
        let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(report["checks"], serde_json::json!(ids), "{session:?}");
        assert_eq!(report["findings"], serde_json::json!([]), "{session:?}");
    }
}

#[test]
fn apt_preference_checks_are_documented_and_selectable_by_session() {
    let ids = ["APT-012", "APT-013", "APT-014", "APT-015"];
    for id in ids {
        let out = doctor(&["explain", id]);
        assert!(out.status.success(), "{id}: {out:?}");
        let page = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/checks")
            .join(format!("{id}.md"));
        assert_eq!(out.stdout, std::fs::read(page).unwrap(), "{id}");
    }
    let root = fixture("ubuntu-noble");
    let root = root.to_str().unwrap();
    for session in [None, Some("i3"), Some("sway")] {
        let mut args = vec!["--json", "check", "--root", root, "--area", "apt"];
        if let Some(session) = session {
            args.extend(["--session", session]);
        }
        let out = doctor(&args);
        assert!(out.status.success(), "{session:?}: {out:?}");
        let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let checks = report["checks"].as_array().unwrap();
        assert_eq!(checks.len(), 15, "{session:?}: {report}");
        assert_eq!(
            checks[11..],
            serde_json::json!(ids).as_array().unwrap()[..],
            "{session:?}: {report}"
        );
        assert_eq!(report["findings"], serde_json::json!([]));
    }
}

#[test]
fn external_bar_checks_are_documented_and_selectable_by_session() {
    let tree = doctor_core::testutil::TempTree::new();
    tree.file(
        "/usr/share/xsessions/regolith-x11.desktop",
        "[Desktop Entry]\nName=Regolith on X11\n",
    )
    .file(
        "/usr/share/wayland-sessions/regolith-wayland.desktop",
        "[Desktop Entry]\nName=Regolith on Wayland\n",
    )
    .file(
        "/var/lib/dpkg/status",
        "Package: regolith-session-flashback\nStatus: install ok installed\nVersion: 1\n\nPackage: regolith-session-sway\nStatus: install ok installed\nVersion: 1\n",
    )
    .dir("/home/user");

    for id in ["BAR-012", "BAR-013", "BAR-014", "BAR-015"] {
        let explained = doctor(&["explain", id]);
        assert!(explained.status.success(), "{id}: {explained:?}");
        let page = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/checks")
            .join(format!("{id}.md"));
        assert_eq!(explained.stdout, std::fs::read(page).unwrap(), "{id}");
        for session in ["i3", "sway"] {
            let checked = doctor(&[
                "--json",
                "check",
                "--root",
                tree.root().to_str().unwrap(),
                "--home",
                "/home/user",
                "--id",
                id,
                "--session",
                session,
            ]);
            assert!(checked.status.success(), "{id} {session}: {checked:?}");
            let report: serde_json::Value = serde_json::from_slice(&checked.stdout).unwrap();
            assert_eq!(report["checks"], serde_json::json!([id]), "{id} {session}");
            assert_eq!(report["findings"], serde_json::json!([]), "{id} {session}");
        }
    }
}

#[test]
fn layered_bar_checks_are_documented_and_selectable_by_session() {
    let tree = doctor_core::testutil::TempTree::new();
    tree.file(
        "/usr/share/xsessions/regolith-x11.desktop",
        "[Desktop Entry]\nName=Regolith on X11\n",
    )
    .file(
        "/usr/share/wayland-sessions/regolith-wayland.desktop",
        "[Desktop Entry]\nName=Regolith on Wayland\n",
    )
    .file(
        "/var/lib/dpkg/status",
        "Package: regolith-session-flashback\nStatus: install ok installed\nVersion: 1\n\nPackage: regolith-session-sway\nStatus: install ok installed\nVersion: 1\n",
    )
    .dir("/home/user");
    for (id, sessions) in [
        ("BAR-008", &["i3"][..]),
        ("BAR-009", &["sway"][..]),
        ("BAR-010", &["i3", "sway"][..]),
        ("BAR-011", &["i3", "sway"][..]),
    ] {
        let explained = doctor(&["explain", id]);
        assert!(explained.status.success(), "{id}: {explained:?}");
        let page = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/checks")
            .join(format!("{id}.md"));
        assert_eq!(explained.stdout, std::fs::read(page).unwrap(), "{id}");
        for session in ["i3", "sway"] {
            let checked = doctor(&[
                "--json",
                "check",
                "--root",
                tree.root().to_str().unwrap(),
                "--home",
                "/home/user",
                "--id",
                id,
                "--session",
                session,
            ]);
            assert!(checked.status.success(), "{id} {session}: {checked:?}");
            let report: serde_json::Value = serde_json::from_slice(&checked.stdout).unwrap();
            let expected: Vec<_> = sessions
                .contains(&session)
                .then_some(id)
                .into_iter()
                .collect();
            assert_eq!(
                report["checks"],
                serde_json::json!(expected),
                "{id} {session}"
            );
            assert_eq!(report["findings"], serde_json::json!([]), "{id} {session}");
        }
    }
}

#[test]
fn picom_version_checks_are_documented_and_selectable_by_area_and_session() {
    let root = fixture("ubuntu-noble");
    let root = root.to_str().unwrap();
    let ids = ["COMP-005", "COMP-006", "COMP-007", "COMP-008"];
    for id in ids {
        let explained = doctor(&["explain", id]);
        assert!(explained.status.success(), "{id}: {explained:?}");
        let page = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/checks")
            .join(format!("{id}.md"));
        assert_eq!(explained.stdout, std::fs::read(page).unwrap(), "{id}");
    }
    for (filters, count, expected) in [
        (&["--area", "comp"][..], Some(8), &ids[..]),
        (&["--session", "i3"][..], None, &ids[..]),
        (&["--session", "sway"][..], None, &[][..]),
    ] {
        let mut args = vec!["--json", "check", "--root", root];
        args.extend_from_slice(filters);
        let out = doctor(&args);
        assert!(out.status.success(), "{filters:?}: {out:?}");
        let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let checks = report["checks"].as_array().unwrap();
        if let Some(count) = count {
            assert_eq!(checks.len(), count, "{filters:?}");
        }
        let picom_ids: Vec<_> = checks
            .iter()
            .filter_map(serde_json::Value::as_str)
            .filter(|id| ids.contains(id))
            .collect();
        assert_eq!(picom_ids, expected, "{filters:?}");
    }
}

#[test]
fn monitor_checks_are_selectable_and_explained() {
    let ids = ["MON-001", "MON-002", "MON-003", "MON-004", "MON-005"];
    let root = fixture("ubuntu-noble");
    let root = root.to_str().unwrap();
    for session in ["i3", "sway"] {
        let expected: Vec<_> = ids
            .into_iter()
            .filter(|id| session == "sway" || *id != "MON-002")
            .collect();
        let out = doctor(&[
            "--json",
            "check",
            "--root",
            root,
            "--session",
            session,
            "--area",
            "mon",
        ]);
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(report["checks"], serde_json::json!(expected));
        assert_eq!(report["findings"], serde_json::json!([]));

        for id in ids {
            let out = doctor(&[
                "--json",
                "check",
                "--root",
                root,
                "--session",
                session,
                "--id",
                id,
            ]);
            assert_eq!(out.status.code(), Some(0), "{out:?}");
            let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
            let selected: Vec<_> = expected
                .iter()
                .copied()
                .filter(|check| *check == id)
                .collect();
            assert_eq!(
                report["checks"],
                serde_json::json!(selected),
                "{session} {id}"
            );
            assert_eq!(report["findings"], serde_json::json!([]));
        }
    }
    for id in ids {
        let out = doctor(&["explain", id]);
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        let check_doc = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/checks")
            .join(format!("{id}.md"));
        assert_eq!(out.stdout, std::fs::read(check_doc).unwrap(), "{id}");
        let out = doctor(&["--json", "explain", id]);
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(doc["id"], id);
        assert_eq!(doc["implemented"], true);
    }
}

#[test]
fn sway_build_checks_are_listed_and_explained() {
    let ids = ["CFG-021", "CFG-022", "CFG-023", "CFG-024"];
    let root = fixture("ubuntu-noble");
    for (session, expected) in [("sway", &ids[..]), ("i3", &[][..])] {
        let out = doctor(&[
            "--json",
            "check",
            "--root",
            root.to_str().unwrap(),
            "--area",
            "cfg",
            "--session",
            session,
        ]);
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let build_ids: Vec<_> = doc["checks"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(serde_json::Value::as_str)
            .filter(|check| ids.contains(check))
            .collect();
        assert_eq!(build_ids, expected);
    }
    for id in ids {
        let out = doctor(&["explain", id]);
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        let check_doc = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/checks")
            .join(format!("{id}.md"));
        assert_eq!(out.stdout, std::fs::read(check_doc).unwrap(), "{id}");
        let out = doctor(&["--json", "explain", id]);
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(doc["id"], id);
        assert_eq!(doc["implemented"], true);
    }
}

#[test]
fn stock_roots_have_no_sway_build_findings() {
    let fedora =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/rpmdb/fedora-45");
    for root in [
        fixture("ubuntu-noble"),
        fixture("debian-trixie-arm64"),
        fedora,
        fixture("arch"),
    ] {
        let out = doctor(&[
            "--json",
            "check",
            "--root",
            root.to_str().unwrap(),
            "--session",
            "sway",
            "--id",
            "CFG-021",
            "--id",
            "CFG-022",
            "--id",
            "CFG-023",
            "--id",
            "CFG-024",
        ]);
        assert_eq!(out.status.code(), Some(0), "{root:?}: {out:?}");
        let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(doc["findings"], serde_json::json!([]), "{root:?}: {doc}");
    }
}

#[test]
fn workspace_app_name_checks_are_listed_and_explained() {
    let ids = ["CFG-025", "CFG-026", "CFG-027", "CFG-028"];
    let root = fixture("ubuntu-noble");
    let out = doctor(&[
        "--json",
        "check",
        "--root",
        root.to_str().unwrap(),
        "--area",
        "cfg",
    ]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let checks = report["checks"].as_array().unwrap();
    assert_eq!(checks.len(), 27, "{report}");
    assert!(
        checks
            .iter()
            .all(|id| id.as_str().unwrap().starts_with("CFG-"))
    );
    let previous = checks.iter().position(|id| id == "CFG-024").unwrap();
    assert_eq!(checks[previous + 1..], ids);

    for id in ids {
        let out = doctor(&["explain", id]);
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        let page = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/checks")
            .join(format!("{id}.md"));
        assert_eq!(out.stdout, std::fs::read(page).unwrap(), "{id}");
        let out = doctor(&["--json", "explain", id]);
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(doc["id"], id);
        assert_eq!(doc["implemented"], true);
    }
}

#[test]
fn explain_prints_the_check_doc() {
    let out = doctor(&["explain", "env-001"]);
    assert_eq!(out.status.code(), Some(0));
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.starts_with("# ENV-001: Platform Regolith does not support"));
    assert!(!text.contains("does not run this check yet"));

    let out = doctor(&["explain", "CFG-008"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(
        String::from_utf8(out.stdout)
            .unwrap()
            .contains("does not run this check yet")
    );
}

#[test]
fn exit_area_selects_only_the_documented_end_session_checks() {
    let root = fixture("ubuntu-noble");
    let root = root.to_str().unwrap();
    let out = doctor(&["--json", "check", "--root", root, "--area", "exit"]);
    assert_eq!(out.status.code(), Some(0));
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let ids = ["EXIT-001", "EXIT-002", "EXIT-003", "EXIT-004", "EXIT-005"];
    assert_eq!(report["checks"], serde_json::json!(ids));
    assert_eq!(report["findings"], serde_json::json!([]));
    for id in ids {
        let out = doctor(&["explain", id]);
        assert_eq!(out.status.code(), Some(0), "{id}");
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(text.starts_with(&format!("# {id}: ")), "{text}");
        assert!(text.contains("| Status | implemented |"), "{text}");
    }
}

#[test]
fn explain_json_has_title_and_status() {
    let out = doctor(&["--json", "explain", "ENV-001"]);
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["id"], "ENV-001");
    assert_eq!(json["title"], "Platform Regolith does not support");
    assert_eq!(json["implemented"], true);
}

#[test]
fn explain_covers_every_apt_check() {
    for n in 1..=15 {
        let id = format!("APT-{n:03}");
        let out = doctor(&["explain", &id.to_lowercase()]);
        assert_eq!(out.status.code(), Some(0), "{id}");
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(text.starts_with(&format!("# {id}: ")), "{id}");
        assert!(text.contains("| Status | implemented |"), "{id}");
        assert!(!text.contains("does not run this check yet"), "{id}");

        let out = doctor(&["--json", "explain", &id]);
        let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(json["implemented"], true, "{id}");
        let title = json["title"].as_str().unwrap();
        assert!(text.starts_with(&format!("# {id}: {title}\n")), "{id}");
    }
}

#[test]
fn explain_covers_every_autostart_check() {
    for id in ["AUTO-001", "AUTO-002", "AUTO-003"] {
        let out = doctor(&["explain", id]);
        assert_eq!(out.status.code(), Some(0), "{id}");
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(text.starts_with(&format!("# {id}: ")), "{id}");
        assert!(text.contains("| Status | implemented |"), "{id}");

        let out = doctor(&["--json", "explain", id]);
        assert_eq!(out.status.code(), Some(0), "{id}");
        let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(json["id"], id);
        assert_eq!(json["implemented"], true, "{id}");
    }
}

#[test]
fn explain_covers_every_touchpad_gesture_check() {
    for id in ["INPUT-010", "INPUT-011", "INPUT-012", "INPUT-013"] {
        let out = doctor(&["--json", "explain", id]);
        assert_eq!(out.status.code(), Some(0), "{id}");
        let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(json["id"], id);
        assert_eq!(json["implemented"], true, "{id}");

        let out = doctor(&["explain", id]);
        assert_eq!(out.status.code(), Some(0), "{id}");
        let page = String::from_utf8(out.stdout).unwrap();
        let title = json["title"].as_str().unwrap();
        assert!(page.starts_with(&format!("# {id}: {title}\n")), "{id}");
        assert!(page.contains("| Status | implemented |"), "{id}");
    }
}

#[test]
fn explain_covers_every_key_remapping_check() {
    for id in ["KBD-011", "KBD-012", "KBD-013", "KBD-014", "KBD-015"] {
        let out = doctor(&["--json", "explain", id]);
        assert_eq!(out.status.code(), Some(0), "{id}");
        let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(json["id"], id);
        assert_eq!(json["implemented"], true, "{id}");

        let out = doctor(&["explain", id]);
        assert_eq!(out.status.code(), Some(0), "{id}");
        let text = String::from_utf8(out.stdout).unwrap();
        let title = json["title"].as_str().unwrap();
        assert!(text.starts_with(&format!("# {id}: {title}\n")), "{id}");
        assert!(text.contains("| Status | implemented |"), "{id}");
    }
}

const PKG_IDS: [&str; 13] = [
    "PKG-001", "PKG-002", "PKG-003", "PKG-004", "PKG-005", "PKG-006", "PKG-007", "PKG-008",
    "PKG-009", "PKG-010", "PKG-011", "PKG-012", "PKG-013",
];

#[test]
fn explain_covers_every_package_check() {
    for id in PKG_IDS {
        let out = doctor(&["explain", id]);
        assert_eq!(out.status.code(), Some(0), "{id}");
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(text.contains("| Status | implemented |"), "{id}");
        assert!(!text.contains("does not run this check yet"), "{id}");
        let out = doctor(&["--json", "explain", id]);
        let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(json["implemented"], true, "{id}");
    }
    let root = fixture("ubuntu-noble");
    let root = root.to_str().unwrap();
    let out = doctor(&["--json", "check", "--root", root, "--area", "pkg"]);
    assert_eq!(out.status.code(), Some(0));
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["checks"], serde_json::json!(PKG_IDS));
}

/// A fixture tree built at run time (the repository holds no links).
struct Tree(PathBuf);

impl Tree {
    fn new(name: &str) -> Self {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("cli-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Tree(dir)
    }

    fn file(&self, path: &str, text: &str) -> &Self {
        let host = self.0.join(path.trim_start_matches('/'));
        std::fs::create_dir_all(host.parent().unwrap()).unwrap();
        std::fs::write(host, text).unwrap();
        self
    }

    fn link(&self, path: &str, target: &str) -> &Self {
        let host = self.0.join(path.trim_start_matches('/'));
        std::fs::create_dir_all(host.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(target, host).unwrap();
        self
    }

    fn check(&self) -> (i32, Vec<u8>) {
        let out = Command::new(env!("CARGO_BIN_EXE_regolith-doctor"))
            .args(["--root", self.0.to_str().unwrap(), "--json", "check"])
            .env_clear()
            // Under a coverage run, the profile file of the instrumented binary.
            .envs(std::env::var_os("LLVM_PROFILE_FILE").map(|v| ("LLVM_PROFILE_FILE", v)))
            .output()
            .unwrap();
        (out.status.code().unwrap(), out.stdout)
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const ARCHIVE: &str = "https://archive.regolith-desktop.com";

mod apt_preferences {
    use super::doctor;
    use doctor_core::apt_state::{list_path, release_paths};
    use doctor_core::testutil::TempTree;
    use serde_json::Value;

    const STATUS: &str = "/var/lib/dpkg/status";
    const REGOLITH: &str = "https://archive.regolith-desktop.com/ubuntu/stable";
    const DISTRO: &str = "https://archive.ubuntu.com/ubuntu";
    const APT_CONF: &str = "/etc/apt/apt.conf.d/90release";
    const PREFS: &str = "/etc/apt/preferences";
    const REGOLITH_LIST: &str = "Package: panel\nVersion: 2\n\nPackage: helper\nVersion: 1\n";
    const DISTRO_LIST: &str = "Package: panel\nVersion: 1\n";
    const INDEPENDENT_PINS: &str = "Package: panel\nPin: version 1\nPin-Priority: 700\n\nPackage: helper\nPin: release o=Regolith\nPin-Priority: 1000\n";

    fn root(packages: &[(&str, &str)]) -> TempTree {
        let tree = TempTree::new();
        let mut status = String::new();
        for (name, version) in std::iter::once(("dpkg", "1.23.7")).chain(packages.iter().copied()) {
            use std::fmt::Write as _;
            writeln!(
                status,
                "Package: {name}\nStatus: install ok installed\nArchitecture: amd64\nVersion: {version}\n"
            )
            .unwrap();
        }
        tree.file("/etc/os-release", "ID=ubuntu\nVERSION_CODENAME=resolute\n")
            .file(STATUS, status)
            .file("/etc/apt/sources.list", format!("deb {REGOLITH} resolute v3.5\n"))
            .file(
                "/etc/apt/sources.list.d/ubuntu.sources",
                format!("Types: deb\nURIs: {DISTRO}\nSuites: resolute-updates\nComponents: main\n"),
            )
            .file(
                &release_paths(REGOLITH, "resolute")[0],
                "-----BEGIN PGP SIGNED MESSAGE-----\nHash: SHA256\n\nOrigin: Regolith\nSuite: resolute\nCodename: resolute\n-----BEGIN PGP SIGNATURE-----\n",
            )
            .file(
                &release_paths(DISTRO, "resolute-updates")[1],
                "Origin: Ubuntu\nSuite: resolute-updates\nCodename: resolute\n",
            )
            .dir("/home/user");
        tree
    }

    fn lists(tree: &TempTree, regolith: &str, distro: &str) {
        tree.file(&list_path(REGOLITH, "resolute", "v3.5", "amd64"), regolith)
            .file(
                &list_path(DISTRO, "resolute-updates", "main", "amd64"),
                distro,
            );
    }

    fn check(tree: &TempTree) -> Value {
        let out = doctor(&[
            "--json",
            "check",
            "--root",
            tree.root().to_str().unwrap(),
            "--home",
            "/home/user",
        ]);
        let report: Value =
            serde_json::from_slice(&out.stdout).unwrap_or_else(|error| panic!("{error}: {out:?}"));
        assert!(report.get("failures").is_none(), "{report}");
        report
    }

    fn findings<'a>(report: &'a Value, id: &str) -> Vec<&'a Value> {
        report["findings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["id"] == id)
            .collect()
    }

    fn notes<'a>(rows: &[&'a Value]) -> Vec<&'a str> {
        rows.iter()
            .map(|row| row["evidence"][0]["note"].as_str().unwrap())
            .collect()
    }

    #[test]
    fn apt_preferences_report_what_redirected_the_candidate() {
        let tree = root(&[]);
        lists(
            &tree,
            "Package: panel\nVersion: 2\n",
            "Package: panel\nVersion: 1\n",
        );
        for (pin, default, kind, path, line) in [
            (
                "Package: panel\nPin: version 1\nPin-Priority: 700\n",
                "",
                "package-pin",
                PREFS,
                2,
            ),
            (
                "",
                "APT::Default-Release \"resolute-updates\";\n",
                "default-release",
                APT_CONF,
                1,
            ),
            (
                "Package: *\nPin: origin archive.regolith-desktop.com\nPin-Priority: 400\n",
                "",
                "pin-lower",
                PREFS,
                2,
            ),
            (
                "Package: *\nPin: release o=Ubuntu\nPin-Priority: 700\n",
                "",
                "pin-lower",
                PREFS,
                2,
            ),
        ] {
            tree.file(PREFS, pin).file(APT_CONF, default);
            let report = check(&tree);
            let rows = findings(&report, "APT-012");
            assert_eq!(
                notes(&rows),
                [format!("{kind} panel 1 {DISTRO} resolute-updates 2")]
            );
            assert_eq!(rows[0]["severity"], "warning");
            assert_eq!(rows[0]["evidence"][0]["path"], path);
            assert_eq!(rows[0]["evidence"][0]["line"], line);
        }
        tree.file(PREFS, "Package: panel\nPin: version 2\nPin-Priority: 700\n")
            .file(APT_CONF, "");
        assert!(findings(&check(&tree), "APT-012").is_empty());
    }

    #[test]
    fn apt_downgrade_pins_report_each_archive_and_affected_package() {
        let tree = root(&[
            ("regolith-powerd", "3-1regolith-resolute"),
            ("trawld", "3-1regolith-resolute"),
        ]);
        lists(
            &tree,
            "Package: regolith-powerd\nVersion: 2\n\nPackage: trawld\nVersion: 2\n",
            "Package: regolith-powerd\nVersion: 1\n\nPackage: trawld\nVersion: 1\n",
        );
        let regolith_pin = "Package: *\nPin: release o=Regolith\nPin-Priority: 1000\n";
        let switch = "/etc/apt/preferences.d/regolith-switch.pref";
        tree.file(switch, regolith_pin);
        let report = check(&tree);
        let rows = findings(&report, "APT-013");
        assert_eq!(
            notes(&rows),
            [
                "regolith-origin regolith-powerd 3-1regolith-resolute 2 trawld 3-1regolith-resolute 2"
            ]
        );
        assert_eq!(rows[0]["evidence"][0]["path"], switch);
        assert!(findings(&report, "APT-012").is_empty());

        tree.file(switch, "").file(PREFS, regolith_pin);
        let report = check(&tree);
        let rows = findings(&report, "APT-013");
        assert_eq!(
            notes(&rows),
            [
                "regolith-origin regolith-powerd 3-1regolith-resolute 2 trawld 3-1regolith-resolute 2"
            ]
        );
        assert_eq!(rows[0]["evidence"][0]["path"], PREFS);

        tree.file(
            PREFS,
            "Package: *\nPin: release o=Ubuntu\nPin-Priority: 1001\n",
        );
        let report = check(&tree);
        assert_eq!(
            notes(&findings(&report, "APT-013")),
            ["other-origin regolith-powerd 3-1regolith-resolute 1 trawld 3-1regolith-resolute 1"]
        );

        for pin in [
            "Package: *\nPin: release o=Ubuntu\nPin-Priority: 999\n",
            "Package: absent\nPin: release o=Ubuntu\nPin-Priority: 1001\n\nPackage: *\nPin: release o=Ubuntu\nPin-Priority: 500\n",
        ] {
            tree.file(PREFS, pin);
            assert!(findings(&check(&tree), "APT-013").is_empty());
        }
    }

    #[test]
    fn apt_invalid_preferences_report_the_first_rejection_per_file() {
        let tree = root(&[]);
        lists(&tree, REGOLITH_LIST, DISTRO_LIST);
        let invalid = [
            ("missing", "", 1),
            ("empty", "Pin-Priority:\n", 3),
            ("zero", "Pin-Priority: 0\n", 3),
            ("out-of-range", "Pin-Priority: 32768\n", 3),
            ("never-named", "Pin-Priority: never\n", 3),
        ];
        tree.file(PREFS, INDEPENDENT_PINS);
        let report = check(&tree);
        assert_eq!(findings(&report, "APT-012").len(), 1);
        assert_eq!(findings(&report, "APT-013").len(), 1);
        assert!(findings(&report, "APT-014").is_empty());
        for (reason, priority, _) in invalid {
            tree.file(
                &format!("/etc/apt/preferences.d/{reason}.pref"),
                format!("Package: panel\nPin: release o=Ubuntu\n{priority}\nPackage: panel\nPin: version 1\nPin-Priority: 0\n"),
            );
        }
        let report = check(&tree);
        assert!(findings(&report, "APT-012").is_empty());
        assert!(findings(&report, "APT-013").is_empty());
        let rows = findings(&report, "APT-014");
        assert_eq!(rows.len(), invalid.len(), "{report}");
        for (reason, _, line) in invalid {
            let path = format!("/etc/apt/preferences.d/{reason}.pref");
            let row = rows
                .iter()
                .find(|row| row["evidence"][0]["path"] == path)
                .unwrap();
            assert_eq!(row["severity"], "error");
            assert_eq!(row["evidence"][0]["line"], line);
            assert_eq!(row["evidence"][0]["note"], format!("bad-priority {reason}"));
        }
    }

    #[test]
    fn apt_invalid_preferences_report_unusable_defaults_and_ignored_fragments() {
        let tree = root(&[]);
        lists(&tree, REGOLITH_LIST, DISTRO_LIST);
        tree.file(APT_CONF, "APT::Default-Release \"questing\";\n")
            .file(PREFS, INDEPENDENT_PINS)
            .file("/etc/apt/preferences.d/no-match.pref", "Package: missing-panel\nPin: origin archive.regolith-desktop.com\nPin-Priority: 700\n");
        for name in [
            "invalid.conf",
            "bad+name.pref",
            "backup.pref~",
            "pin.pref.disabled",
        ] {
            tree.file(
                &format!("/etc/apt/preferences.d/{name}"),
                "Package: *\nPin: version *\nPin-Priority: 0\n",
            );
        }
        let report = check(&tree);
        assert!(findings(&report, "APT-012").is_empty());
        assert!(findings(&report, "APT-013").is_empty());
        let rows = findings(&report, "APT-014");
        assert_eq!(rows.len(), 4, "{rows:?}");
        for (path, note, severity) in [
            (APT_CONF, "bad-default-release questing", "error"),
            (
                "/etc/apt/preferences.d/bad+name.pref",
                "ignored-file",
                "warning",
            ),
            (
                "/etc/apt/preferences.d/invalid.conf",
                "ignored-file",
                "warning",
            ),
            (
                "/etc/apt/preferences.d/no-match.pref",
                "no-match",
                "warning",
            ),
        ] {
            let row = rows
                .iter()
                .find(|row| row["evidence"][0]["path"] == path)
                .unwrap();
            assert_eq!(row["severity"], severity);
            assert_eq!(row["evidence"][0]["note"], note);
        }
        tree.file(APT_CONF, "APT::Default-Release \"now\";\n");
        for name in ["invalid.conf", "bad+name.pref", "no-match.pref"] {
            std::fs::remove_file(tree.path(&format!("/etc/apt/preferences.d/{name}"))).unwrap();
        }
        let report = check(&tree);
        assert_eq!(findings(&report, "APT-012").len(), 1);
        assert_eq!(findings(&report, "APT-013").len(), 1);
        assert!(findings(&report, "APT-014").is_empty());
    }

    #[test]
    fn apt_unoffered_builds_are_ordered_and_leave_mixed_and_obsolete_builds_to_pkg() {
        let tree = root(&[
            ("regolith-session-sway", "1-1regolith-resolute"),
            ("i3-gaps-wm", "1-1regolith"),
            ("regolith-desktop", "1-1regolith-resolute"),
            ("ilia", "1-1regolith-noble"),
            ("trawld", "1-1regolith-resolute"),
            ("regolith-powerd", "1-1regolith-resolute"),
        ]);
        let regolith = "Package: another-package\nVersion: 1\n";
        tree.file(&list_path(REGOLITH, "resolute", "v3.5", "amd64"), regolith);
        assert!(findings(&check(&tree), "APT-015").is_empty());
        lists(&tree, regolith, "Package: regolith-powerd\nVersion: 2\n");
        let report = check(&tree);
        let rows = findings(&report, "APT-015");
        assert_eq!(
            notes(&rows),
            [
                "session-not-offered regolith-desktop 1-1regolith-resolute",
                "session-not-offered regolith-session-sway 1-1regolith-resolute",
                "not-offered trawld 1-1regolith-resolute",
            ]
        );
        for (row, severity) in rows.iter().zip(["warning", "warning", "info"]) {
            assert_eq!(row["severity"], severity);
            assert_eq!(row["evidence"][0]["path"], STATUS);
        }
        let mixed = findings(&report, "PKG-001");
        assert_eq!(mixed.len(), 1, "{mixed:?}");
        assert_eq!(mixed[0]["evidence"][0]["package"], "ilia");
        let obsolete = findings(&report, "PKG-010");
        assert_eq!(obsolete.len(), 1, "{obsolete:?}");
        assert_eq!(obsolete[0]["evidence"][0]["path"], STATUS);
        assert_eq!(obsolete[0]["evidence"][0]["line"], 11);
        assert!(
            obsolete[0]["message"]
                .as_str()
                .unwrap()
                .starts_with("i3-gaps-wm is a package from an old Regolith release")
        );
    }
}

fn tuples(json: &serde_json::Value) -> Vec<(String, String, String, u64)> {
    json["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            (
                f["id"].as_str().unwrap().to_owned(),
                f["severity"].as_str().unwrap().to_owned(),
                f["evidence"][0]["path"].as_str().unwrap_or("").to_owned(),
                f["evidence"][0]["line"].as_u64().unwrap_or(0),
            )
        })
        .collect()
}

#[test]
fn apt_findings_through_linked_directories() {
    let tree = Tree::new("linked");
    tree.file(
        "/usr/lib/os-release",
        "ID=ubuntu\nVERSION_ID=\"24.04\"\nVERSION_CODENAME=noble\n",
    )
    .link("/etc/os-release", "../usr/lib/os-release")
    .file(
        "/srv/apt/regolith.list",
        &format!(
            "deb [signed-by=/usr/share/keyrings/none.gpg] {ARCHIVE}/ubuntu/stable jammy v3.5\n\
                 deb http://ppa.launchpad.net/regolith-linux/release/ubuntu noble main\n"
        ),
    )
    .link(
        "/etc/apt/sources.list.d/regolith.list",
        "/srv/apt/regolith.list",
    )
    .link(
        "/etc/apt/apt.conf.d/99insecure",
        "../../../srv/apt/insecure.conf",
    )
    .file(
        "/srv/apt/insecure.conf",
        "Acquire::https::Verify-Peer \"no\";\n",
    );
    let (code, out) = tree.check();
    assert_eq!(code, 2);
    let json: serde_json::Value = serde_json::from_slice(&out).unwrap();
    let list = "/etc/apt/sources.list.d/regolith.list".to_owned();
    assert_eq!(
        tuples(&json),
        [
            ("APT-001".into(), "error".into(), list.clone(), 1),
            ("APT-002".into(), "error".into(), list.clone(), 2),
            ("APT-003".into(), "error".into(), list.clone(), 1),
            (
                "APT-010".into(),
                "warning".into(),
                "/etc/apt/apt.conf.d/99insecure".into(),
                1
            ),
        ]
    );
    let apt003 = &json["findings"][2];
    assert_eq!(apt003["evidence"][0]["note"], "missing-keyring");
    assert_eq!(
        apt003["evidence"][1]["path"],
        "/usr/share/keyrings/none.gpg"
    );
    assert_eq!(apt003["fixes"].as_array().unwrap().len(), 1);
    assert_eq!(apt003["fixes"][0]["class"], "guided");
}

#[test]
fn link_loops_fail_only_the_checks_that_need_the_file() {
    let tree = Tree::new("loop");
    tree.file("/etc/os-release", "ID=ubuntu\nVERSION_CODENAME=noble\n")
        .link("/var/lib/dpkg/status", "status")
        .file(
            "/etc/apt/sources.list",
            "deb https://regolith-desktop.io/x noble main\n",
        );
    let (code, out) = tree.check();
    assert_eq!(code, 3);
    let json: serde_json::Value = serde_json::from_slice(&out).unwrap();
    let failed: Vec<&str> = json["failures"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        failed,
        [
            "APT-003",
            "APT-005",
            "APT-009",
            "APT-011",
            "APT-015",
            "AUD-001",
            "AUD-002",
            "AUD-003",
            "AUD-004",
            "AUTO-001",
            "AUTO-002",
            "AUTO-003",
            "CAP-001",
            "CAP-002",
            "CAP-003",
            "CAP-004",
            "COMP-001",
            "COMP-002",
            "COMP-003",
            "COMP-005",
            "COMP-006",
            "COMP-007",
            "COMP-008",
            "FLAT-001",
            "FLAT-002",
            "FLAT-003",
            "FLAT-004",
            "GPU-001",
            "GPU-002",
            "GPU-003",
            "GPU-004",
            "INPUT-001",
            "INPUT-010",
            "INPUT-011",
            "INPUT-012",
            "INPUT-013",
            "KBD-005",
            "KBD-006",
            "KBD-007",
            "KBD-008",
            "KBD-009",
            "KBD-010",
            "LNCH-001",
            "LNCH-002",
            "LNCH-003",
            "LNCH-004",
            "LNCH-005",
            "LNCH-010",
            "LNCH-011",
            "LNCH-012",
            "LNCH-013",
            "LOC-001",
            "LOC-002",
            "LOC-003",
            "LOC-004",
            "MEDIA-001",
            "MEDIA-002",
            "MEDIA-003",
            "MEDIA-004",
            "NOTIF-001",
            "NOTIF-003",
            "NOTIF-004",
            "NOTIF-005",
            "PKG-001",
            "PKG-002",
            "PKG-003",
            "PKG-005",
            "PKG-006",
            "PKG-007",
            "PKG-008",
            "PKG-009",
            "PKG-010",
            "PKG-011",
            "PORT-001",
            "PORT-003",
            "PORT-004",
            "PORT-005",
            "SES-001",
            "SES-002",
            "SES-003",
            "SES-004",
            "SES-006",
            "SES-008",
            "SES-009",
            "SES-010",
            "SES-013",
            "SES-014",
            "SES-015",
            "SES-016",
            "SES-017",
            "SES-018",
            "SES-019",
            "SES-020",
            "SES-021",
            "SES-022",
            "SES-023",
            "SES-024",
            "START-001",
            "START-002",
            "START-003",
            "START-004",
            "START-005",
            "START-006"
        ]
    );
    let checks = json["checks"].as_array().unwrap();
    assert_eq!(checks.len(), 287);
    for id in ["CAP-005", "CAP-006", "CAP-007", "CAP-008"] {
        assert!(checks.iter().any(|check| check == id), "{id}");
    }
    assert_eq!(json["findings"][0]["id"], "APT-002");
}

#[test]
fn output_does_not_depend_on_creation_order() {
    let files = [
        (
            "/etc/os-release",
            "ID=ubuntu\nVERSION_CODENAME=resolute\n".to_owned(),
        ),
        (
            "/etc/apt/sources.list.d/a.list",
            format!("deb {ARCHIVE}/ubuntu/stable resolute v3.4\n"),
        ),
        (
            "/etc/apt/sources.list.d/b.sources",
            format!(
                "Types: deb\nURIs: {ARCHIVE}/ubuntu/testing\nSuites: resolute\nComponents: main v3.5\n"
            ),
        ),
        (
            "/etc/apt/sources.list.d/c.list",
            format!("deb [trusted=yes] {ARCHIVE}/ubuntu/stable resolute main\n"),
        ),
    ];
    let forward = Tree::new("forward");
    for (path, text) in &files {
        forward.file(path, text);
    }
    let backward = Tree::new("backward");
    for (path, text) in files.iter().rev() {
        backward.file(path, text);
    }
    let (code, a) = forward.check();
    let (_, b) = backward.check();
    assert_eq!(code, 2);
    assert_eq!(a, b);
}

#[test]
fn package_findings_point_at_status_lines_and_files() {
    let tree = Tree::new("packages");
    tree.file("/etc/os-release", "ID=ubuntu\nVERSION_CODENAME=resolute\n")
        .file(
            "/var/lib/dpkg/status",
            "Package: dpkg\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.23.7\n\n\
             Package: regolith-wm-config\nStatus: hold ok installed\nArchitecture: amd64\nVersion: 4.11.11-1regolith-noble\n\n\
             Package: i3-gaps-wm\nStatus: install ok installed\nArchitecture: amd64\nVersion: 4.21-1\n",
        )
        .file(
            "/var/lib/dpkg/info/regolith-wm-config.md5sums",
            "d41d8cd98f00b204e9800998ecf8427e  usr/share/regolith/i3/config.d/10_bindings\n",
        )
        .file(
            "/var/lib/dpkg/info/regolith-wm-config.list",
            "/usr/share/regolith/i3/config.d\n/usr/share/regolith/i3/config.d/10_bindings\n",
        )
        .link("/etc/alternatives/x-terminal-emulator", "/usr/bin/gone");
    let (code, out) = tree.check();
    assert_eq!(code, 2);
    let json: serde_json::Value = serde_json::from_slice(&out).unwrap();
    let status = "/var/lib/dpkg/status".to_owned();
    assert_eq!(
        tuples(&json),
        [
            ("APT-009".into(), "warning".into(), status.clone(), 6),
            ("PKG-001".into(), "warning".into(), status.clone(), 6),
            ("PKG-003".into(), "warning".into(), status.clone(), 6),
            (
                "PKG-007".into(),
                "warning".into(),
                "/usr/share/regolith/i3/config.d/10_bindings".into(),
                0
            ),
            ("PKG-008".into(), "warning".into(), status.clone(), 6),
            ("PKG-010".into(), "warning".into(), status, 11),
            (
                "PKG-011".into(),
                "error".into(),
                "/etc/alternatives/x-terminal-emulator".into(),
                0
            ),
        ]
    );
    assert_eq!(json["findings"][1]["evidence"][0]["note"], "noble");
    assert_eq!(json["findings"][3]["evidence"][0]["note"], "missing");
    assert_eq!(
        json["findings"][4]["evidence"][0]["note"],
        "4.11.11-1regolith-noble"
    );
}

#[test]
fn explain_rejects_unknown_ids_and_defers_topics() {
    assert_eq!(doctor(&["explain", "ENV-099"]).status.code(), Some(3));
    assert_eq!(doctor(&["explain", "bar font"]).status.code(), Some(4));
}

#[test]
fn usage_errors_exit_three_and_help_exits_zero() {
    assert_eq!(doctor(&["frobnicate"]).status.code(), Some(3));
    assert_eq!(doctor(&["check", "--id", "nope"]).status.code(), Some(3));
    assert_eq!(
        doctor(&["--root", "/nonexistent-root", "check"])
            .status
            .code(),
        Some(3)
    );
    assert_eq!(doctor(&["--help"]).status.code(), Some(0));
    assert_eq!(doctor(&["--version"]).status.code(), Some(0));
}

#[test]
fn upgrade_check_statuses_and_document() {
    // noble with no Prompt setting: the upgrader offers resolute.
    let root = fixture("ubuntu-noble");
    let root = root.to_str().unwrap();
    let run = |args: &[&str]| {
        let mut all = vec!["--root", root];
        all.extend_from_slice(args);
        doctor(&all)
    };
    let out = run(&["--json", "upgrade-check", "--to", "resolute"]);
    assert_eq!(out.status.code(), Some(0));
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["schema_version"], 1);
    assert_eq!(json["from"]["codename"], "noble");
    assert_eq!(json["from"]["prompt"], "normal");
    assert_eq!(json["to"]["version"], "26.04");
    assert_eq!(json["upgrader"]["offers"], "resolute");
    assert_eq!(json["lists"], serde_json::Value::Null);
    assert_eq!(json["findings"], serde_json::json!([]));
    // Not offered at all: an error that names what a normal Prompt offers.
    let out = run(&["--json", "upgrade-check", "--to", "stonking"]);
    assert_eq!(out.status.code(), Some(2));
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["findings"][0]["kind"], "release-path");
    assert_eq!(
        json["findings"][0]["offered"],
        serde_json::json!({ "normal": "resolute", "devel": null })
    );
    let text = String::from_utf8(run(&["upgrade-check", "--to", "stonking"]).stdout).unwrap();
    assert!(text.starts_with("error release-path []: "), "{text}");
    assert_eq!(text.lines().count(), 2, "{text}");
    for (args, status) in [
        (&["upgrade-check", "--to", "noble"][..], 3),
        (&["upgrade-check", "--to", "bionic"], 3),
        (&["upgrade-check"], 3),
        (
            &[
                "upgrade-check",
                "--to",
                "resolute",
                "--lists",
                "/nonexistent",
            ],
            3,
        ),
        (
            &[
                "--snapshot",
                "/nonexistent",
                "upgrade-check",
                "--to",
                "resolute",
            ],
            3,
        ),
        (
            &["--user", "someone", "upgrade-check", "--to", "resolute"],
            4,
        ),
        // --user comes before the input failures, a missing --to included,
        // and --snapshot before --user.
        (&["--user", "someone", "upgrade-check"], 4),
        (&["--user", "someone", "upgrade-check", "--to", "bionic"], 4),
        (
            &[
                "--snapshot",
                "/nonexistent",
                "--user",
                "someone",
                "upgrade-check",
            ],
            3,
        ),
    ] {
        assert_eq!(run(args).status.code(), Some(status), "{args:?}");
    }
    for other in ["debian-trixie-arm64", "linuxmint", "empty"] {
        let tree = fixture(other);
        let out = doctor(&[
            "--root",
            tree.to_str().unwrap(),
            "upgrade-check",
            "--to",
            "resolute",
        ]);
        assert_eq!(out.status.code(), Some(3), "{other}");
    }
}

#[test]
fn upgrade_check_reads_the_kanshi_configuration_of_the_home() {
    // noble's kanshi 1.5.1 accepts a profile naming an output twice;
    // resolute's 1.9.0 refuses it.
    let tree = doctor_core::testutil::TempTree::new();
    let kanshi = "/srv/user/.config/regolith3/kanshi";
    let package = |name: &str, version: &str| {
        format!(
            "Package: {name}\nStatus: install ok installed\nArchitecture: amd64\nVersion: {version}\n\n"
        )
    };
    tree.file(
        "/etc/os-release",
        "ID=ubuntu\nVERSION_ID=\"24.04\"\nVERSION_CODENAME=noble\n",
    )
    .file(
        "/var/lib/dpkg/status",
        [package("dpkg", "1.23.7"), package("kanshi", "1.5.1-1")].concat(),
    )
    .file(
        "/usr/share/wayland-sessions/regolith-wayland.desktop",
        "[Desktop Entry]\nName=Regolith on Wayland\n",
    )
    .file(
        &format!("{kanshi}/config"),
        "profile p {\n output eDP-1 enable\n output eDP-1 disable\n}\n",
    );
    let lists = doctor_core::testutil::TempTree::new();
    lists.file(
        "/resolute_universe_Packages",
        "Package: kanshi\nVersion: 1.9.0-1\nArchitecture: amd64\n\n",
    );
    let root = tree.root().to_str().unwrap();
    let pool = lists.root().to_str().unwrap();
    let forecast = |home: &[&str]| {
        let mut args = vec!["--root", root];
        args.extend(home);
        args.extend([
            "--json",
            "upgrade-check",
            "--to",
            "resolute",
            "--lists",
            pool,
        ]);
        let out = doctor(&args);
        let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        (out.status.code(), json)
    };
    let (code, json) = forecast(&["--home", "/srv/user"]);
    assert_eq!(code, Some(2), "{json}");
    assert_eq!(json["findings"][0]["kind"], "kanshi-refuses");
    assert_eq!(json["findings"][0]["installed"], "1.5.1-1");
    assert_eq!(json["findings"][0]["candidate"], "1.9.0-1");
    assert_eq!(
        json["findings"][0]["message"],
        format!("kanshi 1.9.0 refuses {kanshi}/config: profile 'p' names the output 'eDP-1' twice")
    );
    // Another root without --home has no home: nothing about kanshi.
    let (code, json) = forecast(&[]);
    assert_eq!(code, Some(0), "{json}");
    assert_eq!(json["findings"], serde_json::json!([]));
}

#[test]
fn findings_name_only_the_installed_sessions() {
    // An unsupported distribution with only the sway session installed.
    let tree = doctor_core::testutil::TempTree::new();
    tree.file(
        "/etc/os-release",
        std::fs::read(fixture("arch").join("etc/os-release")).unwrap(),
    )
    .file(
        "/usr/share/wayland-sessions/regolith-wayland.desktop",
        "[Desktop Entry]\nName=Regolith on Wayland\n",
    );
    let root = tree.root().to_str().unwrap();
    let json = |session: &str| {
        let out = doctor(&["--root", root, "--json", "check", "--session", session]);
        let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        (out.status.code().unwrap(), json)
    };
    let (code, both) = json("both");
    assert_eq!(code, 2);
    assert_eq!(both["findings"][0]["id"], "ENV-001");
    assert_eq!(both["findings"][0]["sessions"], serde_json::json!(["sway"]));
    let (code, sway) = json("sway");
    assert_eq!(code, 2);
    assert_eq!(sway["findings"], both["findings"]);
    // The i3 session is not installed, so nothing is about it.
    let (code, i3) = json("i3");
    assert_eq!(code, 0);
    assert_eq!(i3["findings"], serde_json::json!([]));
    let text =
        String::from_utf8(doctor(&["--root", root, "check", "--session", "i3"]).stdout).unwrap();
    assert!(text.contains("0 errors, 0 warnings, 0 info"), "{text}");
}

#[test]
fn bar_reports_script_dependencies_and_an_unguarded_daemon() {
    use std::os::unix::fs::PermissionsExt;

    let tree = doctor_core::testutil::TempTree::new();
    let path = "/etc/regolith/i3status-rust/config.toml";
    let script = "/opt/volume";
    tree.file("/etc/os-release", "ID=ubuntu\nVERSION_ID=26.04\n")
        .file(
            "/usr/share/wayland-sessions/regolith-wayland.desktop",
            "[Desktop Entry]\nName=Regolith on Wayland\n",
        )
        .file(
            path,
            concat!(
                "[[block]]\nblock = 'rofication'\n",
                "[[block]]\nblock = 'custom'\ncommand = '/opt/volume'\n"
            ),
        )
        .file(
            script,
            "#!/bin/sh\nmissing-mixer\ncommand -v optional && optional\n",
        );
    std::fs::set_permissions(tree.path(script), std::fs::Permissions::from_mode(0o755)).unwrap();

    let out = doctor(&[
        "--root",
        tree.root().to_str().unwrap(),
        "--json",
        "check",
        "--area",
        "bar",
    ]);
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(2), "{json}");
    let findings: Vec<_> = json["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|finding| finding["id"] == "BAR-002")
        .collect();
    assert_eq!(findings.len(), 2, "{json}");

    let daemon = findings
        .iter()
        .find(|finding| finding["severity"] == "error")
        .unwrap();
    assert_eq!(daemon["sessions"], serde_json::json!(["sway"]));
    assert_eq!(
        daemon["message"],
        "The bar block rofication needs rofication-daemon, which is not installed: the bar shows \"Failed to connect to socket\" in its place"
    );
    assert_eq!(daemon["evidence"][0]["path"], path);
    assert_eq!(
        daemon["evidence"][0]["note"],
        "the block rofication (number 1)"
    );

    let dependency = findings
        .iter()
        .find(|finding| finding["severity"] == "warning")
        .unwrap();
    assert_eq!(dependency["sessions"], serde_json::json!(["sway"]));
    assert_eq!(
        dependency["message"],
        "The script /opt/volume of the bar block custom runs missing-mixer, which is not installed"
    );
    assert_eq!(dependency["evidence"][0]["path"], path);
    assert_eq!(
        dependency["evidence"][0]["note"],
        "the command of the block custom (number 2)"
    );
    assert_eq!(dependency["evidence"][1]["path"], script);
    assert_eq!(dependency["evidence"][1]["line"], 2);
    assert_eq!(dependency["evidence"][1]["note"], "runs missing-mixer");
}

const DNF_IDS: [&str; 6] = [
    "DNF-001", "DNF-002", "DNF-003", "DNF-004", "DNF-005", "DNF-006",
];

#[test]
fn dnf_checks_can_be_selected_and_explained() {
    let root = fixture("ubuntu-noble");
    let root = root.to_str().unwrap();
    let out = doctor(&["--json", "check", "--root", root, "--area", "dNf"]);
    assert_eq!(out.status.code(), Some(0));
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["checks"], serde_json::json!(DNF_IDS));
    for id in DNF_IDS {
        let out = doctor(&["explain", &id.to_lowercase()]);
        assert_eq!(out.status.code(), Some(0), "{id}");
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(text.starts_with(&format!("# {id}: ")), "{id}");
        assert!(text.contains("| Area | DNF |"), "{id}");
        assert!(text.contains("| Status | implemented |"), "{id}");
        assert!(!text.contains("does not run this check yet"), "{id}");
        let out = doctor(&["--json", "explain", id]);
        let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(json["implemented"], true, "{id}");
    }
}

#[test]
fn a_broken_repo_file_is_reported_and_does_not_stop_other_checks() {
    let tree = Tree::new("dnf-broken");
    tree.file("/etc/os-release", "ID=fedora\nVERSION_ID=44\n")
        .file("/proc/sys/kernel/arch", "x86_64\n")
        .file("/etc/yum.repos.d/broken.repo", "stray line\n[x]\ny=1\n");
    let (code, out) = tree.check();
    assert_eq!(code, 2);
    let json: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(
        tuples(&json),
        [(
            "DNF-005".into(),
            "error".into(),
            "/etc/yum.repos.d/broken.repo".into(),
            1
        )]
    );
    assert!(json.get("failures").is_none());
}

#[test]
fn checks_that_cannot_read_their_files_are_listed_as_failed() {
    use std::os::unix::fs::PermissionsExt;
    let tree = doctor_core::testutil::TempTree::new();
    tree.file("/etc/os-release", "ID=ubuntu\nVERSION_CODENAME=resolute\n")
        .file(
            "/etc/apt/sources.list",
            "deb http://archive.ubuntu.com/ubuntu resolute main\n",
        )
        .file(
            "/var/lib/dpkg/status",
            "Package: a\nStatus: install ok installed\nVersion: 1\n\n",
        );
    let sources = tree.path("/etc/apt/sources.list");
    std::fs::set_permissions(&sources, std::fs::Permissions::from_mode(0o000)).unwrap();
    let out = doctor(&["--root", tree.root().to_str().unwrap(), "check"]);
    std::fs::set_permissions(&sources, std::fs::Permissions::from_mode(0o644)).unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    // Root reads the file anyway.
    if text.contains("failed to run") {
        assert!(
            text.contains(
                "APT-001 failed to run: cannot read `/etc/apt/sources.list`: Permission denied (os error 13)\n"
            ),
            "{text}"
        );
        let summary = text.lines().last().unwrap();
        assert!(summary.ends_with(" failed"), "{summary}");
        assert!(summary.contains("checks run: "), "{summary}");
    }
}

#[test]
fn a_finding_without_a_note_or_a_line_prints_only_its_place() {
    let root = fixture("empty");
    let out = doctor(&["--root", root.to_str().unwrap(), "check"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.starts_with(
            "ENV-001 info [i3, sway]: no os-release file; cannot tell which distribution this is\n  at /etc/os-release\n  fix (report-only): "
        ),
        "{text}"
    );
}

#[test]
fn output_that_cannot_be_written_is_an_error() {
    let full = std::fs::OpenOptions::new()
        .write(true)
        .open("/dev/full")
        .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_regolith-doctor"))
        .args(["--json", "explain", "ENV-001"])
        .stdout(full)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3));
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "regolith-doctor: cannot write JSON: No space left on device (os error 28)\n"
    );
}

#[test]
fn upgrade_check_names_a_root_that_is_no_folder_and_judges_packages_with_lists() {
    let out = doctor(&[
        "--root",
        "/nonexistent",
        "upgrade-check",
        "--to",
        "resolute",
    ]);
    assert_eq!(out.status.code(), Some(3));
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "regolith-doctor: root `/nonexistent` is not a directory\n"
    );
    let root = fixture("ubuntu-noble");
    let lists = doctor_core::testutil::TempTree::new();
    lists.file(
        "/lists/archive.ubuntu.com_ubuntu_dists_resolute_main_binary-amd64_Packages",
        "Package: zsh\nVersion: 5.9-6\nArchitecture: amd64\n\n",
    );
    let out = doctor(&[
        "--root",
        root.to_str().unwrap(),
        "upgrade-check",
        "--to",
        "resolute",
        "--lists",
        lists.path("/lists").to_str().unwrap(),
    ]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.lines()
            .last()
            .unwrap()
            .starts_with("noble -> resolute: "),
        "{text} {out:?}"
    );
    assert!(!text.contains("packages not judged"), "{text}");
}

#[test]
fn a_snapshot_of_the_running_system_without_a_session_says_so() {
    let dir = doctor_core::testutil::TempTree::new();
    let target = dir.path("/snap");
    let out = Command::new(env!("CARGO_BIN_EXE_regolith-doctor"))
        .args(["snapshot", "save", target.to_str().unwrap()])
        .env_remove("SWAYSOCK")
        .env_remove("I3SOCK")
        .env_remove("DISPLAY")
        .env_remove("DBUS_SESSION_BUS_ADDRESS")
        .env("XDG_RUNTIME_DIR", "/nonexistent")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        format!(
            "recorded {}/snapshot.json (no window manager session found)\n",
            target.display()
        )
    );
}

#[test]
fn a_snapshot_names_the_session_that_answered() {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixListener;
    // A window manager that answers every request: i3's version, empty
    // lists for the rest.
    let dir = doctor_core::testutil::TempTree::new();
    let socket = dir.path("/i3.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            std::thread::spawn(move || {
                loop {
                    let mut header = [0u8; 14];
                    if stream.read_exact(&mut header).is_err() {
                        return;
                    }
                    let length = u32::from_ne_bytes(header[6..10].try_into().unwrap()) as usize;
                    let kind = u32::from_ne_bytes(header[10..14].try_into().unwrap());
                    let mut payload = vec![0u8; length];
                    stream.read_exact(&mut payload).unwrap();
                    let reply: &[u8] = if kind == 7 {
                        br#"{"major":4,"minor":25}"#
                    } else {
                        b"[]"
                    };
                    let mut frame = b"i3-ipc".to_vec();
                    frame.extend_from_slice(&(reply.len() as u32).to_ne_bytes());
                    frame.extend_from_slice(&kind.to_ne_bytes());
                    frame.extend_from_slice(reply);
                    if stream.write_all(&frame).is_err() {
                        return;
                    }
                }
            });
        }
    });
    let target = dir.path("/snap");
    let out = Command::new(env!("CARGO_BIN_EXE_regolith-doctor"))
        .args(["snapshot", "save", target.to_str().unwrap()])
        .env_remove("SWAYSOCK")
        .env("I3SOCK", &socket)
        .env_remove("DISPLAY")
        .env_remove("DBUS_SESSION_BUS_ADDRESS")
        .env("XDG_RUNTIME_DIR", "/nonexistent")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        format!(
            "recorded the i3 session in {}/snapshot.json\n",
            target.display()
        )
    );
}
