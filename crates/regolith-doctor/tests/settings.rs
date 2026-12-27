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
fn settings_text_names_databases_locks_and_ignored_values() {
    let tree = tree(None);
    // The user's database holds a value of the wrong type and one a lower
    // database locks; the first system database supplies the first key.
    tree.file(
        "/etc/dconf/profile/user",
        "user-db:user\nsystem-db:local\nsystem-db:site\n",
    )
    .file(
        USER_DB,
        gvdb(
            &[
                (
                    "/org/gnome/gnome-flashback/desktop",
                    variant(&Value::String("x".into())),
                ),
                (
                    "/org/gnome/gnome-flashback/root-background",
                    variant(&Value::Bool(true)),
                ),
            ],
            &[],
        ),
    )
    .file(
        "/etc/dconf/db/local",
        gvdb(
            &[(
                "/org/gnome/gnome-flashback/desktop",
                variant(&Value::Bool(false)),
            )],
            &[],
        ),
    )
    .file(
        "/etc/dconf/db/site",
        gvdb(
            &[(
                "/org/gnome/gnome-flashback/root-background",
                variant(&Value::Bool(false)),
            )],
            &["/org/gnome/gnome-flashback/root-background"],
        ),
    );
    let text = |args: &[&str]| {
        let out = doctor(tree.root(), args);
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    let flashback = [
        "--home",
        "/home/user",
        "settings",
        "--session",
        "i3",
        "org.gnome.gnome-flashback",
    ];
    // As in GSettings, a value of the wrong type counts as no value: the
    // default applies, not a lower database.
    assert_eq!(
        text(&flashback),
        format!(
            "org.gnome.gnome-flashback desktop [i3] = false  from {OVERRIDE}:2 (desktop Regolith)
  ignored 'x' in {USER_DB} (type)
org.gnome.gnome-flashback root-background [i3] = false  from the database /etc/dconf/db/site, which locks it
  ignored true in {USER_DB} (locked)
"
        )
    );
    let mut json_args = vec!["--json"];
    json_args.extend_from_slice(&flashback);
    let doc = json(&doctor(tree.root(), &json_args));
    assert_eq!(
        doc["settings"][1]["i3"]["ignored"],
        serde_json::json!([{ "path": USER_DB, "value": "true", "reason": "locked" }])
    );
    assert_eq!(
        doc["settings"][1]["i3"]["origin"],
        serde_json::json!({ "kind": "database", "path": "/etc/dconf/db/site", "locked": true })
    );
    // Without the user's value, the first system database has it.
    tree.file(USER_DB, gvdb(&[], &[]));
    assert_eq!(
        text(&flashback[..5]).lines().next(),
        Some(
            "org.gnome.gnome-flashback desktop [i3] = false  from the database /etc/dconf/db/local"
        )
    );
    // A relocatable schema is named with its path; a fixed one may not be.
    assert_eq!(
        text(&["settings", "--session", "sway", "org.example.reloc:/a/b/"]),
        format!(
            "org.example.reloc:/a/b/ name [sway] = ''  from the schema default, {DIR}/org.gnome.gnome-flashback.gschema.xml:7\n"
        )
    );
    // The user's value, and an override for every desktop.
    tree.file("/etc/dconf/profile/user", "user-db:user\n").file(
        USER_DB,
        gvdb(
            &[(
                "/org/gnome/gnome-flashback/desktop",
                variant(&Value::Bool(true)),
            )],
            &[],
        ),
    );
    assert_eq!(
        text(&flashback),
        format!(
            "org.gnome.gnome-flashback desktop [i3] = true  from the user's database {USER_DB}
org.gnome.gnome-flashback root-background [i3] = true  from {OVERRIDE}:5
"
        )
    );
    let lock = |path: &str, mode: u32| {
        std::fs::set_permissions(
            tree.path(path),
            std::os::unix::fs::PermissionsExt::from_mode(mode),
        )
        .unwrap()
    };
    lock("/usr/share/xsessions/regolith-x11.desktop", 0o000);
    // Files nobody but root may read (the tests do not run as root).
    let refused = |path: &str| {
        let out = doctor(tree.root(), &["settings"]);
        assert_eq!(out.status.code(), Some(3));
        assert_eq!(
            String::from_utf8_lossy(&out.stderr),
            format!("regolith-doctor: cannot read `{path}`: Permission denied (os error 13)\n")
        );
    };
    refused("/usr/share/xsessions/regolith-x11.desktop");
    lock("/usr/share/xsessions/regolith-x11.desktop", 0o644);
    lock(OVERRIDE, 0o000);
    refused(OVERRIDE);
    lock(OVERRIDE, 0o644);
    let out = doctor(tree.root(), &["settings", "org.gnome.gnome-flashback:/x/"]);
    assert_eq!(out.status.code(), Some(3));
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "regolith-doctor: schema org.gnome.gnome-flashback is not relocatable; give it without a path\n"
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

#[test]
fn sway_cursor_fix_prints_both_commands_and_undo_without_writing_to_the_root() {
    use std::os::unix::fs::PermissionsExt;

    const SEAT: &str = "/home/user/.config/regolith3/sway/config";
    const UNIT: &str = "/usr/lib/systemd/user/regolith-init-inputd.service";
    const INPUTD: &str = "/usr/bin/regolith-inputd";
    const THEME: &str = "/org/gnome/desktop/interface/cursor-theme";
    const SIZE: &str = "/org/gnome/desktop/interface/cursor-size";

    let tree = tree(None);
    let cursor_values = |theme: &str, size| {
        gvdb(
            &[
                (THEME, variant(&Value::String(theme.into()))),
                (SIZE, variant(&Value::Int32(size))),
            ],
            &[],
        )
    };
    let previous = cursor_values("Adwaita", 24);
    let seat = "seat * xcursor_theme Breeze 36\n";
    let mut status = std::fs::read_to_string(tree.path("/var/lib/dpkg/status")).unwrap();
    status.push_str("\nPackage: regolith-inputd\nStatus: install ok installed\nArchitecture: all\nVersion: 1.0-1regolith-resolute\n");
    tree.file("/var/lib/dpkg/status", status)
        .file(
            &format!("{DIR}/interface.gschema.xml"),
            "<schemalist>
  <schema id='org.gnome.desktop.interface' path='/org/gnome/desktop/interface/'>
    <key name='cursor-theme' type='s'><default>'Adwaita'</default></key>
    <key name='cursor-size' type='i'><default>24</default></key>
  </schema>
</schemalist>",
        )
        .file(
            "/usr/share/wayland-sessions/regolith-wayland.desktop",
            "[Desktop Entry]\nName=Regolith / Wayland\nDesktopNames=Regolith-Wayland;GNOME;sway\n",
        )
        .file(SEAT, seat)
        .file(USER_DB, &previous)
        .file(UNIT, format!("[Service]\nExecStart={INPUTD}\n"))
        .link(
            "/usr/lib/systemd/user/regolith-wayland.target.wants/regolith-init-inputd.service",
            UNIT,
        )
        .file(INPUTD, "seat * xcursor_theme ");
    std::fs::set_permissions(tree.path(INPUTD), std::fs::Permissions::from_mode(0o755)).unwrap();

    let check = || {
        doctor(
            tree.root(),
            &[
                "--home",
                "/home/user",
                "--json",
                "check",
                "--id",
                "LOOK-009",
            ],
        )
    };
    let before = json(&check());
    let findings = before["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1, "{before:#}");
    assert_eq!(findings[0]["sessions"], serde_json::json!(["sway"]));
    assert_eq!(findings[0]["evidence"][0]["path"], SEAT);

    for mode in ["--dry-run", "--yes"] {
        let plan = json(&doctor(
            tree.root(),
            &[
                "--home",
                "/home/user",
                "--json",
                "fix",
                mode,
                "--id",
                "LOOK-009",
            ],
        ));
        if mode == "--dry-run" {
            assert_eq!(plan["changes"], serde_json::json!([]));
        } else {
            assert_eq!(plan["applied"], serde_json::json!([]));
        }
        let item = &plan["manual"][0];
        assert_eq!(item["id"], "LOOK-009");
        assert_eq!(
            item["command"],
            "gsettings set org.gnome.desktop.interface cursor-theme ''\\''Breeze'\\''' && gsettings set org.gnome.desktop.interface cursor-size 36"
        );
        assert_eq!(
            item["undo_command"],
            "gsettings set org.gnome.desktop.interface cursor-theme ''\\''Adwaita'\\''' && gsettings set org.gnome.desktop.interface cursor-size 24"
        );
    }
    assert_eq!(std::fs::read(tree.path(USER_DB)).unwrap(), previous);
    assert_eq!(std::fs::read_to_string(tree.path(SEAT)).unwrap(), seat);

    // The on-disk state after the guided command and after its undo.
    tree.file(USER_DB, cursor_values("Breeze", 36));
    assert_eq!(json(&check())["findings"], serde_json::json!([]));
    tree.file(USER_DB, previous);
    assert_eq!(json(&check())["findings"], before["findings"]);
}
