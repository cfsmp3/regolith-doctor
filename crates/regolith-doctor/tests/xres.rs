//! End-to-end tests of the resource checks, `keys` and the resource fixes
//! on trees built at run time.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

const HOME: &str = "/home/user";
const USER_FILE: &str = "/home/user/.config/regolith3/Xresources";
const KEYRING: &str = "/usr/share/keyrings/regolith-archive-keyring.gpg";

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

    fn read(&self, path: &str) -> Vec<u8> {
        std::fs::read(self.host(path)).unwrap()
    }

    fn with_archive(&self) -> &Self {
        self.file(
            "/etc/apt/sources.list.d/regolith.list",
            format!("deb [signed-by={KEYRING}] https://archive.regolith-desktop.com/ubuntu/stable resolute main\n"),
        )
        .file(KEYRING, doctor_checks::data::ARCHIVE_KEYRING)
    }

    fn doctor(&self, args: &[&str], answers: &str) -> Output {
        let mut child = Command::new(env!("CARGO_BIN_EXE_regolith-doctor"))
            .args(["--root", self.0.to_str().unwrap(), "--home", HOME])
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
    tree.with_archive();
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
fn keys_text_names_each_value_where_it_was_set() {
    let tree = Tree::new("keys-text");
    tree.file(
        USER_FILE,
        "wm.bar.font: pango:DejaVu \\\n  Sans Mono 10\nwm*gaps.outer.size: 7\nwm.gaps.inner.size: 4\nwm.empty:\nwm.workspace.01.name:\n",
    )
    .file("/home/user/.Xresources", "wm.gaps.inner.size: 2\n")
    .file(
        "/etc/regolith/sway/config",
        "set_from_resource $ws1 wm.workspace.01.name \"1\"\n",
    );
    let out = tree.doctor(
        &[
            "keys",
            "wm.bar.font",
            "wm.gaps.outer.size",
            "wm.gaps.inner.size",
            "wm.empty",
            "wm.workspace.01.name",
            "wm.client.focused.color.border",
            "wm.nothing",
        ],
        "",
    );
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "wm.bar.font
  [i3] \"pango:DejaVu Sans Mono 10\" at /home/user/.config/regolith3/Xresources:1
  [sway] \"pango:DejaVu\" at /home/user/.config/regolith3/Xresources:1
wm.gaps.outer.size
  [i3] \"7\" at /home/user/.config/regolith3/Xresources:3, from `wm*gaps.outer.size`
  [sway] unset
wm.gaps.inner.size
  [i3] \"4\" at /home/user/.config/regolith3/Xresources:4
  [sway] \"4\" at /home/user/.config/regolith3/Xresources:4
wm.empty
  [i3] \"\" at /home/user/.config/regolith3/Xresources:5
  [sway] \"\" at /home/user/.config/regolith3/Xresources:5 (empty: the window manager uses its default)
wm.workspace.01.name
  [i3] \"\" at /home/user/.config/regolith3/Xresources:6
  [sway] \"\" at /home/user/.config/regolith3/Xresources:6 (empty: the window manager uses its default; default `\"1\"` at /etc/regolith/sway/config:1)
wm.client.focused.color.border
  [i3] unset (the window manager uses its default; default `\"#002b36\"` at /etc/regolith/i3/config:3)
  [sway] unset
wm.nothing
  [i3] unset
  [sway] unset
"
    );
    // The earlier definition of ~/.Xresources is overridden.
    let (_, json) = tree.json(&["keys", "--session", "sway", "wm.gaps.inner.size"]);
    assert_eq!(
        json["keys"][0]["sessions"]["sway"]["overridden"],
        serde_json::json!([{ "path": "/home/user/.Xresources", "line": 1, "value": "2" }])
    );
    // A look the setting names.
    tree.file(
        "/home/user/.Xresources",
        "regolith.look.path: /usr/share/regolith-look/default\n",
    );
    let (_, json) = tree.json(&["keys", "--session", "i3", "wm.nothing"]);
    assert_eq!(json["look"]["i3"]["source"], "setting");
    // Without names, every key defined or read, in name order.
    let (_, json) = tree.json(&["keys", "--session", "i3"]);
    let keys: Vec<&str> = json["keys"]
        .as_array()
        .unwrap()
        .iter()
        .map(|k| k["key"].as_str().unwrap())
        .collect();
    assert_eq!(
        keys,
        [
            "regolith.look",
            "regolith.look.path",
            "wm*gaps.outer.size",
            "wm.bar.font",
            "wm.client.focused.color.border",
            "wm.empty",
            "wm.gaps.inner.size",
            "wm.workspace.01.name"
        ]
    );
}

#[test]
fn fixes_repair_home_files_with_a_home_transaction() {
    let tree = Tree::new("fix");
    tree.with_archive();
    let before = b"# my settings\ni3-wm.gaps.inner.size: 8\nwm.workspace.01.name: web\nwm.bar.font: a \\\n  b\n";
    tree.file(USER_FILE, before);
    let found = tree.findings();
    let ids: Vec<&str> = found.iter().map(|f| f.0.as_str()).collect();
    assert!(
        ids.contains(&"XRES-002") && ids.contains(&"XRES-004") && ids.contains(&"XRES-007"),
        "{found:?}"
    );

    let out = tree.doctor(&["fix", "--dry-run"], "");
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(tree.read(USER_FILE), before);
    assert!(!tree.host("/home/user/.local").exists());
    assert!(!tree.host("/var/lib/regolith-doctor").exists());

    let out = tree.doctor(&["fix", "--yes"], "");
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert_eq!(
        tree.read(USER_FILE),
        b"! my settings\nwm.gaps.inner.size: 8\nwm.workspace.01.name: 1:web\nwm.bar.font: a   b\n"
    );
    assert!(
        tree.host("/home/user/.local/state/regolith-doctor")
            .is_dir()
    );
    assert!(!tree.host("/var/lib/regolith-doctor").exists());
    assert!(tree.findings().is_empty(), "{:?}", tree.findings());

    let again = tree.doctor(&["fix", "--yes"], "");
    assert_eq!(again.status.code(), Some(0));
    let (_, history) = tree.json(&["history"]);
    assert_eq!(history["transactions"].as_array().unwrap().len(), 1);

    let undo = tree.doctor(&["undo"], "");
    assert_eq!(undo.status.code(), Some(0));
    assert_eq!(tree.read(USER_FILE), before);
}

#[test]
fn sway_drops_patterns_for_any_known_judged_key() {
    let tree = Tree::new("patterns");
    // `wm.program.lock` is known only as an old name of the rename table,
    // and nothing sets it more closely than the pattern; nothing known
    // matches the last. `regolith.look` is known only from the look, which
    // sets it under exactly that name, so i3 never uses the pattern for it
    // either and sway dropping it changes nothing.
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
    assert_eq!(sway_only, [2]);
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

/// The session files that make a session installed.
const X11_SESSION: &str = "/usr/share/xsessions/regolith-x11.desktop";
const WAYLAND_SESSION: &str = "/usr/share/wayland-sessions/regolith-wayland.desktop";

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
fn findings_name_only_the_installed_sessions() {
    // A look that is not installed (both sessions), a continued line (sway
    // only) and an empty value for a key i3 reads (i3 only).
    let text = "regolith.look.path: /usr/share/regolith-look/lascaille\nwm.bar.font: a \\\n  b\nwm.gaps.inner.size:\n";
    let found = |label: &str, sessions: &[&str]| {
        let tree = Tree::new(&format!("installed-{label}"));
        tree.file(USER_FILE, text);
        for path in sessions {
            tree.file(path, "[Desktop Entry]\nName=Regolith\n");
        }
        let dry = tree.doctor(&["fix", "--dry-run"], "");
        (graded(&tree), String::from_utf8(dry.stdout).unwrap())
    };
    let has = |list: &[(String, String, String, u64)], id: &str, sessions: &str, line: u64| {
        list.iter()
            .any(|f| f.0 == id && f.2 == sessions && f.3 == line)
    };

    let (both, both_patch) = found("both", &[X11_SESSION, WAYLAND_SESSION]);
    assert!(has(&both, "XRES-006", r#"["i3","sway"]"#, 1), "{both:?}");
    assert!(has(&both, "XRES-004", r#"["sway"]"#, 2), "{both:?}");
    assert!(has(&both, "XRES-005", r#"["i3"]"#, 4), "{both:?}");
    assert!(both_patch.contains("+wm.bar.font: a   b"), "{both_patch}");
    // Neither session file: the findings keep the sessions the checks gave.
    let (neither, _) = found("neither", &[]);
    assert_eq!(neither, both);

    let (sway, sway_patch) = found("sway", &[WAYLAND_SESSION]);
    assert!(has(&sway, "XRES-006", r#"["sway"]"#, 1), "{sway:?}");
    assert!(has(&sway, "XRES-004", r#"["sway"]"#, 2), "{sway:?}");
    assert!(sway.iter().all(|f| f.2 == r#"["sway"]"#), "{sway:?}");
    assert!(sway_patch.contains("+wm.bar.font: a   b"), "{sway_patch}");

    // Without sway, nobody reads the continued line wrongly: no finding
    // and no fix for it. The empty value i3 uses is removed.
    let (i3, i3_patch) = found("i3", &[X11_SESSION]);
    assert!(has(&i3, "XRES-006", r#"["i3"]"#, 1), "{i3:?}");
    assert!(has(&i3, "XRES-005", r#"["i3"]"#, 4), "{i3:?}");
    assert!(i3.iter().all(|f| f.2 == r#"["i3"]"#), "{i3:?}");
    assert!(!i3_patch.contains("+wm.bar.font"), "{i3_patch}");
    assert!(!i3_patch.contains("-wm.bar.font"), "{i3_patch}");
    assert!(i3_patch.contains("-wm.gaps.inner.size:\n"), "{i3_patch}");
}

#[test]
fn a_look_that_falls_back_is_a_warning() {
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
    // A folder without `root`: both sessions load the default look.
    assert_eq!(
        look(&format!("{looks}/bare")),
        [pair("warning", r#"["i3","sway"]"#)]
    );
    let out = tree.doctor(&["check", "--id", "XRES-006"], "");
    assert_eq!(out.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("so the default look loads instead"),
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

fn graded_line(severity: &str, line: u64, class: &str) -> (String, u64, String) {
    (severity.to_owned(), line, class.to_owned())
}

#[test]
fn a_misspelled_key_behind_the_old_prefix_is_unknown_and_renamed_to_the_real_key() {
    // Regolith 2 spelled the window manager keys `i3-wm.`; a key whose new
    // name nothing reads is neither renamed (XRES-002) nor known.
    let tree = Tree::new("old-prefix-typo");
    let before =
        "i3-wm.gaps.innner.size: 8\ni3-wm.gaps.inner.size: 6\ni3-wm.nothing.reads.this: 1\n";
    tree.file(USER_FILE, before);
    assert_eq!(
        of_check(&tree, "XRES-001"),
        [
            graded_line("warning", 1, "guided"),
            graded_line("warning", 3, "report-only")
        ]
    );
    let (_, json) = tree.json(&["check", "--id", "XRES-001"]);
    let message = json["findings"][0]["message"].as_str().unwrap();
    assert!(message.contains("`wm.gaps.inner.size`"), "{message}");
    // The correctly spelled old name stays XRES-002's.
    assert_eq!(
        of_check(&tree, "XRES-002"),
        [graded_line("warning", 2, "auto")]
    );
    // The fix renames the key to the real one, prefix and spelling at once.
    let out = tree.doctor(&["fix", "--id", "XRES-001"], "y\n");
    assert_eq!(
        out.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        tree.read(USER_FILE),
        before
            .replace("i3-wm.gaps.innner.size", "wm.gaps.inner.size")
            .as_bytes()
    );
}

#[test]
fn an_unknown_key_close_to_a_known_one_is_renamed_after_asking() {
    let tree = Tree::new("unknown");
    let before = "wm.gaps.innner.size: 8\nwm.nothing.reads.this: 1\nURxvt*font: x\nXft.dpi: 96\n";
    tree.file(USER_FILE, before);
    assert_eq!(
        of_check(&tree, "XRES-001"),
        [
            graded_line("warning", 1, "guided"),
            graded_line("warning", 2, "report-only")
        ]
    );
    // Declined: nothing changes.
    let out = tree.doctor(&["fix", "--id", "XRES-001"], "n\n");
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(tree.read(USER_FILE), before.as_bytes());
    let out = tree.doctor(&["fix", "--id", "XRES-001"], "y\n");
    assert_eq!(
        out.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        tree.read(USER_FILE),
        before.replace("innner", "inner").as_bytes()
    );
    assert_eq!(
        of_check(&tree, "XRES-001"),
        [graded_line("warning", 2, "report-only")]
    );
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
        // A letter short, in Regolith's folder and in the 2.x one.
        "/home/user/.config/regolith3/Xresource",
        "/home/user/.config/regolith3/.Xresurces",
        "/home/user/.config/regolith/Xresource",
        // Backups and editor autosaves, the include folder and files of
        // other names are not resource files someone forgot.
        "/home/user/.config/regolith3/Xresources~",
        "/home/user/.config/regolith3/#Xresources#",
        "/home/user/.config/regolith3/Xresources.d/10-gaps",
        "/home/user/.config/regolith3/Xresources.bak",
        "/home/user/.config/regolith2/Xresources.orig",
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
            "/home/user/.config/regolith/Xresource",
            "Move the settings you want from ~/.config/regolith/Xresource into ~/.config/regolith3/Xresources, which exists already, and delete ~/.config/regolith/Xresource.",
        ),
        (
            "/home/user/.config/regolith2/Xresources",
            "Move the settings you want from ~/.config/regolith2/Xresources into ~/.config/regolith3/Xresources, which exists already, and delete ~/.config/regolith2/Xresources.",
        ),
        (
            "/home/user/.config/regolith3/.Xresurces",
            "Move the settings you want from ~/.config/regolith3/.Xresurces into ~/.config/regolith3/Xresources, which exists already, and delete ~/.config/regolith3/.Xresurces.",
        ),
        (
            "/home/user/.config/regolith3/Xresource",
            "Move the settings you want from ~/.config/regolith3/Xresource into ~/.config/regolith3/Xresources, which exists already, and delete ~/.config/regolith3/Xresource.",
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
fn mangled_lines_are_reported_and_the_safe_ones_repaired() {
    let tree = Tree::new("mangled");
    tree.file("/home/user/.config/regolith3/extra", "! more\n");
    tree.file(
        USER_FILE,
        "# my settings\nwm.bar.font: Sans // big\nwm.gaps.inner.size 3\n## gaps\n#include \"~/.config/regolith3/extra\"\n",
    );
    // The comments written with `#` lose nothing their author wanted:
    // information, listed after the warnings. A setting without its `:` is
    // lost: a warning.
    assert_eq!(
        of_check(&tree, "XRES-004"),
        [
            graded_line("warning", 2, "report-only"),
            graded_line("warning", 3, "report-only"),
            graded_line("warning", 5, "auto"),
            graded_line("info", 1, "auto"),
            graded_line("info", 4, "report-only"),
        ]
    );
    let out = tree.doctor(&["fix", "--yes"], "");
    assert_eq!(
        out.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8(tree.read(USER_FILE)).unwrap(),
        "! my settings\nwm.bar.font: Sans // big\nwm.gaps.inner.size 3\n## gaps\n#include \"/home/user/.config/regolith3/extra\"\n"
    );
    assert_eq!(
        of_check(&tree, "XRES-004"),
        [
            graded_line("warning", 2, "report-only"),
            graded_line("warning", 3, "report-only"),
            graded_line("info", 4, "report-only"),
        ]
    );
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
    // The colour breaks the line that reads it: the fix removes it, so
    // that the default applies; the number is left to the user.
    assert_eq!(
        of_check(&tree, "XRES-005"),
        [
            graded_line("warning", 1, "report-only"),
            graded_line("warning", 2, "guided")
        ]
    );
    let out = tree.doctor(&["fix", "--id", "XRES-005"], "y\n");
    assert_eq!(
        out.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        tree.read(USER_FILE),
        b"wm.gaps.inner.size: 10px\nwm.bar.font: anything\n"
    );

    tree.file(
        USER_FILE,
        "wm.gaps.inner.size: 10\nwm.client.focused.color.border: \"#002b36ff\"\n",
    );
    assert!(of_check(&tree, "XRES-005").is_empty());
}

#[test]
fn a_key_a_binding_presses_is_a_key_name_not_a_number() {
    // The workspace keys default to digits, but the bindings press them:
    // a user who moves the workspaces to F13 and up sets key names.
    let tree = Tree::new("binding-keys");
    tree.file(
        "/etc/regolith/i3/config",
        "set_from_resource $mod wm.mod Mod4\n\
         set_from_resource $ws1_key wm.workspace.01.key 1\n\
         set_from_resource $gaps wm.gaps.inner.size 5\n\
         bindsym $mod+$ws1_key workspace number 1\n\
         bindsym --release $mod+Shift+$ws1_key move container to workspace number 1\n",
    )
    .file(
        USER_FILE,
        "wm.workspace.01.key: F13\nwm.gaps.inner.size: 10px\n",
    );
    let found = of_check(&tree, "XRES-005");
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].1, 2, "{found:?}");
}

#[test]
fn values_the_directives_take_beyond_their_defaults_type() {
    // `smart_gaps` takes inverse_outer in both window managers, sway's
    // `focus_follows_mouse` takes always (i3 reads it as no).
    let tree = Tree::new("directive-values");
    let wm = "set_from_resource $smart wm.gaps.smart on\nsmart_gaps $smart\n\
              set_from_resource $ffm wm.gaps.focus_follows_mouse no\nfocus_follows_mouse $ffm\n";
    tree.file("/etc/regolith/i3/config", wm)
        .file("/etc/regolith/sway/config", wm)
        .file(
            USER_FILE,
            "wm.gaps.smart: inverse_outer\nwm.gaps.focus_follows_mouse: always\n",
        );
    let found = |tree: &Tree| -> Vec<(u64, String, String)> {
        let (_, json) = tree.json(&["check", "--id", "XRES-005"]);
        json["findings"]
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
            .collect()
    };
    let first = found(&tree);
    assert_eq!(first.len(), 1, "{first:?}");
    assert_eq!((first[0].0, first[0].1.as_str()), (2, r#"["i3"]"#));
    tree.file(USER_FILE, "wm.gaps.smart: outer\n");
    let second = found(&tree);
    assert_eq!(second.len(), 1, "{second:?}");
    assert_eq!(second[0].1, r#"["i3","sway"]"#);
    assert!(
        second[0].2.ends_with("or `inverse_outer`, not `outer`"),
        "{second:?}"
    );
}

#[test]
fn a_missing_look_is_offered_as_a_package_only_when_apt_lists_it() {
    let tree = Tree::new("look-packages");
    tree.file(
        "/var/lib/apt/lists/archive.regolith-desktop.com_ubuntu_stable_dists_resolute_v3.5_binary-amd64_Packages",
        "Package: regolith-look-gruvbox\nVersion: 1\n\nPackage: regolith-look-nord\nVersion: 1\n",
    );
    let fix = |tree: &Tree| -> String {
        let (_, json) = tree.json(&["check", "--id", "XRES-006"]);
        json["findings"][0]["fixes"][0]["summary"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    tree.file(
        USER_FILE,
        "regolith.look.path: /usr/share/regolith-look/gruvbox\n",
    );
    assert!(fix(&tree).contains("apt install regolith-look-gruvbox"));
    // A look installed by hand: no package of that name to install.
    tree.file(
        USER_FILE,
        "regolith.look.path: /usr/share/regolith-look/catppuccin-mocha\n",
    );
    let advice = fix(&tree);
    assert!(
        advice.starts_with(
            "The enabled Regolith repositories have no regolith-look-catppuccin-mocha"
        ) && !advice.contains("apt install"),
        "{advice}"
    );
}

#[test]
fn terminal_profile_keys_are_known_and_their_dconf_values_checked() {
    // The keys regolith-ftue's terminal profile script reads: the default
    // look documents the optional ones but defines none of them, and the
    // script hands three of them to `dconf write` as they stand.
    let tree = Tree::new("terminal");
    tree.file(
        USER_FILE,
        "gnome.terminal.audible-bell: true\n\
         gnome.terminal.use-transparent-background: yes\n\
         gnome.terminal.background-transparency-percent: 10%\n\
         gnome.terminal.cursor-blink-mode: off\n\
         gnome.terminal.background-color: #1d1f21\n\
         gnome.terminal.foreground-color: #c5c8c6\n\
         gnome.terminal.scrollbar: never\n\
         gnome.terminal.font: Source Code Pro 12\n\
         gnome.terminal.color0: #000000\n\
         gnome.terminal.color15: #ffffff\n\
         gnome.terminal.audible-bel: true\n",
    );
    // Only the misspelled key is unknown; the file sets the real one already,
    // so the rename is left to the user.
    assert_eq!(
        of_check(&tree, "XRES-001"),
        [graded_line("warning", 11, "report-only")]
    );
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
    assert_eq!((found[0].0, found[0].1.as_str()), (2, r#"["i3","sway"]"#));
    assert!(found[0].2.contains("`true` or `false`"), "{found:?}");
    assert!(found[0].2.contains("not `yes`"), "{found:?}");
    assert_eq!((found[1].0, found[1].1.as_str()), (3, r#"["i3","sway"]"#));
    assert!(found[1].2.contains("whole number"), "{found:?}");

    // dconf takes only lower-case `true` and `false`, not the other
    // spellings a window manager boolean accepts.
    tree.file(
        USER_FILE,
        "gnome.terminal.use-transparent-background: TRUE\ngnome.terminal.audible-bell: on\n",
    );
    assert_eq!(
        of_check(&tree, "XRES-005"),
        [
            graded_line("warning", 1, "report-only"),
            graded_line("warning", 2, "report-only")
        ]
    );
    tree.file(
        USER_FILE,
        "gnome.terminal.use-transparent-background: true\ngnome.terminal.audible-bell: false\ngnome.terminal.background-transparency-percent: 15\n",
    );
    assert!(of_check(&tree, "XRES-005").is_empty());
}

#[test]
fn a_look_root_whose_include_is_missing_drops_its_resources() {
    // jbylsma--dotfiles: a relative look path, which the session reads from
    // the home, and a root whose includes were written relative to
    // ~/.config/regolith3/Xresources.d. That folder does not exist, so the
    // preprocessor drops the root's resources and the session falls back.
    let tree = Tree::new("look-root-include");
    let look = "/home/user/.config/regolith3/looks/jb";
    let root = format!("{look}/root");
    tree.file(USER_FILE, "regolith.look.path: .config/regolith3/looks/jb\n")
        .file(
            &root,
            "regolith.look: jb\n! Relative paths from $HOME/.config/regolith3/Xresources.d\n#include \"../looks/jb/i3xrocks\"\n# include \"../shared/colors\"\n#include \"wm\"\n#include <angled>\n",
        )
        .file(&format!("{look}/i3xrocks"), "i3xrocks.x: 1\n")
        .file(&format!("{look}/wm"), "wm.y: 1\n")
        .file("/home/user/.config/regolith3/shared/colors", "wm.z: 1\n");
    let (_, json) = tree.json(&["check", "--id", "XRES-006"]);
    let found = json["findings"].as_array().unwrap();
    assert_eq!(found.len(), 1, "{found:?}");
    let message = found[0]["message"].as_str().unwrap();
    assert_eq!(found[0]["severity"], "warning");
    assert_eq!(found[0]["sessions"].to_string(), r#"["i3","sway"]"#);
    assert_eq!(found[0]["fixes"][0]["class"], "guided");
    for part in [
        "selects /home/user/.config/regolith3/looks/jb (the session reads a relative path from the home folder)",
        "`#include \"../looks/jb/i3xrocks\"` at /home/user/.config/regolith3/looks/jb/root:3",
        "~/.config/regolith3/Xresources.d",
        "skips this look's resource file and keeps the other resource files",
    ] {
        assert!(message.contains(part), "{part}: {message}");
    }
    assert_eq!(found[0]["evidence"][1]["line"], 3);
    let out = tree.doctor(&["fix", "--yes", "--id", "XRES-006"], "");
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert_eq!(
        String::from_utf8(tree.read(&root)).unwrap(),
        "regolith.look: jb\n! Relative paths from $HOME/.config/regolith3/Xresources.d\n#include \"i3xrocks\"\n# include \"/home/user/.config/regolith3/shared/colors\"\n#include \"wm\"\n#include <angled>\n"
    );
    // The angled include still drops the root's resources.
    let (_, json) = tree.json(&["check", "--id", "XRES-006"]);
    let found = json["findings"].as_array().unwrap();
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0]["message"]
            .as_str()
            .unwrap()
            .contains("`#include <angled>` at /home/user/.config/regolith3/looks/jb/root:6"),
        "{found:?}"
    );
    assert_eq!(found[0]["severity"], "warning");
    assert_eq!(found[0]["fixes"][0]["class"], "report-only");
    assert_eq!(found[0]["evidence"][1]["line"], 6);
    // An absolute look path gets no note, and a target nobody can find
    // the advice only.
    tree.file(USER_FILE, format!("regolith.look.path: {look}\n"));
    tree.file(&root, "regolith.look: jb\n#include \"../gone\"\n");
    let (_, json) = tree.json(&["check", "--id", "XRES-006"]);
    let found = json["findings"].as_array().unwrap();
    assert_eq!(found.len(), 1, "{found:?}");
    let message = found[0]["message"].as_str().unwrap();
    assert!(!message.contains("relative path"), "{message}");
    assert_eq!(found[0]["evidence"][1]["line"], 2);
    assert_eq!(found[0]["severity"], "warning");
    assert_eq!(found[0]["fixes"][0]["class"], "report-only");
    assert!(
        found[0]["fixes"][0]["summary"]
            .as_str()
            .unwrap()
            .starts_with("Correct the include target"),
        "{found:?}"
    );
}

#[test]
fn a_wallpaper_under_a_home_variable_is_rewritten_to_a_tilde_where_the_picture_is() {
    // Yabes--dotfiles: `regolith.wallpaper.file: $HOME/dotfiles/assets/…`.
    // The session expands no variable, so it shows no wallpaper; with the
    // picture in ~/dotfiles/assets, `fix --yes` writes `~` instead.
    let tree = Tree::new("wallpaper-home-variable");
    let line = "regolith.wallpaper.file: $HOME/dotfiles/assets/shrine.jpg\n";
    tree.file(USER_FILE, format!("wm.gaps.inner.size: 5\n{line}"));
    let (_, json) = tree.json(&["check", "--id", "XRES-006"]);
    let found = json["findings"].as_array().unwrap();
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["fixes"][0]["class"], "report-only");
    // Nothing at ~/dotfiles/assets/shrine.jpg: nothing is rewritten.
    tree.doctor(&["fix", "--yes", "--id", "XRES-006"], "");
    assert_eq!(
        tree.read(USER_FILE),
        format!("wm.gaps.inner.size: 5\n{line}").into_bytes()
    );
    tree.file("/home/user/dotfiles/assets/shrine.jpg", "jpg");
    let (_, json) = tree.json(&["check", "--id", "XRES-006"]);
    let found = json["findings"].as_array().unwrap();
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["fixes"][0]["class"], "guided");
    assert_eq!(found[0]["evidence"][0]["line"], 2);
    let out = tree.doctor(&["fix", "--yes", "--id", "XRES-006"], "");
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert_eq!(
        String::from_utf8(tree.read(USER_FILE)).unwrap(),
        "wm.gaps.inner.size: 5\nregolith.wallpaper.file: ~/dotfiles/assets/shrine.jpg\n"
    );
    let (_, json) = tree.json(&["check", "--id", "XRES-006"]);
    assert_eq!(json["findings"].as_array().unwrap().len(), 0, "{json}");
}

#[test]
fn a_terminal_value_dconf_refuses_stops_the_session_at_the_first_login() {
    // eriktok--dotnet-i3: two lines of ~/.Xresources glued by a missing
    // newline. The terminal profile script's `dconf write` refuses the
    // value, and the session start script stops with it.
    let tree = Tree::new("terminal-login");
    let xresources = "/home/user/.Xresources";
    tree.file(
        xresources,
        "gnome.terminal.use-transparent-background: falseregolith.wallpaper.file: ~/w.jpg\n",
    )
    .file(
        "/usr/share/regolith-ftue/regolith-init-term-profile",
        "#!/bin/sh\n",
    )
    .file("/usr/bin/gnome-terminal", "");
    let (_, json) = tree.json(&["check", "--id", "XRES-005"]);
    let found = json["findings"].as_array().unwrap();
    assert_eq!(found.len(), 1, "{found:?}");
    let message = found[0]["message"].as_str().unwrap();
    assert_eq!(found[0]["severity"], "error");
    assert_eq!(found[0]["fixes"][0]["class"], "guided");
    for part in [
        "not `falseregolith.wallpaper.file: ~/w.jpg`",
        "while ~/.config/regolith3/flags does not exist",
        "no session starts",
        "a line break is missing before `regolith.wallpaper.file: ~/w.jpg`",
    ] {
        assert!(message.contains(part), "{part}: {message}");
    }
    let out = tree.doctor(&["fix", "--yes", "--id", "XRES-005"], "");
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(
        String::from_utf8(tree.read(xresources)).unwrap(),
        "gnome.terminal.use-transparent-background: false\nregolith.wallpaper.file: ~/w.jpg\n"
    );
    assert!(of_check(&tree, "XRES-005").is_empty());

    // A number glued to the next line is split as well.
    tree.file(
        xresources,
        "gnome.terminal.background-transparency-percent: 10gnome.terminal.audible-bell: true\n",
    );
    tree.doctor(&["fix", "--yes", "--id", "XRES-005"], "");
    assert_eq!(
        String::from_utf8(tree.read(xresources)).unwrap(),
        "gnome.terminal.background-transparency-percent: 10\ngnome.terminal.audible-bell: true\n"
    );

    // Once the look was applied (the flags folder exists), only a refresh
    // runs the script: a warning. A value that is not glued is removed, so
    // that the script's default applies; set twice, it is left to the user.
    std::fs::create_dir_all(tree.host("/home/user/.config/regolith3/flags")).unwrap();
    tree.file(xresources, "gnome.terminal.audible-bell: yes\n");
    let (_, json) = tree.json(&["check", "--id", "XRES-005"]);
    let message = json["findings"][0]["message"].as_str().unwrap().to_owned();
    assert!(message.contains("`regolith-look refresh`"), "{message}");
    assert_eq!(
        of_check(&tree, "XRES-005"),
        [graded_line("warning", 1, "guided")]
    );
    tree.doctor(&["fix", "--yes", "--id", "XRES-005"], "");
    assert_eq!(tree.read(xresources), b"");
    tree.file(xresources, "gnome.terminal.audible-bell: yes\n")
        .file(USER_FILE, "gnome.terminal.audible-bell: no\n");
    assert_eq!(
        of_check(&tree, "XRES-005"),
        [
            graded_line("warning", 1, "report-only"),
            graded_line("warning", 1, "report-only")
        ]
    );
    // With `gnome.terminal.update: false` the loader skips the script.
    tree.file(USER_FILE, "gnome.terminal.update: false\n");
    let (_, json) = tree.json(&["check", "--id", "XRES-005"]);
    let message = json["findings"][0]["message"].as_str().unwrap().to_owned();
    assert!(!message.contains("regolith-init-term-profile"), "{message}");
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

#[test]
fn a_workspace_name_without_its_number_gets_it_after_asking() {
    let tree = Tree::new("workspaces");
    tree.with_archive();
    tree.file(USER_FILE, "wm.workspace.01.name: web\n");
    assert_eq!(
        of_check(&tree, "XRES-007"),
        [graded_line("warning", 1, "guided")]
    );
    let out = tree.doctor(&["fix"], "n\n");
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(tree.read(USER_FILE), b"wm.workspace.01.name: web\n");
    let out = tree.doctor(&["fix"], "y\n");
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(tree.read(USER_FILE), b"wm.workspace.01.name: 1:web\n");
    assert!(of_check(&tree, "XRES-007").is_empty());

    // A character that ends the window manager command is left to the user.
    tree.file(USER_FILE, "wm.workspace.01.name: 1: web; mail\n");
    assert_eq!(
        of_check(&tree, "XRES-007"),
        [graded_line("warning", 1, "report-only")]
    );
}
