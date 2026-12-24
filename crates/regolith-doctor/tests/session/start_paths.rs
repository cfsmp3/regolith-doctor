use super::*;

const IDS: [&str; 4] = ["START-001", "START-002", "START-003", "START-005"];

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
        ("i3", &["START-001", "START-002", "START-005"]),
        ("sway", &["START-001", "START-002", "START-003"]),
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
    assert_eq!(findings.len(), 1, "{report}");
    assert_eq!(findings[0]["id"], "START-002");
    assert_eq!(findings[0]["evidence"][0]["path"], startx);
    assert_eq!(findings[0]["evidence"][0]["line"], 1);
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
