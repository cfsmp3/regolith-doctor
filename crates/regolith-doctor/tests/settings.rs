//! End-to-end tests of `settings` and of the GSettings fixes in `fix`.

use std::path::Path;
use std::process::{Command, Output};

use doctor_core::gvariant::Value;
use doctor_core::testutil::{TempTree, gvdb, variant};

const DIR: &str = "/usr/share/glib-2.0/schemas";
const OVERRIDE: &str = "/usr/share/glib-2.0/schemas/10_regolith-default-settings.gschema.override";
const USER_DB: &str = "/home/user/.config/dconf/user";

const SCHEMAS: &str = "<schemalist>
  <schema id='org.gnome.gnome-flashback' path='/org/gnome/gnome-flashback/'>
    <key name='desktop' type='b'><default>true</default></key>
    <key name='root-background' type='b'><default>false</default></key>
  </schema>
  <schema id='org.example.reloc'>
    <key name='name' type='s'><default>''</default></key>
  </schema>
</schemalist>
";

fn tree(desktop: Option<bool>) -> TempTree {
    let tree = TempTree::new();
    tree.file(&format!("{DIR}/gschemas.compiled"), "")
        .file(&format!("{DIR}/org.gnome.gnome-flashback.gschema.xml"), SCHEMAS)
        .file(
            OVERRIDE,
            "[org.gnome.gnome-flashback:Regolith]\ndesktop=false\n\n[org.gnome.gnome-flashback]\nroot-background=true\n",
        )
        .file(
            "/var/lib/dpkg/status",
            "Package: regolith-default-settings\nStatus: install ok installed\nArchitecture: all\nVersion: 2.0.7-1regolith-resolute\n\n",
        )
        .file(
            "/var/lib/dpkg/info/regolith-default-settings.list",
            format!("/usr\n/usr/share\n/usr/share/glib-2.0\n{DIR}\n{OVERRIDE}\n"),
        )
        .file(
            "/usr/share/xsessions/regolith-x11.desktop",
            "[Desktop Entry]\nName=Regolith / X11\nDesktopNames=Regolith;GNOME-Flashback;GNOME\n",
        )
        .file(
            "/usr/share/gnome-session/sessions/regolith-x11.session",
            "[GNOME Session]\nRequiredComponents=gnome-flashback;regolith-x11;\n",
        );
    let values: Vec<(&str, Vec<u8>)> = desktop
        .map(|d| {
            vec![(
                "/org/gnome/gnome-flashback/desktop",
                variant(&Value::Bool(d)),
            )]
        })
        .unwrap_or_default();
    tree.file(USER_DB, gvdb(&values, &[]));
    tree
}

fn doctor(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_regolith-doctor"))
        .arg("--root")
        .arg(root)
        .args(args)
        .env_clear()
        // Under a coverage run, the profile file of the instrumented binary.
        .envs(std::env::var_os("LLVM_PROFILE_FILE").map(|v| ("LLVM_PROFILE_FILE", v)))
        .output()
        .expect("binary runs")
}

fn json(out: &Output) -> serde_json::Value {
    serde_json::from_slice(&out.stdout).expect("JSON on stdout")
}

#[test]
fn settings_json_names_values_and_origins() {
    let tree = tree(Some(true));
    let out = doctor(tree.root(), &["--home", "/home/user", "--json", "settings"]);
    assert_eq!(out.status.code(), Some(0));
    let doc = json(&out);
    assert_eq!(doc["schema_version"], 1);
    assert_eq!(
        doc["sessions"]["i3"]["desktops"],
        serde_json::json!(["Regolith", "GNOME-Flashback", "GNOME"])
    );
    assert_eq!(
        doc["sessions"]["sway"]["databases"],
        serde_json::json!([USER_DB])
    );
    let rows = doc["settings"].as_array().unwrap();
    let keys: Vec<&str> = rows.iter().map(|r| r["key"].as_str().unwrap()).collect();
    assert_eq!(keys, ["desktop", "root-background"]);
    let desktop = &rows[0];
    assert_eq!(desktop["path"], "/org/gnome/gnome-flashback/");
    assert_eq!(desktop["type"], "b");
    assert_eq!(desktop["i3"]["value"], "true");
    assert_eq!(
        desktop["i3"]["origin"],
        serde_json::json!({ "kind": "user", "path": USER_DB })
    );
    let background = &rows[1];
    assert_eq!(
        background["sway"]["origin"],
        serde_json::json!({ "kind": "override", "path": OVERRIDE, "line": 5, "desktop": null })
    );
    let out = doctor(
        tree.root(),
        &[
            "--json",
            "settings",
            "--session",
            "i3",
            "org.gnome.gnome-flashback",
            "desktop",
        ],
    );
    let doc = json(&out);
    assert!(doc["sessions"].get("sway").is_none());
    let row = &doc["settings"][0];
    assert!(row.get("sway").is_none());
    assert_eq!(
        row["i3"]["origin"],
        serde_json::json!({ "kind": "override", "path": OVERRIDE, "line": 2, "desktop": "Regolith" })
    );
    assert_eq!(row["i3"]["value"], "false");
}

#[test]
fn settings_usage_errors_exit_three() {
    let tree = tree(None);
    for args in [
        &["settings", "org.example.nope"][..],
        &["settings", "org.gnome.gnome-flashback", "nope"],
        &["settings", "org.example.reloc"],
        &["settings", "org.example.reloc:/no/trailing"],
        &["settings", "org.example.reloc://double/"],
    ] {
        assert_eq!(doctor(tree.root(), args).status.code(), Some(3), "{args:?}");
    }
    let out = doctor(
        tree.root(),
        &["--json", "settings", "org.example.reloc:/a/b/"],
    );
    assert_eq!(out.status.code(), Some(0));
    let doc = json(&out);
    assert_eq!(doc["settings"][0]["path"], "/a/b/");
    assert_eq!(doc["settings"][0]["i3"]["value"], "''");
    let text = doctor(
        tree.root(),
        &["settings", "org.gnome.gnome-flashback", "desktop"],
    );
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(
        text.contains("org.gnome.gnome-flashback desktop [i3] = false"),
        "{text}"
    );
    assert!(
        text.contains("org.gnome.gnome-flashback desktop [sway] = true"),
        "{text}"
    );
}

#[test]
fn guided_settings_fixes_are_commands_in_manual_items() {
    let lost = tree(Some(true));
    let dry = doctor(lost.root(), &["--home", "/home/user", "fix", "--dry-run"]);
    assert_eq!(dry.status.code(), Some(1));
    assert!(dry.stdout.is_empty());
    let err = String::from_utf8(dry.stderr).unwrap();
    assert!(
        err.contains("gsettings reset org.gnome.gnome-flashback desktop"),
        "{err}"
    );
    assert!(err.contains("not on this one"), "{err}");
    let plan = json(&doctor(
        lost.root(),
        &[
            "--home",
            "/home/user",
            "--json",
            "fix",
            "--dry-run",
            "--id",
            "SES-007",
        ],
    ));
    assert_eq!(plan["changes"], serde_json::json!([]));
    let item = &plan["manual"][0];
    assert_eq!(item["id"], "SES-007");
    assert_eq!(item["reason"], "manual");
    assert_eq!(item["path"], USER_DB);
    assert_eq!(
        item["command"],
        "gsettings reset org.gnome.gnome-flashback desktop"
    );
    assert_eq!(
        item["undo_command"],
        "gsettings set org.gnome.gnome-flashback desktop true"
    );
    let applied = doctor(lost.root(), &["--home", "/home/user", "fix", "--yes"]);
    assert_eq!(applied.status.code(), Some(1));
    assert!(!lost.path("/var/lib/regolith-doctor").exists());
    // The state after `gsettings reset`: nothing to report.
    let fixed = tree(None);
    let check = doctor(
        fixed.root(),
        &["--home", "/home/user", "--json", "check", "--id", "SES-007"],
    );
    assert_eq!(check.status.code(), Some(0));
    assert_eq!(json(&check)["findings"], serde_json::json!([]));
}
