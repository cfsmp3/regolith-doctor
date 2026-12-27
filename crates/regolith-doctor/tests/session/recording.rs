use std::os::unix::fs::{MetadataExt, PermissionsExt};

use doctor_core::testutil::Rpm;
use serde_json::{Value, json};

use super::{Tree, fedora, install};

const HOME: &str = "/srv/user";
const HELPER: &str = "/usr/bin/regolith-screen-record";
const I3: &str = "/srv/user/.config/regolith3/i3/config";
const SWAY: &str = "/srv/user/.config/regolith3/sway/config";
const DIRS: &str = "/srv/user/.config/user-dirs.dirs";
const REPO: &str = "/etc/yum.repos.d/fedora-cisco-openh264.repo";
const OVERRIDE: &str = "/etc/dnf/repos.override.d/99-local.repo";

fn findings(tree: &Tree, id: &str, sessions: &[&str]) -> Vec<Value> {
    let mut args = vec!["check", "--id", id];
    for session in sessions {
        args.extend(["--session", session]);
    }
    let (_, report) = tree.json_with_home(HOME, &args);
    assert_eq!(report["checks"], json!([id]), "{report}");
    assert!(report.get("failures").is_none(), "{report}");
    report["findings"].as_array().unwrap().clone()
}

fn note(finding: &Value, text: &str) -> bool {
    finding["evidence"]
        .as_array()
        .unwrap()
        .iter()
        .any(|evidence| evidence["note"] == text)
}

#[test]
fn recording_encoder_uses_the_helper_markers_and_installed_provider() {
    let tree = Tree::new("recording-encoder");
    tree.dir(HOME)
        .file(REPO, "[fedora-cisco-openh264]\nenabled=1\n");
    let provider = |name| Rpm {
        provides: vec!["libopenh264.so.8()(64bit)".into()],
        ..Rpm::new(name)
    };
    fedora(&tree, vec![provider("noopenh264")]);
    for (helper, kind, severity, message) in [
        ("encodes libopenh264", "vp9", "info", "VP9 video"),
        (
            "-c:v libopenh264",
            "stale-helper",
            "error",
            "stub cannot create",
        ),
        ("-c:v libx264", "stale-helper", "error", "unknown libx264"),
    ] {
        tree.file(HELPER, helper);
        for (selection, expected) in [
            ([].as_slice(), ["i3", "sway"].as_slice()),
            (["i3"].as_slice(), ["i3"].as_slice()),
            (["sway"].as_slice(), ["sway"].as_slice()),
        ] {
            let rows = findings(&tree, "CAP-005", selection);
            assert_eq!(rows.len(), 1, "{rows:?}");
            let row = &rows[0];
            assert_eq!(row["sessions"], json!(expected), "{row}");
            assert_eq!(row["severity"], severity, "{row}");
            assert!(row["message"].as_str().unwrap().contains(message), "{row}");
            assert!(note(row, kind), "{row}");
            assert!(note(row, "noopenh264 1.0-1.fc44"), "{row}");
            assert!(note(row, "fedora-cisco-openh264 enabled"), "{row}");
        }
    }

    tree.file(OVERRIDE, "[fedora-cisco-openh264]\nenabled=0\n");
    let rows = findings(&tree, "CAP-005", &["sway"]);
    assert_eq!(rows.len(), 1, "{rows:?}");
    let row = &rows[0];
    assert!(note(row, "fedora-cisco-openh264 disabled"), "{row}");
    assert!(
        row["evidence"]
            .as_array()
            .unwrap()
            .iter()
            .any(|evidence| { evidence["path"] == OVERRIDE && evidence["line"] == 2 }),
        "{row}"
    );

    tree.remove(REPO).remove(OVERRIDE);
    let rows = findings(&tree, "CAP-005", &["sway"]);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!(note(&rows[0], "fedora-cisco-openh264 missing"), "{rows:?}");

    fedora(&tree, vec![provider("openh264")]);
    let rows = findings(&tree, "CAP-005", &[]);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!(note(&rows[0], "stale-helper"), "{rows:?}");
    assert!(note(&rows[0], "openh264 1.0-1.fc44"), "{rows:?}");
    for helper in ["encodes libopenh264", "-c:v libopenh264"] {
        tree.file(HELPER, helper);
        assert!(findings(&tree, "CAP-005", &[]).is_empty());
    }

    tree.file(HELPER, "-c:v libx264");
    fedora(&tree, vec![Rpm::new("noopenh264")]);
    assert!(findings(&tree, "CAP-005", &[]).is_empty());
    fedora(
        &tree,
        vec![provider("noopenh264"), Rpm::new("libavcodec-freeworld")],
    );
    assert!(findings(&tree, "CAP-005", &[]).is_empty());
}

#[test]
fn recording_path_reports_foreign_binaries_before_packaged_ones() {
    let tree = Tree::new("recording-path");
    tree.dir(HOME).program(HELPER);
    install(
        &tree,
        &[
            ("ffmpeg", &["/usr/bin/ffmpeg"]),
            ("wf-recorder", &["/usr/bin/wf-recorder"]),
        ],
    );
    for program in ["ffmpeg", "wf-recorder"] {
        tree.program(&format!("/usr/bin/{program}"))
            .program(&format!("/usr/local/bin/{program}"));
    }
    tree.program("/opt/recorders/ffmpeg").file(
        "/etc/environment",
        "PATH=/missing/bin:/usr/local/bin:/opt/recorders:/usr/bin\n",
    );
    for (session, programs) in [
        ("i3", ["ffmpeg"].as_slice()),
        ("sway", ["ffmpeg", "wf-recorder"].as_slice()),
    ] {
        let rows = findings(&tree, "CAP-006", &[session]);
        assert_eq!(rows.len(), programs.len(), "{rows:?}");
        for program in programs {
            let row = rows
                .iter()
                .find(|row| note(row, &format!("foreign-{program}")))
                .unwrap();
            assert_eq!(row["severity"], "warning", "{row}");
            assert_eq!(row["sessions"], json!([session]), "{row}");
            assert_eq!(
                row["evidence"][1]["path"],
                format!("/usr/local/bin/{program}")
            );
            assert_eq!(row["evidence"][2]["path"], format!("/usr/bin/{program}"));
            assert_eq!(row["evidence"][2]["package"], *program);
        }
    }
    assert!(findings(&tree, "CAP-005", &[]).is_empty());

    tree.file("/etc/environment", "PATH=/usr/bin:/usr/local/bin\n");
    assert!(findings(&tree, "CAP-006", &[]).is_empty());
    tree.file("/etc/environment", "PATH=/usr/local/bin\n");
    assert!(findings(&tree, "CAP-006", &[]).is_empty());
    tree.file("/etc/environment", "PATH=/usr/local/bin:/usr/bin\n")
        .file("/srv/user/.profile", "export PATH=\"$(get-path)\"\n");
    assert!(findings(&tree, "CAP-006", &[]).is_empty());
}

#[test]
fn recording_commands_follow_the_session_protocol_and_xwayland_mode() {
    let tree = Tree::new("recording-commands");
    let autostart = "/srv/user/.config/autostart/record.desktop";
    let sway_commands = "exec kazam\n\
        bindsym F1 exec ffmpeg -f x11grab -i :0 out.mp4\n\
        bindsym F2 exec ffmpeg -i clip.mp4 out.webm\n\
        bindsym F3 exec wf-recorder\n\
        exec vokoscreen && xdotool key a\n\
        exec env GDK_BACKEND=x11 kazam\n";
    tree.program(HELPER)
        .program("/usr/bin/kazam")
        .program("/usr/bin/xdotool")
        .file(
            I3,
            "bindsym F1 exec wf-recorder\nexec wl-screenrec\nexec kazam\n",
        )
        .file(SWAY, &format!("xwayland disable\n{sway_commands}"))
        .file(
            autostart,
            "[Desktop Entry]\nType=Application\nName=Record\nExec=byzanz-record\n",
        )
        .file(
            "/srv/user/.config/autostart/hidden.desktop",
            "[Desktop Entry]\nType=Application\nName=Hidden\nExec=kazam\nHidden=true\n",
        )
        .file(
            "/srv/user/.config/autostart/missing.desktop",
            "[Desktop Entry]\nType=Application\nName=Missing\nExec=kazam\nTryExec=missing-recorder\n",
        )
        .file(
            "/srv/user/.config/autostart/no-exec.desktop",
            "[Desktop Entry]\nType=Application\nName=No command\n",
        )
        .file(
            "/srv/user/.config/autostart/x11.desktop",
            "[Desktop Entry]\nType=Application\nName=Recorder on X11\nExec=env GDK_BACKEND=x11 kazam\nOnlyShowIn=Regolith;\n",
        );

    for (session, kind, expected) in [
        (
            "i3",
            "wlroots-recorder",
            [("wf-recorder", I3, 1), ("wl-screenrec", I3, 2)].as_slice(),
        ),
        (
            "sway",
            "x11-recorder",
            [
                ("kazam", SWAY, 2),
                ("ffmpeg", SWAY, 3),
                ("byzanz-record", autostart, 4),
                ("vokoscreen", SWAY, 6),
            ]
            .as_slice(),
        ),
    ] {
        let rows = findings(&tree, "CAP-007", &[session]);
        assert_eq!(rows.len(), expected.len(), "{rows:?}");
        for (program, path, line) in expected {
            let row = rows.iter().find(|row| note(row, program)).unwrap();
            assert!(note(row, kind), "{row}");
            assert_eq!(row["sessions"], json!([session]));
            assert_eq!(row["severity"], "warning");
            assert_eq!(row["evidence"][1]["path"], *path);
            assert_eq!(row["evidence"][1]["line"], *line);
        }
    }
    let rows = findings(&tree, "XWL-002", &["sway"]);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["evidence"][0]["path"], SWAY);
    assert_eq!(rows[0]["evidence"][0]["line"], 7);

    tree.file(SWAY, &format!("xwayland enable\n{sway_commands}"));
    let rows = findings(&tree, "CAP-007", &["sway"]);
    assert_eq!(rows.len(), 4, "{rows:?}");
    assert!(rows.iter().all(|row| !note(row, "vokoscreen")), "{rows:?}");
    assert!(
        rows.iter().any(|row| {
            note(row, "kazam")
                && row["evidence"][1]["path"] == SWAY
                && row["evidence"][1]["line"] == 7
        }),
        "{rows:?}"
    );
}

#[test]
fn recording_destination_follows_links_and_reports_unusable_or_different_paths() {
    let tree = Tree::new("recording-destination");
    let target = "/srv/media/clips";
    tree.program(HELPER)
        .dir(target)
        .link("/srv/user/Clips", target)
        .file(
            DIRS,
            "XDG_PICTURES_DIR=\"$HOME/Pictures\"\nXDG_VIDEOS_DIR=\"$HOME/Clips\"\n",
        );
    let meta = tree.host(HOME).metadata().unwrap();
    tree.file(
        "/etc/passwd",
        &format!(
            "short:x\nuser:x:{}:{}::/srv/user:/bin/sh\n",
            meta.uid(),
            meta.gid()
        ),
    );
    let mode = |bits| {
        std::fs::set_permissions(tree.host(target), std::fs::Permissions::from_mode(bits)).unwrap();
    };
    mode(0o577);
    for session in ["i3", "sway"] {
        let rows = findings(&tree, "CAP-008", &[session]);
        assert_eq!(rows.len(), 1, "{rows:?}");
        let row = &rows[0];
        assert_eq!(row["sessions"], json!([session]));
        assert_eq!(row["severity"], "error");
        assert!(note(row, "unusable"), "{row}");
        assert_eq!(row["evidence"][1]["path"], DIRS);
        assert_eq!(row["evidence"][1]["line"], 2);
        assert_eq!(row["evidence"][3]["path"], "/srv/user/Clips");
    }

    mode(0o755);
    assert!(findings(&tree, "CAP-008", &[]).is_empty());
    tree.file(
        DIRS,
        "XDG_VIDEOS_DIR=\"$HOME/Clips/\"\nXDG_VIDEOS_DIR=$HOME/Recordings\n",
    );
    for session in ["i3", "sway"] {
        let rows = findings(&tree, "CAP-008", &[session]);
        assert_eq!(rows.len(), 1, "{rows:?}");
        let row = &rows[0];
        assert_eq!(row["sessions"], json!([session]));
        assert_eq!(row["severity"], "info");
        assert!(note(row, "elsewhere"), "{row}");
        assert!(note(row, "GLib Videos is /srv/user/Clips"), "{row}");
        assert_eq!(row["evidence"][1]["line"], 2);
        assert_eq!(row["evidence"][2]["path"], "/srv/user/Recordings");
    }
    tree.file(DIRS, "XDG_VIDEOS_DIR=$HOME/Recordings\n");
    let rows = findings(&tree, "CAP-008", &[]);
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert!(
        rows.iter().all(|row| note(row, "GLib Videos is unset")),
        "{rows:?}"
    );

    tree.file(DIRS, "XDG_VIDEOS_DIR=\"$HOME/Videos\"\n");
    assert!(findings(&tree, "CAP-008", &[]).is_empty());
}

#[test]
fn recording_checks_stay_silent_without_the_helper() {
    let tree = Tree::new("recording-no-helper");
    tree.file(I3, "exec wf-recorder\n")
        .file(SWAY, "exec kazam\n")
        .file(DIRS, "XDG_VIDEOS_DIR=Clips\n");
    for id in ["CAP-005", "CAP-006", "CAP-007", "CAP-008"] {
        assert!(findings(&tree, id, &[]).is_empty());
    }
}

#[test]
fn home_recording_checks_need_an_inspected_home() {
    let tree = Tree::new("recording-no-home");
    tree.program(HELPER)
        .file(I3, "exec wf-recorder\n")
        .file(DIRS, "XDG_VIDEOS_DIR=Clips\n");
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_regolith-doctor"))
        .arg("--root")
        .arg(&tree.0)
        .args(["--json", "check", "--id", "CAP-007", "--id", "CAP-008"])
        .env_clear()
        .envs(std::env::var_os("LLVM_PROFILE_FILE").map(|value| ("LLVM_PROFILE_FILE", value)))
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["checks"], json!(["CAP-007", "CAP-008"]));
    assert_eq!(report["findings"], json!([]));
    assert!(report.get("failures").is_none(), "{report}");
}

#[test]
fn recording_destination_needs_a_home_directory_and_videos_config() {
    let tree = Tree::new("recording-no-destination");
    tree.program(HELPER).file("/home/file", "");
    for home in ["/home/missing", "/home/file"] {
        let (status, report) = tree.json_with_home(home, &["check", "--id", "CAP-008"]);
        assert_eq!(status, 0, "{report}");
        assert_eq!(report["checks"], json!(["CAP-008"]));
        assert_eq!(report["findings"], json!([]));
    }

    tree.dir(HOME);
    assert!(findings(&tree, "CAP-008", &[]).is_empty());
    tree.file(DIRS, "XDG_VIDEOS_DIR=Clips\n");
    assert_eq!(findings(&tree, "CAP-008", &[]).len(), 2);
    tree.file("/etc/environment", "XDG_CONFIG_HOME=relative\n");
    assert!(findings(&tree, "CAP-008", &[]).is_empty());
}
