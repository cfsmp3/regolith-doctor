//! End-to-end tests of the `keyboard` command on a small XKB tree built at
//! run time.

use std::path::PathBuf;
use std::process::{Command, Output};

/// A tree with a minimal XKB data set, removed on drop.
struct Tree(PathBuf);

impl Tree {
    fn new(name: &str) -> Self {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("keyboard-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let tree = Tree(dir);
        tree.file(
            "/usr/share/X11/xkb/rules/evdev",
            "! model = keycodes\n * = evdev\n\
             ! model layout = symbols\n * * = pc+%l%(v)\n\
             ! model layout[1] = symbols\n * * = pc+%l[1]%(v[1])\n\
             ! model layout[2] = symbols\n * * = +%l[2]%(v[2]):2\n\
             ! model = symbols\n * = +inet(evdev)\n\
             ! model = types\n * = complete\n\
             ! model = compat\n * = complete\n",
        )
        .file(
            "/usr/share/X11/xkb/keycodes/evdev",
            "default xkb_keycodes \"evdev\" { <ESC> = 9; <AE01> = 10; <AE06> = 15; };",
        )
        .file("/usr/share/X11/xkb/symbols/pc", "default xkb_symbols \"pc105\" { key <ESC> {[ Escape ]}; };")
        .file("/usr/share/X11/xkb/symbols/inet", "xkb_symbols \"evdev\" { };")
        .file("/usr/share/X11/xkb/symbols/us", "default xkb_symbols \"basic\" { key <AE01> {[ 1, exclam ]}; key <AE06> {[ 6, asciicircum ]}; };")
        .file(
            "/usr/share/X11/xkb/symbols/fr",
            "default xkb_symbols \"basic\" { key <AE01> {[ ampersand, 1 ]}; key <AE06> {[ minus, 6 ]}; };\n\
             xkb_symbols \"azerty\" { include \"fr(basic)\" };",
        );
        tree
    }

    fn file(&self, path: &str, text: &str) -> &Self {
        let host = self.0.join(path.trim_start_matches('/'));
        std::fs::create_dir_all(host.parent().unwrap()).unwrap();
        std::fs::write(host, text).unwrap();
        self
    }

    fn doctor(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_regolith-doctor"))
            .arg("--root")
            .arg(&self.0)
            .args(args)
            .env_clear()
            // Under a coverage run, the profile file of the instrumented binary.
            .envs(std::env::var_os("LLVM_PROFILE_FILE").map(|v| ("LLVM_PROFILE_FILE", v)))
            .output()
            .unwrap()
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn an_explicit_request_lists_every_key_of_every_layout() {
    let tree = Tree::new("explicit");
    let out = tree.doctor(&[
        "--json",
        "keyboard",
        "--layout",
        "us,fr",
        "--variant",
        ",azerty",
    ]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["schema_version"], 1);
    let entry = &doc["sessions"]["explicit"];
    assert_eq!(entry["origin"], serde_json::Value::Null);
    assert_eq!(entry["rmlvo"]["model"], "pc105");
    assert_eq!(entry["kccgst"]["symbols"], "pc+us+fr(azerty):2+inet(evdev)");
    assert_eq!(
        entry["layouts"][0]["keys"],
        serde_json::json!({ "9": [0xff1b], "10": [0x31, 0x21], "15": [0x36, 0x5e] })
    );
    // The escape key has one group, so it wraps into the second layout.
    assert_eq!(
        entry["layouts"][1]["keys"],
        serde_json::json!({ "9": [0xff1b], "10": [0x26, 0x31], "15": [0x2d, 0x36] })
    );
}

#[test]
fn an_unknown_layout_is_an_error_of_that_layout_only() {
    let tree = Tree::new("unknown");
    let out = tree.doctor(&["--json", "keyboard", "--layout", "us,xx"]);
    assert_eq!(out.status.code(), Some(0));
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let layouts = &doc["sessions"]["explicit"]["layouts"];
    assert!(layouts[0]["keys"].is_object());
    assert_eq!(layouts[1]["keys"], serde_json::Value::Null);
    assert!(layouts[1]["error"].is_string());
}

#[test]
fn variant_options_and_model_need_a_layout() {
    let tree = Tree::new("usage");
    for args in [
        ["keyboard", "--variant", "azerty"],
        ["keyboard", "--model", "pc104"],
        ["keyboard", "--options", "ctrl:nocaps"],
    ] {
        assert_eq!(tree.doctor(&args).status.code(), Some(3), "{args:?}");
    }
}

#[test]
fn without_a_layout_each_session_gets_the_default() {
    let tree = Tree::new("sessions");
    let out = tree.doctor(&["--json", "keyboard", "--session", "sway"]);
    assert_eq!(out.status.code(), Some(0));
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let sessions = doc["sessions"].as_object().unwrap();
    assert_eq!(sessions.keys().collect::<Vec<_>>(), ["sway"]);
    assert_eq!(
        doc["sessions"]["sway"]["origin"],
        serde_json::json!({ "kind": "default", "path": null, "line": null })
    );
    assert_eq!(doc["sessions"]["sway"]["rmlvo"]["layout"], "us");
}
