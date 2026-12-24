use serde_json::json;

use super::Tree;

const BINARY: &str = "/usr/libexec/gnome-session-binary";
const BADGE: &str = "/home/user/.config/autostart/badge.desktop";
const SWAY: &str = "/home/user/.config/regolith3/sway/config";
const ENTRY: &str = "[Desktop Entry]\nType=Application\nName=Badge\nExec=badge-pulse\n";
const ORIGINAL: &str =
    "# Badge configuration\nexec_always --no-startup-id badge-pulse\nbindsym Mod4+t exec xterm\n";

#[test]
fn classic_session_reports_the_condition_of_the_winning_user_entry() {
    let tree = Tree::new("autostart-condition");
    let shipped = "/etc/xdg/autostart/badge.desktop";
    tree.file(BINARY, "AutostartCondition")
        .file(shipped, ENTRY)
        .file(
            BADGE,
            &format!("{ENTRY}AutostartCondition=GNOME3 if-session regolith-x11\n"),
        );
    let (_, report) = tree.json(&["check", "--area", "auto"]);
    assert_eq!(
        report["checks"],
        json!(["AUTO-001", "AUTO-002", "AUTO-003"])
    );
    let findings = report["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1, "{report}");
    let finding = &findings[0];
    assert_eq!(finding["id"], "AUTO-001");
    assert_eq!(finding["sessions"], json!(["sway"]));
    assert_eq!(finding["evidence"][0]["path"], BADGE);
    assert_eq!(finding["evidence"][0]["line"], 5);

    let (_, session) = tree.json(&["session"]);
    for (name, started) in [("i3", true), ("sway", false)] {
        let entries = session["sessions"][name]["autostart"].as_array().unwrap();
        let badge = entries
            .iter()
            .find(|item| item["id"] == "badge.desktop")
            .unwrap();
        assert_eq!(badge["path"], BADGE);
        assert_eq!(badge["started"], started);
        assert_eq!(badge["shadowed"], json!([shipped]));
        assert_eq!(
            badge["reason"],
            if started {
                json!(null)
            } else {
                json!("condition")
            }
        );
    }
}

#[test]
fn missing_programs_are_reported_by_the_launcher_check() {
    let tree = Tree::new("autostart-missing-program");
    let badge = "[Desktop Entry]\nType=Application\nExec=badge-pulse\nAutostartCondition=GNOME3 if-session regolith-x11\n";
    tree.file(BADGE, badge)
        .file("/home/user/.bashrc", "export PATH=\"$HOME/bin:$PATH\"\n")
        .program("/home/user/bin/badge-pulse");

    let (_, report) = tree.json(&["check", "--id", "LNCH-001", "--id", "AUTO-003"]);
    let findings = report["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1, "{report}");
    assert_eq!(findings[0]["id"], "LNCH-001");
    assert_eq!(findings[0]["sessions"], json!(["i3", "sway"]));
    assert_eq!(findings[0]["evidence"][0]["path"], "/home/user/.bashrc");

    tree.file(BINARY, "AutostartCondition");
    let (_, report) = tree.json(&["check", "--id", "LNCH-001", "--id", "AUTO-003"]);
    let findings = report["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1, "{report}");
    assert_eq!(findings[0]["id"], "LNCH-001");
    assert_eq!(findings[0]["sessions"], json!(["i3"]));
    assert_eq!(findings[0]["evidence"][0]["path"], "/home/user/.bashrc");
}

#[test]
fn duplicate_sway_exec_is_commented_out_and_restored_by_undo() {
    let tree = Tree::new("autostart-sway-exec");
    tree.file(BADGE, ENTRY).file(SWAY, ORIGINAL);
    let (_, report) = tree.json(&["check", "--id", "AUTO-002"]);
    let findings = report["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1, "{report}");
    assert_eq!(findings[0]["sessions"], json!(["sway"]));
    assert_eq!(findings[0]["fixes"][0]["class"], "guided");
    assert_eq!(findings[0]["evidence"][0]["path"], BADGE);
    assert_eq!(findings[0]["evidence"][0]["line"], 4);
    assert_eq!(findings[0]["evidence"][1]["path"], SWAY);
    assert_eq!(findings[0]["evidence"][1]["line"], 2);

    let out = tree.doctor(&["fix", "--dry-run", "--id", "AUTO-002"]);
    let patch = String::from_utf8(out.stdout).unwrap();
    assert!(
        patch.contains("-exec_always --no-startup-id badge-pulse\n"),
        "{patch}"
    );
    assert!(
        patch.contains("+# exec_always --no-startup-id badge-pulse\n"),
        "{patch}"
    );
    assert_eq!(tree.read(SWAY).as_deref(), Some(ORIGINAL));

    let (code, applied) = tree.json(&["fix", "--yes", "--id", "AUTO-002"]);
    assert_eq!(code, 0, "{applied}");
    assert_eq!(applied["applied"].as_array().unwrap().len(), 1, "{applied}");
    let changed = "# Badge configuration\n# exec_always --no-startup-id badge-pulse\nbindsym Mod4+t exec xterm\n";
    assert_eq!(tree.read(SWAY).as_deref(), Some(changed));
    assert_eq!(tree.read(BADGE).as_deref(), Some(ENTRY));
    let (_, report) = tree.json(&["check", "--id", "AUTO-002"]);
    assert_eq!(report["findings"], json!([]));

    let (code, undone) = tree.json(&["undo"]);
    assert_eq!(code, 0, "{undone}");
    assert_eq!(tree.read(SWAY).as_deref(), Some(ORIGINAL));
    let (_, report) = tree.json(&["check", "--id", "AUTO-002"]);
    assert_eq!(report["findings"], json!(findings));
}
