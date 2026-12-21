//! End-to-end tests of the `bar` command, of the home fixes that move
//! files and of the sway bar's configuration check, on trees built at run
//! time.

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Output};

const HOME: &str = "/home/user";
const CONF_D: &str = "/home/user/.config/regolith3/i3xrocks/conf.d";
const DISABLED: &str = "/home/user/.config/regolith3/i3xrocks/disabled";
const STORE: &str = "home/user/.local/state/regolith-doctor";

/// A system tree with the i3 session installed, removed on drop.
struct Tree(PathBuf);

impl Tree {
    fn new(name: &str) -> Self {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("bar-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let tree = Tree(dir);
        tree.file(
            "/etc/os-release",
            "ID=ubuntu\nVERSION_ID=\"26.04\"\nVERSION_CODENAME=resolute\n",
        )
        .file(
            "/usr/share/xsessions/regolith-x11.desktop",
            "[Desktop Entry]\nName=Regolith on X11\nDesktopNames=Regolith;GNOME-Flashback;GNOME\n",
        )
        .file(
            "/usr/share/i3xrocks/conf.d/01_setup",
            "command=/usr/share/i3xrocks/scripts/$BLOCK_NAME\n",
        )
        .file("/usr/share/i3xrocks/conf.d/80_time", "[time]\ninterval=1\n");
        tree
    }

    fn host(&self, path: &str) -> PathBuf {
        self.0.join(path.trim_start_matches('/'))
    }

    fn file(&self, path: &str, text: impl AsRef<[u8]>) -> &Self {
        let host = self.host(path);
        std::fs::create_dir_all(host.parent().unwrap()).unwrap();
        std::fs::write(host, text).unwrap();
        self
    }

    fn read(&self, path: &str) -> Vec<u8> {
        std::fs::read(self.host(path)).unwrap()
    }

    fn mode(&self, path: &str) -> u32 {
        std::fs::metadata(self.host(path))
            .unwrap()
            .permissions()
            .mode()
            & 0o7777
    }

    fn exists(&self, path: &str) -> bool {
        self.host(path).symlink_metadata().is_ok()
    }

    fn doctor(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_regolith-doctor"))
            .arg("--root")
            .arg(&self.0)
            .args(["--home", HOME])
            .args(args)
            .env_clear()
            // Under a coverage run, the profile file of the instrumented binary.
            .envs(std::env::var_os("LLVM_PROFILE_FILE").map(|v| ("LLVM_PROFILE_FILE", v)))
            .output()
            .unwrap()
    }

    fn json(&self, args: &[&str]) -> serde_json::Value {
        let out = self.doctor(&[&["--json"], args].concat());
        serde_json::from_slice(&out.stdout).expect("valid JSON on stdout")
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn bar_lists_folders_files_and_blocks() {
    let tree = Tree::new("list");
    tree.file(&format!("{CONF_D}/10_a"), "label=x\n[a]\ninstance=one\n")
        .file(&format!("{CONF_D}/20_b"), "[b]\ncommand = echo\n")
        .file(&format!("{CONF_D}/30_c"), "[c]\nfull_text=c");
    let out = tree.doctor(&["--json", "bar", "--session", "i3"]);
    assert_eq!(out.status.code(), Some(0));
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(doc.get("sway").is_none());
    let i3 = &doc["i3"];
    assert_eq!(i3["read"], serde_json::json!([CONF_D]));
    // Every entry of both folders; the shipped folder is not read.
    let outcomes: Vec<&str> = i3["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["outcome"].as_str().unwrap())
        .collect();
    assert_eq!(
        outcomes,
        ["loaded", "loaded", "loaded", "not-read", "not-read"]
    );
    let blocks = i3["blocks"].as_array().unwrap();
    assert_eq!(blocks.len(), 3);
    assert_eq!(blocks[0]["properties"]["label"], "x");
    assert_eq!(blocks[0]["properties"]["instance"], "one");
    // The key ends at the first `=`, spaces included.
    assert_eq!(blocks[1]["properties"]["command "], " echo");
    assert!(blocks[1]["properties"].get("command").is_none());
    // A lost last line.
    assert_eq!(
        i3["dropped"],
        serde_json::json!([{ "path": format!("{CONF_D}/30_c"), "line": 2 }])
    );
    assert!(blocks[2]["properties"].get("full_text").is_none());
}

#[test]
fn a_failing_user_file_falls_back_to_the_shipped_folder() {
    let tree = Tree::new("fail");
    tree.file(&format!("{CONF_D}/10_a"), "[a]\n")
        .file(&format!("{CONF_D}/20_b"), " # indented\n")
        .file(&format!("{CONF_D}/30_c"), "[c]\n");
    let i3 = &tree.json(&["bar", "--session", "i3"])["i3"];
    assert_eq!(
        i3["read"],
        serde_json::json!([CONF_D, "/usr/share/i3xrocks/conf.d"])
    );
    let outcomes: Vec<&str> = i3["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["outcome"].as_str().unwrap())
        .collect();
    assert_eq!(
        outcomes,
        ["loaded", "failed", "not-read", "loaded", "loaded"]
    );
    assert_eq!(
        i3["files"][1]["error"],
        serde_json::json!({ "line": 1, "reason": "syntax" })
    );
    let names: Vec<&str> = i3["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["a", "time"]);
}

#[test]
fn leftovers_move_aside_and_undo_brings_them_back() {
    let tree = Tree::new("move");
    tree.file(&format!("{CONF_D}/10_time"), "[time]\ninterval=5")
        .file(&format!("{CONF_D}/.10_time.swp"), [0u8, 1, 2, 255])
        .file(&format!("{CONF_D}/20_x~"), "[x]\n");
    std::fs::set_permissions(
        tree.host(&format!("{CONF_D}/.10_time.swp")),
        std::fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    let swap = format!("{CONF_D}/.10_time.swp");

    let out = tree.doctor(&["fix", "--dry-run", "--id", "BAR-001"]);
    assert_eq!(out.status.code(), Some(1));
    let diff = String::from_utf8(out.stdout).unwrap();
    let rel = |p: &str| p.trim_start_matches('/').to_owned();
    assert!(diff.starts_with(&format!(
        "diff --git a/{} b/{DISABLED_REL}/.10_time.swp\nsimilarity index 100%\nrename from {}\nrename to {DISABLED_REL}/.10_time.swp\n",
        rel(&swap),
        rel(&swap),
        DISABLED_REL = rel(DISABLED)
    )), "{diff}");
    // An edit after a rename carries git's header, or patch would take it
    // as part of the rename.
    assert!(
        diff.contains(&format!(
            "diff --git a/{0}/10_time b/{0}/10_time\n--- a/",
            rel(CONF_D)
        )),
        "{diff}"
    );
    assert!(!tree.exists(STORE), "a dry run makes no store");

    let plan = tree.json(&["fix", "--dry-run", "--id", "BAR-001"]);
    let moves: Vec<&serde_json::Value> = plan["changes"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["action"] == "move")
        .collect();
    assert_eq!(moves.len(), 2);
    assert_eq!(moves[0]["path"], swap.as_str());
    assert_eq!(moves[0]["destination"], format!("{DISABLED}/.10_time.swp"));
    assert_eq!(moves[0]["directories"], serde_json::json!([DISABLED]));
    assert_eq!(moves[0]["mode"], "0600");

    let out = tree.doctor(&["fix", "--yes", "--id", "BAR-001"]);
    // The info finding about the hidden shipped blocks stays.
    assert_eq!(
        out.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!tree.exists(&swap));
    assert_eq!(
        tree.read(&format!("{DISABLED}/.10_time.swp")),
        [0u8, 1, 2, 255]
    );
    assert_eq!(tree.mode(&format!("{DISABLED}/.10_time.swp")), 0o600);
    assert_eq!(tree.mode(DISABLED), 0o755);
    assert_eq!(
        tree.read(&format!("{CONF_D}/10_time")),
        b"[time]\ninterval=5\n"
    );
    assert_eq!(tree.mode(STORE), 0o700);
    let left = tree.json(&["check", "--id", "BAR-001"]);
    let severities: Vec<&str> = left["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["severity"].as_str().unwrap())
        .collect();
    assert_eq!(severities, ["info"]);

    // Fixing again changes nothing and writes no transaction.
    let before = tree.json(&["history"])["transactions"]
        .as_array()
        .unwrap()
        .len();
    tree.doctor(&["fix", "--yes", "--id", "BAR-001"]);
    assert_eq!(
        tree.json(&["history"])["transactions"]
            .as_array()
            .unwrap()
            .len(),
        before
    );

    let out = tree.doctor(&["undo"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(tree.read(&swap), [0u8, 1, 2, 255]);
    assert_eq!(tree.mode(&swap), 0o600);
    assert!(
        !tree.exists(DISABLED),
        "undo removes the directory the move made"
    );
    assert_eq!(
        tree.read(&format!("{CONF_D}/10_time")),
        b"[time]\ninterval=5"
    );
    let history = tree.json(&["history"]);
    assert_eq!(history["transactions"][0]["state"], "undone");
}

#[test]
fn a_stored_move_plan_refuses_a_source_whose_mode_changed() {
    let tree = Tree::new("plan-mode");
    let source = format!("{CONF_D}/20_x~");
    tree.file(&source, "[x]\n");
    std::fs::set_permissions(tree.host(&source), std::fs::Permissions::from_mode(0o644)).unwrap();
    let plan = tree.json(&["fix", "--dry-run", "--id", "BAR-001"]);
    assert_eq!(plan["changes"][0]["action"], "move");
    assert_eq!(plan["changes"][0]["mode"], "0644");
    let stored = tree.0.with_extension("plan.json");
    std::fs::write(&stored, serde_json::to_vec(&plan).unwrap()).unwrap();
    std::fs::set_permissions(tree.host(&source), std::fs::Permissions::from_mode(0o600)).unwrap();
    let out = tree.doctor(&["--json", "fix", "--plan", stored.to_str().unwrap(), "--yes"]);
    let _ = std::fs::remove_file(&stored);
    assert_eq!(out.status.code(), Some(3));
    assert!(String::from_utf8_lossy(&out.stdout).contains("changed"));
    assert_eq!(tree.read(&source), b"[x]\n");
    assert_eq!(tree.mode(&source), 0o600);
    assert!(!tree.exists(DISABLED) && !tree.exists(STORE));
}

#[test]
fn an_empty_user_folder_warns_and_tells_what_it_hides() {
    let tree = Tree::new("empty");
    std::fs::create_dir_all(tree.host(CONF_D)).unwrap();
    let report = tree.json(&["check", "--id", "BAR-001"]);
    let severities: Vec<&str> = report["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["severity"].as_str().unwrap())
        .collect();
    assert_eq!(severities, ["warning", "info"]);
    // With no shipped block there is nothing hidden.
    std::fs::remove_file(tree.host("/usr/share/i3xrocks/conf.d/80_time")).unwrap();
    let report = tree.json(&["check", "--id", "BAR-001"]);
    assert_eq!(report["findings"].as_array().unwrap().len(), 1);
    assert_eq!(report["findings"][0]["severity"], "warning");
}

#[test]
fn a_user_file_without_a_section_that_changes_every_later_block() {
    // The user's own folder: the setup file, then a file meant as a block
    // but written without its [section] line, then the clock.
    let tree = Tree::new("sectionless");
    tree.file(
        &format!("{CONF_D}/01_setup"),
        "command=/usr/share/i3xrocks/scripts/$BLOCK_NAME\nseparator_block_width=25\n",
    )
    .file(&format!("{CONF_D}/20_test"), "command=echo TEST\n")
    .file(&format!("{CONF_D}/40_time"), "[time]\ninterval=1\n");
    let warnings = |tree: &Tree| -> Vec<(String, u64, String, String)> {
        let report = tree.json(&["check", "--id", "BAR-001"]);
        report["findings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|f| f["severity"] == "warning")
            .map(|f| {
                (
                    f["evidence"][0]["path"].as_str().unwrap().to_owned(),
                    f["evidence"][0]["line"].as_u64().unwrap_or(0),
                    f["evidence"][1]["path"].as_str().unwrap_or("").to_owned(),
                    f["message"].as_str().unwrap().to_owned(),
                )
            })
            .collect()
    };
    let found = warnings(&tree);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(
        (found[0].0.as_str(), found[0].1, found[0].2.as_str()),
        (
            "/home/user/.config/regolith3/i3xrocks/conf.d/20_test",
            1,
            "/home/user/.config/regolith3/i3xrocks/conf.d/01_setup"
        )
    );
    assert!(found[0].3.contains("[time]"), "{found:?}");
    // With its section line the file is a block of its own.
    tree.file(&format!("{CONF_D}/20_test"), "[test]\ncommand=echo TEST\n");
    assert_eq!(warnings(&tree), []);
    // A new global no earlier file sets, or one no block comes after, is
    // left alone: setting globals is how i3xrocks is configured.
    tree.file(&format!("{CONF_D}/20_test"), "color=#ffffff\n");
    assert_eq!(warnings(&tree), []);
    tree.file(&format!("{CONF_D}/20_test"), "[test]\ncommand=echo TEST\n")
        .file(&format!("{CONF_D}/90_last"), "command=echo LAST\n");
    assert_eq!(warnings(&tree), []);
}

#[test]
fn a_taken_destination_leaves_only_that_move_to_the_user() {
    let tree = Tree::new("taken");
    tree.file(&format!("{CONF_D}/10_time"), "[time]\ninterval=5")
        .file(&format!("{CONF_D}/20_x~"), "[x]\n")
        .file(&format!("{DISABLED}/20_x~"), "older\n");
    let out = tree.doctor(&["--json", "fix", "--yes", "--id", "BAR-001"]);
    assert_eq!(out.status.code(), Some(1));
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let taken: Vec<&serde_json::Value> = report["manual"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["reason"] == "destination-exists")
        .collect();
    assert_eq!(taken.len(), 1, "{report}");
    assert_eq!(taken[0]["path"], format!("{CONF_D}/20_x~"));
    assert_eq!(report["skipped"], serde_json::json!([]));
    // Nothing is replaced; the newline fix still applies.
    assert_eq!(tree.read(&format!("{CONF_D}/20_x~")), b"[x]\n");
    assert_eq!(tree.read(&format!("{DISABLED}/20_x~")), b"older\n");
    assert_eq!(
        tree.read(&format!("{CONF_D}/10_time")),
        b"[time]\ninterval=5\n"
    );
}

#[test]
fn a_move_through_a_linked_folder_is_left_to_the_user() {
    let tree = Tree::new("linked");
    // ~/.config/regolith3 is a link into a dotfiles checkout.
    let checkout = "/home/user/dotfiles/regolith3";
    tree.file(
        &format!("{checkout}/i3xrocks/conf.d/10_time"),
        "[time]\ninterval=5",
    )
    .file(&format!("{checkout}/i3xrocks/conf.d/20_x~"), "[x]\n");
    std::fs::create_dir_all(tree.host("/home/user/.config")).unwrap();
    std::os::unix::fs::symlink(
        "../dotfiles/regolith3",
        tree.host("/home/user/.config/regolith3"),
    )
    .unwrap();
    let out = tree.doctor(&["--json", "fix", "--yes", "--id", "BAR-001"]);
    assert_eq!(out.status.code(), Some(1));
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let linked: Vec<&serde_json::Value> = report["manual"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["reason"] == "through-link")
        .collect();
    assert_eq!(linked.len(), 1, "{report}");
    assert_eq!(
        linked[0]["path"],
        "/home/user/.config/regolith3/i3xrocks/conf.d/20_x~"
    );
    // The text names the reason; running again leaves it again.
    let out = tree.doctor(&["fix", "--yes", "--id", "BAR-001"]);
    assert_eq!(out.status.code(), Some(1));
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("20_x~ (through-link)"), "{text}");
    // The leftover stays; the existing file is edited in the checkout.
    assert_eq!(
        tree.read(&format!("{checkout}/i3xrocks/conf.d/20_x~")),
        b"[x]\n"
    );
    assert!(!tree.exists(&format!("{checkout}/i3xrocks/disabled")));
    assert_eq!(
        tree.read(&format!("{checkout}/i3xrocks/conf.d/10_time")),
        b"[time]\ninterval=5\n"
    );
}

/// The head of the sway bar configuration that Regolith's packages ship:
/// the look's colours and symbols laid over the theme and the icon set.
const REGOLITH_LOOK_CONFIG: &str = "\
[theme]
theme = \"semi-native\"
regolith_look = true

[icons]
icons = \"awesome4\"
regolith_look = true

[[block]]
block = \"time\"
";

#[test]
fn the_sway_bar_configuration_may_follow_the_regolith_look() {
    let tree = Tree::new("look");
    let partial = "/usr/share/regolith/sway/config.d/70_bar_i3status-rs";
    let config = "/etc/regolith/i3status-rust/config.toml";
    tree.file(
        "/usr/share/wayland-sessions/regolith-wayland.desktop",
        "[Desktop Entry]\nName=Regolith on Wayland\n",
    )
    .file(
        "/var/lib/dpkg/status",
        "Package: regolith-sway-i3status-rs\nStatus: install ok installed\nArchitecture: all\nVersion: 1\n\n",
    )
    .file(
        "/var/lib/dpkg/info/regolith-sway-i3status-rs.list",
        format!("{partial}\n"),
    )
    .file(
        partial,
        format!("bar {{\n  status_command i3status-rs {config}\n}}\n"),
    )
    .file(
        "/usr/share/i3status-rust/themes/semi-native.toml",
        "idle_bg = \"#000000\"\n",
    )
    .file(
        "/usr/share/i3status-rust/icons/awesome4.toml",
        "time = \"T\"\n",
    );
    let check = |text: &str| -> (i32, Vec<String>) {
        tree.file(config, text);
        let out = tree.doctor(&["--json", "check", "--id", "BAR-005"]);
        let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let messages = doc["findings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["message"].as_str().unwrap().to_owned())
            .collect();
        (out.status.code().unwrap(), messages)
    };
    assert_eq!(check(REGOLITH_LOOK_CONFIG), (0, vec![]));
    assert_eq!(
        check(&REGOLITH_LOOK_CONFIG.replace("= true", "= false")),
        (0, vec![])
    );
    // A value that is not a boolean is refused, as Regolith's build refuses it.
    let (code, messages) = check(&REGOLITH_LOOK_CONFIG.replacen("= true", "= \"on\"", 1));
    assert_eq!(code, 2);
    assert_eq!(
        messages,
        [format!(
            "i3status-rs refuses the configuration {config}: `theme.regolith_look` must be true or false; the sway bar shows one error line and no blocks"
        )]
    );
    // A misspelt key is still unknown.
    let misspelt = REGOLITH_LOOK_CONFIG.replacen("regolith_look", "regolith-look", 1);
    let (code, messages) = check(&misspelt);
    assert_eq!(code, 2);
    assert!(
        messages[0].contains("unknown field `regolith-look` in `theme`"),
        "{messages:?}"
    );
}

#[test]
fn a_rofication_block_without_its_daemon_is_reported() {
    // i3status-rs's built-in rofication block reads rofication-daemon's
    // socket; without the daemon the bar shows "Failed to connect to
    // socket". Regolith's own configuration guards the block with an
    // if_command, which hides it instead.
    let tree = Tree::new("rofication-block");
    let partial = "/usr/share/regolith/sway/config.d/70_bar_i3status-rs";
    // An older or copied configuration without the guard.
    let config = "/etc/regolith/i3status-rust/config.toml";
    tree.file(
        "/usr/share/wayland-sessions/regolith-wayland.desktop",
        "[Desktop Entry]\nName=Regolith on Wayland\n",
    )
    .file(
        "/var/lib/dpkg/status",
        "Package: regolith-sway-i3status-rs\nStatus: install ok installed\nArchitecture: all\nVersion: 1\n\n",
    )
    .file(
        "/var/lib/dpkg/info/regolith-sway-i3status-rs.list",
        format!("{partial}\n"),
    )
    .file(
        partial,
        format!("bar {{\n  status_command i3status-rs {config}\n}}\n"),
    )
    .file(
        "/usr/share/i3status-rust/themes/semi-native.toml",
        "idle_bg = \"#000000\"\n",
    )
    .file(
        "/usr/share/i3status-rust/icons/awesome4.toml",
        "time = \"T\"\n",
    )
    .file(
        config,
        "[theme]\ntheme = \"semi-native\"\n\n[icons]\nicons = \"awesome4\"\n\n[[block]]\nblock = \"rofication\"\ninterval = 1\nsocket_path = \"/tmp/rofi_notification_daemon\"\n\n[[block]]\nblock = \"rofication\"\nif_command = \"command -v rofication-daemon\"\n\n[[block]]\nblock = \"time\"\n",
    );
    let found = |tree: &Tree| -> Vec<(String, String, u64)> {
        let doc = tree.json(&["check", "--id", "BAR-002", "--session", "sway"]);
        doc["findings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| {
                (
                    f["message"].as_str().unwrap().to_owned(),
                    f["fixes"][0]["summary"].as_str().unwrap().to_owned(),
                    f["evidence"][0]["line"].as_u64().unwrap(),
                )
            })
            .collect()
    };
    let list = found(&tree);
    assert_eq!(list.len(), 1, "{list:?}");
    assert_eq!(list[0].2, 7, "{list:?}");
    assert!(
        list[0]
            .0
            .contains("rofication-daemon, which is not installed"),
        "{list:?}"
    );
    assert!(list[0].1.contains("if_command"), "{list:?}");
    // With the daemon installed, nothing.
    tree.file("/usr/bin/rofication-daemon", "#!/bin/sh\n");
    std::fs::set_permissions(
        tree.host("/usr/bin/rofication-daemon"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    assert_eq!(found(&tree), []);
}

#[test]
fn the_sway_bar_program_is_versioned_from_its_package() {
    let tree = Tree::new("program");
    let binary = "/usr/bin/i3status-rs";
    tree.file(
        "/usr/share/wayland-sessions/regolith-wayland.desktop",
        "[Desktop Entry]\nName=Regolith on Wayland\n",
    )
    .file(
        "/etc/regolith/sway/config",
        "include /usr/share/regolith/sway/config.d/*\n",
    )
    .file(
        "/usr/share/regolith/sway/config.d/70_bar_i3status-rs",
        "bar {\n  status_command i3status-rs /etc/regolith/i3status-rust/config.toml\n}\n",
    )
    .file("/etc/regolith/i3status-rust/config.toml", "")
    .file(binary, "")
    .file("/var/lib/dpkg/info/i3status-rs.list", format!("{binary}\n"));
    std::fs::set_permissions(tree.host(binary), std::fs::Permissions::from_mode(0o755)).unwrap();
    let status = |version: &str| {
        tree.file(
            "/var/lib/dpkg/status",
            format!("Package: i3status-rs\nStatus: install ok installed\nArchitecture: amd64\nVersion: {version}\n\n"),
        );
    };

    status("0.32.1-2-1regolith-resolute");
    let doc = tree.json(&["bar", "--session", "sway"]);
    assert_eq!(
        doc["sway"]["program"],
        serde_json::json!({
            "command": "i3status-rs",
            "path": binary,
            "package": "i3status-rs",
            "version": "0.32.1",
            "version_source": "package",
            "doctor": false
        })
    );
    let doc = tree.json(&["check", "--id", "BAR-006", "--id", "BAR-007"]);
    assert_eq!(
        doc["skipped"],
        serde_json::json!([{ "id": "BAR-006", "reason": "needs-programs" }])
    );
    let findings = doc["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0]["id"], "BAR-007");
    assert_eq!(findings[0]["severity"], "warning");
    let message = findings[0]["message"].as_str().unwrap();
    assert!(
        message.contains("0.32.1") && message.contains("the package i3status-rs"),
        "{message}"
    );
    assert_eq!(findings[0]["evidence"][0]["path"], binary);

    // Regolith's 0.40.0: the Debian upstream part carries a revision.
    status("0.40.0-4-1regolith-resolute");
    let doc = tree.json(&["bar", "--session", "sway"]);
    assert_eq!(doc["sway"]["program"]["version"], "0.40.0");
    assert_eq!(doc["sway"]["program"]["doctor"], true);
    let doc = tree.json(&["check", "--id", "BAR-007"]);
    assert_eq!(doc["findings"], serde_json::json!([]));

    // A binary no package owns is not asked under another root.
    tree.file("/var/lib/dpkg/info/i3status-rs.list", "");
    let doc = tree.json(&["bar", "--session", "sway"]);
    let program = &doc["sway"]["program"];
    assert_eq!(program["path"], binary);
    assert_eq!(
        (
            &program["package"],
            &program["version"],
            &program["version_source"],
            &program["doctor"]
        ),
        (
            &serde_json::Value::Null,
            &serde_json::Value::Null,
            &serde_json::Value::Null,
            &serde_json::Value::Null
        )
    );

    // Another bar program: no status program at all.
    tree.file(
        "/usr/share/regolith/sway/config.d/70_bar_i3status-rs",
        "bar {\n  status_command i3status\n}\n",
    );
    let doc = tree.json(&["bar", "--session", "sway"]);
    assert_eq!(doc["sway"]["program"], serde_json::Value::Null);
}

fn text(out: &Output) -> String {
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn bar_text_shows_what_i3xrocks_reads_and_loads() {
    let tree = Tree::new("text-i3");
    // A last line without a newline, then a file i3xrocks refuses: the
    // shipped folder is read after the user's.
    tree.file(
        &format!("{CONF_D}/10_a"),
        "label=x\n[a]\ninstance=one\nlost",
    )
    .file(&format!("{CONF_D}/20_b"), " # indented\n")
    .file(&format!("{CONF_D}/30_c"), "[c]\n");
    assert_eq!(
        text(&tree.doctor(&["bar", "--session", "i3"])),
        "i3: i3xrocks -u ~/.config/regolith3/i3xrocks/conf.d -d /usr/share/i3xrocks/conf.d\n  reads /home/user/.config/regolith3/i3xrocks/conf.d, then /usr/share/i3xrocks/conf.d\n  loaded /home/user/.config/regolith3/i3xrocks/conf.d/10_a\n    line 4 has no newline and is lost\n  failed /home/user/.config/regolith3/i3xrocks/conf.d/20_b at line 1: syntax\n  not read /home/user/.config/regolith3/i3xrocks/conf.d/30_c\n  loaded /usr/share/i3xrocks/conf.d/01_setup\n  loaded /usr/share/i3xrocks/conf.d/80_time\n  [a] /home/user/.config/regolith3/i3xrocks/conf.d/10_a:2\n    instance=one\n    label=x\n    name=a\n  [time] /usr/share/i3xrocks/conf.d/80_time:1\n    command=/usr/share/i3xrocks/scripts/$BLOCK_NAME\n    interval=1\n    name=time\n"
    );
    // A file nobody may read (the tests do not run as root) and no shipped
    // folder: the bar is the error entry alone.
    let tree = Tree::new("text-i3-fatal");
    std::fs::remove_dir_all(tree.host("/usr/share/i3xrocks")).unwrap();
    tree.file(&format!("{CONF_D}/10_a"), "[a]\n");
    std::fs::set_permissions(
        tree.host(&format!("{CONF_D}/10_a")),
        std::fs::Permissions::from_mode(0o000),
    )
    .unwrap();
    assert_eq!(
        text(&tree.doctor(&["bar", "--session", "i3"])),
        "i3: i3xrocks -u ~/.config/regolith3/i3xrocks/conf.d -d /usr/share/i3xrocks/conf.d\n  reads /home/user/.config/regolith3/i3xrocks/conf.d\n  failed /home/user/.config/regolith3/i3xrocks/conf.d/10_a: unreadable\n  the bar shows a single error entry\n"
    );
    // With a snapshot, the bar is read from the files alone.
    let snap = Tree::new("text-i3-snap");
    snap.file(
        "/snapshot.json",
        r#"{"schema_version": 1, "session": null, "socket": null, "probes": {}}"#,
    );
    let out = tree.doctor(&["--snapshot", snap.0.to_str().unwrap(), "bar"]);
    assert_eq!(
        text(&out),
        "i3: i3xrocks -u ~/.config/regolith3/i3xrocks/conf.d -d /usr/share/i3xrocks/conf.d\n  reads /home/user/.config/regolith3/i3xrocks/conf.d\n  failed /home/user/.config/regolith3/i3xrocks/conf.d/10_a: unreadable\n  the bar shows a single error entry\nsway: /etc/regolith/i3status-rust/config.toml (missing)\n  program: the status command does not start i3status-rs\n"
    );
    // An unreadable session file still fails the sway bar lookup.
    let locked = Tree::new("text-sway-locked");
    std::fs::set_permissions(
        locked.host("/usr/share/xsessions/regolith-x11.desktop"),
        std::fs::Permissions::from_mode(0o000),
    )
    .unwrap();
    let out = locked.doctor(&["bar", "--session", "sway"]);
    assert_eq!(out.status.code(), Some(3));
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "regolith-doctor: cannot read `/usr/share/xsessions/regolith-x11.desktop`: Permission denied (os error 13)\n"
    );
    // A command that is not the shipped form is not modelled.
    let tree = Tree::new("text-i3-other");
    tree.file(
        "/home/user/.config/regolith3/Xresources",
        "wm.bar.status_command: i3status\n",
    );
    assert_eq!(
        text(&tree.doctor(&["bar", "--session", "i3"])),
        "i3: the status command is not the shipped i3xrocks form; not modelled\n"
    );
}

#[test]
fn bar_skips_unreadable_user_resources() {
    let locked = Tree::new("text-i3-locked");
    let args = ["--json", "bar", "--session", "i3"];
    let without_resources = locked.doctor(&args);
    assert_eq!(without_resources.status.code(), Some(0));
    locked.file(
        "/home/user/.config/regolith3/Xresources",
        "wm.bar.status_command: i3status\n",
    );
    std::fs::set_permissions(
        locked.host("/home/user/.config/regolith3/Xresources"),
        std::fs::Permissions::from_mode(0o000),
    )
    .unwrap();
    let out = locked.doctor(&args);
    assert_eq!(out.status.code(), Some(0));
    assert!(out.stderr.is_empty());
    assert_eq!(out.stdout, without_resources.stdout);
}

#[test]
fn bar_text_shows_the_sway_configuration_its_program_and_its_blocks() {
    let tree = Tree::new("text-sway");
    let binary = "/usr/bin/i3status-rs";
    let config = "/etc/regolith/i3status-rust/config.toml";
    let partial = "/usr/share/regolith/sway/config.d/70_bar_i3status-rs";
    tree.file(
        "/usr/share/wayland-sessions/regolith-wayland.desktop",
        "[Desktop Entry]\nName=Regolith on Wayland\n",
    )
    .file(
        "/etc/regolith/sway/config",
        "include /usr/share/regolith/sway/config.d/*\n",
    )
    .file(
        partial,
        format!("bar {{\n  status_command i3status-rs {config}\n}}\n"),
    )
    .file(
        config,
        "[[block]]\nblock = \"time\"\n\n[[block]]\nblock = \"battery\"\n",
    )
    .file(binary, "")
    .file("/var/lib/dpkg/info/i3status-rs.list", format!("{binary}\n"))
    .file(
        "/var/lib/dpkg/status",
        "Package: i3status-rs\nStatus: install ok installed\nArchitecture: amd64\nVersion: 0.40.0-4-1regolith-resolute\n\n",
    );
    std::fs::set_permissions(tree.host(binary), std::fs::Permissions::from_mode(0o755)).unwrap();
    let sway = || text(&tree.doctor(&["bar", "--session", "sway"]));
    assert_eq!(
        sway(),
        "sway: /etc/regolith/i3status-rust/config.toml (loaded)\n  program: i3status-rs -> /usr/bin/i3status-rs, version 0.40.0 from the package i3status-rs, has --doctor\n  time (block 1, line 1)\n  battery (block 2, line 4)\n"
    );
    let doc = tree.json(&["bar", "--session", "sway"]);
    assert_eq!(
        (
            &doc["sway"]["outcome"],
            &doc["sway"]["error"],
            &doc["sway"]["blocks"][1]
        ),
        (
            &serde_json::json!("loaded"),
            &serde_json::Value::Null,
            &serde_json::json!({ "block": "battery", "index": 1, "line": 4, "settings": {} })
        )
    );
    // An older version, without --doctor; then one no package owns.
    tree.file(
        "/var/lib/dpkg/status",
        "Package: i3status-rs\nStatus: install ok installed\nArchitecture: amd64\nVersion: 0.32.1-2-1regolith-resolute\n\n",
    );
    assert_eq!(
        sway(),
        "sway: /etc/regolith/i3status-rust/config.toml (loaded)\n  program: i3status-rs -> /usr/bin/i3status-rs, version 0.32.1 from the package i3status-rs, no --doctor\n  time (block 1, line 1)\n  battery (block 2, line 4)\n"
    );
    tree.file("/var/lib/dpkg/info/i3status-rs.list", "");
    std::fs::remove_file(tree.host(binary)).unwrap();
    assert_eq!(
        sway(),
        "sway: /etc/regolith/i3status-rust/config.toml (loaded)\n  program: i3status-rs -> not found, version unknown, --doctor unknown\n  time (block 1, line 1)\n  battery (block 2, line 4)\n"
    );
    // A configuration i3status-rs refuses, at a line and as a whole.
    tree.file(config, "[theme]\nregolith_look = \"on\"\n");
    assert_eq!(
        sway(),
        "sway: /etc/regolith/i3status-rust/config.toml (refused)\n  program: i3status-rs -> not found, version unknown, --doctor unknown\n  /etc/regolith/i3status-rust/config.toml:1: `theme.regolith_look` must be true or false\n"
    );
    assert_eq!(
        tree.json(&["bar", "--session", "sway"])["sway"]["error"],
        serde_json::json!({
            "path": config,
            "line": 1,
            "message": "`theme.regolith_look` must be true or false"
        })
    );
    // The tests do not run as root, so the file cannot be read.
    std::fs::set_permissions(tree.host(config), std::fs::Permissions::from_mode(0o000)).unwrap();
    assert_eq!(
        sway(),
        "sway: /etc/regolith/i3status-rust/config.toml (refused)\n  program: i3status-rs -> not found, version unknown, --doctor unknown\n  /etc/regolith/i3status-rust/config.toml: Failed to read file: /etc/regolith/i3status-rust/config.toml\n"
    );
    std::fs::remove_file(tree.host(config)).unwrap();
    assert_eq!(
        sway(),
        "sway: /etc/regolith/i3status-rust/config.toml (missing)\n  program: i3status-rs -> not found, version unknown, --doctor unknown\n"
    );
    // Another status program.
    tree.file(partial, "bar {\n  status_command i3status\n}\n");
    assert_eq!(
        sway(),
        "sway: /etc/regolith/i3status-rust/config.toml (missing)\n  program: the status command does not start i3status-rs\n"
    );
}
