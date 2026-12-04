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
