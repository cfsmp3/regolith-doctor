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
