//! End-to-end tests of the resource checks and `keys` on trees built at
//! run time.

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

    fn findings(&self) -> Vec<(String, String, u64)> {
        let (_, json) = self.json(&["check", "--area", "xres"]);
        json["findings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| {
                (
                    f["id"].as_str().unwrap().to_owned(),
                    f["sessions"].to_string(),
                    f["evidence"][0]["line"].as_u64().unwrap_or(0),
                )
            })
            .collect()
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_healthy_home_has_no_resource_findings() {
    let tree = Tree::new("healthy");
    assert!(tree.findings().is_empty(), "{:?}", tree.findings());
    let out = tree.doctor(&["fix", "--dry-run"], "");
    assert_eq!(out.status.code(), Some(0));
    assert!(out.stdout.is_empty());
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

#[test]
fn sway_drops_patterns_for_any_known_judged_key() {
    let tree = Tree::new("patterns");
    // `regolith.look` is known only from the look, `wm.program.lock` only
    // as an old name of the rename table; nothing known matches the last.
    tree.file(
        USER_FILE,
        "regolith*look: mine\nwm*program.lock: x\nwm*nothing.here: 1\n",
    );
    let mut sway_only: Vec<u64> = tree
        .findings()
        .into_iter()
        .filter(|f| f.0 == "XRES-004" && f.1 == r#"["sway"]"#)
        .map(|f| f.2)
        .collect();
    sway_only.sort_unstable();
    assert_eq!(sway_only, [1, 2]);
}

#[test]
fn checks_report_nothing_without_the_session_package() {
    let tree = Tree::new("nosession");
    tree.file(
        "/var/lib/dpkg/status",
        "Package: dpkg\nStatus: install ok installed\nVersion: 1\n",
    )
    .file(USER_FILE, "# junk\nwm.gaps.innner.size: 8\n");
    assert!(tree.findings().is_empty());
    let (code, json) = tree.json(&["keys", "wm.gaps.innner.size"]);
    assert_eq!(code, 0);
    assert_eq!(json["keys"][0]["sessions"]["i3"]["value"], "8");
}

/// `(id, severity, sessions, line)` of every resource finding.
fn graded(tree: &Tree) -> Vec<(String, String, String, u64)> {
    let (_, json) = tree.json(&["check", "--area", "xres"]);
    json["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            (
                f["id"].as_str().unwrap().to_owned(),
                f["severity"].as_str().unwrap().to_owned(),
                f["sessions"].to_string(),
                f["evidence"][0]["line"].as_u64().unwrap_or(0),
            )
        })
        .collect()
}

#[test]
fn a_look_that_falls_back_is_a_warning_and_no_look_an_error() {
    let tree = Tree::new("severity");
    let looks = "/home/user/.config/regolith3/looks";
    tree.file(&format!("{looks}/bare/wm"), "wm.gaps.inner.size: 2\n");
    let look = |setting: &str| {
        tree.file(USER_FILE, format!("regolith.look.path: {setting}\n"));
        graded(&tree)
            .into_iter()
            .filter(|f| f.0 == "XRES-006")
            .map(|f| (f.1, f.2))
            .collect::<Vec<_>>()
    };
    let pair = |severity: &str, sessions: &str| (severity.to_owned(), sessions.to_owned());
    // Not installed: both sessions load the default look.
    assert_eq!(
        look("/usr/share/regolith-look/lascaille"),
        [pair("warning", r#"["i3","sway"]"#)]
    );
    assert_eq!(look("lascaille"), [pair("warning", r#"["i3","sway"]"#)]);
    // Quoted: i3 loads it, sway falls back to the default look.
    assert_eq!(
        look("\"/usr/share/regolith-look/default\""),
        [pair("warning", r#"["sway"]"#)]
    );
    // A folder without `root`: no look loads at all.
    assert_eq!(
        look(&format!("{looks}/bare")),
        [pair("error", r#"["i3","sway"]"#)]
    );
    let out = tree.doctor(&["check", "--area", "xres"], "");
    assert_eq!(out.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("so no look loads at all"),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
}

/// `(id, severity, line, fix class)` of every finding of one check.
fn of_check(tree: &Tree, id: &str) -> Vec<(String, u64, String)> {
    let (_, json) = tree.json(&["check", "--id", id]);
    json["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            (
                f["severity"].as_str().unwrap().to_owned(),
                f["evidence"][0]["line"].as_u64().unwrap_or(0),
                f["fixes"][0]["class"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

#[test]
fn resource_files_nothing_loads_are_named_with_where_they_belong() {
    let tree = Tree::new("misplaced");
    for path in [
        "/home/user/.xresources",
        "/home/user/.Xdefaults",
        "/home/user/.Xresources~",
        "/home/user/.config/regolith3/xresources",
        "/home/user/.config/regolith2/Xresources",
    ] {
        tree.file(path, "wm.gaps.inner.size: 2\n");
    }
    tree.file(USER_FILE, "wm.gaps.inner.size: 3\n");
    let (_, json) = tree.json(&["check", "--id", "XRES-003"]);
    let mut found: Vec<(String, String)> = json["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            (
                f["evidence"][0]["path"].as_str().unwrap().to_owned(),
                f["fixes"][0]["summary"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    found.sort();
    let expected = [
        (
            "/home/user/.Xdefaults",
            "Rename ~/.Xdefaults to ~/.Xresources.",
        ),
        (
            "/home/user/.config/regolith2/Xresources",
            "Move the settings you want from ~/.config/regolith2/Xresources into ~/.config/regolith3/Xresources, which exists already, and delete ~/.config/regolith2/Xresources.",
        ),
        (
            "/home/user/.config/regolith3/xresources",
            "Move the settings you want from ~/.config/regolith3/xresources into ~/.config/regolith3/Xresources, which exists already, and delete ~/.config/regolith3/xresources.",
        ),
        (
            "/home/user/.xresources",
            "Rename ~/.xresources to ~/.Xresources.",
        ),
    ];
    let expected: Vec<(String, String)> = expected
        .iter()
        .map(|(p, s)| ((*p).to_owned(), (*s).to_owned()))
        .collect();
    assert_eq!(found, expected);
    // Report-only: a fix plan lists them and changes nothing.
    let out = tree.doctor(&["fix", "--dry-run", "--id", "XRES-003"], "");
    assert!(out.stdout.is_empty());
}

#[test]
fn values_of_the_wrong_type_are_reported_for_the_sessions_that_read_them() {
    let tree = Tree::new("types");
    tree.file(
        USER_FILE,
        "wm.gaps.inner.size: 10px\nwm.client.focused.color.border: red\nwm.bar.font: anything\n",
    );
    // Only the i3 configuration reads these keys here.
    let (_, json) = tree.json(&["check", "--id", "XRES-005"]);
    let found: Vec<(u64, String, String)> = json["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            (
                f["evidence"][0]["line"].as_u64().unwrap(),
                f["sessions"].to_string(),
                f["message"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert_eq!(found.len(), 2, "{found:?}");
    assert_eq!((found[0].0, found[0].1.as_str()), (1, r#"["i3"]"#));
    assert!(found[0].2.contains("expects"), "{found:?}");
    assert_eq!((found[1].0, found[1].1.as_str()), (2, r#"["i3"]"#));

    tree.file(
        USER_FILE,
        "wm.gaps.inner.size: 10\nwm.client.focused.color.border: \"#002b36ff\"\n",
    );
    assert!(of_check(&tree, "XRES-005").is_empty());
}

#[test]
fn regolith_keys_in_xresources_are_reported_overridden_or_in_effect() {
    let tree = Tree::new("xresources");
    tree.file(
        "/home/user/.Xresources",
        "wm.gaps.inner.size: 3\nwm.bar.font: Mono 9\nXft.dpi: 96\n",
    )
    .file(USER_FILE, "wm.gaps.inner.size: 4\n");
    let (_, json) = tree.json(&["check", "--id", "XRES-008"]);
    let found: Vec<(String, u64, String)> = json["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            (
                f["severity"].as_str().unwrap().to_owned(),
                f["evidence"][0]["line"].as_u64().unwrap(),
                f["sessions"].to_string(),
            )
        })
        .collect();
    assert_eq!(
        found,
        [
            ("warning".to_owned(), 1, r#"["i3","sway"]"#.to_owned()),
            ("info".to_owned(), 2, r#"["i3","sway"]"#.to_owned()),
        ]
    );
}
