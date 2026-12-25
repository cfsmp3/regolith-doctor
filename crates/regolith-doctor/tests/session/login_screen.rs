use doctor_core::testutil::Rpm;
use serde_json::json;

use super::{Tree, fedora};

const LINK: &str = "/etc/systemd/system/display-manager.service";

#[test]
fn fedora_reports_the_unlinked_gdm_unit() {
    let tree = Tree::new("fedora-unlinked-gdm");
    fedora(&tree, vec![Rpm::new("gdm")]);

    let (code, result) = tree.json(&["check", "--id", "SES-015"]);
    assert_eq!(code, 1, "{result}");
    let findings = result["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1, "{result}");
    let row = &findings[0];
    assert_eq!(row["id"], "SES-015");
    assert_eq!(row["severity"], "warning");
    assert_eq!(row["evidence"], json!([{ "path": LINK, "note": "none" }]));
    assert!(
        row["fixes"][0]["summary"]
            .as_str()
            .unwrap()
            .contains("sudo systemctl enable --force gdm.service"),
        "{row}"
    );
}

#[test]
fn fedora_sddm_reports_an_unlisted_session_and_its_autologin_choice() {
    let tree = Tree::new("fedora-sddm-offer-and-choice");
    fedora(
        &tree,
        vec![Rpm {
            version: "0.21.0".into(),
            ..Rpm::new("sddm")
        }],
    );
    let unit = "/usr/lib/systemd/system/sddm.service";
    let config = "/etc/sddm.conf";
    let regolith = "/usr/share/wayland-sessions/regolith-wayland.desktop";
    tree.file(unit, "[Service]\nExecStart=/usr/bin/sddm\n")
        .link(LINK, unit)
        .program("/usr/bin/sddm")
        .program("/usr/bin/X")
        .file(regolith, "[Desktop Entry]\nName=Regolith\nNoDisplay=true\n")
        .file(
            "/usr/share/wayland-sessions/river-seat.desktop",
            "[Desktop Entry]\nName=River\nHidden=true\nExec=river\n",
        )
        .file(config, "[Autologin]\nUser=user\nSession=river-seat\n");

    let (_, result) = tree.json(&["check", "--id", "SES-014", "--id", "SES-006"]);
    let findings = result["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 2, "{result}");
    let offer = findings.iter().find(|row| row["id"] == "SES-014").unwrap();
    assert_eq!(offer["severity"], "warning");
    assert_eq!(offer["sessions"], json!(["sway"]));
    assert_eq!(
        offer["evidence"],
        json!([{ "path": regolith, "line": 3, "note": "hidden" }])
    );
    let choice = findings.iter().find(|row| row["id"] == "SES-006").unwrap();
    assert_eq!(choice["severity"], "info");
    assert!(
        choice["message"]
            .as_str()
            .unwrap()
            .contains("logs user in automatically to river-seat"),
        "{choice}"
    );
    assert_eq!(
        choice["evidence"],
        json!([{ "path": config, "line": 3, "note": "default" }])
    );
}
