//! End-to-end tests of the live commands: `live`, `snapshot save` and
//! `--snapshot` replay. No session runs here, so everything live is judged
//! from recordings, or from its absence.

use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Output};

use doctor_core::testutil::{TempTree, Value, json};

fn doctor(args: &[&str]) -> Output {
    // No session: none of the variables a live probe reads.
    Command::new(env!("CARGO_BIN_EXE_regolith-doctor"))
        .args(args)
        .env_remove("SWAYSOCK")
        .env_remove("I3SOCK")
        .env_remove("DISPLAY")
        .env_remove("DBUS_SESSION_BUS_ADDRESS")
        .env("XDG_RUNTIME_DIR", "/nonexistent")
        .output()
        .expect("binary runs")
}

/// A root with both Regolith sessions, and a snapshot of an i3 session
/// with an output that holds workspaces while inactive.
fn recorded() -> (TempTree, TempTree) {
    let root = TempTree::new();
    root.file(
        "/usr/share/xsessions/regolith-x11.desktop",
        "[Desktop Entry]\nName=Regolith on X11\n",
    )
    .file(
        "/usr/share/wayland-sessions/regolith-wayland.desktop",
        "[Desktop Entry]\nName=Regolith on Wayland\n",
    )
    .file("/etc/regolith/i3/config", "bar {\n}\n")
    .dir("/home/user");
    let snap = TempTree::new();
    let ok = |data: Value| json!({"status": "ok", "error": null, "data": data});
    let doc = json!({
        "schema_version": 1,
        "session": "i3",
        "socket": "/run/user/1000/i3/ipc-socket.1",
        "probes": {
            "wm.version": ok(json!({"major": 4, "minor": 25, "patch": 1,
                "human_readable": "4.25.1", "loaded_config_file_name": "/etc/regolith/i3/config"})),
            "wm.config": ok(json!({"config": "bar {\n}\n", "included_configs": [
                {"path": "/etc/regolith/i3/config", "raw_contents": "bar {\n}\n",
                 "variable_replaced_contents": "bar {\n}\n"}]})),
            "wm.outputs": ok(json!([
                {"name": "xroot-0", "active": false, "primary": false,
                 "rect": {"x": 0, "y": 0, "width": 1024, "height": 768}, "current_workspace": null},
                {"name": "DP-1", "active": false, "primary": false,
                 "rect": {"x": 0, "y": 0, "width": 0, "height": 0}, "current_workspace": null},
                {"name": "HDMI-1", "active": true, "primary": true,
                 "rect": {"x": 0, "y": 0, "width": 1920, "height": 1080}, "current_workspace": "1"}
            ])),
            "wm.workspaces": ok(json!([
                {"num": 1, "name": "1", "visible": true, "focused": true, "output": "HDMI-1"},
                {"num": 2, "name": "2", "visible": false, "focused": false, "output": "DP-1"}
            ])),
            "wm.bar_ids": ok(json!(["bar-0"])),
            "wm.bars": ok(json!({"bar-0": {"id": "bar-0", "mode": "dock", "position": "bottom",
                "tray_outputs": ["primary"], "status_command": "i3xrocks"}})),
            "x11.resources": ok(json!("wm.bar.trayoutput:\tprimary\n")),
            "journal": {"status": "unavailable", "error": null, "data": null}
        }
    });
    snap.file("/snapshot.json", serde_json::to_vec(&doc).unwrap());
    (root, snap)
}

#[test]
fn a_snapshot_is_judged_like_the_session() {
    let (root, snap) = recorded();
    let (root, snap) = (root.root().to_str().unwrap(), snap.root().to_str().unwrap());
    let out = doctor(&[
        "--root",
        root,
        "--home",
        "/home/user",
        "--snapshot",
        snap,
        "--json",
        "check",
        "--id",
        "CFG-015",
        "--id",
        "XRES-009",
        "--id",
        "DISP-003",
        "--id",
        "DISP-004",
        "--id",
        "BAR-004",
    ]);
    assert_eq!(out.status.code(), Some(1));
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["skipped"], json!([]));
    let findings = report["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0]["id"], "DISP-004");
    assert_eq!(findings[0]["sessions"], json!(["i3"]));
    assert_eq!(findings[0]["evidence"][0]["probe"], "wm.outputs");
    assert_eq!(findings[0]["evidence"][1]["probe"], "wm.workspaces");
    assert!(findings[0]["evidence"][0].get("line").is_none());
}

#[test]
fn live_prints_one_shape() {
    let (root, snap) = recorded();
    let (root, snap) = (root.root().to_str().unwrap(), snap.root().to_str().unwrap());
    let out = doctor(&["--root", root, "--snapshot", snap, "--json", "live"]);
    assert_eq!(out.status.code(), Some(0));
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["session"], "i3");
    assert_eq!(doc["source"], "snapshot");
    let wm = &doc["wm"];
    assert_eq!(wm["socket"], "/run/user/1000/i3/ipc-socket.1");
    assert_eq!(wm["version"]["human_readable"], "4.25.1");
    assert_eq!(
        wm["config"]["root"],
        json!({"path": "/etc/regolith/i3/config", "matches_disk": true})
    );
    assert_eq!(
        wm["config"]["files"],
        json!([{"path": "/etc/regolith/i3/config", "matches_disk": true, "exists": true}])
    );
    assert_eq!(wm["outputs"][2]["make"], Value::Null);
    assert_eq!(wm["bars"][0]["tray_outputs"], json!(["primary"]));
    assert_eq!(wm["resources"], json!({"wm.bar.trayoutput": "primary"}));
    assert_eq!(doc["bus"], Value::Null);
    assert_eq!(doc["systemd"], Value::Null);
    assert_eq!(doc["journal"], Value::Null);
    // The other session's view has no window manager.
    let out = doctor(&[
        "--root",
        root,
        "--snapshot",
        snap,
        "--json",
        "live",
        "--session",
        "sway",
    ]);
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["wm"], Value::Null);
}

#[test]
fn without_a_session_live_text_says_none_was_found() {
    let out = doctor(&["live"]);
    assert_eq!(out.status.code(), Some(0));
    let text = String::from_utf8_lossy(&out.stdout);
    let lines: Vec<&str> = text.lines().collect();
    // No session and no bus here; the journal is read without one, so what
    // it says depends on whether this system has journalctl.
    assert_eq!(
        lines[..3],
        [
            "session: none found",
            "bus: not reachable",
            "units: unknown"
        ]
    );
    assert_eq!(lines.len(), 4, "{text}");
    assert!(lines[3].starts_with("journal: "), "{text}");
}

#[test]
fn without_a_session_live_shows_nothing_and_checks_are_skipped() {
    let out = doctor(&["--json", "live"]);
    assert_eq!(out.status.code(), Some(0));
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["session"], Value::Null);
    assert_eq!(doc["source"], Value::Null);
    assert_eq!(doc["wm"], Value::Null);
}

#[test]
fn snapshot_refusals_are_usage_errors() {
    let (root, snap) = recorded();
    let snap_dir = snap.root().to_str().unwrap();
    let root_dir = root.root().to_str().unwrap();
    let target = root.path("/out");
    let target = target.to_str().unwrap();
    // Recording is live only.
    let out = doctor(&["--root", root_dir, "snapshot", "save", target]);
    assert_eq!(out.status.code(), Some(3));
    let out = doctor(&["--snapshot", snap_dir, "snapshot", "save", target]);
    assert_eq!(out.status.code(), Some(3));
    assert!(!root.path("/out").exists());
    // A snapshot that is missing, broken or of another version.
    let broken = TempTree::new();
    let dir = broken.root().to_str().unwrap();
    for (contents, what) in [
        (None, "missing"),
        (Some("{"), "invalid"),
        (Some("{\"schema_version\": 2}"), "version"),
    ] {
        if let Some(contents) = contents {
            broken.file("/snapshot.json", contents);
        }
        for args in [&["check"][..], &["live"], &["explain", "ENV-001"]] {
            let mut all = vec!["--root", root_dir, "--snapshot", dir];
            all.extend_from_slice(args);
            assert_eq!(doctor(&all).status.code(), Some(3), "{what} {args:?}");
        }
    }
}

#[test]
fn validate_refuses_another_root_and_a_snapshot() {
    let (root, snap) = recorded();
    let (root, snap) = (root.root().to_str().unwrap(), snap.root().to_str().unwrap());
    for args in [
        &["--root", root, "validate"][..],
        &["--snapshot", snap, "validate"],
        &["--root", root, "--snapshot", snap, "--json", "validate"],
    ] {
        let out = doctor(args);
        assert_eq!(out.status.code(), Some(3), "{args:?}");
        assert!(out.stdout.is_empty(), "{args:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("validate starts i3 and sway themselves"),
            "{args:?}"
        );
    }
}

#[test]
fn a_snapshot_is_saved_without_a_session() {
    let out_dir = TempTree::new();
    let target = out_dir.path("/new/snap");
    let out = doctor(&["--json", "snapshot", "save", target.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let saved: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(saved["session"], Value::Null);
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o7777;
    assert_eq!(mode(&out_dir.path("/new")), 0o755);
    assert_eq!(mode(&target), 0o700);
    assert_eq!(mode(&target.join("snapshot.json")), 0o600);
    let doc: Value =
        serde_json::from_slice(&std::fs::read(target.join("snapshot.json")).unwrap()).unwrap();
    assert_eq!(doc["schema_version"], 1);
    assert_eq!(doc["session"], Value::Null);
    assert_eq!(doc["probes"]["wm.version"]["status"], "unavailable");
    // A directory that is not empty is refused.
    let out = doctor(&["snapshot", "save", target.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(3));
    // Replaying a recording without a session judges nothing.
    let out = doctor(&[
        "--root",
        out_dir.root().to_str().unwrap(),
        "--snapshot",
        target.to_str().unwrap(),
        "--json",
        "check",
        "--area",
        "disp",
    ]);
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["skipped"], json!([]));
    assert_eq!(report["findings"], json!([]));
}

#[test]
fn validate_reports_each_session_of_the_running_system() {
    // Whatever this system has installed, each session gets one entry,
    // judged with an empty home.
    let home = TempTree::new();
    let home = home.root().to_str().unwrap();
    let out = doctor(&["--home", home, "--json", "validate"]);
    assert!(matches!(out.status.code(), Some(0..=2)), "{out:?}");
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["schema_version"], 1);
    let sessions: Vec<&String> = doc["sessions"].as_object().unwrap().keys().collect();
    assert_eq!(sessions, ["i3", "sway"]);
    let out = doctor(&["--home", home, "validate"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.starts_with("i3"), "{text}");
    assert!(text.contains("\n\nsway"), "{text}");
    let out = doctor(&["--home", home, "validate", "--session", "sway"]);
    let text = String::from_utf8_lossy(&out.stdout);
    // Only the sway head: the messages under it are this system's own.
    assert!(text.starts_with("sway"), "{text}");
    assert!(!text.lines().any(|l| l.starts_with("i3")), "{text}");
}

fn ok(data: Value) -> Value {
    json!({"status": "ok", "error": null, "data": data})
}

/// A snapshot directory holding the recording `doc`.
fn snapshot(doc: Value) -> TempTree {
    let snap = TempTree::new();
    snap.file("/snapshot.json", serde_json::to_vec(&doc).unwrap());
    snap
}

#[test]
fn recorded_outputs_take_precedence_for_the_same_assignment_line() {
    let (root, _) = recorded();
    let config = "/etc/regolith/sway/config";
    let partial = "/home/user/.config/regolith3/sway/config.d/62_docking";
    let include = format!("include {partial}\n");
    root.file(config, &include)
        .file("/usr/bin/sway", "sway\n")
        .file(
            partial,
            "workspace Drafting output HDMI-7\nworkspace Proofs output primary\nbindsym F8 focus output HDMI-7\n",
        );
    let snap = snapshot(json!({
        "schema_version": 1,
        "session": "sway",
        "socket": null,
        "probes": {
            "wm.version": ok(json!({"variant": "sway", "loaded_config_file_name": config})),
            "wm.config": ok(json!({"config": include})),
            "wm.outputs": ok(json!([
                {"name": "eDP-1", "active": true, "primary": false,
                 "rect": {"x": 0, "y": 0, "width": 1600, "height": 900}}
            ]))
        }
    }));
    for replay in [false, true] {
        let mut args = vec![
            "--root",
            root.root().to_str().unwrap(),
            "--home",
            "/home/user",
            "--json",
            "check",
            "--session",
            "sway",
            "--id",
            "DISP-003",
            "--id",
            "DISP-013",
            "--id",
            "DISP-014",
        ];
        if replay {
            args.extend(["--snapshot", snap.root().to_str().unwrap()]);
        }
        let out = doctor(&args);
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        let report: Value = serde_json::from_slice(&out.stdout).unwrap();
        let mut got: Vec<_> = report["findings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| {
                let at = &f["evidence"][0];
                assert_eq!(at["path"], partial);
                assert_eq!(f["sessions"], json!(["sway"]));
                (at["line"].as_u64().unwrap(), f["id"].as_str().unwrap())
            })
            .collect();
        got.sort_unstable();
        if replay {
            assert_eq!(got, [(1, "DISP-003"), (2, "DISP-003"), (3, "DISP-013")]);
        } else {
            assert_eq!(got, [(1, "DISP-013"), (2, "DISP-014"), (3, "DISP-013")]);
        }
    }
}

fn live_text(root: &TempTree, snap: &TempTree, extra: &[&str]) -> String {
    let mut args = vec![
        "--root",
        root.root().to_str().unwrap(),
        "--snapshot",
        snap.root().to_str().unwrap(),
        "live",
    ];
    args.extend_from_slice(extra);
    let out = doctor(&args);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn live_text_shows_the_window_manager_its_outputs_workspaces_and_bars() {
    let (root, snap) = recorded();
    assert_eq!(
        live_text(&root, &snap, &[]),
        "session: i3 (from a snapshot)
version: 4.25.1
socket: /run/user/1000/i3/ipc-socket.1
configuration: /etc/regolith/i3/config (matches the file: yes)
output xroot-0: inactive 1024x768+0+0, workspace -
output DP-1: inactive 0x0+0+0, workspace -
output HDMI-1: active, primary 1920x1080+0+0, workspace 1
workspace 1 on HDMI-1, visible, focused
workspace 2 on DP-1
bar bar-0: tray on [primary], status command i3xrocks
resources: 1 loaded
bus: not reachable
units: unknown
journal: unknown
"
    );
    // Another session than the recorded one shows no window manager.
    assert_eq!(
        live_text(&root, &snap, &["--session", "sway"]),
        "session: i3 (from a snapshot)\nbus: not reachable\nunits: unknown\njournal: unknown\n"
    );
}

#[test]
fn live_text_shows_the_bus_the_units_and_the_journal() {
    let root = TempTree::new();
    root.file("/etc/regolith/sway/config", "bar {\n}\n");
    let snap = snapshot(json!({
        "schema_version": 1,
        "session": "sway",
        "socket": null,
        "probes": {
            "wm.version": ok(json!({"variant": "sway",
                "loaded_config_file_name": "/etc/regolith/sway/config"})),
            "wm.config": ok(json!({"config": "bar {\n}\n"})),
            "bus.notifications": ok(json!({"owner": ":1.7", "queue": []})),
            "bus.portal": ok(json!({"owner": null, "activatable": true})),
            "systemd.units": ok(json!([{"unit": "regolith-compositor-picom.service",
                "active_state": "failed", "sub_state": "failed"}, {}])),
            "journal": ok(json!([{"MESSAGE": "picom: cannot open display",
                "_SYSTEMD_USER_UNIT": "regolith-compositor-picom.service"}]))
        }
    }));
    // An entry without a field shows a dash for it.
    assert_eq!(
        live_text(&root, &snap, &[]),
        "session: sway (from a snapshot)
version: unknown
socket: -
configuration: /etc/regolith/sway/config (matches the file: yes)
resources: unknown
notifications: owned by :1.7
portal: owned by none
unit regolith-compositor-picom.service: failed (failed)
unit -: - (-)
journal: 1 entries
"
    );
}

#[test]
fn loaded_files_are_compared_with_the_files_under_the_root() {
    use std::os::unix::fs::PermissionsExt;
    let root = TempTree::new();
    root.file("/etc/regolith/i3/config", "changed since\n")
        .dir("/etc/regolith/i3/config.d")
        .file("/etc/regolith/i3/secret", "x\n");
    std::fs::set_permissions(
        root.path("/etc/regolith/i3/secret"),
        std::fs::Permissions::from_mode(0o000),
    )
    .unwrap();
    let file = |path: &str| json!({"path": path, "raw_contents": "x\n", "variable_replaced_contents": "x\n"});
    let i3 = |config: Option<Value>| {
        let mut probes = json!({"wm.version": ok(json!({"major": 4, "human_readable": "4.25"}))});
        if let Some(config) = config {
            probes["wm.config"] = ok(config);
        }
        snapshot(json!({"schema_version": 1, "session": "i3", "socket": null, "probes": probes}))
    };
    // Without the name of the root configuration, the first file loaded is
    // the root. A file that changed, one that is gone, a directory and a
    // file the user may not read (the tests do not run as root).
    let snap = i3(Some(json!({"included_configs": [
        file("/etc/regolith/i3/config"),
        file("/etc/regolith/i3/gone"),
        file("/etc/regolith/i3/config.d"),
        file("/etc/regolith/i3/secret")
    ]})));
    let tail = "resources: unknown\nbus: not reachable\nunits: unknown\njournal: unknown\n";
    assert_eq!(
        live_text(&root, &snap, &[]),
        format!(
            "session: i3 (from a snapshot)
version: 4.25
socket: -
configuration: /etc/regolith/i3/config (matches the file: no)
  loaded /etc/regolith/i3/gone (matches the file: no, exists: no)
  loaded /etc/regolith/i3/config.d (matches the file: unknown, exists: yes)
  loaded /etc/regolith/i3/secret (matches the file: unknown, exists: yes)
{tail}"
        )
    );
    // No file loaded, or no configuration recorded at all.
    let nothing = format!(
        "session: i3 (from a snapshot)\nversion: 4.25\nsocket: -\nconfiguration: - (matches the file: unknown)\n{tail}"
    );
    let snap = i3(Some(json!({"included_configs": []})));
    assert_eq!(live_text(&root, &snap, &[]), nothing);
    let snap = i3(None);
    assert_eq!(live_text(&root, &snap, &[]), nothing);
}
