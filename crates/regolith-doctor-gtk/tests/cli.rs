//! The `regolith-doctor-gtk` binary's options and exit statuses. None of
//! these runs gets as far as a window: each one is refused before, or
//! finds no display to open one on.

use std::path::PathBuf;
use std::process::{Command, Output};

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/env-001/ubuntu-noble")
}

/// Runs the window with no display to reach: no X11 or Wayland display
/// named, and a runtime directory with no Wayland socket in it.
fn window(args: &[&str]) -> Output {
    let runtime = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("no-display");
    std::fs::create_dir_all(&runtime).unwrap();
    Command::new(env!("CARGO_BIN_EXE_regolith-doctor-gtk"))
        .args(args)
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("WAYLAND_SOCKET")
        .env_remove("GDK_BACKEND")
        .env("XDG_RUNTIME_DIR", &runtime)
        .output()
        .expect("binary runs")
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn help_goes_to_standard_output() {
    let out = window(&["--help"]);
    assert_eq!(out.status.code(), Some(0));
    let help = String::from_utf8_lossy(&out.stdout);
    for option in ["--root", "--home", "--snapshot", "--session"] {
        assert!(help.contains(option), "{option} in {help}");
    }
}

#[test]
fn the_version_goes_to_standard_output_and_is_the_command_lines() {
    let out = window(&["--version"]);
    assert_eq!(out.status.code(), Some(0));
    // Both programs take the workspace's version, which the command line
    // prints as `regolith-doctor <version>`.
    let manifest = |path: &str| {
        std::fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(path)).unwrap()
    };
    for crate_manifest in ["Cargo.toml", "../regolith-doctor/Cargo.toml"] {
        assert!(
            manifest(crate_manifest)
                .lines()
                .any(|l| l == "version.workspace = true"),
            "{crate_manifest}"
        );
    }
    let workspace = manifest("../../Cargo.toml");
    let version = workspace
        .lines()
        .skip_while(|l| *l != "[workspace.package]")
        .find_map(|l| l.strip_prefix("version = "))
        .unwrap()
        .trim_matches('"');
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        format!("regolith-doctor-gtk {version}\n")
    );
    assert!(out.stderr.is_empty(), "{}", stderr(&out));
}

#[test]
fn usage_errors_exit_three_and_say_why() {
    let root = fixture();
    let root = root.to_str().unwrap();
    for args in [
        &["--json"][..],
        &["check"],
        &["--session", "gnome"],
        &["--root"],
        &["--root", root, "--user"],
    ] {
        let out = window(args);
        assert_eq!(out.status.code(), Some(3), "{args:?}");
        assert!(!stderr(&out).is_empty(), "{args:?}");
    }
}

#[test]
fn another_user_is_not_implemented() {
    let root = fixture();
    let out = window(&["--root", root.to_str().unwrap(), "--user", "alice"]);
    assert_eq!(out.status.code(), Some(4));
    assert!(stderr(&out).contains("--user"), "{}", stderr(&out));
}

#[test]
fn a_bad_root_or_snapshot_is_refused_before_any_display() {
    let out = window(&["--root", "/nonexistent/root"]);
    assert_eq!(out.status.code(), Some(3));
    assert!(
        stderr(&out).contains("/nonexistent/root"),
        "{}",
        stderr(&out)
    );

    let root = fixture();
    let out = window(&[
        "--root",
        root.to_str().unwrap(),
        "--snapshot",
        "/nonexistent/snapshot",
    ]);
    assert_eq!(out.status.code(), Some(3));
    assert!(!stderr(&out).is_empty());
}

#[test]
fn no_display_is_an_error_not_a_crash() {
    let root = fixture();
    let out = window(&["--root", root.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(3), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("cannot open a display"),
        "{}",
        stderr(&out)
    );
}
