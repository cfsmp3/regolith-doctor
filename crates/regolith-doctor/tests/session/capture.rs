use doctor_core::gvariant::Value;
use doctor_core::testutil::{gvdb, variant};
use serde_json::json;

use super::Tree;

const I3_CONFIG: &str = "/home/user/.config/regolith3/i3/config";
const SWAY_CONFIG: &str = "/home/user/.config/regolith3/sway/config";
const PICKER: &str = "/etc/xdg/xdg-desktop-portal-wlr/Regolith-Wayland";
const DIRS: &str = "/home/user/.config/user-dirs.dirs";
const DCONF: &str = "/home/user/.config/dconf/user";
const FLASHBACK: &str = "org.gnome.gnome-flashback";

#[test]
fn capture_checks_report_the_setting_or_command_in_each_session() {
    let tree = Tree::new("capture");
    let mut status = tree.read("/var/lib/dpkg/status").unwrap();
    status.push_str(
        "Package: grimshot\nStatus: install ok installed\nArchitecture: all\nVersion: 1.12\n\n\
         Package: xdg-desktop-portal-wlr\nStatus: install ok installed\nArchitecture: amd64\nVersion: 0.8.2\n\n",
    );
    tree.file("/var/lib/dpkg/status", &status)
        .file(
            I3_CONFIG,
            "bindsym F1 exec wl-copy\nbindsym Print exec regolith-i3-screenshot save screen\n",
        )
        .file(
            SWAY_CONFIG,
            "exec maim\nbindsym Print exec grimshot save screen\n",
        )
        .program("/usr/bin/grimshot")
        .program("/usr/bin/regolith-i3-screenshot")
        .file(
            DIRS,
            "XDG_SCREENSHOTS_DIR=\"$HOME/Screenshots\"\nXDG_PICTURES_DIR=\"$HOME/Pictures\"\n",
        )
        .file("/home/user/Pictures", "")
        .file("/home/user/Screenshots", "")
        .file(
            PICKER,
            "[screencast]\nchooser_type=dmenu\nchooser_cmd=picker\n",
        )
        .file("/usr/share/glib-2.0/schemas/gschemas.compiled", "")
        .file(
            &format!("/usr/share/glib-2.0/schemas/{FLASHBACK}.gschema.xml"),
            &format!(
                r#"<schemalist><schema id="{FLASHBACK}" path="/org/gnome/gnome-flashback/">
                <key name="screenshot" type="b"><default>true</default></key>
                </schema></schemalist>"#,
            ),
        )
        .bytes(
            DCONF,
            &gvdb(
                &[(
                    "/org/gnome/gnome-flashback/screenshot",
                    variant(&Value::Bool(false)),
                )],
                &[],
            ),
        );

    for (session, only, expected) in [
        (
            "i3",
            "CAP-004",
            [
                ("CAP-001", "warning", I3_CONFIG, Some(1), "wl-copy"),
                ("CAP-002", "warning", I3_CONFIG, Some(2), "gdbus"),
                ("CAP-003", "error", DIRS, Some(2), "is not a directory"),
                ("CAP-004", "error", DCONF, None, "screenshot module is off"),
            ]
            .as_slice(),
        ),
        (
            "sway",
            "PORT-005",
            [
                ("CAP-001", "warning", SWAY_CONFIG, Some(1), "maim"),
                ("CAP-002", "warning", SWAY_CONFIG, Some(2), "needs grim"),
                ("CAP-003", "error", DIRS, Some(1), "is not a directory"),
                (
                    "PORT-005",
                    "warning",
                    PICKER,
                    Some(3),
                    "picker cannot be resolved",
                ),
            ]
            .as_slice(),
        ),
    ] {
        let (code, report) = tree.json(&[
            "check",
            "--session",
            session,
            "--id",
            "CAP-001",
            "--id",
            "CAP-002",
            "--id",
            "CAP-003",
            "--id",
            only,
        ]);
        assert_eq!(code, 2, "{report}");
        assert_eq!(
            report["checks"],
            json!(["CAP-001", "CAP-002", "CAP-003", only])
        );
        assert!(report.get("failures").is_none(), "{report}");
        let findings = report["findings"].as_array().unwrap();
        assert_eq!(findings.len(), expected.len(), "{report}");
        for &(id, severity, path, line, message) in expected {
            let finding = findings.iter().find(|f| f["id"] == id).unwrap();
            assert_eq!(finding["severity"], severity, "{finding}");
            assert_eq!(finding["sessions"], json!([session]), "{finding}");
            assert_eq!(finding["evidence"][0]["path"], path, "{finding}");
            assert_eq!(finding["evidence"][0]["line"].as_u64(), line, "{finding}");
            assert!(
                finding["message"].as_str().unwrap().contains(message),
                "{finding}"
            );
        }
    }
}

#[test]
fn check_text_lists_only_the_capture_checks_that_ran() {
    let tree = Tree::new("capture-summary");
    let prefix = "Screen capture checks run: ";
    for (args, expected) in [
        (
            ["check"].as_slice(),
            Some(
                "CAP-001, CAP-002, CAP-003, CAP-004, CAP-005, CAP-006, CAP-007, CAP-008, PORT-005",
            ),
        ),
        (
            ["check", "--session", "i3"].as_slice(),
            Some("CAP-001, CAP-002, CAP-003, CAP-004, CAP-005, CAP-006, CAP-007, CAP-008"),
        ),
        (
            ["check", "--session", "sway"].as_slice(),
            Some("CAP-001, CAP-002, CAP-003, CAP-005, CAP-006, CAP-007, CAP-008, PORT-005"),
        ),
        (["check", "--area", "apt"].as_slice(), None),
        (["report", "--session", "both"].as_slice(), None),
    ] {
        let out = tree.doctor(args);
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(
            !text.is_empty(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let capture: Vec<_> = text
            .lines()
            .filter_map(|line| line.strip_prefix(prefix))
            .collect();
        assert_eq!(capture, expected.as_slice(), "{args:?}\n{text}");
    }
}
