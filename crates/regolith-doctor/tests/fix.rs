//! End-to-end tests of `fix`, `undo` and `history` on trees built at run
//! time.

use std::collections::BTreeMap;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const ARCHIVE: &str = "https://archive.regolith-desktop.com";
const LIST: &str = "/etc/apt/sources.list.d/regolith.list";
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

    fn mode(&self, path: &str) -> u32 {
        std::fs::metadata(self.host(path))
            .unwrap()
            .permissions()
            .mode()
            & 0o7777
    }

    fn doctor(&self, args: &[&str], answers: &str) -> Output {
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
            .write_all(answers.as_bytes())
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

#[test]
fn a_dry_run_prints_a_patch_and_writes_nothing() {
    let tree = Tree::ubuntu("dry-run");
    tree.file(LIST, entry("plucky"));
    let before = tree.snapshot();
    let out = tree.doctor(&["fix", "--dry-run"], "");
    assert_eq!(out.status.code(), Some(1));
    let patch = String::from_utf8(out.stdout).unwrap();
    assert_eq!(
        patch,
        format!(
            "--- a/etc/apt/sources.list.d/regolith.list\n+++ b/etc/apt/sources.list.d/regolith.list\n@@ -1,2 +1,2 @@\n # Regolith\n-deb [arch=amd64] {ARCHIVE}/ubuntu/stable plucky v3.4 # mine\n+deb [arch=amd64] {ARCHIVE}/ubuntu/stable resolute v3.5 # mine\n"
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
fn fix_undo_and_history() {
    let tree = Tree::ubuntu("cycle");
    tree.file(LIST, entry("plucky"));
    std::fs::set_permissions(tree.host(LIST), std::fs::Permissions::from_mode(0o640)).unwrap();
    let before = tree.snapshot();
    let (code, applied) = tree.json(&["fix", "--yes"]);
    assert_eq!(code, 0);
    let txid = applied["transaction"].as_str().unwrap().to_owned();
    assert!(
        txid.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    );
    assert_eq!(tree.read(LIST), entry("resolute").replace("v3.4", "v3.5"));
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
    tree.file(
        LIST,
        format!("deb [arch=amd64] {ARCHIVE}/ubuntu/stable resolute v3.5\n"),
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
        tree.doctor(&["fix", "--id", "CFG-003"], "").status.code(),
        Some(4)
    );
    assert_eq!(
        tree.doctor(&["fix", "--id", "APT-099"], "").status.code(),
        Some(3)
    );
    tree.file(LIST, entry("resolute"));
    // A check without file fixes lists its findings as manual items.
    let (code, plan) = tree.json(&["fix", "--dry-run", "--id", "APT-003"]);
    assert_eq!(code, 1);
    assert_eq!(plan["manual"][0]["id"], "APT-003");
    assert_eq!(plan["manual"][0]["reason"], "manual");
}

#[test]
fn one_run_fixes_an_architecture_list_whole() {
    let tree = Tree::ubuntu("arch");
    tree.file(
        LIST,
        format!("deb [arch=i386,armhf signed-by=/k.gpg] {ARCHIVE}/ubuntu/stable resolute v3.5\n"),
    );
    let (code, _) = tree.json(&["fix", "--yes"]);
    assert_eq!(code, 0);
    assert_eq!(
        tree.read(LIST),
        format!("deb [arch=amd64 signed-by=/k.gpg] {ARCHIVE}/ubuntu/stable resolute v3.5\n")
    );
    let out = tree.doctor(&["fix", "--dry-run"], "");
    assert_eq!((out.status.code(), out.stdout.len()), (Some(0), 0));
}

#[test]
fn a_fix_that_would_make_apt_refuse_every_source_is_left_to_the_user() {
    let tree = Tree::ubuntu("conflict");
    let old = "/etc/apt/sources.list.d/regolith-ppa.list";
    let current = format!(
        "deb [signed-by=/usr/share/keyrings/regolith-archive-keyring.gpg] {ARCHIVE}/ubuntu/stable resolute v3.5\n"
    );
    tree.file(LIST, &current).file(
        old,
        "deb [signed-by=/usr/share/keyrings/regolith-ppa.gpg] https://regolith-desktop.org/ubuntu/stable resolute v3.5\n",
    );
    // Moved to the archive, the old entry would configure the source a
    // second time with another key: apt would read no source at all.
    let before = tree.snapshot();
    let (code, plan) = tree.json(&["fix", "--dry-run"]);
    assert_eq!(code, 1);
    assert_eq!(plan["changes"], serde_json::json!([]));
    assert_eq!(plan["manual"][0]["id"], "APT-002");
    assert_eq!(plan["manual"][0]["reason"], "conflicting-signed-by");
    let out = tree.doctor(&["fix", "--yes"], "");
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("different Signed-By values"));
    assert_eq!(tree.snapshot(), before);
    assert!(!tree.has_state());
}

#[test]
fn a_fix_that_duplicates_a_source_is_made_and_says_so() {
    // Two disabled copies of one entry: both come back, and the doctor
    // says which entries now configure the same source.
    let tree = Tree::ubuntu("duplicate");
    tree.file(
        LIST,
        format!("# deb {ARCHIVE}/ubuntu/stable noble v3.5 # disabled on upgrade to resolute\n"),
    )
    .file(
        "/etc/apt/sources.list.d/regolith.sources",
        format!("Types: deb\nURIs: {ARCHIVE}/ubuntu/stable\nSuites: noble\nComponents: v3.5\nEnabled: no\n"),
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
