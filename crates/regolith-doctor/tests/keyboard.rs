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

fn text(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn text_lists_each_layout_and_the_error_of_one_it_cannot_compile() {
    let tree = Tree::new("text-explicit");
    let out = tree.doctor(&["keyboard", "--layout", "fr,xx", "--variant", "azerty"]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(
        text(&out),
        "explicit:\n  rules evdev, model pc105, layout fr,xx, variant azerty, options \n  keycodes evdev, types complete, compat complete, symbols pc+fr(azerty)+xx:2+inet(evdev)\n  fr(azerty):\n    9: Escape\n    10: ampersand 1\n    15: minus 6\n  xx: error: no symbols xx\n"
    );
}

#[test]
fn text_names_where_each_session_got_its_layout() {
    let tree = Tree::new("text-sessions");
    let out = tree.doctor(&["keyboard"]);
    assert_eq!(out.status.code(), Some(0));
    let session = |name: &str| {
        format!(
            "{name}: from default\n  rules evdev, model pc105, layout us, variant , options \n  keycodes evdev, types complete, compat complete, symbols pc+us+inet(evdev)\n  us:\n    9: Escape\n    10: 1 exclam\n    15: 6 asciicircum\n"
        )
    };
    assert_eq!(text(&out), session("i3") + &session("sway"));
}

#[test]
fn xinit_keyboard_shows_the_file_that_supplied_the_layout() {
    let tree = Tree::new("xinit-keymap");
    let system = "/etc/X11/Xkbmap";
    let user = "/home/user/.Xkbmap";
    tree.file("/etc/X11/xinit/xinitrc-common", "")
        .file(system, "\n-layout fr\n")
        .file(user, "-variant azerty\n");
    let read = |path: &str, line: u32, layout: &str, variant: &str| {
        let args = ["--home", "/home/user", "keyboard", "--session", "i3"];
        let out = tree.doctor(&args);
        assert!(out.status.success(), "{out:?}");
        assert!(text(&out).starts_with(&format!("i3: from xkbmap ({path}:{line})\n")));
        let out = tree.doctor(&[&["--json"], args.as_slice()].concat());
        assert!(out.status.success(), "{out:?}");
        let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let session = &doc["sessions"]["i3"];
        assert_eq!(
            session["origin"],
            serde_json::json!({ "kind": "xkbmap", "path": path, "line": line })
        );
        assert_eq!(session["rmlvo"]["layout"], layout);
        assert_eq!(session["rmlvo"]["variant"], variant);
    };
    read(system, 2, "fr", "azerty");
    tree.file(user, "\n\nus\n");
    read(user, 3, "us", "");
}

#[test]
fn xsession_keyboard_is_unchanged_by_system_and_user_xkbmaps() {
    let tree = Tree::new("xsession-keymap");
    tree.file("/etc/X11/Xsession.d/50x11-common_determine-startup", "");
    let args = [
        "--home",
        "/home/user",
        "--json",
        "keyboard",
        "--session",
        "i3",
    ];
    let before = tree.doctor(&args);
    assert!(before.status.success(), "{before:?}");
    tree.file("/etc/X11/Xkbmap", "-layout fr\n")
        .file("/home/user/.Xkbmap", "-layout fr -variant azerty\n");
    let after = tree.doctor(&args);
    assert!(after.status.success(), "{after:?}");
    assert_eq!(after.stdout, before.stdout);
}

#[test]
fn a_missing_or_unreadable_rules_file_is_an_error() {
    let tree = Tree::new("no-rules");
    std::fs::remove_file(tree.0.join("usr/share/X11/xkb/rules/evdev")).unwrap();
    let out = tree.doctor(&["keyboard", "--layout", "us"]);
    assert_eq!(out.status.code(), Some(3));
    assert!(out.stdout.is_empty());
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "regolith-doctor: cannot compile the keymap: there is no rules file evdev\n"
    );
    let tree = Tree::new("unreadable-rules");
    let rules = tree.0.join("usr/share/X11/xkb/rules/evdev");
    std::fs::set_permissions(&rules, std::os::unix::fs::PermissionsExt::from_mode(0o000)).unwrap();
    let tree2 = Tree::new("unreadable-session");
    tree2.file(
        "/usr/share/xsessions/regolith-x11.desktop",
        "[Desktop Entry]\n",
    );
    std::fs::set_permissions(
        tree2.0.join("usr/share/xsessions/regolith-x11.desktop"),
        std::os::unix::fs::PermissionsExt::from_mode(0o000),
    )
    .unwrap();
    let out = tree2.doctor(&["keyboard"]);
    assert_eq!(out.status.code(), Some(3));
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "regolith-doctor: cannot read `/usr/share/xsessions/regolith-x11.desktop`: Permission denied (os error 13)\n"
    );
    // The tests run as an unprivileged user, who may not read it.
    let out = tree.doctor(&["keyboard", "--session", "i3"]);
    assert_eq!(out.status.code(), Some(3));
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "regolith-doctor: cannot read `/usr/share/X11/xkb/rules/evdev`: Permission denied (os error 13)\n"
    );
}
