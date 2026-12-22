use super::Tree;

const BINDINGS: &str = "/home/user/.config/regolith3/sway/config.d/90_power";
const ORIGINAL: &str =
    "# My keys\nbindsym XF86PowerOff nop custom\nbindsym Ctrl+XF86PowerOff nop keep\n";
const LOGIND: &str = "/etc/systemd/logind.conf";
const SLEEP: &str = "/etc/systemd/sleep.conf";
const MACHINE: &str = "/etc/machine-info";
const POWERD: &str = "/usr/bin/regolith-powerd";

fn configured_power_keys(name: &str) -> Tree {
    let tree = Tree::new(name);
    let mut status = tree.read("/var/lib/dpkg/status").unwrap();
    status.push_str("Package: regolith-powerd\nStatus: install ok installed\nArchitecture: amd64\nVersion: 0.10.0-1regolith-resolute\n");
    tree.file("/var/lib/dpkg/status", &status)
        .file(
            "/usr/share/gnome-session/sessions/regolith-x11.session",
            "[GNOME Session]\nName=Regolith\nRequiredComponents=org.gnome.SettingsDaemon.MediaKeys;\n",
        )
        .file(
            "/usr/lib/systemd/user/regolith-init-powerd.service",
            "[Service]\nExecStart=/usr/bin/regolith-powerd\n",
        )
        .link(
            "/etc/systemd/user/regolith-wayland.target.wants/regolith-init-powerd.service",
            "/usr/lib/systemd/user/regolith-init-powerd.service",
        )
        .program(POWERD)
        .file("/usr/share/glib-2.0/schemas/gschemas.compiled", "")
        .file(
            "/usr/share/glib-2.0/schemas/power.gschema.xml",
            r#"<schemalist>
  <schema id="org.gnome.settings-daemon.plugins.power" path="/org/gnome/settings-daemon/plugins/power/">
    <key name="power-button-action" type="s"><default>'suspend'</default></key>
  </schema>
</schemalist>
"#,
        )
        .file(
            "/etc/regolith/sway/config",
            "include $HOME/.config/regolith3/sway/config.d/*\n",
        )
        .file(BINDINGS, ORIGINAL)
        .file(LOGIND, "[Login]\nHandlePowerKey=halt\n")
        .file(SLEEP, "[Sleep]\nAllowSuspend=no\n");
    tree
}

#[test]
fn check_reports_each_installed_sessions_power_key_handler() {
    let tree = configured_power_keys("power-key-handlers");
    for vm in [false, true] {
        if vm {
            tree.file(MACHINE, "# machine class\nCHASSIS=vm\n");
        }
        for session in ["i3", "sway"] {
            let (_, report) = tree.json(&[
                "check",
                "--session",
                session,
                "--id",
                "PWR-007",
                "--id",
                "PWR-008",
                "--id",
                "PWR-009",
                "--id",
                "PWR-010",
            ]);
            let expected: &[_] = match (session, vm) {
                ("i3", false) => &[("PWR-008", "info", SLEEP), ("PWR-009", "info", LOGIND)],
                ("i3", true) => &[("PWR-009", "info", LOGIND)],
                ("sway", false) => &[
                    ("PWR-007", "warning", BINDINGS),
                    ("PWR-008", "error", SLEEP),
                    ("PWR-009", "info", LOGIND),
                ],
                ("sway", true) => &[
                    ("PWR-007", "warning", BINDINGS),
                    ("PWR-008", "error", SLEEP),
                    ("PWR-009", "info", LOGIND),
                    ("PWR-010", "info", MACHINE),
                ],
                _ => unreachable!(),
            };
            let findings = report["findings"].as_array().unwrap();
            assert_eq!(findings.len(), expected.len(), "{report}");
            for &(id, severity, path) in expected {
                let finding = findings.iter().find(|finding| finding["id"] == id).unwrap();
                assert_eq!(finding["sessions"], serde_json::json!([session]));
                assert_eq!(finding["severity"], severity);
                assert_eq!(finding["evidence"][0]["path"], path);
                assert_eq!(finding["evidence"][0]["line"], 2);
            }
        }
    }
}

#[test]
fn the_guided_power_key_fix_comments_only_the_replaced_binding_and_undo_restores_it() {
    let tree = configured_power_keys("power-key-fix");
    tree.file(POWERD, "#!/bin/sh\n# nop regolith-powerd power-key\n");
    let (code, plan) = tree.json(&["fix", "--dry-run", "--id", "PWR-007"]);
    assert_eq!(code, 1, "{plan}");
    let changes = plan["changes"].as_array().unwrap();
    let [change] = changes.as_slice() else {
        panic!("{plan}");
    };
    assert_eq!(change["path"], BINDINGS);
    assert_eq!(change["action"], "edit");
    assert_eq!(change["ids"], serde_json::json!(["PWR-007"]));
    assert_eq!(tree.read(BINDINGS).as_deref(), Some(ORIGINAL));
    assert!(!tree.exists("/home/user/.local/state/regolith-doctor"));

    let (code, applied) = tree.json(&["fix", "--yes", "--id", "PWR-007"]);
    assert_eq!(code, 0, "{applied}");
    assert!(applied["transaction"].is_string(), "{applied}");
    assert_eq!(
        tree.read(BINDINGS).unwrap(),
        ORIGINAL.replace("bindsym XF86PowerOff", "# bindsym XF86PowerOff")
    );
    let (_, report) = tree.json(&["check", "--id", "PWR-007"]);
    assert_eq!(report["findings"], serde_json::json!([]));

    let (code, undone) = tree.json(&["undo"]);
    assert_eq!(code, 0, "{undone}");
    assert_eq!(undone["state"], "undone");
    assert_eq!(tree.read(BINDINGS).as_deref(), Some(ORIGINAL));
    let (_, report) = tree.json(&["check", "--id", "PWR-007"]);
    assert_eq!(report["findings"].as_array().unwrap().len(), 1, "{report}");
    assert_eq!(report["findings"][0]["fixes"][0]["class"], "guided");
}
