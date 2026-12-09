//! End-to-end tests of the `config` command on trees built at run time.

use std::process::{Command, Output};

use doctor_core::testutil::{TempTree, Value, json};

const HOME: &str = "/home/u";

fn doctor(tree: &TempTree, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_regolith-doctor"))
        .arg("--root")
        .arg(tree.root())
        .args(["--home", HOME])
        .args(args)
        .output()
        .expect("binary runs")
}

fn text(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// An i3 session whose root configuration follows the partials helper,
/// with a user partial that replaces a shipped one; no sway configuration.
fn tree() -> TempTree {
    let t = TempTree::new();
    t.file(
        "/var/lib/dpkg/status",
        "Package: regolith-session-flashback\nStatus: install ok installed\nArchitecture: all\nVersion: 1\n\n\
         Package: regolith-wm-config\nStatus: install ok installed\nArchitecture: all\nVersion: 1\n",
    )
    .file(
        "/var/lib/dpkg/info/regolith-wm-config.list",
        "/.\n/usr\n/usr/share\n/usr/share/regolith\n/usr/share/regolith/common\n\
         /usr/share/regolith/common/config.d\n/usr/share/regolith/common/config.d/10_a\n",
    )
    .file(
        "/usr/share/xsessions/regolith-x11.desktop",
        "[Desktop Entry]\nName=Regolith on X11\n",
    )
    .file(
        "/etc/regolith/i3/config",
        "include $(/usr/bin/regolith-wm-partials i3)\n\
         include $XDG_RUNTIME_DIR/regolith3/wm-partials/i3\n\
         bindsym --release Mod4+q kill\n\
         mode \"resize\" {\n  bindsym Escape mode default\n}\n\
         bindsym Mod4+Return exec x-terminal-emulator\n\
         bar {\n  status_command i3xrocks -c ~/.config/i3xrocks\n}\n\
         bar {\n  id spare\n}\n\
         exec --no-startup-id /usr/bin/picom --daemon\n",
    )
    .file(
        "/usr/share/regolith/common/config.d/10_a",
        "bindsym Mod4+Return exec $term\n",
    )
    .file("/usr/share/regolith/i3/config.d/20_b", "set $term xterm\n")
    .file("/usr/share/regolith/i3/config.d/30_c~", "")
    .file(
        "/home/u/.config/regolith3/i3/config.d/20_b",
        "set $term alacritty\n",
    );
    t
}

#[test]
fn text_shows_the_files_skips_bindings_bars_and_execs_of_each_session() {
    let t = tree();
    let out = doctor(&t, &["config"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let i3 = "i3 (installed): /etc/regolith/i3/config (replacement model)
  files:
    /etc/regolith/i3/config  [-]
    /usr/share/regolith/common/config.d/10_a  [regolith-wm-config]
    /home/u/.config/regolith3/i3/config.d/20_b  [-]
      replaces /usr/share/regolith/i3/config.d/20_b
  skipped:
    /usr/share/regolith/i3/config.d/20_b  (replaced)
    /usr/share/regolith/i3/config.d/30_c~  (ignored-name)
  bindings:
    bindsym Mod4+Return exec alacritty  (/usr/share/regolith/common/config.d/10_a:1)
    bindsym --release Mod4+q kill  (/etc/regolith/i3/config:3)
    [resize] bindsym Escape mode default  (/etc/regolith/i3/config:5)
    bindsym Mod4+Return exec x-terminal-emulator  (/etc/regolith/i3/config:7)  (same key as /usr/share/regolith/common/config.d/10_a:1)
  bars:
    bar-0: i3xrocks -c ~/.config/i3xrocks  (/etc/regolith/i3/config:8)
    spare: -  (/etc/regolith/i3/config:11)
  execs:
    --no-startup-id /usr/bin/picom --daemon (picom)  (/etc/regolith/i3/config:14)

";
    assert_eq!(
        text(&out),
        format!("{i3}sway (not installed): no root configuration\n\n")
    );
    // A root configuration without the helper reads every file it
    // includes; with nothing skipped and no bar or exec, those parts are
    // left out.
    t.file("/etc/regolith/sway/config", "bindsym Mod4+x exec foot\n");
    let out = doctor(&t, &["config", "--session", "sway"]);
    assert_eq!(
        text(&out),
        "sway (not installed): /etc/regolith/sway/config (additive model)
  files:
    /etc/regolith/sway/config  [-]
  bindings:
    bindsym Mod4+x exec foot  (/etc/regolith/sway/config:1)

"
    );
}

#[test]
fn json_has_one_entry_per_session_asked_for() {
    let t = tree();
    let out = doctor(&t, &["--json", "config", "--session", "i3"]);
    assert_eq!(out.status.code(), Some(0));
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["schema_version"], 1);
    assert_eq!(doc["sessions"].as_object().unwrap().len(), 1);
    assert_eq!(doc["sessions"]["i3"]["model"], "replacement");
    assert_eq!(doc["sessions"]["i3"]["installed"], true);
    let out = doctor(&t, &["--json", "config"]);
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["sessions"]["sway"]["root"], Value::Null);
    assert_eq!(doc["sessions"]["sway"]["files"], json!([]));
}

#[test]
fn a_root_that_is_not_there_is_an_error() {
    for command in [
        "config", "session", "live", "bar", "keyboard", "settings", "keys",
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_regolith-doctor"))
            .args(["--root", "/nonexistent/root", command])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(3), "{command}");
        assert!(out.stdout.is_empty(), "{command}");
        assert_eq!(
            String::from_utf8_lossy(&out.stderr),
            "regolith-doctor: root `/nonexistent/root` is not a directory\n",
            "{command}"
        );
    }
}
