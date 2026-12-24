use std::path::Path;

use doctor_core::gvariant::Value;
use doctor_core::testutil::{gvdb, variant};
use serde_json::json;

use super::Tree;

const SCHEMA: &str = "/usr/share/glib-2.0/schemas";
const DCONF: &str = "/home/user/.config/dconf/user";
const CONF: &str = "/etc/geoclue/geoclue.conf";
const MASK: &str = "/home/user/.config/systemd/user/regolith-geoclue-agent.service";
const UNIT: &str = "/usr/lib/systemd/user/regolith-geoclue-agent.service";
const WANTS: &str =
    "/home/user/.config/systemd/user/regolith-wayland.target.wants/regolith-geoclue-agent.service";
const DEMO: &str = "/usr/libexec/geoclue-2.0/demos/agent";
const IDS: [&str; 4] = ["LOC-001", "LOC-002", "LOC-003", "LOC-004"];

fn configured(tree: &Tree, enabled: bool) {
    let status = tree.read("/var/lib/dpkg/status").unwrap();
    tree.file(
        "/var/lib/dpkg/status",
        &format!("{status}Package: geoclue-2.0\nStatus: install ok installed\nArchitecture: amd64\nVersion: 2.7.2-1\n\n"),
    )
    .file(CONF, "[agent]\nwhitelist=gnome-shell;geoclue-demo-agent;\n")
    .file(&format!("{SCHEMA}/gschemas.compiled"), "")
    .file(
        &format!("{SCHEMA}/location.gschema.xml"),
        r#"<schemalist>
  <schema id="org.gnome.system.location" path="/org/gnome/system/location/">
    <key name="enabled" type="b"><default>false</default></key>
  </schema>
</schemalist>"#,
    )
    .bytes(
        DCONF,
        &gvdb(
            &[(
                "/org/gnome/system/location/enabled",
                variant(&Value::Bool(enabled)),
            )],
            &[],
        ),
    );
}

#[test]
fn the_sway_agent_is_unmasked_and_enabled_in_one_transaction() {
    let tree = Tree::new("location-agent");
    configured(&tree, true);
    tree.file(
        UNIT,
        "[Service]\nExecStart=/usr/libexec/regolith-geoclue-agent\n",
    )
    .link(MASK, "/dev/null");

    let (_, report) = tree.json(&["check", "--area", "loc", "--session", "sway"]);
    assert_eq!(report["checks"], json!(IDS));
    let findings = report["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1, "{report}");
    assert_eq!(findings[0]["id"], "LOC-001");
    assert_eq!(findings[0]["sessions"], json!(["sway"]));
    assert_eq!(findings[0]["fixes"][0]["class"], "guided");

    let out = tree.doctor(&["fix", "--dry-run", "--id", "LOC-001"]);
    let patch = String::from_utf8(out.stdout).unwrap();
    assert!(patch.contains("deleted file mode 120000\n"), "{patch}");
    assert!(patch.contains("new file mode 120000\n"), "{patch}");
    assert!(patch.contains("-/dev/null\n"), "{patch}");
    assert!(patch.contains(&format!("+{UNIT}\n")), "{patch}");
    assert!(tree.is_link(MASK));
    assert!(!tree.exists(WANTS));

    let (code, applied) = tree.json(&["fix", "--yes", "--id", "LOC-001", "--id", "LOC-003"]);
    assert_eq!(code, 1, "{applied}");
    assert_eq!(applied["manual"][0]["reason"], "manual");
    assert_eq!(applied["applied"].as_array().unwrap().len(), 2, "{applied}");
    assert!(applied["transaction"].is_string(), "{applied}");
    assert!(!tree.exists(MASK));
    assert_eq!(tree.host(WANTS).read_link().unwrap(), Path::new(UNIT));
    let (_, report) = tree.json(&["check", "--area", "loc"]);
    assert_eq!(report["findings"].as_array().unwrap().len(), 1, "{report}");
    assert_eq!(report["findings"][0]["sessions"], json!(["i3"]));

    let (code, undone) = tree.json(&["undo"]);
    assert_eq!(code, 0, "{undone}");
    assert_eq!(undone["state"], "undone");
    assert_eq!(tree.host(MASK).read_link().unwrap(), Path::new("/dev/null"));
    assert!(!tree.host(WANTS).parent().unwrap().exists());
}

#[test]
fn an_administrator_mask_is_report_only() {
    let tree = Tree::new("location-admin-mask");
    configured(&tree, true);
    let mask = "/etc/systemd/user/regolith-geoclue-agent.service";
    tree.file(
        UNIT,
        "[Service]\nExecStart=/usr/libexec/regolith-geoclue-agent\n",
    )
    .link(mask, "/dev/null");
    let (_, report) = tree.json(&["check", "--id", "LOC-001", "--session", "sway"]);
    assert_eq!(report["findings"][0]["fixes"][0]["class"], "report-only");
    assert_eq!(report["findings"][0]["evidence"][1]["path"], mask);
    let (_, plan) = tree.json(&["fix", "--dry-run", "--id", "LOC-001"]);
    assert_eq!(plan["changes"], json!([]));
    assert_eq!(tree.host(mask).read_link().unwrap(), Path::new("/dev/null"));
}

#[test]
fn the_x11_demo_agent_can_be_shadowed_and_restored() {
    let tree = Tree::new("location-demo");
    configured(&tree, false);
    let shipped = "/etc/xdg/xdg-regolith-x11/autostart/geoclue-demo-agent.desktop";
    let shadow = "/home/user/.config/autostart/geoclue-demo-agent.desktop";
    let entry = format!(
        "[Desktop Entry]\nType=Application\nName=GeoClue Demo Agent\nExec={DEMO}\nTryExec={DEMO}\nNotShowIn=Regolith-Wayland;\n"
    );
    tree.file(shipped, &entry);
    let (_, report) = tree.json(&["check", "--id", "LOC-003"]);
    assert_eq!(report["findings"], json!([]));
    tree.program(DEMO);
    let (_, report) = tree.json(&["check", "--id", "LOC-003"]);
    let findings = report["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1, "{report}");
    assert_eq!(findings[0]["sessions"], json!(["i3"]));
    assert_eq!(findings[0]["evidence"][1]["path"], shipped);
    assert_eq!(findings[0]["fixes"][0]["class"], "auto");

    let (_, plan) = tree.json(&["fix", "--dry-run", "--id", "LOC-003"]);
    assert_eq!(plan["changes"][0]["action"], "create");
    assert_eq!(plan["changes"][0]["path"], shadow);
    assert!(!tree.exists(shadow));
    let (code, applied) = tree.json(&["fix", "--yes", "--id", "LOC-003"]);
    assert_eq!(code, 0, "{applied}");
    assert!(tree.read(shadow).unwrap().contains("Hidden=true\n"));
    assert_eq!(tree.read(shipped).as_deref(), Some(entry.as_str()));
    let (_, report) = tree.json(&["check", "--id", "LOC-003"]);
    assert_eq!(report["findings"], json!([]));

    let (code, undone) = tree.json(&["undo"]);
    assert_eq!(code, 0, "{undone}");
    assert!(!tree.exists(shadow));
    let (_, report) = tree.json(&["check", "--id", "LOC-003"]);
    assert_eq!(report["findings"][0]["evidence"][1]["path"], shipped);
}

#[test]
fn classic_session_location_uses_the_autostart_phase_and_condition() {
    let tree = Tree::new("location-classic-autostart");
    configured(&tree, false);
    let path = "/etc/xdg/autostart/geoclue-demo-agent.desktop";
    tree.program(DEMO).file(
        path,
        &format!("[Desktop Entry]\nType=Application\nExec={DEMO}\nX-GNOME-Autostart-Phase=Initialization\nAutostartCondition=GNOME3 if-session regolith-x11\n"),
    );
    let (_, report) = tree.json(&["check", "--id", "LOC-003"]);
    assert_eq!(report["findings"], json!([]));

    tree.file("/usr/libexec/gnome-session-binary", "AutostartCondition");
    let (_, report) = tree.json(&["check", "--id", "LOC-003"]);
    let findings = report["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1, "{report}");
    assert_eq!(findings[0]["sessions"], json!(["i3"]));
    assert_eq!(findings[0]["evidence"][1]["path"], path);
}

#[test]
fn fedora_uses_rpm_package_names_for_geoclue_and_clients() {
    use doctor_core::testutil::{Rpm, rpm_database};

    let tree = Tree::new("location-fedora");
    configured(&tree, true);
    tree.file("/etc/os-release", "ID=fedora\nVERSION_ID=45\n");
    let db = "/usr/lib/sysimage/rpm/rpmdb.sqlite";
    let mut packages = vec![
        Rpm::regolith("regolith-session-flashback"),
        Rpm::regolith("regolith-session-sway"),
        Rpm::new("gnome-maps"),
    ];
    tree.bytes(db, &rpm_database(&packages));
    let (_, report) = tree.json(&["check", "--area", "loc"]);
    assert_eq!(report["findings"].as_array().unwrap().len(), 1, "{report}");
    assert_eq!(report["findings"][0]["id"], "LOC-002");
    assert_eq!(report["findings"][0]["evidence"][0]["path"], db);
    assert!(
        report["findings"][0]["message"]
            .as_str()
            .unwrap()
            .contains("geoclue2")
    );

    packages.push(Rpm::new("geoclue2"));
    tree.bytes(db, &rpm_database(&packages));
    let (_, report) = tree.json(&["check", "--area", "loc"]);
    let findings = report["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 2, "{report}");
    for finding in findings {
        assert_eq!(finding["id"], "LOC-001");
        assert!(finding["message"].as_str().unwrap().contains("gnome-maps"));
    }
}
