use super::*;

const IDS: [&str; 6] = [
    "START-001",
    "START-002",
    "START-003",
    "START-004",
    "START-005",
    "START-006",
];

fn install_start_paths(tree: &Tree) {
    let mut status = tree.read("/var/lib/dpkg/status").unwrap();
    for package in ["xrdp", "xinit", "tigervnc-standalone-server"] {
        status.push_str(&format!(
            "Package: {package}\nStatus: install ok installed\nVersion: 1\nArchitecture: all\n\n"
        ));
    }
    tree.file("/var/lib/dpkg/status", &status)
        .dir("/etc/X11/Xsession.d");
}

#[test]
fn start_checks_can_be_selected_and_explained() {
    let tree = Tree::new("start-selection");
    for (session, ids) in [
        ("both", IDS.as_slice()),
        (
            "i3",
            &[
                "START-001",
                "START-002",
                "START-004",
                "START-005",
                "START-006",
            ],
        ),
        (
            "sway",
            &[
                "START-001",
                "START-002",
                "START-003",
                "START-004",
                "START-006",
            ],
        ),
    ] {
        let (code, report) = tree.json(&["check", "--area", "start", "--session", session]);
        assert_eq!(code, 0, "{report}");
        assert_eq!(report["checks"], serde_json::json!(ids));
        assert_eq!(report["findings"], serde_json::json!([]));
    }
    for id in IDS {
        let (code, report) = tree.json(&["check", "--id", id]);
        assert_eq!(code, 0, "{report}");
        assert_eq!(report["checks"], serde_json::json!([id]));
        let (code, page) = tree.json(&["explain", id]);
        assert_eq!(code, 0, "{page}");
        assert_eq!(page["id"], id);
        assert_eq!(page["implemented"], true);
        let expected = match id {
            "START-004" => Some(include_str!("../../../../docs/checks/START-004.md")),
            "START-006" => Some(include_str!("../../../../docs/checks/START-006.md")),
            _ => None,
        };
        if let Some(expected) = expected {
            assert_eq!(page["text"], expected);
        }
        let title = page["title"].as_str().unwrap();
        let text = tree.doctor(&["explain", id]);
        assert!(text.status.success());
        assert!(
            String::from_utf8(text.stdout)
                .unwrap()
                .starts_with(&format!("# {id}: {title}\n"))
        );
    }
}

#[test]
fn start_paths_report_the_lines_that_xrdp_vnc_and_startx_reach() {
    let tree = Tree::new("start-findings");
    install_start_paths(&tree);
    let xrdp = "/etc/xrdp/startwm.sh";
    let vnc = "/home/user/.config/tigervnc/xstartup";
    let startx = "/home/user/.xinitrc";
    tree.file(xrdp, "# xrdp\nexec /bin/sh /etc/X11/Xsession\n")
        .program("/usr/bin/gnome-session")
        .link(
            "/etc/alternatives/x-session-manager",
            "/usr/bin/gnome-session",
        )
        .file(vnc, "exec i3\nexec regolith-session-wayland-launch\n")
        .file(startx, "# Local X session\nexec regolith-session\n");
    let (code, report) = tree.json(&["check", "--area", "start"]);
    assert_eq!(code, 2, "{report}");
    let findings = report["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 3, "{report}");
    for (id, severity, sessions, path) in [
        ("START-001", "error", &["i3", "sway"][..], startx),
        ("START-003", "error", &["sway"][..], vnc),
        ("START-005", "warning", &["i3"][..], xrdp),
    ] {
        let finding = findings.iter().find(|f| f["id"] == id).unwrap();
        assert_eq!(finding["severity"], severity);
        assert_eq!(finding["sessions"], serde_json::json!(sessions));
        assert_eq!(finding["evidence"][0]["path"], path);
        assert_eq!(finding["evidence"][0]["line"], 2);
    }

    tree.file(
        "/home/user/.xsession",
        "exec /usr/bin/regolith-session-x11-launch\n",
    )
    .file(vnc, "exec /usr/bin/regolith-session-x11-launch\n")
    .file(startx, "exec gnome-session --session=regolith-x11\n");
    let (_, report) = tree.json(&["check", "--area", "start", "--session", "i3"]);
    let findings = report["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 2, "{report}");
    assert_eq!(findings[0]["id"], "START-002");
    assert_eq!(findings[0]["evidence"][0]["path"], startx);
    assert_eq!(findings[0]["evidence"][0]["line"], 1);
    assert_eq!(findings[1]["id"], "START-006");
    assert_eq!(findings[1]["severity"], "error");
    assert_eq!(findings[1]["sessions"], serde_json::json!(["i3"]));
    let evidence = findings[1]["evidence"].as_array().unwrap();
    assert_eq!(evidence.len(), 3);
    for (item, (path, line)) in evidence.iter().zip([
        (startx, Some(1)),
        ("/etc/os-release", Some(2)),
        ("/usr/bin/gnome-session", None),
    ]) {
        assert_eq!(item["path"], path);
        assert_eq!(item["line"].as_u64(), line);
    }
    let (_, report) = tree.json(&["check", "--area", "start", "--session", "sway"]);
    assert_eq!(report["findings"], serde_json::json!([]));
}

#[test]
fn a_working_builtin_launcher_is_left_alone() {
    let tree = Tree::builtin("start-builtin", "3.1.0-1regolith");
    install_start_paths(&tree);
    tree.file("/etc/xrdp/startwm.sh", "exec /etc/X11/Xsession\n")
        .file("/home/user/.xsession", "exec regolith-session-init\n")
        .file(
            "/home/user/.xinitrc",
            "exec regolith-session regolith-x11\n",
        );
    let (code, report) = tree.json(&["check", "--area", "start"]);
    assert_eq!(code, 0, "{report}");
    assert_eq!(report["checks"], serde_json::json!(IDS));
    assert_eq!(report["findings"], serde_json::json!([]));
}

#[test]
fn alternate_root_needs_an_explicit_home_for_user_start_files() {
    let tree = Tree::new("start-home");
    install_start_paths(&tree);
    let script = "/home/user/.xinitrc";
    tree.file(script, "exec regolith-session\n");
    let out = Command::new(env!("CARGO_BIN_EXE_regolith-doctor"))
        .args(["--json", "check", "--id", "START-001", "--root"])
        .arg(&tree.0)
        .env("HOME", HOME)
        .output()
        .unwrap();
    assert!(out.status.success());
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["findings"], serde_json::json!([]));
    let (_, report) = tree.json(&["check", "--id", "START-001"]);
    assert_eq!(report["findings"][0]["evidence"][0]["path"], script);
}

const LOGIN_PROFILE: &str = "/home/user/.profile";
const X_START_FILE: &str = "/home/user/.xinitrc";
const X11_LAUNCH: &str = "/usr/bin/regolith-session-x11-launch";
const WAYLAND_LAUNCH: &str = "/usr/bin/regolith-session-wayland-launch";
const GNOME: &str = "/usr/bin/gnome-session";
const FALLBACK: &str = "/usr/libexec/gnome-session-binary";

#[test]
fn console_checks_leave_a_stock_session_tree_quiet() {
    let tree = Tree::new("console-default-login");
    let check = || {
        let (status, report) = tree.json(&["check", "--id", "START-004", "--id", "START-006"]);
        assert_eq!(status, 0, "{report}");
        assert_eq!(
            report["checks"],
            serde_json::json!(["START-004", "START-006"])
        );
        assert_eq!(report["findings"], serde_json::json!([]));
    };
    check();
    std::fs::remove_dir(tree.host(HOME)).unwrap();
    check();
}

#[test]
fn console_only_starts_name_the_program_and_its_session() {
    let tree = Tree::new("console-descriptions");
    install_start_paths(&tree);
    tree.file("/home/user/.config/sway/config", "# user's sway config\n")
        .file("/home/user/.config/i3/config", "# user's i3 config\n")
        .file(X_START_FILE, &format!("exec {X11_LAUNCH}\n"))
        .file(WAYLAND_LAUNCH, "export XDG_SESSION_TYPE=wayland\n")
        .file(X11_LAUNCH, "export XDG_SESSION_TYPE=x11\n");

    for (command, session, detail) in [
        ("exec sway", "sway", "/home/user/.config/sway/config"),
        ("exec i3", "i3", "/home/user/.config/i3/config"),
        (
            "exec regolith-session-trixie-wayland",
            "sway",
            WAYLAND_LAUNCH,
        ),
        ("exec i3-gnome-flashback", "i3", X11_LAUNCH),
        (
            "exec regolith-session-wayland-launch",
            "sway",
            "supported Wayland launcher",
        ),
        (
            "exec regolith-session-x11-launch",
            "i3",
            "starts an X server",
        ),
        ("exec startx", "i3", X_START_FILE),
        ("exec startx /usr/bin/i3 -- :4", "i3", "client /usr/bin/i3"),
        ("exec xinit /usr/bin/i3 -- :2", "i3", "client /usr/bin/i3"),
    ] {
        tree.file(
            LOGIN_PROFILE,
            &format!("if [ -t 0 ]; then\n  {command}\nfi\n"),
        );
        let (code, report) = tree.json(&["check", "--id", "START-004"]);
        assert_eq!(code, 0, "{report}");
        let findings = report["findings"].as_array().unwrap();
        assert_eq!(findings.len(), 1, "{command}: {report}");
        let finding = &findings[0];
        assert_eq!(finding["severity"], "info");
        assert_eq!(finding["sessions"], serde_json::json!([session]));
        let message = finding["message"].as_str().unwrap();
        assert!(message.contains(detail), "{message}");
        if command.contains("trixie") || command.contains("flashback") {
            assert!(message.contains("its replacement is"), "{message}");
        }
        let evidence = finding["evidence"].as_array().unwrap();
        assert_eq!(evidence.len(), if command == "exec startx" { 3 } else { 2 });
        for (evidence, line) in evidence.iter().zip([2, 1]) {
            assert_eq!(evidence["path"], LOGIN_PROFILE);
            assert_eq!(evidence["line"], line);
        }
        if command == "exec startx" {
            assert_eq!(evidence[2]["path"], X_START_FILE);
            assert_eq!(evidence[2]["line"], 1);
        }
    }
}

#[test]
fn the_console_leader_and_launcher_decide_whether_the_session_starts() {
    let tree = Tree::new("console-leader");
    install_start_paths(&tree);
    tree.file(
        LOGIN_PROFILE,
        "[ -t 0 ] && exec regolith-session-wayland-launch\n",
    )
    .file(X_START_FILE, "exec regolith-session-x11-launch\n");
    let check = |expected: &[&str]| {
        let (code, report) = tree.json(&["check", "--id", "START-006"]);
        assert_eq!(code, if expected.is_empty() { 0 } else { 2 }, "{report}");
        let findings = report["findings"].as_array().unwrap();
        assert_eq!(findings.len(), expected.len(), "{report}");
        for (finding, session) in findings.iter().zip(expected) {
            assert_eq!(finding["severity"], "error");
            assert_eq!(finding["sessions"], serde_json::json!([session]));
        }
        report
    };

    tree.bytes(GNOME, b"\x7fELF\0");
    check(&["sway", "i3"]);
    tree.file(FALLBACK, "Falling back to non-systemd startup procedure");
    check(&[]);
    tree.file(GNOME, "Launched from the TTY. Launching a Wayland session");
    let report = check(&["i3"]);
    assert!(
        report["findings"][0]["message"]
            .as_str()
            .unwrap()
            .contains("without i3")
    );
    let condition = "/home/user/.config/systemd/user/regolith-x11.service.d/55-console.conf";
    assert_eq!(
        report["findings"][0]["evidence"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()["path"],
        GNOME
    );
    tree.file(
        condition,
        "[Unit]\nConditionEnvironment=XDG_SESSION_TYPE=x11\n",
    );
    let report = check(&["i3"]);
    let evidence = report["findings"][0]["evidence"]
        .as_array()
        .unwrap()
        .last()
        .unwrap();
    assert_eq!(evidence["path"], condition);
    assert_eq!(evidence["line"], 2);

    tree.file(X11_LAUNCH, "export XDG_SESSION_TYPE=x11\n");
    check(&[]);
    tree.remove(FALLBACK).bytes(GNOME, b"\x7fELF\0");
    tree.file(WAYLAND_LAUNCH, "export XDG_SESSION_TYPE=wayland\n");
    check(&[]);
    tree.file(WAYLAND_LAUNCH, "#!/bin/sh\n");
    for codename in ["jammy", "bookworm"] {
        tree.file("/etc/os-release", &format!("VERSION_CODENAME={codename}\n"));
        check(&[]);
    }
    tree.file("/etc/os-release", "VERSION_CODENAME=resolute\n")
        .file(
            LOGIN_PROFILE,
            "export XDG_SESSION_TYPE=wayland\n[ -t 0 ] && exec regolith-session-wayland-launch\n",
        );
    check(&[]);

    tree.file(
        LOGIN_PROFILE,
        "[ -t 0 ] && exec gnome-session --session=regolith-wayland\n",
    );
    check(&["sway"]);
    tree.file(
        LOGIN_PROFILE,
        "[ -t 0 ] && exec gnome-session --builtin --session=regolith-wayland\n",
    );
    check(&[]);
    tree.file(
        LOGIN_PROFILE,
        "[ -t 0 ] && exec gnome-session --session=regolith-x11\n",
    );
    check(&[]);
    tree.file(
        LOGIN_PROFILE,
        "[ -t 0 ] && exec xinit /usr/bin/gnome-session --session=regolith-x11 -- :2\n",
    );
    check(&["i3"]);
}

#[test]
fn debian_vnc_follows_xsession_for_a_missing_session_program() {
    let tree = Tree::new("vnc-xsession-fallback");
    install_start_paths(&tree);
    let config = "/home/user/.config/tigervnc/config";
    let xsession = "/home/user/.xsession";
    tree.file(config, "session=local-desktop\n");
    for (start, source, severity, code) in [
        (None, "/etc/X11/Xsession", "error", 2),
        (Some("exec sway\n"), xsession, "error", 2),
        (
            Some("exec /usr/bin/regolith-session-x11-launch\n"),
            xsession,
            "info",
            0,
        ),
    ] {
        if let Some(start) = start {
            tree.file(xsession, start);
        }
        let (status, report) = tree.json(&["check", "--id", "START-003"]);
        assert_eq!(status, code, "{report}");
        let findings = report["findings"].as_array().unwrap();
        assert_eq!(findings.len(), 1);
        let finding = &findings[0];
        assert_eq!(finding["sessions"], serde_json::json!(["sway"]));
        assert_eq!(finding["severity"], severity);
        assert_eq!(finding["evidence"][0]["path"], config);
        assert_eq!(finding["evidence"][0]["line"], 1);
        assert_eq!(finding["evidence"][1]["path"], source);
        if source == xsession {
            assert_eq!(finding["evidence"][1]["line"], 1);
        }
        assert!(finding["message"].as_str().unwrap().contains(source));
    }
    tree.file(config, "session=local desktop\n");
    let (status, report) = tree.json(&["check", "--id", "START-003"]);
    assert_eq!(status, 0);
    assert_eq!(report["findings"], serde_json::json!([]));
}
