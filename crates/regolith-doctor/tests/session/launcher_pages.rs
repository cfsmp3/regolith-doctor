use std::os::unix::fs::PermissionsExt;

use serde_json::json;

use super::Tree;

const I3_CONFIG: &str = "/home/user/.config/regolith3/i3/config";
const SWAY_CONFIG: &str = "/home/user/.config/regolith3/sway/config";
const INDEXER_SERVICE: &str =
    "/usr/share/dbus-1/services/org.freedesktop.Tracker3.Miner.Files.service";
const MASK: &str = "/home/user/.config/systemd/user/localsearch.service";
const UNIT: &str = "/usr/lib/systemd/user/localsearch.service";
const PROGRAM: &str = "/usr/libexec/localsearch";
const LIBRARY: &str = "/usr/lib/x86_64-linux-gnu/libtinysparql-3.0.so.0";

fn ilia_with(tree: &Tree, markers: &str) {
    tree.file("/usr/bin/ilia", markers);
    std::fs::set_permissions(
        tree.host("/usr/bin/ilia"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
}

fn bind(tree: &Tree, i3: &str, sway: &str) {
    tree.file(I3_CONFIG, i3).file(SWAY_CONFIG, sway);
}

fn usable_indexer(tree: &Tree) {
    tree.file(
        INDEXER_SERVICE,
        "[D-BUS Service]\nName=org.freedesktop.Tracker3.Miner.Files\nSystemdService=localsearch.service\n",
    )
    .file(
        UNIT,
        "[Unit]\nDescription=localsearch\n\n[Service]\nExecStart=/usr/libexec/localsearch\n",
    )
    .program(PROGRAM)
    .file(LIBRARY, "");
}

fn findings_of(report: &serde_json::Value, id: &str) -> Vec<serde_json::Value> {
    report["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["id"] == id)
        .cloned()
        .collect()
}

#[test]
fn files_page_reports_each_prerequisite_in_both_sessions() {
    let tree = Tree::new("launcher-files");
    bind(
        &tree,
        "bindsym Mod4+d exec ilia -p tracker\n",
        "bindsym Mod4+d exec ilia -p tracker\n",
    );
    for session in ["i3", "sway"] {
        let (code, report) = tree.json(&["check", "--session", session, "--id", "LNCH-006"]);
        assert_eq!(code, 1, "{report}");
        let findings = findings_of(&report, "LNCH-006");
        assert_eq!(findings.len(), 2, "{report}");
        assert!(
            findings
                .iter()
                .any(|f| f["message"].as_str().unwrap().contains("no usable indexer")),
            "{report}"
        );
        assert!(
            findings
                .iter()
                .any(|f| f["message"].as_str().unwrap().contains("cannot load")),
            "{report}"
        );
    }
    // With a library, only the indexer is missing.
    tree.file(LIBRARY, "");
    for session in ["i3", "sway"] {
        let (code, report) = tree.json(&["check", "--session", session, "--id", "LNCH-006"]);
        assert_eq!(code, 1, "{report}");
        let findings = findings_of(&report, "LNCH-006");
        assert_eq!(findings.len(), 1, "{report}");
        assert!(
            findings[0]["message"]
                .as_str()
                .unwrap()
                .contains("no usable indexer"),
            "{report}"
        );
    }
    // With a usable indexer too, the page is clean.
    usable_indexer(&tree);
    for session in ["i3", "sway"] {
        let (code, report) = tree.json(&["check", "--session", session, "--id", "LNCH-006"]);
        assert_eq!(code, 0, "{report}");
        assert_eq!(findings_of(&report, "LNCH-006").len(), 0, "{report}");
    }
}

#[test]
fn the_guided_unmask_fix_removes_only_the_user_link_and_undo_restores_it() {
    let tree = Tree::new("launcher-unmask");
    bind(
        &tree,
        "bindsym Mod4+d exec ilia -p tracker\n",
        "bindsym Mod4+d exec ilia -p tracker\n",
    );
    usable_indexer(&tree);
    tree.link(MASK, "/dev/null");
    let (code, plan) = tree.json(&["fix", "--dry-run", "--id", "LNCH-006"]);
    assert_eq!(code, 1, "{plan}");
    let changes = plan["changes"].as_array().unwrap();
    let [change] = changes.as_slice() else {
        panic!("{plan}");
    };
    assert_eq!(change["path"], MASK);
    assert_eq!(change["action"], "remove");
    assert_eq!(change["ids"], json!(["LNCH-006"]));
    assert!(tree.is_link(MASK));
    assert!(!tree.exists("/home/user/.local/state/regolith-doctor"));

    let (code, applied) = tree.json(&["fix", "--yes", "--id", "LNCH-006"]);
    assert_eq!(code, 0, "{applied}");
    assert!(applied["transaction"].is_string(), "{applied}");
    assert!(!tree.exists(MASK));
    let (_, report) = tree.json(&["check", "--id", "LNCH-006"]);
    assert_eq!(report["findings"], json!([]), "{report}");

    let (code, undone) = tree.json(&["undo"]);
    assert_eq!(code, 0, "{undone}");
    assert_eq!(undone["state"], "undone");
    assert_eq!(
        std::fs::read_link(tree.host(MASK)).unwrap(),
        std::path::Path::new("/dev/null")
    );
    let (_, report) = tree.json(&["check", "--id", "LNCH-006"]);
    let findings = findings_of(&report, "LNCH-006");
    assert_eq!(findings.len(), 2, "{report}");
    assert_eq!(findings[0]["fixes"][0]["class"], "guided");
}

#[test]
fn panels_report_unusable_services_in_each_session() {
    let tree = Tree::new("launcher-panels");
    ilia_with(&tree, "ilia org.freedesktop.UPower.PowerProfiles\n");
    bind(
        &tree,
        "bindsym Mod4+w exec ilia -p wifi\nbindsym Mod4+b exec ilia -p bluetooth\nbindsym Mod4+e exec ilia -p power\n",
        "bindsym Mod4+w exec ilia -p wifi\nbindsym Mod4+b exec ilia -p bluetooth\nbindsym Mod4+e exec ilia -p power\n",
    );
    for session in ["i3", "sway"] {
        let (code, report) = tree.json(&["check", "--session", session, "--id", "LNCH-007"]);
        assert_eq!(code, 1, "{report}");
        let findings = findings_of(&report, "LNCH-007");
        assert_eq!(findings.len(), 3, "{report}");
        for finding in &findings {
            assert_eq!(finding["severity"], "warning");
            assert_eq!(finding["sessions"], json!([session]));
        }
    }
    // An installed and enabled NetworkManager serves the wifi panel in
    // both sessions.
    tree.file(
        "/usr/lib/systemd/system/NetworkManager.service",
        "[Unit]\nDescription=NetworkManager\n",
    )
    .link(
        "/etc/systemd/system/multi-user.target.wants/NetworkManager.service",
        "/usr/lib/systemd/system/NetworkManager.service",
    );
    for session in ["i3", "sway"] {
        let (code, report) = tree.json(&["check", "--session", session, "--id", "LNCH-007"]);
        assert_eq!(code, 1, "{report}");
        let findings = findings_of(&report, "LNCH-007");
        assert_eq!(findings.len(), 2, "{report}");
        assert!(
            findings
                .iter()
                .all(|f| !f["message"].as_str().unwrap().contains("wifi")),
            "{report}"
        );
    }
}

#[test]
fn pages_report_skipped_and_hidden_files() {
    let tree = Tree::new("launcher-pages");
    ilia_with(&tree, "ilia Ilia Page\n");
    bind(&tree, "bindsym Mod4+p exec ilia -p tools\n", "");
    tree.file("/home/user/.config/ilia/pages/tools.page", "invalid")
        .file(
            "/etc/xdg/ilia/pages/TOOLS.page",
            "[Ilia Page]\nName=Tools\nItems=one\n",
        );
    let (code, report) = tree.json(&["check", "--session", "i3", "--id", "LNCH-008"]);
    assert_eq!(code, 1, "{report}");
    let findings = findings_of(&report, "LNCH-008");
    assert_eq!(findings.len(), 3, "{report}");
    assert!(
        findings.iter().any(|f| f["message"]
            .as_str()
            .unwrap()
            .contains("hides a usable page")),
        "{report}"
    );
    assert!(
        findings
            .iter()
            .any(|f| f["message"].as_str().unwrap().contains("ilia skips tools")),
        "{report}"
    );
    assert!(
        findings.iter().any(|f| f["message"]
            .as_str()
            .unwrap()
            .contains("has no usable winning file")),
        "{report}"
    );
    // A bound page hidden in its session names the window manager.
    tree.remove("/etc/xdg/ilia/pages/TOOLS.page").file(
        "/home/user/.config/ilia/pages/tools.page",
        "[Ilia Page]\nName=Tools\nItems=one\nOnlyShowIn=sway;\n",
    );
    let (code, report) = tree.json(&["check", "--session", "i3", "--id", "LNCH-008"]);
    assert_eq!(code, 1, "{report}");
    let findings = findings_of(&report, "LNCH-008");
    assert_eq!(findings.len(), 1, "{report}");
    assert!(
        findings[0]["message"]
            .as_str()
            .unwrap()
            .contains("hidden under i3"),
        "{report}"
    );
}

#[test]
fn gpu_entries_need_switcheroo_on_two_card_machines() {
    let tree = Tree::new("launcher-gpu");
    ilia_with(&tree, "ilia net.hadess.SwitcherooControl\n");
    tree.dir("/sys/class/drm/card0")
        .dir("/sys/class/drm/card1")
        .file(
            "/usr/share/applications/game.desktop",
            "[Desktop Entry]\nType=Application\nName=Game\nExec=game\nPrefersNonDefaultGPU=true\n",
        );
    for session in ["i3", "sway"] {
        let (code, report) = tree.json(&["check", "--session", session, "--id", "LNCH-009"]);
        assert_eq!(code, 0, "{report}");
        let findings = findings_of(&report, "LNCH-009");
        assert_eq!(findings.len(), 1, "{report}");
        assert_eq!(findings[0]["severity"], "info");
        assert!(
            findings[0]["message"]
                .as_str()
                .unwrap()
                .contains("switcheroo-control.service is unavailable for game.desktop"),
            "{report}"
        );
    }
    // An installed and enabled switcheroo-control serves the entry.
    tree.file(
        "/usr/lib/systemd/system/switcheroo-control.service",
        "[Unit]\nDescription=switcheroo-control\n",
    )
    .link(
        "/etc/systemd/system/multi-user.target.wants/switcheroo-control.service",
        "/usr/lib/systemd/system/switcheroo-control.service",
    );
    let (code, report) = tree.json(&["check", "--id", "LNCH-009"]);
    assert_eq!(code, 0, "{report}");
    assert_eq!(findings_of(&report, "LNCH-009").len(), 0, "{report}");
}

#[test]
fn launcher_area_runs_the_thirteen_launcher_checks() {
    let tree = Tree::new("launcher-area");
    let (_, report) = tree.json(&["check", "--area", "lnch"]);
    assert!(report.get("failures").is_none(), "{report}");
    assert_eq!(
        report["checks"],
        json!([
            "LNCH-001", "LNCH-002", "LNCH-003", "LNCH-004", "LNCH-005", "LNCH-006", "LNCH-007",
            "LNCH-008", "LNCH-009", "LNCH-010", "LNCH-011", "LNCH-012", "LNCH-013",
        ])
    );
    // The four page checks share one run when selected together, and
    // stay silent on this tree: it binds no named page but apps, and
    // its ilia carries no page markers.
    let (code, report) = tree.json(&[
        "check", "--id", "LNCH-006", "--id", "LNCH-007", "--id", "LNCH-008", "--id", "LNCH-009",
    ]);
    assert_eq!(code, 0, "{report}");
    assert_eq!(
        report["checks"],
        json!(["LNCH-006", "LNCH-007", "LNCH-008", "LNCH-009"])
    );
    assert_eq!(report["findings"], json!([]));
    let out = tree.doctor(&[
        "check", "--id", "LNCH-006", "--id", "LNCH-007", "--id", "LNCH-008", "--id", "LNCH-009",
    ]);
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("4 checks run: 0 errors, 0 warnings, 0 info"),
        "{text}"
    );
}
