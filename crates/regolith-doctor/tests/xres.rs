//! End-to-end tests of `keys` on trees built at run time.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

const HOME: &str = "/home/user";
const USER_FILE: &str = "/home/user/.config/regolith3/Xresources";

/// A system tree with a Regolith session and one look, removed on drop.
struct Tree(PathBuf);

impl Tree {
    fn new(name: &str) -> Self {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("xres-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let tree = Tree(dir);
        tree.file(
            "/var/lib/dpkg/status",
            "Package: regolith-session-common\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.3.1-1-1regolith-resolute\n",
        )
        .file(
            "/etc/regolith/i3/config",
            "set_from_resource $gaps wm.gaps.inner.size 5\nset_from_resource $ws1 wm.workspace.01.name \"1\"\nset_from_resource $c wm.client.focused.color.border \"#002b36\"\nset_from_resource $f wm.bar.font pango:Sans 10\n",
        )
        .file(
            "/usr/share/regolith-look/default/root",
            "regolith.look: default\n#define Q(x) #x\nwm.workspace.01.name: 1: Q(one)\n",
        );
        std::fs::create_dir_all(tree.host(HOME)).unwrap();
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

    fn doctor(&self, args: &[&str], answers: &str) -> Output {
        let mut child = Command::new(env!("CARGO_BIN_EXE_regolith-doctor"))
            .args(["--root", self.0.to_str().unwrap(), "--home", HOME])
            .args(args)
            .env_clear()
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
        let json = serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&out.stdout)));
        (out.status.code().unwrap(), json)
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn keys_reports_values_and_origins_per_session() {
    let tree = Tree::new("keys");
    tree.file(
        USER_FILE,
        "wm.bar.font: pango:DejaVu \\\n  Sans Mono 10\nwm*gaps.inner.size: 3\nwm.empty:\n",
    );
    let (code, json) = tree.json(&[
        "keys",
        "wm.bar.font",
        "wm.gaps.inner.size",
        "wm.empty",
        "wm.nothing",
    ]);
    assert_eq!(code, 0);
    assert_eq!(json["schema_version"], 1);
    let keys = json["keys"].as_array().unwrap();
    let font = &keys[0]["sessions"];
    assert_eq!(font["i3"]["value"], "pango:DejaVu Sans Mono 10");
    assert_eq!(font["sway"]["value"], "pango:DejaVu");
    assert_eq!(font["i3"]["origin"]["path"], USER_FILE);
    assert_eq!(font["i3"]["origin"]["line"], 1);
    assert_eq!(font["i3"]["readers"][0]["default"], "pango:Sans 10");
    let gaps = &keys[1]["sessions"];
    assert_eq!(gaps["i3"]["entry"], "wm*gaps.inner.size");
    assert_eq!(gaps["sway"]["value"], serde_json::Value::Null);
    assert_eq!(gaps["sway"]["uses_default"], true);
    let empty = &keys[2]["sessions"];
    assert_eq!(empty["i3"]["uses_default"], false);
    assert_eq!(empty["sway"]["uses_default"], true);
    assert_eq!(keys[3]["sessions"]["i3"]["value"], serde_json::Value::Null);
    assert_eq!(json["look"]["sway"]["passes"].as_array().unwrap().len(), 2);
    assert_eq!(tree.doctor(&["keys", "wm*x"], "").status.code(), Some(3));
}
