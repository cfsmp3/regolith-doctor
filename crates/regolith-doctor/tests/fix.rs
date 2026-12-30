//! End-to-end tests of `fix`, `undo` and `history` on trees built at run
//! time.

use std::collections::BTreeMap;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const ARCHIVE: &str = "https://archive.regolith-desktop.com";
const LIST: &str = "/etc/apt/sources.list.d/regolith.list";
const KEYRING: &str = "/usr/share/keyrings/regolith-archive-keyring.gpg";
const STATE: &str = "var/lib/regolith-doctor";

/// A system tree, removed on drop.
struct Tree(PathBuf);

impl Tree {
    /// An Ubuntu 26.04 tree with Regolith 3.5 installed on amd64.
    fn ubuntu(name: &str) -> Self {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("fix-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let tree = Tree(dir);
        tree.file(
            "/etc/os-release",
            "ID=ubuntu\nVERSION_ID=\"26.04\"\nVERSION_CODENAME=resolute\n",
        )
        .file("/etc/regolith/version", "REGOLITH_VERSION=3.5\n")
        .file(
            "/var/lib/dpkg/status",
            "Package: dpkg\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.23.7\n",
        );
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

    fn read(&self, path: &str) -> String {
        String::from_utf8(std::fs::read(self.host(path)).unwrap()).unwrap()
    }

    fn with_keyring(&self) -> &Self {
        self.file(KEYRING, doctor_checks::data::ARCHIVE_KEYRING)
    }

    fn mode(&self, path: &str) -> u32 {
        std::fs::metadata(self.host(path))
            .unwrap()
            .permissions()
            .mode()
            & 0o7777
    }

    fn doctor(&self, args: &[&str], answers: impl AsRef<[u8]>) -> Output {
        let mut child = Command::new(env!("CARGO_BIN_EXE_regolith-doctor"))
            .arg("--root")
            .arg(&self.0)
            .args(args)
            .env_clear()
            // Under a coverage run, the profile file of the instrumented binary.
            .envs(std::env::var_os("LLVM_PROFILE_FILE").map(|v| ("LLVM_PROFILE_FILE", v)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(answers.as_ref())
            .unwrap();
        child.wait_with_output().unwrap()
    }

    fn json(&self, args: &[&str]) -> (i32, serde_json::Value) {
        let mut all = vec!["--json"];
        all.extend_from_slice(args);
        let out = self.doctor(&all, "");
        let json = serde_json::from_slice(&out.stdout).unwrap_or(serde_json::Value::Null);
        (out.status.code().unwrap(), json)
    }

    /// Every file outside the state directory, with its mode and bytes.
    fn snapshot(&self) -> BTreeMap<PathBuf, (u32, Vec<u8>)> {
        fn walk(dir: &Path, root: &Path, out: &mut BTreeMap<PathBuf, (u32, Vec<u8>)>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                let relative = path.strip_prefix(root).unwrap().to_owned();
                if relative == Path::new(STATE) {
                    continue;
                }
                let meta = std::fs::symlink_metadata(&path).unwrap();
                if meta.is_dir() {
                    walk(&path, root, out);
                } else {
                    let mode = meta.permissions().mode() & 0o7777;
                    out.insert(relative, (mode, std::fs::read(&path).unwrap()));
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(&self.0, &self.0, &mut out);
        out
    }

    fn has_state(&self) -> bool {
        self.host(STATE).exists()
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn entry(suite: &str) -> String {
    format!("# Regolith\ndeb [arch=amd64] {ARCHIVE}/ubuntu/stable {suite} v3.4 # mine\n")
}

fn signed_entry(suite: &str) -> String {
    entry(suite).replace("[arch=amd64]", &format!("[arch=amd64 signed-by={KEYRING}]"))
}

#[test]
fn a_dry_run_prints_a_patch_and_writes_nothing() {
    let tree = Tree::ubuntu("dry-run");
    tree.with_keyring().file(LIST, signed_entry("plucky"));
    let before = tree.snapshot();
    let out = tree.doctor(&["fix", "--dry-run"], "");
    assert_eq!(out.status.code(), Some(1));
    let patch = String::from_utf8(out.stdout).unwrap();
    assert_eq!(
        patch,
        format!(
            "--- a/etc/apt/sources.list.d/regolith.list\n+++ b/etc/apt/sources.list.d/regolith.list\n@@ -1,2 +1,2 @@\n # Regolith\n-deb [arch=amd64 signed-by={KEYRING}] {ARCHIVE}/ubuntu/stable plucky v3.4 # mine\n+deb [arch=amd64 signed-by={KEYRING}] {ARCHIVE}/ubuntu/stable resolute v3.5 # mine\n"
        )
    );
    let (code, plan) = tree.json(&["fix", "--dry-run"]);
    assert_eq!(code, 1);
    assert_eq!(plan["schema_version"], 1);
    assert_eq!(plan["changes"][0]["path"], LIST);
    assert_eq!(plan["changes"][0]["action"], "edit");
    assert_eq!(plan["changes"][0]["ids"], serde_json::json!(["APT-001"]));
    assert_eq!(
        plan["changes"][0]["before_sha256"].as_str().unwrap().len(),
        64
    );
    assert_eq!(plan["manual"], serde_json::json!([]));
    assert_eq!(tree.snapshot(), before);
    assert!(!tree.has_state());
}

#[test]
fn a_regolith_switch_pin_can_be_disabled_and_restored_byte_for_byte() {
    use doctor_core::apt_state::{list_path, release_paths};

    let tree = Tree::ubuntu("downgrade-pin");
    let uri = format!("{ARCHIVE}/ubuntu/stable");
    let switch = "/etc/apt/preferences.d/regolith-switch.pref";
    let disabled = "/etc/apt/preferences.d/regolith-switch.pref.disabled";
    let custom = "/etc/apt/preferences.d/99custom.pref";
    let pin = b"# Preserve this comment\r\nPackage: *\r\nPin: release o=Regolith\r\nPin-Priority: 1001\r\n";
    tree.file(LIST, signed_entry("resolute"))
        .file(&release_paths(&uri, "resolute")[1], "Origin: Regolith\n")
        .file(
            &list_path(&uri, "resolute", "v3.4", "amd64"),
            "Package: regolith-desktop\nVersion: 1\n",
        )
        .file(switch, pin);
    let before = tree.snapshot();
    let dry_run = ["fix", "--dry-run", "--id", "APT-013"];
    let out = tree.doctor(&dry_run, "");
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(
        stdout(&out),
        format!(
            "diff --git a{switch} b{disabled}\nsimilarity index 100%\nrename from {}\nrename to {}\n",
            switch.trim_start_matches('/'),
            disabled.trim_start_matches('/')
        )
    );
    assert_eq!(tree.snapshot(), before);
    assert!(!tree.has_state());

    let out = tree.doctor(&["fix", "--yes", "--id", "APT-013"], "");
    assert!(out.status.success(), "{out:?}");
    assert!(!tree.host(switch).exists());
    assert_eq!(std::fs::read(tree.host(disabled)).unwrap(), pin);
    assert_eq!(tree.json(&dry_run).0, 0);
    assert_eq!(tree.json(&["undo"]).0, 0);
    assert_eq!(tree.snapshot(), before);

    std::fs::rename(tree.host(switch), tree.host(custom)).unwrap();
    let before = tree.snapshot();
    let out = tree.doctor(&dry_run, "");
    assert_eq!((out.status.code(), stdout(&out).as_str()), (Some(1), ""));
    let (_, plan) = tree.json(&dry_run);
    assert_eq!(plan["changes"], serde_json::json!([]));
    let manual = plan["manual"].as_array().unwrap();
    assert_eq!(manual.len(), 1, "{plan}");
    assert_eq!(manual[0]["id"], "APT-013");
    assert_eq!(manual[0]["path"], custom);
    let text = stderr(&out);
    assert_eq!(text.lines().count(), 1, "{text}");
    assert!(
        text.starts_with(&format!("manual APT-013 {custom}:3 ")),
        "{text}"
    );
    assert_eq!(tree.snapshot(), before);
}

#[test]
fn masking_a_returned_bar_block_creates_an_empty_file_and_can_be_undone() {
    let tree = Tree::ubuntu("bar-mask");
    let user = "/home/user/.config/regolith3/i3xrocks/conf.d";
    let shipped = "/usr/share/i3xrocks/conf.d/80_brightness";
    let mask = format!("{user}/80_brightness");
    tree.file(
        "/usr/share/xsessions/regolith-x11.desktop",
        "[Desktop Entry]\nName=Regolith on X11\n",
    )
    .file(
        "/usr/share/wayland-sessions/regolith-wayland.desktop",
        "[Desktop Entry]\nName=Regolith on Wayland\n",
    )
    .file(
        "/var/lib/dpkg/status",
        "Package: regolith-session-flashback\nStatus: install ok installed\nVersion: 1\n\nPackage: regolith-session-sway\nStatus: install ok installed\nVersion: 1\n",
    )
    .file("/usr/bin/i3xrocks", "user directory %s and directory %s")
    .file(&format!("{user}/01_setup"), "interval=3\n")
    .file(shipped, "[brightness]\n");

    let dry = tree.doctor(
        &[
            "--home",
            "/home/user",
            "fix",
            "--dry-run",
            "--id",
            "BAR-008",
        ],
        "",
    );
    assert_eq!(dry.status.code(), Some(1), "{}", stderr(&dry));
    assert_eq!(
        stdout(&dry),
        format!("diff --git a{mask} b{mask}\nnew file mode 100644\n")
    );
    assert!(!tree.host(&mask).exists());
    let (code, applied) = tree.json(&["--home", "/home/user", "fix", "--yes", "--id", "BAR-008"]);
    assert_eq!(code, 0, "{applied}");
    assert_eq!(tree.read(&mask), "");
    assert_eq!(tree.mode(&mask), 0o644);
    assert_eq!(tree.read(shipped), "[brightness]\n");
    assert_eq!(
        tree.json(&["--home", "/home/user", "check", "--id", "BAR-008"])
            .1["findings"],
        serde_json::json!([])
    );
    let (code, undone) = tree.json(&["--home", "/home/user", "undo"]);
    assert_eq!((code, undone["state"].as_str()), (0, Some("undone")));
    assert!(!tree.host(&mask).exists());
    assert_eq!(tree.read(shipped), "[brightness]\n");
}

#[test]
fn migrating_an_empty_partial_keeps_both_creates_in_the_patch() {
    let tree = Tree::ubuntu("partial-create");
    let old = "/home/user/.config/regolith2/i3/config.d";
    let new = "/home/user/.config/regolith3/i3/config.d";
    let empty = format!("{new}/31_reserved");
    let keys = format!("{new}/32_shortcut");
    tree.file(
        "/var/lib/dpkg/status",
        "Package: regolith-session-flashback\nStatus: install ok installed\nVersion: 1\n",
    )
    .file(
        "/etc/regolith/i3/config",
        "include ~/.config/regolith3/i3/config.d/*\n",
    )
    .file(&format!("{old}/31_reserved"), "")
    .file(&format!("{old}/32_shortcut"), "bindsym Mod4+F10 nop\n");
    let args = [
        "--home",
        "/home/user",
        "fix",
        "--dry-run",
        "--id",
        "CFG-003",
    ];
    let (code, plan) = tree.json(&args);
    assert_eq!(code, 1, "{plan}");
    let changes = plan["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 2, "{plan}");
    for (change, path) in changes.iter().zip([&empty, &keys]) {
        assert_eq!(change["path"], path.as_str());
        assert_eq!(change["action"], "create");
    }
    let patch = stdout(&tree.doctor(&args, ""));
    assert!(
        patch.contains(&format!(
            "diff --git a{empty} b{empty}\nnew file mode 100644\n"
        )),
        "{patch}"
    );
    assert!(
        patch.contains(&format!("diff --git a{keys} b{keys}\n")),
        "{patch}"
    );
    assert!(patch.contains("+bindsym Mod4+F10 nop\n"), "{patch}");
}

#[test]
fn fix_undo_and_history() {
    let tree = Tree::ubuntu("cycle");
    tree.with_keyring().file(LIST, signed_entry("plucky"));
    std::fs::set_permissions(tree.host(LIST), std::fs::Permissions::from_mode(0o640)).unwrap();
    let before = tree.snapshot();
    let (code, applied) = tree.json(&["fix", "--yes"]);
    assert_eq!(code, 0);
    let txid = applied["transaction"].as_str().unwrap().to_owned();
    assert!(
        txid.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    );
    assert_eq!(
        tree.read(LIST),
        signed_entry("resolute").replace("v3.4", "v3.5")
    );
    assert_eq!(tree.mode(LIST), 0o640);
    assert_eq!(tree.mode(&format!("/{STATE}")), 0o700);
    // Nothing is left to do the second time.
    let (code, again) = tree.json(&["fix", "--yes"]);
    assert_eq!((code, &again["transaction"]), (0, &serde_json::Value::Null));
    let (_, history) = tree.json(&["history"]);
    assert_eq!(
        history["transactions"],
        serde_json::json!([{ "txid": txid, "state": "applied", "ids": ["APT-001"], "paths": [LIST] }])
    );
    let (code, undone) = tree.json(&["undo"]);
    assert_eq!((code, undone["state"].as_str()), (0, Some("undone")));
    assert_eq!(tree.snapshot(), before);
    let (_, history) = tree.json(&["history"]);
    assert_eq!(history["transactions"][0]["state"], "undone");
    let (code, refused) = tree.json(&["undo", &txid]);
    assert_eq!((code, &refused["error"]["reason"]), (3, &"changed".into()));
}

#[test]
fn guided_fixes_follow_the_answers() {
    let tree = Tree::ubuntu("answers");
    let line = format!("deb [trusted=yes] {ARCHIVE}/ubuntu/stable plucky v3.5\n");
    tree.file(LIST, &line);
    // The suite fix first, then the option fix: decline one, accept one.
    let out = tree.doctor(&["--json", "fix"], "n\nYES\n");
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        tree.read(LIST),
        format!("deb {ARCHIVE}/ubuntu/stable plucky v3.5\n")
    );
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["skipped"][0]["id"], "APT-001");
    assert_eq!(report["skipped"][0]["reason"], "declined");
    let prompts = String::from_utf8(out.stderr).unwrap();
    assert_eq!(prompts.matches("Apply this fix? [y/N]").count(), 2);
    // The end of input declines.
    let out = tree.doctor(&["fix"], "");
    assert_eq!(out.status.code(), Some(1));
    assert!(tree.read(LIST).contains("plucky"));
}

#[test]
fn a_plan_whose_file_changed_is_refused() {
    let tree = Tree::ubuntu("stale-plan");
    tree.file(LIST, entry("plucky"));
    let out = tree.doctor(&["--json", "fix", "--dry-run"], "");
    let plan = tree.host("/plan.json");
    std::fs::write(&plan, &out.stdout).unwrap();
    tree.file(LIST, entry("plucky") + "# edited after the plan\n");
    let (code, refused) = tree.json(&["fix", "--yes", "--plan", plan.to_str().unwrap()]);
    assert_eq!(code, 3);
    assert_eq!(refused["error"]["reason"], "changed");
    assert_eq!(refused["error"]["paths"], serde_json::json!([LIST]));
    assert!(tree.read(LIST).contains("plucky"));
    assert!(!tree.has_state());
    // The plan applies to the tree it was made for.
    tree.file(LIST, entry("plucky"));
    let (code, applied) = tree.json(&["fix", "--yes", "--plan", plan.to_str().unwrap()]);
    assert_eq!(code, 0, "{applied}");
    assert!(tree.read(LIST).contains("resolute"));
}

fn rfkill_tree(name: &str) -> Tree {
    let tree = Tree::ubuntu(name);
    tree.file(
        "/usr/share/xsessions/regolith-x11.desktop",
        "[Desktop Entry]\nName=Regolith on X11\n",
    )
    .file(
        "/var/lib/dpkg/status",
        "Package: regolith-session-flashback\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.0-1regolith-resolute\n",
    )
    .file("/sys/class/rfkill/rfkill0/type", "wlan\n")
    .file("/usr/libexec/gsd-rfkill", "")
    .file(
        "/usr/lib/systemd/user/gnome-session@regolith-x11.target",
        "[Unit]\nWants=org.gnome.SettingsDaemon.Rfkill.target\n",
    )
    .file(
        "/usr/lib/systemd/user/org.gnome.SettingsDaemon.Rfkill.target",
        "[Unit]\nWants=org.gnome.SettingsDaemon.Rfkill.service\n",
    )
    .file(
        "/usr/lib/systemd/user/org.gnome.SettingsDaemon.Rfkill.service",
        "[Service]\nExecStart=/usr/libexec/gsd-rfkill\n",
    );
    tree
}

#[test]
fn home_rfkill_masks_are_removed_and_undo_restores_the_link_targets() {
    let tree = rfkill_tree("rfkill-home-mask");
    let dir = "/home/user/.config/systemd/user";
    std::fs::create_dir_all(tree.host(dir)).unwrap();
    for suffix in ["service", "target"] {
        let path = format!("{dir}/org.gnome.SettingsDaemon.Rfkill.{suffix}");
        let host = tree.host(&path);
        std::os::unix::fs::symlink("/dev/null", &host).unwrap();
        let original = std::fs::read_link(&host).unwrap();
        let (code, plan) = tree.json(&[
            "--home",
            "/home/user",
            "fix",
            "--dry-run",
            "--id",
            "SES-022",
        ]);
        assert_eq!(code, 1, "{plan}");
        assert_eq!(plan["changes"].as_array().unwrap().len(), 1, "{plan}");
        assert_eq!(plan["changes"][0]["path"], path);
        assert_eq!(plan["changes"][0]["action"], "remove");
        assert_eq!(plan["manual"], serde_json::json!([]));
        assert_eq!(std::fs::read_link(&host).unwrap(), original);
        let (code, result) =
            tree.json(&["--home", "/home/user", "fix", "--id", "SES-022", "--yes"]);
        assert_eq!(code, 0, "{result}");
        assert!(host.symlink_metadata().is_err(), "{result}");
        let (code, result) = tree.json(&["--home", "/home/user", "undo"]);
        assert_eq!(code, 0, "{result}");
        assert_eq!(std::fs::read_link(&host).unwrap(), original);
        std::fs::remove_file(host).unwrap();
    }
}

#[test]
fn empty_home_rfkill_masks_and_system_masks_have_only_manual_advice() {
    let tree = rfkill_tree("rfkill-manual-mask");
    let home = "/home/user/.config/systemd/user/org.gnome.SettingsDaemon.Rfkill.service";
    let system = "/etc/systemd/user/org.gnome.SettingsDaemon.Rfkill.service";
    std::fs::create_dir_all(tree.host("/etc/systemd/user")).unwrap();
    for path in [home, system] {
        if path == home {
            tree.file(path, "");
        } else {
            std::os::unix::fs::symlink("/dev/null", tree.host(path)).unwrap();
        }
        let args = [
            "--home",
            "/home/user",
            "fix",
            "--dry-run",
            "--id",
            "SES-022",
        ];
        let (_, plan) = tree.json(&args);
        assert_eq!(plan["changes"], serde_json::json!([]));
        assert_eq!(plan["actions"], serde_json::json!([]));
        assert_eq!(plan["manual"].as_array().unwrap().len(), 1, "{plan}");
        let out = tree.doctor(&args, "");
        assert_eq!((out.status.code(), stdout(&out).as_str()), (Some(1), ""));
        let text = stderr(&out);
        assert!(text.starts_with("manual SES-022 (manual)"), "{text}");
        assert_eq!(text.lines().count(), 1, "{text}");
        std::fs::remove_file(tree.host(path)).unwrap();
    }
}

#[test]
fn an_apt_conf_file_left_empty_is_removed_and_undo_brings_it_back() {
    let tree = Tree::ubuntu("conf");
    let conf = "/etc/apt/apt.conf.d/99outage";
    tree.file(
        conf,
        "Acquire::https::archive.regolith-desktop.com::Verify-Peer \"false\";\n",
    );
    let (code, plan) = tree.json(&["fix", "--dry-run"]);
    assert_eq!(code, 1);
    assert_eq!(plan["changes"][0]["action"], "remove");
    assert_eq!(plan["changes"][0]["after_sha256"], serde_json::Value::Null);
    let patch = tree.doctor(&["fix", "--dry-run"], "").stdout;
    assert!(
        String::from_utf8(patch)
            .unwrap()
            .contains("+++ /dev/null\n")
    );
    let (code, _) = tree.json(&["fix", "--yes"]);
    assert_eq!(code, 0);
    assert!(!tree.host(conf).exists());
    let (code, _) = tree.json(&["undo"]);
    assert_eq!(code, 0);
    assert!(tree.read(conf).contains("Verify-Peer"));
}

#[test]
fn a_healthy_tree_needs_nothing() {
    let tree = Tree::ubuntu("healthy");
    tree.with_keyring().file(
        LIST,
        format!("deb [arch=amd64 signed-by={KEYRING}] {ARCHIVE}/ubuntu/stable resolute v3.5\n"),
    );
    let out = tree.doctor(&["fix", "--dry-run"], "");
    assert_eq!((out.status.code(), out.stdout.len()), (Some(0), 0));
    let out = tree.doctor(&["fix"], "");
    assert_eq!(out.status.code(), Some(0));
    assert!(!tree.has_state());
}

#[test]
fn a_state_path_that_is_not_a_directory_is_refused() {
    let tree = Tree::ubuntu("state-file");
    tree.file(LIST, entry("plucky"))
        .file(&format!("/{STATE}"), "not a directory");
    let (code, refused) = tree.json(&["fix", "--yes"]);
    assert_eq!(code, 3);
    assert_eq!(refused["error"]["reason"], "state-not-writable");
    assert!(tree.read(LIST).contains("plucky"));
}

#[test]
fn fix_ids_exit_like_check_ids() {
    let tree = Tree::ubuntu("ids");
    assert_eq!(
        tree.doctor(&["fix", "--id", "CFG-008"], "").status.code(),
        Some(4)
    );
    assert_eq!(
        tree.doctor(&["fix", "--id", "APT-099"], "").status.code(),
        Some(3)
    );
    tree.file(LIST, entry("resolute"));
    let (code, plan) = tree.json(&["fix", "--dry-run", "--id", "APT-003"]);
    assert_eq!(code, 1);
    assert_eq!(plan["manual"], serde_json::json!([]));
    assert_eq!(plan["changes"][0]["path"], LIST);
    assert_eq!(plan["changes"][0]["action"], "edit");
    assert_eq!(plan["changes"][0]["ids"], serde_json::json!(["APT-003"]));
    assert_eq!(plan["changes"][1]["path"], KEYRING);
    assert_eq!(plan["changes"][1]["action"], "create");
    assert_eq!(plan["changes"][1]["ids"], serde_json::json!(["APT-003"]));
    assert!(!tree.has_state());
}

#[test]
fn a_missing_archive_gets_a_signed_source_and_the_keyring() {
    let tree = Tree::ubuntu("missing-archive");
    let status = "/var/lib/dpkg/status";
    tree.file(
        status,
        format!(
            "{}\nPackage: regolith-desktop\nStatus: install ok installed\nArchitecture: amd64\nVersion: 3.5\n",
            tree.read(status)
        ),
    );
    let before = tree.snapshot();
    let (code, plan) = tree.json(&["fix", "--dry-run", "--id", "APT-009"]);
    assert_eq!(code, 1);
    assert_eq!(plan["manual"], serde_json::json!([]));
    let changes = plan["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 2);
    for (change, path) in changes.iter().zip([LIST, KEYRING]) {
        assert_eq!(change["path"], path);
        assert_eq!(change["action"], "create");
        assert_eq!(change["ids"], serde_json::json!(["APT-009"]));
    }
    assert_eq!(tree.snapshot(), before);
    assert!(!tree.has_state());

    assert_eq!(tree.json(&["fix", "--yes", "--id", "APT-009"]).0, 0);
    assert_eq!(
        tree.read(LIST),
        format!("deb [signed-by={KEYRING}] {ARCHIVE}/ubuntu/stable resolute v3.5\n")
    );
    assert_eq!(
        std::fs::read(tree.host(KEYRING)).unwrap(),
        doctor_checks::data::ARCHIVE_KEYRING
    );
    assert_eq!(tree.json(&["fix", "--dry-run", "--id", "APT-009"]).0, 0);
    assert_eq!(tree.json(&["undo"]).0, 0);
    assert_eq!(tree.snapshot(), before);
}

#[test]
fn a_replaced_keyring_is_reported_and_undo_restores_its_bytes() {
    let tree = Tree::ubuntu("keyring-replaced");
    tree.file(LIST, signed_entry("resolute"))
        .file(KEYRING, b"\0old keyring\xff");
    let before = tree.snapshot();
    let args = ["fix", "--dry-run", "--id", "APT-003"];
    let out = tree.doctor(&args, "");
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(stderr(&out).starts_with(&format!("keyring-replaced {KEYRING} (APT-003): ")));
    let (code, plan) = tree.json(&args);
    assert_eq!(code, 1);
    let changes = plan["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0]["path"], KEYRING);
    assert_eq!(changes[0]["action"], "edit");
    assert_eq!(changes[0]["kind"], "keyring-replaced");
    assert_eq!(tree.snapshot(), before);
    assert!(!tree.has_state());

    let out = tree.doctor(&["fix", "--yes", "--id", "APT-003"], "");
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(stdout(&out).contains(&format!(
        "replaced {KEYRING} with the Regolith archive keyring (APT-003; keyring-replaced)"
    )));
    assert_eq!(
        std::fs::read(tree.host(KEYRING)).unwrap(),
        doctor_checks::data::ARCHIVE_KEYRING
    );
    assert_eq!(tree.json(&["undo"]).0, 0);
    assert_eq!(tree.snapshot(), before);
}

#[test]
fn one_run_fixes_an_architecture_list_whole() {
    let tree = Tree::ubuntu("arch");
    tree.with_keyring().file(
        LIST,
        format!(
            "deb [arch=i386,armhf signed-by={KEYRING}] {ARCHIVE}/ubuntu/stable resolute v3.5\n"
        ),
    );
    let (code, _) = tree.json(&["fix", "--yes"]);
    assert_eq!(code, 0);
    assert_eq!(
        tree.read(LIST),
        format!("deb [arch=amd64 signed-by={KEYRING}] {ARCHIVE}/ubuntu/stable resolute v3.5\n")
    );
    let out = tree.doctor(&["fix", "--dry-run"], "");
    assert_eq!((out.status.code(), out.stdout.len()), (Some(0), 0));
}

#[test]
fn moving_a_retired_archive_aligns_both_entries_with_the_keyring() {
    let tree = Tree::ubuntu("conflict");
    let old = "/etc/apt/sources.list.d/regolith-ppa.list";
    let alternate = "/usr/share/keyrings/other.gpg";
    let current = format!("deb [signed-by={KEYRING}] {ARCHIVE}/ubuntu/stable resolute v3.5\n");
    tree.file(LIST, current.replace(KEYRING, alternate))
        .file(alternate, doctor_checks::data::ARCHIVE_KEYRING)
        .file(
            old,
            "deb [signed-by=/usr/share/keyrings/regolith-ppa.gpg] https://regolith-desktop.org/ubuntu/stable resolute v3.5\n",
        );
    // The move aligns both entries so apt can read the resulting source.
    let before = tree.snapshot();
    let (code, plan) = tree.json(&["fix", "--dry-run"]);
    assert_eq!(code, 1);
    assert_eq!(plan["manual"], serde_json::json!([]));
    let changes = plan["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 3);
    for path in [old, LIST, KEYRING] {
        let change = changes
            .iter()
            .find(|change| change["path"] == path)
            .unwrap();
        assert_eq!(change["ids"], serde_json::json!(["APT-002"]));
    }
    assert_eq!(tree.snapshot(), before);
    assert!(!tree.has_state());
    let out = tree.doctor(&["fix", "--yes"], "");
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(tree.read(old), current);
    assert_eq!(tree.read(LIST), current);
    assert_eq!(
        std::fs::read(tree.host(KEYRING)).unwrap(),
        doctor_checks::data::ARCHIVE_KEYRING
    );
    assert_eq!(tree.json(&["undo"]).0, 0);
    assert_eq!(tree.snapshot(), before);
}

#[test]
fn a_fix_that_duplicates_a_source_is_made_and_says_so() {
    // Two disabled copies of one entry: both come back, and the doctor
    // says which entries now configure the same source.
    let tree = Tree::ubuntu("duplicate");
    tree.with_keyring().file(
        LIST,
        format!("# deb [signed-by={KEYRING}] {ARCHIVE}/ubuntu/stable noble v3.5 # disabled on upgrade to resolute\n"),
    )
    .file(
        "/etc/apt/sources.list.d/regolith.sources",
        format!("Types: deb\nURIs: {ARCHIVE}/ubuntu/stable\nSuites: noble\nComponents: v3.5\nSigned-By: {KEYRING}\nEnabled: no\n"),
    );
    let out = tree.doctor(&["fix", "--dry-run"], "");
    assert_eq!(out.status.code(), Some(1));
    let notes = String::from_utf8(out.stderr).unwrap();
    assert!(
        notes.contains("from more than one entry")
            && notes.contains("regolith.list:1")
            && notes.contains("regolith.sources:1"),
        "{notes}"
    );
    let (code, _) = tree.json(&["fix", "--yes"]);
    assert_eq!(code, 0);
    let out = tree.doctor(&["fix", "--dry-run"], "");
    assert_eq!((out.status.code(), out.stdout.len()), (Some(0), 0));
}

#[test]
fn the_undo_hint_names_the_root() {
    let tree = Tree::ubuntu("hint");
    tree.file(LIST, entry("plucky"));
    let out = tree.doctor(&["fix", "--yes"], "");
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains(&format!(
            "regolith-doctor --root {} undo ",
            tree.0.display()
        )),
        "{text}"
    );
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn a_plan_that_cannot_be_read_is_refused_before_anything_is_done() {
    let tree = Tree::ubuntu("bad-plan");
    tree.file(LIST, entry("plucky"));
    let missing = tree.host("/missing.json");
    let out = tree.doctor(&["fix", "--plan", missing.to_str().unwrap()], "");
    assert_eq!(out.status.code(), Some(3));
    assert_eq!(
        stderr(&out),
        format!(
            "regolith-doctor: cannot read {}: No such file or directory (os error 2)\n",
            missing.display()
        )
    );
    let garbage = tree.host("/garbage.json");
    std::fs::write(&garbage, "garbage\n").unwrap();
    let out = tree.doctor(&["fix", "--plan", garbage.to_str().unwrap()], "");
    assert_eq!(
        stderr(&out),
        format!(
            "regolith-doctor: {} is not a plan: expected value at line 1 column 1\n",
            garbage.display()
        )
    );
    let mut plan: serde_json::Value =
        serde_json::from_slice(&tree.doctor(&["--json", "fix", "--dry-run"], "").stdout).unwrap();
    plan["schema_version"] = 99.into();
    let newer = tree.host("/newer.json");
    std::fs::write(&newer, plan.to_string()).unwrap();
    let out = tree.doctor(&["fix", "--plan", newer.to_str().unwrap()], "");
    assert_eq!(out.status.code(), Some(3));
    assert_eq!(
        stderr(&out),
        format!(
            "regolith-doctor: {} is a plan of schema version 99, not 1\n",
            newer.display()
        )
    );
    assert!(tree.read(LIST).contains("plucky"));
    assert!(!tree.has_state());
}

#[test]
fn an_action_a_stored_plan_names_is_left_to_the_user_without_its_session() {
    let tree = Tree::ubuntu("stale-action");
    tree.file(LIST, entry("plucky"));
    let mut plan: serde_json::Value =
        serde_json::from_slice(&tree.doctor(&["--json", "fix", "--dry-run"], "").stdout).unwrap();
    plan["actions"] = serde_json::json!([{
        "id": "CFG-015",
        "session": "sway",
        "kind": "reload",
        "target": "/run/user/1000/sway-ipc.sock",
        "message": "reload the running sway configuration through /run/user/1000/sway-ipc.sock",
        "socket": "/run/user/1000/sway-ipc.sock",
    }]);
    let stored = tree.host("/plan.json");
    std::fs::write(&stored, plan.to_string()).unwrap();
    let (code, applied) = tree.json(&["fix", "--yes", "--plan", stored.to_str().unwrap()]);
    // The file fix is made; the reload, planned for a session this run
    // does not probe, is left to the user.
    assert_eq!(code, 1, "{applied}");
    assert!(tree.read(LIST).contains("resolute"));
    assert_eq!(applied["actions"], serde_json::json!([]));
    assert_eq!(applied["manual"][0]["id"], "CFG-015");
    assert_eq!(applied["manual"][0]["reason"], "needs-session");
}

#[test]
fn output_that_cannot_be_written_and_a_check_that_cannot_run_are_errors() {
    let tree = Tree::ubuntu("errors");
    tree.file(LIST, entry("plucky"));
    let full = std::fs::OpenOptions::new()
        .write(true)
        .open("/dev/full")
        .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_regolith-doctor"))
        .arg("--root")
        .arg(&tree.0)
        .args(["fix", "--dry-run"])
        .env_clear()
        // Under a coverage run, the profile file of the instrumented binary.
        .envs(std::env::var_os("LLVM_PROFILE_FILE").map(|v| ("LLVM_PROFILE_FILE", v)))
        .stdout(full)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3));
    assert_eq!(
        stderr(&out),
        "regolith-doctor: cannot write output: No space left on device (os error 28)\n"
    );
    // The tests do not run as root: an unreadable file stops the check
    // that reads it, and the plan with it.
    std::fs::set_permissions(
        tree.host("/etc/os-release"),
        std::fs::Permissions::from_mode(0o000),
    )
    .unwrap();
    let out = tree.doctor(&["fix", "--dry-run", "--id", "ENV-001"], "");
    assert_eq!(out.status.code(), Some(3));
    assert_eq!(
        stderr(&out),
        "regolith-doctor: ENV-001 failed to run: cannot read `/etc/os-release`: Permission denied (os error 13)\n"
    );
}

#[test]
fn a_dry_run_lists_what_is_left_to_the_user() {
    let tree = Tree::ubuntu("dry-manual");
    tree.file(
        "/etc/apt/sources.list.d/shared.sources",
        format!("Types: deb\nURIs: {ARCHIVE}/ubuntu/stable https://example.org/ubuntu\nSuites: resolute\nComponents: v3.5\n"),
    );
    let out = tree.doctor(&["fix", "--dry-run", "--id", "APT-003"], "");
    assert_eq!((out.status.code(), stdout(&out).as_str()), (Some(1), ""));
    let (_, plan) = tree.json(&["fix", "--dry-run", "--id", "APT-003"]);
    let item = &plan["manual"][0];
    let place = match (item["path"].as_str(), item["line"].as_u64()) {
        (Some(path), Some(line)) => format!(" {path}:{line}"),
        _ => String::new(),
    };
    assert_eq!(
        stderr(&out),
        format!(
            "manual APT-003{place} (shared-stanza): {}\n",
            item["message"].as_str().unwrap()
        )
    );
}

#[test]
fn files_the_user_may_not_write_and_removed_files_are_reported() {
    let tree = Tree::ubuntu("rights");
    tree.with_keyring().file(LIST, signed_entry("plucky"));
    let dir = tree.host("/etc/apt/sources.list.d");
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    let out = tree.doctor(&["fix", "--yes"], "");
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        stdout(&out),
        format!(
            "skipped APT-001 {LIST} (not-permitted): run `sudo regolith-doctor --root {} fix --id APT-001`\n",
            tree.0.display()
        )
    );
    assert!(tree.read(LIST).contains("plucky"));
    let conf = "/etc/apt/apt.conf.d/99outage";
    tree.file(
        conf,
        "Acquire::https::archive.regolith-desktop.com::Verify-Peer \"false\";\n",
    );
    let out = tree.doctor(&["fix", "--yes"], "");
    assert_eq!(out.status.code(), Some(0));
    let text = stdout(&out);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines[..2],
        [
            format!("removed {conf} (APT-010)"),
            format!("changed {LIST} (APT-001)"),
        ]
    );
    assert!(lines[2].starts_with("transaction "), "{text}");
}

#[test]
fn history_lists_transactions_and_the_journals_that_do_not_verify() {
    let tree = Tree::ubuntu("history");
    tree.with_keyring().file(LIST, signed_entry("plucky"));
    let (_, applied) = tree.json(&["fix", "--yes"]);
    let txid = applied["transaction"].as_str().unwrap().to_owned();
    let out = tree.doctor(&["history"], "");
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(stdout(&out), format!("{txid} applied APT-001 {LIST}\n"));
    let journal = tree.host(&format!("/{STATE}/{txid}/journal"));
    let mut text = std::fs::read(&journal).unwrap();
    text.extend_from_slice(b"damaged\n");
    std::fs::write(&journal, text).unwrap();
    let out = tree.doctor(&["history"], "");
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(
        (stdout(&out).as_str(), stderr(&out)),
        (
            "",
            format!("regolith-doctor: the journal of transaction {txid} does not verify\n")
        )
    );
    let broken = Tree::ubuntu("history-file");
    broken.file(&format!("/{STATE}"), "not a directory");
    let out = broken.doctor(&["history"], "");
    assert_eq!(out.status.code(), Some(3));
    assert_eq!(
        stderr(&out),
        "regolith-doctor: cannot use the state directory /var/lib/regolith-doctor: /var/lib/regolith-doctor exists and is not a directory (state-not-writable)\n"
    );
}

/// Rewrites a transaction's journal as if its run had died while
/// applying it, with a valid digest.
fn interrupt(tree: &Tree, txid: &str) {
    let journal = tree.host(&format!("/{STATE}/{txid}/journal"));
    let text = std::fs::read_to_string(&journal).unwrap();
    let body = text
        .split_once('\n')
        .unwrap()
        .1
        .replace("\"state\": \"applied\"", "\"state\": \"applying\"");
    let digest = doctor_core::sha256::hex(body.as_bytes());
    std::fs::write(&journal, format!("{digest}\n{body}")).unwrap();
}

#[test]
fn an_interrupted_transaction_is_rolled_back_first_or_stops_the_command() {
    let tree = Tree::ubuntu("interrupted");
    tree.with_keyring().file(LIST, signed_entry("plucky"));
    let (_, applied) = tree.json(&["fix", "--yes"]);
    let txid = applied["transaction"].as_str().unwrap().to_owned();
    interrupt(&tree, &txid);
    let out = tree.doctor(&["history"], "");
    assert_eq!(
        stderr(&out),
        format!("regolith-doctor: rolled back the interrupted transaction {txid}\n")
    );
    assert_eq!(stdout(&out), format!("{txid} rolled-back APT-001 {LIST}\n"));
    assert!(tree.read(LIST).contains("plucky"));
    // Again, with the backup gone: nothing can be rolled back, and the
    // command stops there.
    let (_, applied) = tree.json(&["fix", "--yes"]);
    let txid = applied["transaction"].as_str().unwrap().to_owned();
    interrupt(&tree, &txid);
    std::fs::remove_dir_all(tree.host(&format!("/{STATE}/{txid}/backup"))).unwrap();
    let out = tree.doctor(&["--json", "fix", "--yes"], "");
    assert_eq!(out.status.code(), Some(3));
    let refused: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(refused["error"]["reason"], "rollback-failed");
    assert_eq!(refused["transaction"], txid.as_str());
    assert!(
        stderr(&out).starts_with(&format!(
            "regolith-doctor: cannot roll back the interrupted transaction {txid}: "
        )),
        "{}",
        stderr(&out)
    );
}

#[test]
fn an_answer_that_is_no_text_stops_the_questions() {
    let tree = Tree::ubuntu("bad-answer");
    let line = format!("deb [trusted=yes] {ARCHIVE}/ubuntu/stable plucky v3.5\n");
    tree.file(LIST, &line);
    let out = tree.doctor(&["fix"], b"\xff\n");
    assert_eq!(out.status.code(), Some(3));
    assert!(
        stderr(&out).ends_with(
            "regolith-doctor: cannot read the answer: stream did not contain valid UTF-8\n"
        ),
        "{}",
        stderr(&out)
    );
    assert_eq!(tree.read(LIST), line);
}
