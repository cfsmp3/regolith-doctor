//! End-to-end tests of `report`: the sections, the redaction and the
//! `-o` bundle, against trees and recordings made here. No session runs.

use std::process::{Command, Output};

use doctor_core::testutil::{TempTree, Value, json};

fn doctor(args: &[&str]) -> Output {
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

fn text(out: &Output) -> String {
    String::from_utf8(out.stdout.clone()).unwrap()
}

/// A tree with both sessions and private data in several files.
fn system() -> TempTree {
    let root = TempTree::new();
    root.file(
        "/usr/share/xsessions/regolith-x11.desktop",
        "[Desktop Entry]\nName=Regolith on X11\n",
    )
    .file(
        "/usr/share/wayland-sessions/regolith-wayland.desktop",
        "[Desktop Entry]\nName=Regolith on Wayland\n",
    )
    .file("/etc/regolith/version", "3.5\n")
    .file(
        "/etc/os-release",
        "NAME=\"Ubuntu\"\nVERSION_ID=\"26.04\"\nID=ubuntu\nID_LIKE=debian\n\
         VERSION_CODENAME=resolute\n",
    )
    .file("/etc/hostname", "workstation-42.lab.example.org\n")
    .file("/etc/machine-id", "8f3c2a1b9d4e4f6a8b0c1d2e3f4a5b6c\n")
    .file(
        "/etc/passwd",
        "root:x:0:0:root:/root:/bin/bash\n\
         ubuntu:x:1000:1000:Ubuntu:/home/ubuntu:/bin/bash\n\
         jroe:x:1001:1001:Jane Roe:/home/jroe:/bin/bash\n",
    )
    .file("/etc/group", "root:x:0:\n")
    .file(
        "/etc/apt/sources.list.d/regolith.list",
        "# the Regolith mirror\n\
         deb [arch=amd64] https://mirror-bot:Sup3rSecret@regolith.example.org/release-3_5 resolute main\n\n",
    )
    .file(
        "/etc/apt/sources.list.d/other.list",
        "deb https://archive.example.org/ubuntu resolute main # not regolith\n",
    )
    .file(
        "/home/jroe/.Xresources",
        "! jane.roe@example.org, workstation-42\n\
         ! headset 00:1A:7D:DA:71:13 seen in /home/jroe/.config\n\
         ! token: ghp_abcdefghijklmnopqrstuvwxyz0123\n\
         ! kept by jroe. ubuntu-tools jroe_x\n",
    )
    .file("/etc/regolith/i3/config", "bar {\n}\n")
    .dir("/usr/share/regolith/i3/config.d");
    root
}

fn report(root: &TempTree, extra: &[&str]) -> Output {
    let mut args = vec![
        "--root",
        root.root().to_str().unwrap(),
        "--home",
        "/home/jroe",
    ];
    args.extend_from_slice(extra);
    doctor(&args)
}

#[test]
fn sections_print_in_the_scripts_order() {
    let root = system();
    let out = report(&root, &["report", "--session", "both"]);
    assert_eq!(out.status.code(), Some(0));
    let text = text(&out);
    let headers: Vec<&str> = text
        .lines()
        .filter(|l| l.starts_with("--- ") && !l.starts_with("--- ["))
        .filter(|l| !l.ends_with(':'))
        .collect();
    assert_eq!(
        headers,
        [
            "--- Regolith Diagnostic - unknown",
            "--- System Info",
            "--- Distribution",
            "--- Regolith packages",
            "--- Regolith package sources",
            "--- Xresources",
            "--- sway",
            "--- i3",
            "--- dconf",
            "--- Findings",
        ]
    );
    assert!(text.contains("--- [kernel identity unavailable]\n"));
    assert!(text.contains("Name: Ubuntu\nVersion: 26.04\nCodename: resolute\nID: ubuntu\n"));
    assert!(text.contains("--- Regolith packages\n[no dpkg database]\n"));
    // Only the file that mentions Regolith outside a comment, without
    // its comment and blank lines.
    assert!(text.contains(
        "--- /etc/apt/sources.list.d/regolith.list:\n\
         deb [arch=amd64] https://<redacted>@regolith.example.org/release-3_5 resolute main\n\
         --- Xresources\n"
    ));
    assert!(text.contains("--- [/usr/share/regolith/sway/config.d does not exist]\n"));
    assert!(text.contains("--- [/usr/share/i3xrocks does not exist]\n"));
    assert!(text.contains("--- dconf\n[sway]\n"));
}

#[test]
fn private_data_is_replaced_with_stable_tokens() {
    let root = system();
    let out = report(&root, &["report"]);
    assert_eq!(out.status.code(), Some(0));
    let text = text(&out);
    assert!(text.contains("--- <home-2>/.Xresources:\n"), "{text}");
    assert!(text.contains("! <email-1>, <hostname>\n"));
    assert!(text.contains("! headset <mac-1> seen in <home-2>/.config\n"));
    assert!(text.contains("! token: <redacted>\n"));
    // A following `.` does not protect a name, `-` and `_` do.
    assert!(text.contains("! kept by <user-2>. ubuntu-tools jroe_x\n"));
    // `ubuntu` is also the distribution's ID, so it stays.
    assert!(text.contains("ID: ubuntu\n"));
    for private in [
        "/home/jroe",
        "by jroe",
        "jane.roe",
        "workstation-42",
        "Sup3rSecret",
        "00:1A:7D",
    ] {
        assert!(!text.contains(private), "{private}");
    }

    let out = report(&root, &["--json", "report"]);
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["redacted"], true);
    assert_eq!(
        doc["redactions"],
        json!({"user": 1, "home": 1, "hostname": 1, "mac": 1, "email": 1, "secret": 2})
    );
    let keys: Vec<&String> = doc["sections"].as_object().unwrap().keys().collect();
    assert_eq!(keys.len(), 11);
    assert_eq!(doc["source"], Value::Null);
    assert_eq!(doc["generated_at"], Value::Null);
    assert_eq!(doc["sessions"], json!(["sway", "i3"]));
    assert_eq!(
        doc["sections"]["xresources"]["files"][0]["path"],
        "<home-2>/.Xresources"
    );

    let out = report(&root, &["report", "--no-redact"]);
    assert!(String::from_utf8_lossy(&out.stdout).contains("--- /home/jroe/.Xresources:\n"));
    assert_eq!(
        report(&root, &["report", "--no-redact", "--redact"])
            .status
            .code(),
        Some(3)
    );
}

#[test]
fn redaction_keeps_the_user_layer_label_and_anonymizes_administrator_paths() {
    let root = TempTree::new();
    root.file(
        "/etc/passwd",
        "user:x:1000:1000:User:/home/user:/bin/bash\n",
    )
    .file("/etc/X11/Xsession.d/01-test", "# Xsession\n")
    .file(
        "/home/user/.xsessionrc",
        "export XDG_CONFIG_DIRS=/home/user/site\n",
    )
    .file("/home/user/site/regolith3/Xresources", "wm.gaps: 8\n")
    .file("/home/user/.config/regolith3/Xresources", "wm.gaps: 12\n");
    let options = [
        "--root",
        root.root().to_str().unwrap(),
        "--home",
        "/home/user",
    ];
    let out = doctor(&[&options[..], &["--json", "report", "--session", "i3"]].concat());
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    let files = doc["sections"]["xresources"]["files"].as_array().unwrap();
    for (path, layer) in [
        (
            "<home-1>/site/regolith3/Xresources",
            "administrator <home-1>/site/regolith3",
        ),
        ("<home-1>/.config/regolith3/Xresources", "user"),
    ] {
        assert!(
            files
                .iter()
                .any(|f| f["path"] == path && f["layer"] == layer),
            "{files:#?}"
        );
    }
    let out = doctor(&[&options[..], &["report", "--session", "i3"]].concat());
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let text = text(&out);
    assert!(
        text.contains("--- <home-1>/.config/regolith3/Xresources: (layer: user)\n"),
        "{text}"
    );
    assert!(
        text.contains("(layer: administrator <home-1>/site/regolith3)"),
        "{text}"
    );
    assert!(!text.contains("/home/user"), "{text}");
}

#[test]
fn the_session_type_decides_which_sessions_are_reported() {
    let root = system();
    let snap = TempTree::new();
    let ok = |data: Value| json!({"status": "ok", "error": null, "data": data});
    let doc = json!({
        "schema_version": 1,
        "session": null,
        "socket": null,
        "recorded_at": "2026-11-15T09:30:00Z",
        "probes": {
            "session.environment": ok(json!({"XDG_SESSION_TYPE": "wayland", "DESKTOP_SESSION": "regolith-wayland"})),
            "system.uname": ok(json!({"sysname": "Linux", "nodename": "workstation-42",
                "release": "6.12.0", "version": "#1 SMP", "machine": "x86_64"})),
        }
    });
    snap.file("/snapshot.json", serde_json::to_vec(&doc).unwrap());
    let out = report(
        &root,
        &["--snapshot", snap.root().to_str().unwrap(), "report"],
    );
    assert_eq!(out.status.code(), Some(0));
    let text = text(&out);
    assert!(text.starts_with("--- Regolith Diagnostic - 2026-11-15T09:30:00Z\n"));
    assert!(text.contains("XDG_SESSION_TYPE=wayland\nDESKTOP_SESSION=regolith-wayland\n"));
    assert!(text.contains("--- System Info\nLinux <hostname> 6.12.0 #1 SMP x86_64\n"));
    assert!(text.contains("--- sway\n"));
    assert!(!text.contains("--- i3\n"));
    assert!(text.contains("--- dconf\n[sway]\n"));
}

#[test]
fn the_bundle_is_deterministic_and_never_overwrites() {
    let root = system();
    let out_dir = TempTree::new();
    let first = out_dir.path("/a.tar.gz");
    let second = out_dir.path("/b.tar.gz");
    let out = report(&root, &["report", "-o", first.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(text(&out), format!("wrote {}\n", first.display()));
    let out = report(&root, &["--json", "report", "-o", second.to_str().unwrap()]);
    let line: Value = serde_json::from_slice(&out.stdout).unwrap();
    let a = std::fs::read(&first).unwrap();
    let b = std::fs::read(&second).unwrap();
    assert_eq!(a, b);
    assert_eq!(line["size"], a.len());
    assert_eq!(line["sha256"], doctor_core::sha256::hex(&a));
    // gzip, no name, no time, XFL 0, OS Unix.
    assert_eq!(&a[..10], &[0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 3]);
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(&first).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);

    // An existing file is refused and left alone, as is a missing parent.
    let out = report(&root, &["report", "-o", first.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(3));
    assert_eq!(std::fs::read(&first).unwrap(), a);
    let missing = out_dir.path("/nowhere/c.tar.gz");
    let out = report(&root, &["report", "-o", missing.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(3));
    let names: Vec<String> = std::fs::read_dir(out_dir.root())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names.len(), 2, "{names:?}");
}

fn json_out(out: &Output) -> Value {
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{e}: {out:?}"))
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn sessions_come_from_the_option_the_session_type_or_the_installed_files() {
    let root = system();
    let sessions = |extra: &[&str]| json_out(&report(&root, extra))["sessions"].clone();
    assert_eq!(
        sessions(&["--json", "report", "--session", "i3"]),
        json!(["i3"])
    );
    assert_eq!(
        sessions(&["--json", "report", "--session", "sway"]),
        json!(["sway"])
    );
    assert_eq!(
        sessions(&["--json", "report", "--session", "both"]),
        json!(["sway", "i3"])
    );

    let snap = TempTree::new();
    let doc = json!({
        "schema_version": 1, "session": null, "socket": null, "recorded_at": null,
        "probes": {
            "session.environment": {"status": "ok", "error": null,
                "data": {"XDG_SESSION_TYPE": "x11", "DESKTOP_SESSION": null}},
        }
    });
    snap.file("/snapshot.json", serde_json::to_vec(&doc).unwrap());
    let snapshot = snap.root().to_str().unwrap();
    assert_eq!(
        sessions(&["--json", "--snapshot", snapshot, "report"]),
        json!(["i3"])
    );

    // No session file and no session type: the i3 session.
    let bare = TempTree::new();
    bare.file("/etc/os-release", "ID=ubuntu\n");
    let out = doctor(&["--root", bare.root().to_str().unwrap(), "--json", "report"]);
    assert_eq!(json_out(&out)["sessions"], json!(["i3"]));
}

#[test]
fn a_snapshot_keeps_only_the_journal_fields_the_report_needs() {
    let root = system();
    let snap = TempTree::new();
    let doc = json!({
        "schema_version": 1, "session": "sway", "socket": null, "recorded_at": "2026-11-15T09:30:00Z",
        "probes": {
            "journal": {"status": "ok", "error": null, "data": [
                {"MESSAGE": "picom: crashed", "PRIORITY": "3", "_PID": "42",
                 "_HOSTNAME": "workstation-42", "_BOOT_ID": "b1"},
                "not an entry",
            ]},
        }
    });
    snap.file("/snapshot.json", serde_json::to_vec(&doc).unwrap());
    let out_dir = TempTree::new();
    let bundle = out_dir.path("/r.tar.gz");
    let out = report(
        &root,
        &[
            "--snapshot",
            snap.root().to_str().unwrap(),
            "report",
            "-o",
            bundle.to_str().unwrap(),
        ],
    );
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let extracted = Command::new("tar")
        .args([
            "-xzOf",
            bundle.to_str().unwrap(),
            "regolith-report/snapshot.json",
        ])
        .output()
        .unwrap();
    let saved: Value = serde_json::from_slice(&extracted.stdout).unwrap();
    let entries = &saved["probes"]["journal"]["data"];
    let first = entries[0].as_object().unwrap();
    let mut keys: Vec<&String> = first.keys().collect();
    keys.sort();
    for key in &keys {
        assert!(
            [
                "MESSAGE",
                "PRIORITY",
                "_PID",
                "_COMM",
                "_SYSTEMD_USER_UNIT",
                "SYSLOG_IDENTIFIER",
                "_EXE",
                "__REALTIME_TIMESTAMP"
            ]
            .contains(&key.as_str()),
            "{key} kept"
        );
    }
    assert!(
        !first.contains_key("_HOSTNAME") && !first.contains_key("_BOOT_ID"),
        "{first:?}"
    );
    assert_eq!(first["MESSAGE"], "picom: crashed");
    assert_eq!(entries[1], "not an entry");
}

#[test]
fn the_bundle_path_and_the_output_must_be_writable() {
    let root = system();
    let out = report(&root, &["report", "-o", "/"]);
    assert_eq!(out.status.code(), Some(3));
    assert!(
        stderr(&out).contains("cannot write /: not a file name"),
        "{}",
        stderr(&out)
    );

    // A bare name is written to the working directory.
    let cwd = TempTree::new();
    let out = Command::new(env!("CARGO_BIN_EXE_regolith-doctor"))
        .args([
            "--root",
            root.root().to_str().unwrap(),
            "--home",
            "/home/jroe",
        ])
        .args(["report", "-o", "bundle.tar.gz"])
        .current_dir(cwd.root())
        .env("XDG_RUNTIME_DIR", "/nonexistent")
        .output()
        .unwrap();
    assert_eq!(text(&out), "wrote bundle.tar.gz\n", "{out:?}");
    assert!(cwd.path("/bundle.tar.gz").is_file());

    // A folder the user may not write to: nothing is left in it.
    use std::os::unix::fs::PermissionsExt;
    let locked = TempTree::new();
    locked.dir("/ro");
    std::fs::set_permissions(locked.path("/ro"), std::fs::Permissions::from_mode(0o555)).unwrap();
    let target = locked.path("/ro/r.tar.gz");
    let out = report(&root, &["report", "-o", target.to_str().unwrap()]);
    std::fs::set_permissions(locked.path("/ro"), std::fs::Permissions::from_mode(0o755)).unwrap();
    if out.status.code() == Some(3) {
        assert!(
            stderr(&out).contains(&format!(
                "cannot write {}: Permission denied",
                target.display()
            )),
            "{}",
            stderr(&out)
        );
        assert_eq!(std::fs::read_dir(locked.path("/ro")).unwrap().count(), 0);
    }

    // Standard output that cannot be written.
    let full = std::fs::OpenOptions::new()
        .write(true)
        .open("/dev/full")
        .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_regolith-doctor"))
        .args(["--root", root.root().to_str().unwrap(), "report"])
        .stdout(full)
        .env("XDG_RUNTIME_DIR", "/nonexistent")
        .output()
        .unwrap();
    assert_ne!(out.status.code(), Some(0));
    assert!(
        stderr(&out).contains("cannot write output: "),
        "{}",
        stderr(&out)
    );
}

#[test]
fn a_tree_whose_files_cannot_be_read_fails_the_report() {
    use std::os::unix::fs::PermissionsExt;
    let fail = |root: &TempTree| {
        let out = report(root, &["report"]);
        (out.status.code(), stderr(&out))
    };
    // The package database and the distribution, which decides the
    // package system, cannot be read (unless the tests run as root).
    let root = system();
    root.file("/var/lib/dpkg/status", "Package: x\n");
    std::fs::set_permissions(
        root.path("/var/lib/dpkg/status"),
        std::fs::Permissions::from_mode(0o000),
    )
    .unwrap();
    let (code, err) = fail(&root);
    std::fs::set_permissions(
        root.path("/var/lib/dpkg/status"),
        std::fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    if code != Some(0) {
        assert!(err.contains("/var/lib/dpkg/status"), "{err}");
    }
    let root = system();
    std::fs::set_permissions(
        root.path("/etc/os-release"),
        std::fs::Permissions::from_mode(0o000),
    )
    .unwrap();
    let (code, err) = fail(&root);
    std::fs::set_permissions(
        root.path("/etc/os-release"),
        std::fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    if code != Some(0) {
        assert!(err.contains("os-release"), "{err}");
    }
    // A settings folder that loops.
    let root = system();
    root.link("/usr/share/glib-2.0", "glib-2.0");
    let (code, _) = fail(&root);
    assert_ne!(code, Some(0));
}

#[test]
fn a_home_no_account_has_and_installed_package_names_in_redaction() {
    let root = system();
    root.file(
        "/home/ghost/.Xresources",
        "! ghost was here, as was regolith-desktop\n",
    )
    .file(
        "/var/lib/dpkg/status",
        "Package: regolith-desktop\nStatus: install ok installed\nVersion: 3.5\n\n\
             Package: ghost\nStatus: deinstall ok config-files\nVersion: 1\n\n",
    );
    let out = doctor(&[
        "--root",
        root.root().to_str().unwrap(),
        "--home",
        "/home/ghost",
        "report",
    ]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let text = text(&out);
    // The home's last component is its login; an installed package's name
    // is never replaced.
    assert!(
        text.contains("--- <home-3>/.Xresources:\n! <user-3> was here, as was regolith-desktop\n"),
        "{text}"
    );
    assert!(text.contains("regolith-desktop 3.5\n"), "{text}");
}

#[test]
fn a_report_on_the_running_system_is_live_and_dated() {
    // The tests' own machine, read only: no program is started but the
    // journal reader, and no session is reachable.
    let out = doctor(&["--json", "report"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let doc = json_out(&out);
    assert_eq!(doc["source"], "live");
    let at = doc["generated_at"].as_str().unwrap();
    assert_eq!(at.len(), "2026-12-07T10:00:00Z".len(), "{at}");
    assert!(at.ends_with('Z') && at.as_bytes()[10] == b'T', "{at}");
}

#[test]
fn redaction_without_an_os_release_and_with_a_login_listed_twice() {
    let root = TempTree::new();
    root.file(
        "/etc/passwd",
        "jroe:x:1000:1000::/home/jroe:/bin/sh\njroe:x:1001:1001::/home/jroe2:/bin/sh\n",
    )
    .file("/home/jroe/.Xresources", "! jroe and /home/jroe2\n");
    let out = doctor(&[
        "--root",
        root.root().to_str().unwrap(),
        "--home",
        "/home/jroe",
        "report",
    ]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let text = text(&out);
    // One user for the name, numbered once; the second entry's home is
    // not a user's home.
    assert!(
        text.contains("--- <home-1>/.Xresources:\n! <user-1> and /home/jroe2\n"),
        "{text}"
    );
    assert!(text.contains("Name: unknown\n"), "{text}");
}
