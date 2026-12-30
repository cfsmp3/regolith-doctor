//! End-to-end tests of the session model: the `session` command, the
//! session checks and their fixes, on trees built at run time.

use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::PathBuf;
use std::process::{Command, Output};

#[path = "session/accessibility.rs"]
mod accessibility;
#[path = "session/audio.rs"]
mod audio;
#[path = "session/autostart.rs"]
mod autostart;
#[path = "session/battery_warnings.rs"]
mod battery_warnings;
#[path = "session/brightness.rs"]
mod brightness;
#[path = "session/capture.rs"]
mod capture;
#[path = "session/default_apps.rs"]
mod default_apps;
#[path = "session/end_session.rs"]
mod end_session;
#[path = "session/external_bars.rs"]
mod external_bars;
#[path = "session/flatpak.rs"]
mod flatpak;
#[path = "session/gestures.rs"]
mod gestures;
#[path = "session/input.rs"]
mod input;
#[path = "session/input_devices.rs"]
mod input_devices;
#[path = "session/input_methods.rs"]
mod input_methods;
#[path = "session/keep_awake.rs"]
mod keep_awake;
#[path = "session/key_remaps.rs"]
mod key_remaps;
#[path = "session/keyboard_backlight.rs"]
mod keyboard_backlight;
#[path = "session/keyboard_capture.rs"]
mod keyboard_capture;
#[path = "session/launcher_pages.rs"]
mod launcher_pages;
#[path = "session/location.rs"]
mod location;
#[path = "session/login_screen.rs"]
mod login_screen;

#[path = "session/monitor_settings.rs"]
mod monitor_settings;

#[path = "session/notifications.rs"]
mod notifications;

#[path = "session/nvidia.rs"]
mod nvidia;

#[path = "session/picom_versions.rs"]
mod picom_versions;

#[path = "session/power_keys.rs"]
mod power_keys;

#[path = "session/radio.rs"]
mod radio;

#[path = "session/recording.rs"]
mod recording;

#[path = "session/removable_media.rs"]
mod removable_media;

#[path = "session/start_paths.rs"]
mod start_paths;

#[path = "session/window_rules.rs"]
mod window_rules;

#[path = "session/workspace_app_names.rs"]
mod workspace_app_names;

#[path = "session/xwayland.rs"]
mod xwayland;

/// A system tree with both Regolith sessions installed, removed on drop.
struct Tree(PathBuf);

const HOME: &str = "/home/user";
const KEYRING: &str = "/usr/share/keyrings/regolith-archive-keyring.gpg";

impl Tree {
    fn new(name: &str) -> Self {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("session-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let tree = Tree(dir);
        let mut status = String::new();
        for package in [
            "regolith-session-flashback",
            "regolith-session-sway",
            "regolith-compositor-picom-glx",
        ] {
            status.push_str(&format!(
                "Package: {package}\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.0-1regolith-resolute\n\n"
            ));
        }
        tree.file("/var/lib/dpkg/status", &status)
            .file("/etc/os-release", "ID=ubuntu\nVERSION_CODENAME=resolute\n")
            .file("/etc/passwd", "user:x:1000:1000:U:/home/user:/bin/bash\n")
            .file("/etc/environment", "PATH=\"/usr/local/bin:/usr/bin:/bin\"\n")
            .link("/usr/lib/environment.d/99-environment.conf", "/etc/environment")
            .file(
                "/usr/share/xsessions/regolith-x11.desktop",
                "[Desktop Entry]\nName=Regolith / X11\nExec=/usr/bin/regolith-session-x11-launch\nTryExec=/usr/bin/regolith-session-x11-launch\nType=Application\nDesktopNames=Regolith;GNOME-Flashback;GNOME\n",
            )
            .file(
                "/usr/share/wayland-sessions/regolith-wayland.desktop",
                "[Desktop Entry]\nName=Regolith / Wayland\nExec=/usr/bin/regolith-session-wayland-launch\nType=Application\nDesktopNames=Regolith-Wayland;GNOME;sway\n",
            )
            .file(
                "/usr/lib/systemd/user/regolith-x11.service",
                "[Service]\nExecStart=regolith-session-x11\n",
            )
            .file(
                "/usr/lib/systemd/user/regolith-wayland.service",
                "[Service]\nExecStart=regolith-session-wayland\n",
            )
            .file("/usr/lib/systemd/user/regolith-x11.target", "[Unit]\n")
            .file("/usr/lib/systemd/user/regolith-wayland.target", "[Unit]\n")
            .file(
                "/usr/lib/systemd/user/gnome-flashback-polkit.service",
                "[Service]\nExecStart=/usr/libexec/gnome-flashback-polkit\n",
            )
            .file("/usr/share/gnome-session/sessions/regolith-x11.session", "")
            .file("/usr/share/gnome-session/sessions/regolith-wayland.session", "")
            .file(
                "/etc/regolith/common.conf",
                "bar {\n}\nbindsym Mod4+d exec ilia -p apps\nbindsym Mod4+Return exec xterm\n",
            )
            .file(
                "/etc/regolith/i3/config",
                "include ../common.conf\ninclude /usr/share/regolith/common/config.d/82_rofication*\ninclude /usr/share/regolith/i3/config.d/82_rofication*\nexec picom --backend xrender\n",
            )
            .file(
                "/etc/regolith/sway/config",
                "include ../common.conf\ninclude /usr/share/regolith/common/config.d/82_rofication*\n",
            )
            .file("/usr/share/regolith/sway/config.d/85_polkit", "exec mate-polkit\n")
            .file(
                "/usr/share/regolith/common/config.d/82_rofication-ilia",
                "set_from_resource $wm.program.notifications wm.program.notifications /usr/bin/rofication-daemon\nexec --no-startup-id $wm.program.notifications\n",
            )
            .file(
                "/usr/share/xdg-desktop-portal/regolith-portals.conf",
                "[preferred]\ndefault=gtk\norg.freedesktop.impl.portal.Settings=gtk;gnome\norg.freedesktop.impl.portal.ScreenCast=none\n",
            )
            .file(
                "/usr/share/xdg-desktop-portal/regolith-wayland-portals.conf",
                "[preferred]\ndefault=wlr;gtk;\n",
            )
            .file(
                "/usr/share/xdg-desktop-portal/portals/gtk.portal",
                "[portal]\nDBusName=org.freedesktop.impl.portal.desktop.gtk\nInterfaces=org.freedesktop.impl.portal.FileChooser;org.freedesktop.impl.portal.AppChooser;org.freedesktop.impl.portal.Settings;org.freedesktop.impl.portal.Inhibit;org.freedesktop.impl.portal.Print;org.freedesktop.impl.portal.Notification;\nUseIn=gnome\n",
            )
            .file(
                "/usr/share/xdg-desktop-portal/portals/wlr.portal",
                "[portal]\nDBusName=org.freedesktop.impl.portal.desktop.wlr\nInterfaces=org.freedesktop.impl.portal.Screenshot;org.freedesktop.impl.portal.ScreenCast;\nUseIn=wlroots;sway;\n",
            )
            .file(
                "/usr/share/dbus-1/services/org.freedesktop.impl.portal.desktop.gtk.service",
                "[D-BUS Service]\nName=org.freedesktop.impl.portal.desktop.gtk\nExec=/usr/libexec/xdg-desktop-portal-gtk\n",
            )
            .file(
                "/usr/share/dbus-1/services/org.freedesktop.impl.portal.desktop.wlr.service",
                "[D-BUS Service]\nName=org.freedesktop.impl.portal.desktop.wlr\nExec=/usr/libexec/xdg-desktop-portal-wlr\n",
            )
            .file(
                "/etc/xdg/autostart/picom.desktop",
                "[Desktop Entry]\nType=Application\nName=picom\nTryExec=picom\nExec=picom\n",
            )
            .file(
                "/etc/xdg/xdg-regolith-x11/autostart/picom.desktop",
                "[Desktop Entry]\nType=Application\nName=picom\nExec=picom\nHidden=true\n",
            )
            .file(
                "/etc/xdg/xdg-regolith-wayland/autostart/picom.desktop",
                "[Desktop Entry]\nType=Application\nName=picom\nExec=picom\nHidden=true\n",
            )
            .dir(HOME);
        for program in [
            "/usr/bin/regolith-session-x11-launch",
            "/usr/bin/regolith-session-wayland-launch",
            "/usr/bin/regolith-session-x11",
            "/usr/bin/regolith-session-wayland",
            "/usr/bin/gnome-session",
            "/usr/bin/i3",
            "/usr/bin/sway",
            "/usr/bin/picom",
            "/usr/bin/mate-polkit",
            "/usr/bin/rofication-daemon",
            "/usr/bin/ilia",
            "/usr/bin/xterm",
            "/usr/libexec/gnome-flashback-polkit",
        ] {
            tree.program(program);
        }
        tree
    }

    fn builtin(name: &str, version: &str) -> Self {
        let tree = Self::new(name);
        let status: String = ["regolith-session-flashback", "regolith-session-sway"]
            .iter()
            .map(|package| format!("Package: {package}\nStatus: install ok installed\nArchitecture: amd64\nVersion: {version}\n\n"))
            .collect();
        tree.remove("/usr/share/xsessions/regolith-x11.desktop")
            .remove("/usr/share/wayland-sessions/regolith-wayland.desktop")
            .remove("/usr/lib/systemd/user/regolith-x11.service")
            .remove("/usr/lib/systemd/user/regolith-wayland.service")
            .remove("/usr/lib/systemd/user/regolith-x11.target")
            .remove("/usr/lib/systemd/user/regolith-wayland.target")
            .remove("/usr/share/gnome-session/sessions/regolith-x11.session")
            .file("/etc/os-release", "ID=ubuntu\nVERSION_ID=22.04\nVERSION_CODENAME=jammy\n")
            .file("/var/lib/dpkg/status", &status)
            .file("/usr/share/xsessions/regolith.desktop", "[Desktop Entry]\nName=Regolith\nExec=/usr/bin/regolith-session\n")
            .file("/usr/share/wayland-sessions/regolith-sway.desktop", "[Desktop Entry]\nName=Regolith\nExec=/usr/bin/gnome-session --builtin --session=regolith-wayland\n")
            .file("/usr/share/gnome-session/sessions/regolith.session", "[GNOME Session]\nRequiredComponents=gnome-flashback;i3;\n")
            .program("/usr/bin/regolith-session")
            .program("/usr/bin/regolith-session-init")
            .program("/usr/bin/sway-regolith");
        tree
    }
    fn host(&self, path: &str) -> PathBuf {
        self.0.join(path.trim_start_matches('/'))
    }

    fn file(&self, path: &str, text: &str) -> &Self {
        let host = self.host(path);
        std::fs::create_dir_all(host.parent().unwrap()).unwrap();
        std::fs::write(host, text).unwrap();
        self
    }

    fn bytes(&self, path: &str, bytes: &[u8]) -> &Self {
        let host = self.host(path);
        std::fs::create_dir_all(host.parent().unwrap()).unwrap();
        std::fs::write(host, bytes).unwrap();
        self
    }

    fn with_archive(&self) -> &Self {
        self.file(
            "/etc/apt/sources.list.d/regolith.list",
            &format!("deb [signed-by={KEYRING}] https://archive.regolith-desktop.com/ubuntu/stable resolute main\n"),
        )
        .bytes(KEYRING, doctor_checks::data::ARCHIVE_KEYRING)
    }

    fn dir(&self, path: &str) -> &Self {
        std::fs::create_dir_all(self.host(path)).unwrap();
        self
    }

    fn link(&self, path: &str, target: &str) -> &Self {
        let host = self.host(path);
        std::fs::create_dir_all(host.parent().unwrap()).unwrap();
        symlink(target, host).unwrap();
        self
    }

    fn program(&self, path: &str) -> &Self {
        self.file(path, "#!/bin/sh\n");
        std::fs::set_permissions(self.host(path), std::fs::Permissions::from_mode(0o755)).unwrap();
        self
    }

    fn remove(&self, path: &str) -> &Self {
        std::fs::remove_file(self.host(path)).unwrap();
        self
    }

    fn read(&self, path: &str) -> Option<String> {
        std::fs::read(self.host(path))
            .ok()
            .map(|b| String::from_utf8(b).unwrap())
    }

    fn exists(&self, path: &str) -> bool {
        std::fs::symlink_metadata(self.host(path)).is_ok()
    }

    fn is_link(&self, path: &str) -> bool {
        std::fs::symlink_metadata(self.host(path)).is_ok_and(|m| m.file_type().is_symlink())
    }

    fn doctor(&self, args: &[&str]) -> Output {
        self.doctor_with_home(HOME, args)
    }

    fn doctor_with_home(&self, home: &str, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_regolith-doctor"))
            .arg("--root")
            .arg(&self.0)
            .arg("--home")
            .arg(home)
            .args(args)
            .env_clear()
            // Under a coverage run, the profile file of the instrumented binary.
            .envs(std::env::var_os("LLVM_PROFILE_FILE").map(|v| ("LLVM_PROFILE_FILE", v)))
            .output()
            .unwrap()
    }

    fn json(&self, args: &[&str]) -> (i32, serde_json::Value) {
        self.json_with_home(HOME, args)
    }

    fn json_with_home(&self, home: &str, args: &[&str]) -> (i32, serde_json::Value) {
        let mut all = vec!["--json"];
        all.extend_from_slice(args);
        let out = self.doctor_with_home(home, &all);
        let json = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
            panic!(
                "{e}: {}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            )
        });
        (out.status.code().unwrap(), json)
    }

    /// `(id, severity, sessions, first path, first line)` of every finding
    /// of the session checks.
    fn findings(&self) -> Vec<(String, String, String, String, Option<u64>)> {
        let (_, json) = self.json(&["check"]);
        json["findings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|f| !f["id"].as_str().unwrap().starts_with("APT"))
            .map(|f| {
                let sessions: Vec<&str> = f["sessions"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|s| s.as_str().unwrap())
                    .collect();
                (
                    f["id"].as_str().unwrap().to_owned(),
                    f["severity"].as_str().unwrap().to_owned(),
                    sessions.join(","),
                    f["evidence"][0]["path"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                    f["evidence"][0]["line"].as_u64(),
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
fn the_session_command_names_the_builtin_startup_layout() {
    let older = Tree::builtin("layout-3-0", "0.9.6-1regolith-jammy");
    let newer = Tree::builtin("layout-3-1", "1.0.5-1regolith-jammy");
    let modern = Tree::new("layout-modern");
    for (tree, layout) in [
        (&older, Some("builtin-3.0")),
        (&newer, Some("builtin-3.1")),
        (&modern, None),
    ] {
        let (code, report) = tree.json(&["session"]);
        assert_eq!(code, 0);
        for session in ["i3", "sway"] {
            let model = report["sessions"][session].as_object().unwrap();
            assert_eq!(model.contains_key("layout"), layout.is_some());
            assert_eq!(
                model.get("layout").and_then(serde_json::Value::as_str),
                layout
            );
        }
    }
    let out = older.doctor(&["session"]);
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(
        text.lines()
            .filter(|line| *line == "  layout: builtin-3.0")
            .count(),
        2
    );
}

#[test]
fn builtin_sessions_select_the_fixed_window_manager_configs() {
    for (name, version) in [
        ("fixed-3-0", "0.9.6-1regolith-jammy"),
        ("fixed-3-1", "1.0.5-1regolith-jammy"),
    ] {
        let tree = Tree::builtin(name, version);
        tree.file(
            "/etc/environment",
            "XDG_CONFIG_DIRS=/etc/site:/etc/xdg\nXDG_CONFIG_HOME=/home/user/settings\n",
        )
        .file("/etc/site/regolith3/i3/config", "")
        .file("/etc/site/regolith3/sway/config", "")
        .file("/etc/site/regolith3/Xresources", "wm.gaps.inner.size: 2\n")
        .file(
            "/home/user/settings/regolith3/Xresources",
            "wm.gaps.inner.size: 3\n",
        )
        .file(
            "/home/user/.config/regolith3/Xresources",
            "wm.gaps.inner.size: 5\n",
        );
        let (_, session) = tree.json(&["session", "XDG_CONFIG_DIRS"]);
        assert_eq!(
            session["sessions"]["sway"]["environment"]["XDG_CONFIG_DIRS"]["session"]["value"],
            "/etc/site:/etc/xdg"
        );
        let (_, config) = tree.json(&["config"]);
        for wm in ["i3", "sway"] {
            assert_eq!(
                config["sessions"][wm]["root"]["path"],
                format!("/etc/regolith/{wm}/config")
            );
            tree.file(&format!("/home/user/.config/regolith3/{wm}/config"), "");
        }
        let (_, config) = tree.json(&["config"]);
        let (_, keys) = tree.json(&["keys", "wm.gaps.inner.size"]);
        for wm in ["i3", "sway"] {
            assert_eq!(
                config["sessions"][wm]["root"]["path"],
                format!("/home/user/.config/regolith3/{wm}/config")
            );
            let key = &keys["keys"][0]["sessions"][wm];
            assert_eq!(key["value"], "5");
            assert_eq!(
                key["origin"]["path"],
                "/home/user/.config/regolith3/Xresources"
            );
        }
    }
}

#[test]
fn check_reports_checks_that_need_the_newer_session_layout() {
    let tree = Tree::builtin("builtin-skips", "0.9.6-1regolith-jammy");
    let (_, report) = tree.json(&["check"]);
    assert!(report.get("failures").is_none(), "{}", report["failures"]);
    let skipped: Vec<_> = report["skipped"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["reason"] == "needs-3.2-session")
        .map(|entry| entry["id"].as_str().unwrap())
        .collect();
    let expected = [
        "A11Y-005",
        "AUTO-001",
        "AUTO-002",
        "AUTO-003",
        "COMP-001",
        "COMP-002",
        "COMP-005",
        "COMP-006",
        "COMP-007",
        "COMP-008",
        "INPUT-002",
        "INPUT-005",
        "INPUT-006",
        "INPUT-007",
        "INPUT-008",
        "INPUT-009",
        "KBD-005",
        "KBD-006",
        "KBD-007",
        "KBD-008",
        "KBD-009",
        "KBD-010",
        "KBD-011",
        "LNCH-001",
        "LNCH-002",
        "LNCH-004",
        "LNCH-005",
        "LNCH-006",
        "LNCH-007",
        "LNCH-008",
        "LNCH-009",
        "LOC-001",
        "LOC-002",
        "LOC-003",
        "LOC-004",
        "NOTIF-001",
        "NOTIF-003",
        "NOTIF-004",
        "NOTIF-005",
        "PORT-001",
        "PORT-003",
        "PORT-004",
        "PWR-004",
        "PWR-005",
        "PWR-006",
        "PWR-007",
        "PWR-008",
        "PWR-009",
        "PWR-010",
        "PWR-011",
        "PWR-012",
        "PWR-013",
        "SES-004",
        "SES-009",
        "SES-013",
        "SES-016",
        "XWL-001",
        "XWL-002",
        "XWL-003",
    ];
    assert_eq!(skipped, expected);
    assert!(
        report["findings"]
            .as_array()
            .unwrap()
            .iter()
            .all(|f| { !skipped.contains(&f["id"].as_str().unwrap()) })
    );

    let out = tree.doctor(&["check"]);
    let text = String::from_utf8(out.stdout).unwrap();
    let skip_line = format!(
        "skipped, needs-3.2-session (a builtin session uses the older startup layout): {}",
        expected.join(", ")
    );
    assert!(text.lines().any(|line| line == skip_line), "{text}");
}

#[test]
fn check_keeps_the_modern_session_findings_on_a_mixed_root() {
    let tree = Tree::builtin("mixed-layout", "0.9.6-1regolith-jammy");
    let resources = "/etc/xdg/regolith3/Xresources";
    tree.file(
        "/usr/share/wayland-sessions/regolith-wayland.desktop",
        "[Desktop Entry]\nName=Regolith\nExec=/usr/bin/regolith-session-wayland-launch\n",
    )
    .file(
        "/var/lib/dpkg/status",
        "Package: regolith-session-flashback\nStatus: install ok installed\nArchitecture: amd64\nVersion: 0.9.6-1regolith-jammy\n\nPackage: regolith-session-sway\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.3.1-1regolith-jammy\n",
    )
    .file("/home/user/.config/environment.d/60-im.conf", "GTK_IM_MODULE=xim\n")
    .file(resources, "wm.gaps: 2\n");
    std::fs::set_permissions(tree.host(resources), std::fs::Permissions::from_mode(0o000)).unwrap();
    let (_, report) = tree.json(&["check"]);
    assert!(report.get("failures").is_none(), "{}", report["failures"]);
    let findings: Vec<_> = report["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["id"] == "KBD-005")
        .collect();
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0]["sessions"], serde_json::json!(["sway"]));
    assert!(
        findings[0]["message"]
            .as_str()
            .unwrap()
            .contains("GTK_IM_MODULE=xim")
    );
    let unreadable: Vec<_> = report["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["id"] == "SES-016")
        .collect();
    assert_eq!(unreadable.len(), 1);
    assert_eq!(unreadable[0]["sessions"], serde_json::json!(["sway"]));
    assert_eq!(unreadable[0]["evidence"][0]["path"], resources);
    for id in ["KBD-005", "SES-016"] {
        assert!(
            report["skipped"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["id"] == id && s["reason"] == "needs-3.2-session")
        );
    }
}

#[test]
fn a_healthy_tree_reports_nothing_and_needs_no_fix() {
    let tree = Tree::new("healthy");
    tree.program("/usr/bin/dbus-send");
    tree.with_input_mirrors();
    tree.with_archive();
    assert_eq!(tree.findings(), []);
    let out = tree.doctor(&["fix", "--dry-run"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(out.stdout.is_empty());
    assert!(!tree.exists("/home/user/.local"));
}

#[test]
fn session_json_reports_the_model() {
    let tree = Tree::new("model");
    tree.file(
        "/home/user/.config/environment.d/50-mess.conf",
        "QT_QPA_PLATFORM=wayland\n",
    );
    let (code, json) = tree.json(&["session"]);
    assert_eq!(code, 0);
    assert_eq!(json["schema_version"], 1);
    let i3 = &json["sessions"]["i3"];
    assert_eq!(
        i3["desktops"],
        serde_json::json!(["Regolith", "GNOME-Flashback", "GNOME"])
    );
    assert_eq!(
        i3["desktops_from"]["path"],
        "/usr/share/xsessions/regolith-x11.desktop"
    );
    assert_eq!(i3["desktops_from"]["line"], 6);
    let qt = &i3["environment"]["QT_QPA_PLATFORM"]["session"];
    assert_eq!(qt["value"], "wayland");
    assert_eq!(
        qt["origin"],
        serde_json::json!([{ "layer": "environment.d", "path": "/home/user/.config/environment.d/50-mess.conf", "line": 1 }])
    );
    let path = &i3["environment"]["PATH"]["session"]["origin"][0];
    assert_eq!(path["layer"], "pam");
    assert!(path["path"].is_null() && path["line"].is_null());
    let picom = &i3["autostart"][0];
    assert_eq!(picom["id"], "picom.desktop");
    assert_eq!(
        picom["path"],
        "/etc/xdg/xdg-regolith-x11/autostart/picom.desktop"
    );
    assert_eq!(picom["started"], false);
    assert_eq!(picom["reason"], "hidden");
    assert_eq!(
        picom["shadowed"],
        serde_json::json!(["/etc/xdg/autostart/picom.desktop"])
    );
    assert_eq!(
        i3["portals"]["config"],
        "/usr/share/xdg-desktop-portal/regolith-portals.conf"
    );
    assert_eq!(i3["portals"]["fallback"], false);
    assert_eq!(i3["portals"]["interfaces"]["FileChooser"], "gtk");
    assert!(i3["portals"]["interfaces"]["ScreenCast"].is_null());
    assert_eq!(
        json["sessions"]["sway"]["portals"]["interfaces"]["ScreenCast"],
        "wlr"
    );
    assert_eq!(
        i3["notifications"],
        serde_json::json!([{ "source": "partial", "path": "/usr/share/regolith/common/config.d/82_rofication-ilia", "name": "rofication-daemon" }])
    );
    let wm_desktop =
        &json["sessions"]["sway"]["environment"]["XDG_CURRENT_DESKTOP"]["window_manager"];
    assert_eq!(wm_desktop["origin"][0]["layer"], "session-script");
    let (_, only) = tree.json(&["session", "--session", "sway", "PATH", "NOPE"]);
    assert!(only["sessions"].get("i3").is_none());
    let env = only["sessions"]["sway"]["environment"].as_object().unwrap();
    assert_eq!(env.keys().collect::<Vec<_>>(), ["NOPE", "PATH"]);
    assert!(env["NOPE"]["session"]["value"].is_null());
    assert_eq!(tree.doctor(&["session", "1BAD"]).status.code(), Some(3));
}

#[test]
fn session_text_reports_the_model() {
    let text = |tree: &Tree, args: &[&str]| {
        let out = tree.doctor(args);
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    let portals = "    AppChooser: gtk
    FileChooser: gtk
    Inhibit: gtk
    Notification: gtk
    Print: gtk
    ScreenCast: none
    Screenshot: none
    Secret: none
    Settings: gtk
  notifications:
    partial rofication-daemon (/usr/share/regolith/common/config.d/82_rofication-ilia)
";
    let picom =
        "    picom.desktop: not started (hidden), /etc/xdg/xdg-regolith-x11/autostart/picom.desktop
      shadows /etc/xdg/autostart/picom.desktop
";
    let tree = Tree::new("text");
    tree.file(
        "/home/user/.config/environment.d/50-mess.conf",
        "QT_QPA_PLATFORM=wayland\n",
    );
    assert_eq!(
        text(
            &tree,
            &[
                "session",
                "--session",
                "i3",
                "PATH",
                "QT_QPA_PLATFORM",
                "NOPE"
            ]
        ),
        format!(
            "i3
  desktops: Regolith:GNOME-Flashback:GNOME (from /usr/share/xsessions/regolith-x11.desktop:6)
  environment:
    NOPE
      session: unset
      window manager: unset
    PATH
      session: \"/usr/local/bin:/usr/bin:/bin\" from pam
      window manager: \"/usr/local/bin:/usr/bin:/bin\" from pam
    QT_QPA_PLATFORM
      session: \"wayland\" from environment.d /home/user/.config/environment.d/50-mess.conf:1
      window manager: \"wayland\" from environment.d /home/user/.config/environment.d/50-mess.conf:1
  autostart:
{picom}  portals: configuration /usr/share/xdg-desktop-portal/regolith-portals.conf
{portals}"
        )
    );
    // An entry that starts, one no file of which counts, a value the doctor
    // cannot work out, no portal configuration, and the desktops from the
    // launcher's default when the session file names none.
    let more = Tree::new("text-more");
    more.file(
        "/etc/xdg/autostart/tool.desktop",
        "[Desktop Entry]\nType=Application\nName=tool\nExec=/usr/bin/picom\n",
    )
    .file(
        "/etc/xdg/autostart/gone.desktop",
        "[Desktop Entry]\nType=Application\nName=gone\nTryExec=/usr/bin/nothing\nExec=nothing\n",
    )
    .file("/home/user/.profile", "export FOO=\"$(uname)\"\n")
    .file(
        "/usr/share/xsessions/regolith-x11.desktop",
        "[Desktop Entry]\nName=Regolith / X11\nExec=/usr/bin/regolith-session-x11-launch\nType=Application\n",
    )
    .remove("/usr/share/xdg-desktop-portal/regolith-portals.conf");
    assert_eq!(
        text(&more, &["session", "--session", "i3", "FOO", "XDG_DATA_DIRS"]),
        format!(
            "i3
  desktops: Regolith:GNOME-Flashback:GNOME (from the launcher's default)
  environment:
    FOO
      session: (unknown) from profile /home/user/.profile:1
      window manager: (unknown) from profile /home/user/.profile:1
    XDG_DATA_DIRS
      session: \"/usr/share/regolith-x11:/usr/local/share/:/usr/share/\" from xsession /etc/X11/Xsession.d/60x11-common_xdg_path
      window manager: \"/usr/share/regolith-x11:/usr/local/share/:/usr/share/\" from xsession /etc/X11/Xsession.d/60x11-common_xdg_path
  autostart:
    gone.desktop: not started (ignored), no file counts
      shadows /etc/xdg/autostart/gone.desktop
{picom}    tool.desktop: started, /etc/xdg/autostart/tool.desktop
  portals: no configuration file, UseIn fallback
{portals}"
        )
    );
    let none = Tree::new("text-none");
    none.file("/var/lib/dpkg/status", "");
    assert_eq!(
        text(&none, &["session"]),
        "No Regolith session is installed.\n"
    );
    // A file the model must read and may not (the tests do not run as
    // root) fails the command: the environment, then an autostart entry.
    let locked = Tree::new("text-locked");
    let mode = |path: &str, mode: u32| {
        std::fs::set_permissions(locked.host(path), std::fs::Permissions::from_mode(mode)).unwrap()
    };
    mode("/etc/environment", 0o000);
    let refused = |path: &str| {
        let out = locked.doctor(&["session"]);
        assert_eq!(out.status.code(), Some(3));
        assert!(out.stdout.is_empty());
        assert_eq!(
            String::from_utf8_lossy(&out.stderr),
            format!("regolith-doctor: cannot read `{path}`: Permission denied (os error 13)\n")
        );
    };
    refused("/etc/environment");
    mode("/etc/environment", 0o644);
    mode("/etc/xdg/xdg-regolith-x11/autostart/picom.desktop", 0o000);
    refused("/etc/xdg/xdg-regolith-x11/autostart/picom.desktop");
}

#[test]
fn the_i3_only_rofication_partial_starts_regolith_daemon_in_i3() {
    // regolith-i3-rofication (rofi viewer) instead of regolith-wm-rofication-ilia:
    // its partial is i3-only and starts the same daemon.
    let tree = Tree::new("rofication-i3");
    let partial = "/usr/share/regolith/i3/config.d/82_rofication";
    tree.remove("/usr/share/regolith/common/config.d/82_rofication-ilia")
        .file(
            partial,
            "set_from_resource $wm.program.notification_ui wm.program.notification_ui /usr/bin/rofication-gui\nbindsym $mod+n exec --no-startup-id $wm.program.notification_ui\nset_from_resource $wm.program.notifications wm.program.notifications /usr/bin/rofication-daemon\nexec --no-startup-id $wm.program.notifications\n",
        );
    let notif = |tree: &Tree| -> Vec<(String, String, String, String, Option<u64>)> {
        tree.findings()
            .into_iter()
            .filter(|f| f.0 == "NOTIF-001")
            .collect()
    };
    // i3 has its daemon; sway really has none.
    assert_eq!(
        notif(&tree),
        [(
            "NOTIF-001".into(),
            "error".into(),
            "sway".into(),
            "/usr/share/regolith/common/config.d/82_rofication-ilia".into(),
            None
        )]
    );
    let (_, json) = tree.json(&["session"]);
    assert_eq!(
        json["sessions"]["i3"]["notifications"],
        serde_json::json!([{ "source": "partial", "path": partial, "name": "rofication-daemon" }])
    );
    assert_eq!(
        json["sessions"]["sway"]["notifications"],
        serde_json::json!([])
    );
    // Another daemon competes with it in i3 only.
    tree.file(
        "/etc/xdg/autostart/dunst.desktop",
        "[Desktop Entry]\nType=Application\nName=Dunst\nExec=dunst\n",
    )
    .program("/usr/bin/dunst");
    assert_eq!(
        notif(&tree),
        [(
            "NOTIF-001".into(),
            "warning".into(),
            "i3".into(),
            "/etc/xdg/autostart/dunst.desktop".into(),
            None
        )]
    );
}

#[test]
fn another_desktops_programs_in_the_regolith_session_are_hidden_for_the_user() {
    use doctor_core::gvariant::Value;
    use doctor_core::testutil::{gvdb, variant};
    let tree = Tree::new("cotenants");
    tree.file(
        "/usr/share/gnome-session/sessions/regolith-x11.session",
        "[GNOME Session]\nRequiredComponents=org.gnome.SettingsDaemon.Color;gnome-flashback;regolith-x11;\n",
    )
    .file(
        "/etc/xdg/autostart/marco.desktop",
        "[Desktop Entry]\nType=Application\nName=Marco\nExec=marco --replace\n",
    )
    .file(
        "/home/user/.config/autostart/plank.desktop",
        "[Desktop Entry]\nType=Application\nName=Plank\nExec=plank\n",
    )
    .file(
        "/etc/xdg/autostart/redshift-gtk.desktop",
        "[Desktop Entry]\nType=Application\nName=Redshift\nExec=redshift-gtk\n",
    )
    .program("/usr/bin/marco")
    .program("/usr/bin/plank")
    .program("/usr/bin/redshift-gtk");
    let ses013 = |tree: &Tree| -> Vec<(String, String, String, String, Option<u64>)> {
        tree.findings()
            .into_iter()
            .filter(|f| f.0 == "SES-013")
            .collect()
    };
    // Night light is off: redshift is the only night light, and fine.
    assert_eq!(
        ses013(&tree),
        [
            (
                "SES-013".into(),
                "error".into(),
                "i3".into(),
                "/etc/xdg/autostart/marco.desktop".into(),
                None
            ),
            (
                "SES-013".into(),
                "warning".into(),
                "i3,sway".into(),
                "/home/user/.config/autostart/plank.desktop".into(),
                None
            ),
        ]
    );
    // GNOME's night light on as well: the two fight in i3.
    let db = tree.host("/home/user/.config/dconf/user");
    std::fs::create_dir_all(db.parent().unwrap()).unwrap();
    std::fs::write(
        db,
        gvdb(
            &[(
                "/org/gnome/settings-daemon/plugins/color/night-light-enabled",
                variant(&Value::Bool(true)),
            )],
            &[],
        ),
    )
    .unwrap();
    let found = ses013(&tree);
    assert_eq!(found.len(), 3, "{found:?}");
    assert!(
        found.contains(&(
            "SES-013".into(),
            "warning".into(),
            "i3".into(),
            "/etc/xdg/autostart/redshift-gtk.desktop".into(),
            None
        )),
        "{found:?}"
    );
    // The fix hides the system entries for the user; the user's own plank
    // file is left to them.
    let out = tree.doctor(&["fix", "--yes", "--id", "SES-013"]);
    assert_ne!(
        out.status.code(),
        Some(3),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        tree.read("/home/user/.config/autostart/marco.desktop")
            .unwrap()
            .contains("Hidden=true")
    );
    let left: Vec<String> = ses013(&tree).into_iter().map(|f| f.3).collect();
    assert_eq!(left, ["/home/user/.config/autostart/plank.desktop"]);
}

#[test]
fn profiles_run_before_the_launcher_on_x11_and_after_it_on_wayland() {
    let tree = Tree::new("profiles");
    tree.file("/home/user/.profile", "export XDG_CONFIG_DIRS=/etc/xdg\n");
    let (_, json) = tree.json(&["session", "XDG_CONFIG_DIRS"]);
    let value =
        |s: &str| json["sessions"][s]["environment"]["XDG_CONFIG_DIRS"]["session"]["value"].clone();
    assert_eq!(value("i3"), "/etc/xdg/xdg-regolith-x11:/etc/xdg");
    assert_eq!(value("sway"), "/etc/xdg");
}

#[test]
fn no_regolith_session_means_no_model_and_no_finding() {
    let tree = Tree::new("none");
    tree.file("/var/lib/dpkg/status", "");
    let (code, json) = tree.json(&["session"]);
    assert_eq!(code, 0);
    assert_eq!(json["sessions"], serde_json::json!({}));
    assert_eq!(tree.findings(), []);
}

#[test]
fn ses002_leaves_a_toolkit_move_to_a_builtin_session_manual() {
    let tree = Tree::builtin("builtin-toolkit", "1.0.5-1regolith-jammy");
    let conf = "/home/user/.config/environment.d/50-toolkit.conf";
    tree.file(
        "/usr/share/xsessions/regolith-x11.desktop",
        "[Desktop Entry]\nExec=/usr/bin/regolith-session-x11-launch\n",
    )
    .file(conf, "QT_QPA_PLATFORM=wayland\n");
    let (_, report) = tree.json(&["check", "--id", "SES-002"]);
    let findings = report["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0]["sessions"], serde_json::json!(["i3"]));
    let out = tree.doctor(&["fix", "--yes", "--id", "SES-002"]);
    assert_ne!(out.status.code(), Some(3));
    assert_eq!(
        tree.read(conf).as_deref(),
        Some("QT_QPA_PLATFORM=wayland\n")
    );
    assert!(!tree.exists("/home/user/.config/regolith3/sway/env"));
}

#[test]
fn a_wayland_value_in_environment_d_moves_to_the_sway_file() {
    let tree = Tree::new("move");
    tree.program("/usr/bin/dbus-send");
    tree.with_input_mirrors();
    tree.with_archive();
    let conf = "/home/user/.config/environment.d/50-mess.conf";
    tree.file(conf, "# mine\nQT_QPA_PLATFORM=wayland\nOTHER=1");
    assert_eq!(
        tree.findings(),
        [(
            "SES-002".into(),
            "warning".into(),
            "i3".into(),
            conf.into(),
            Some(2)
        )]
    );
    let out = tree.doctor(&["fix", "--dry-run"]);
    assert_eq!(out.status.code(), Some(1));
    let patch = String::from_utf8(out.stdout).unwrap();
    assert!(
        patch.contains("--- /dev/null\n+++ b/home/user/.config/regolith3/sway/env\n"),
        "{patch}"
    );
    assert!(!tree.exists("/home/user/.local/state"));
    let out = tree.doctor(&["fix", "--yes"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(tree.read(conf).unwrap(), "# mine\nOTHER=1");
    assert_eq!(
        tree.read("/home/user/.config/regolith3/sway/env").unwrap(),
        "QT_QPA_PLATFORM=wayland\n"
    );
    let store = std::fs::metadata(tree.host("/home/user/.local/state/regolith-doctor")).unwrap();
    assert_eq!(store.permissions().mode() & 0o7777, 0o700);
    assert!(!tree.exists("/var/lib/regolith-doctor"));
    assert_eq!(tree.findings(), []);
    let (_, again) = tree.json(&["fix", "--yes"]);
    assert!(again["transaction"].is_null());
    let out = tree.doctor(&["undo"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        tree.read(conf).unwrap(),
        "# mine\nQT_QPA_PLATFORM=wayland\nOTHER=1"
    );
    assert!(!tree.exists("/home/user/.config/regolith3"));
}

#[test]
fn an_identity_variable_in_environment_d_has_no_effect_and_its_line_goes() {
    let tree = Tree::new("identity");
    tree.program("/usr/bin/dbus-send");
    tree.with_input_mirrors();
    let conf = "/home/user/.config/environment.d/10-desk.conf";
    tree.file(conf, "XDG_CURRENT_DESKTOP=GNOME\n");
    assert_eq!(
        tree.findings(),
        [(
            "SES-002".into(),
            "info".into(),
            "i3,sway".into(),
            conf.into(),
            Some(1)
        )]
    );
    let out = tree.doctor(&["fix", "--yes"]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(tree.read(conf).unwrap(), "");
    assert!(!tree.exists("/home/user/.config/regolith3"));
}

#[test]
fn an_identity_line_of_etc_environment_is_one_warning() {
    // Read through the environment.d link (replaced) and by pam (in effect).
    let tree = Tree::new("etc-identity");
    let text = "PATH=/usr/bin:/bin\nXDG_CURRENT_DESKTOP=GNOME\n";
    tree.file("/etc/environment", text);
    let found: Vec<_> = tree
        .findings()
        .into_iter()
        .filter(|f| f.0 == "SES-002")
        .collect();
    let path = "/etc/environment".into();
    assert_eq!(
        found,
        [(
            "SES-002".into(),
            "warning".into(),
            "i3,sway".into(),
            path,
            Some(2)
        )]
    );
    tree.doctor(&["fix", "--yes"]);
    assert_eq!(tree.read("/etc/environment").unwrap(), text);
}

#[test]
fn nodisplay_spares_hidden_and_tryexec() {
    let tree = Tree::new("nodisplay");
    let path = "/home/user/.local/share/applications/q.desktop";
    for (extra, n) in [
        ("Hidden=true", 1),
        ("TryExec=/no/q", 1),
        ("", 0),
        ("OnlyShowIn=X;", 0),
    ] {
        let body = "[Desktop Entry]\nType=Application\nName=Q\nExec=q\nNoDisplay=true\n";
        tree.file(path, &format!("{body}{extra}\n"));
        let found = tree.findings();
        let mine = |f: &&(String, String, String, String, Option<u64>)| f.0 == "LNCH-002";
        let ok = found
            .iter()
            .filter(mine)
            .all(|f| f.2 == "i3,sway" && f.3 == path);
        assert!(ok && found.iter().filter(mine).count() == n, "{extra}");
    }
}

/// Ubuntu's `/etc/profile.d/flatpak.sh`, which adds every Flatpak
/// installation's export folder to `XDG_DATA_DIRS` from what
/// `flatpak --installations` prints.
const FLATPAK_PROFILE: &str = r#"if command -v flatpak > /dev/null; then
    # set XDG_DATA_DIRS to include Flatpak installations

    new_dirs=$(
        (
            unset G_MESSAGES_DEBUG
            echo "${XDG_DATA_HOME:-"$HOME/.local/share"}/flatpak"
            GIO_USE_VFS=local flatpak --installations
        ) | (
            new_dirs=
            while read -r install_path
            do
                share_path=$install_path/exports/share
                case ":$XDG_DATA_DIRS:" in
                    (*":$share_path:"*) :;;
                    (*":$share_path/:"*) :;;
                    (*) new_dirs=${new_dirs:+${new_dirs}:}$share_path;;
                esac
            done
            echo "$new_dirs"
        )
    )

    export XDG_DATA_DIRS
    XDG_DATA_DIRS="${new_dirs:+${new_dirs}:}${XDG_DATA_DIRS:-/usr/local/share:/usr/share}"
fi
"#;

#[test]
fn export_folders_are_judged_only_when_the_data_dirs_are_known() {
    let tree = Tree::new("exports");
    let exports = "/var/lib/flatpak/exports/share";
    tree.file(
        &format!("{exports}/applications/org.example.App.desktop"),
        "[Desktop Entry]\nType=Application\nName=App\nExec=/usr/bin/flatpak run org.example.App\n",
    );
    let lnch = |tree: &Tree| -> Vec<(String, String, String, String, Option<u64>)> {
        tree.findings()
            .into_iter()
            .filter(|f| f.0 == "LNCH-002")
            .collect()
    };
    // Nothing adds the folder: both sessions miss it.
    let missing = [(
        "LNCH-002".to_owned(),
        "warning".to_owned(),
        "i3,sway".to_owned(),
        exports.to_owned(),
        None,
    )];
    assert_eq!(lnch(&tree), missing);

    // Flatpak's own profile script adds it, with a value the doctor
    // cannot work out: the folder may well be listed, so no finding, and
    // no fix that would add it a second time.
    tree.file("/etc/profile.d/flatpak.sh", FLATPAK_PROFILE)
        .program("/usr/bin/flatpak");
    assert_eq!(lnch(&tree), []);
    let (_, plan) = tree.json(&["fix", "--dry-run"]);
    assert!(!plan.to_string().contains(exports), "{plan}");

    // A known value that leaves it out is still reported.
    tree.remove("/etc/profile.d/flatpak.sh").file(
        "/home/user/.profile",
        "export XDG_DATA_DIRS=\"/usr/local/share:/usr/share\"\n",
    );
    assert_eq!(lnch(&tree), missing);
}

/// snapd's `/etc/profile.d/apps-bin-path.sh` (snapd 2.78, Ubuntu 26.04).
const SNAPD_PROFILE: &str = r#"# shellcheck shell=sh
# Expand $PATH to include the directory where snappy applications go.
snap_bin_path="/snap/bin"
if test -n "${PATH##*${snap_bin_path}}" && test -n "${PATH##*${snap_bin_path}:*}"; then
    export PATH="$PATH:${snap_bin_path}"
fi

# Ensure base distro defaults xdg path are set if nothing filed up some
# defaults yet.
if test -z "$XDG_DATA_DIRS" ; then
    export XDG_DATA_DIRS="/usr/local/share:/usr/share"
fi

# Desktop files (used by desktop environments within both X11 and Wayland) are
# looked for in XDG_DATA_DIRS; make sure it includes the relevant directory for
# snappy applications' desktop files.
snap_xdg_path="/var/lib/snapd/desktop"
if test -n "${XDG_DATA_DIRS##*${snap_xdg_path}}" && test -n "${XDG_DATA_DIRS##*${snap_xdg_path}:*}"; then
    export XDG_DATA_DIRS="${XDG_DATA_DIRS}:${snap_xdg_path}"
fi

"#;

/// snapd's `/usr/lib/environment.d/990-snapd.conf` (snapd 2.78).
const SNAPD_ENVIRONMENT_D: &str = "PATH=$PATH:/snap/bin\n\nXDG_DATA_DIRS=${XDG_DATA_DIRS:-/usr/local/share/:/usr/share/}:/var/lib/snapd/desktop\n";

#[test]
fn snapds_profile_block_puts_its_folder_in_the_x11_session() {
    // Seen on a stock Regolith 3.5 (the corpus run's empty home): LNCH-002
    // said the i3 session misses /var/lib/snapd/desktop, while the live
    // i3 session's XDG_DATA_DIRS ends with it. lightdm-session sources
    // /etc/profile, and snapd's apps-bin-path.sh adds the folder (and
    // /snap/bin to PATH) inside `if` blocks the doctor did not follow.
    let tree = Tree::new("snapd");
    let snapd = "/var/lib/snapd/desktop";
    tree.file(
        &format!("{snapd}/applications/firefox_firefox.desktop"),
        "[Desktop Entry]\nType=Application\nName=Firefox\nExec=/snap/bin/firefox\n",
    )
    .file("/usr/lib/environment.d/990-snapd.conf", SNAPD_ENVIRONMENT_D);
    let lnch = |tree: &Tree| -> Vec<String> {
        tree.findings()
            .into_iter()
            .filter(|f| f.0 == "LNCH-002")
            .map(|f| format!("{} {}", f.2, f.3))
            .collect()
    };
    // environment.d gives sway the folder; the X11 session's Xsession
    // value replaces it.
    assert_eq!(lnch(&tree), [format!("i3 {snapd}")]);

    tree.file("/etc/profile.d/apps-bin-path.sh", SNAPD_PROFILE);
    assert_eq!(lnch(&tree), Vec::<String>::new());
    let (_, json) = tree.json(&["session", "--session", "i3", "XDG_DATA_DIRS", "PATH"]);
    let env = &json["sessions"]["i3"]["environment"];
    assert_eq!(
        env["XDG_DATA_DIRS"]["session"]["value"],
        "/usr/share/regolith-x11:/usr/local/share:/usr/share:/var/lib/snapd/desktop"
    );
    let path = env["PATH"]["session"]["value"].as_str().unwrap_or_default();
    assert!(path.ends_with(":/snap/bin"), "{path}");
    assert_eq!(
        env["XDG_DATA_DIRS"]["session"]["origin"][1],
        serde_json::json!({ "layer": "profile", "path": "/etc/profile.d/apps-bin-path.sh", "line": 19 })
    );

    // A value that already holds the folder is left as it is.
    tree.file(
        "/home/user/.pam_environment",
        "XDG_DATA_DIRS DEFAULT=/var/lib/snapd/desktop:/usr/share\n",
    );
    let (_, json) = tree.json(&["session", "--session", "i3", "XDG_DATA_DIRS"]);
    assert_eq!(
        json["sessions"]["i3"]["environment"]["XDG_DATA_DIRS"]["session"]["value"],
        "/usr/share/regolith-x11:/var/lib/snapd/desktop:/usr/share"
    );
}

#[test]
fn an_export_folder_fix_names_each_profile_once() {
    let tree = Tree::new("exports-once");
    let exports = "/var/lib/flatpak/exports/share";
    tree.file(
        &format!("{exports}/applications/org.example.App.desktop"),
        "[Desktop Entry]\nType=Application\nName=App\nExec=/usr/bin/flatpak run org.example.App\n",
    );
    let message = format!(
        "{exports} holds exported applications but is not in the i3 and sway sessions' XDG_DATA_DIRS, so the launcher does not list them"
    );
    let line = format!(
        "export XDG_DATA_DIRS=\"${{XDG_DATA_DIRS:-/usr/local/share:/usr/share}}:{exports}\""
    );
    // Both sessions read ~/.profile: the fix names it once.
    assert_eq!(
        summary(&tree, "LNCH-002"),
        [row(
            "warning",
            "i3,sway",
            &message,
            exports,
            None,
            &format!("Add `{line}` to /home/user/.profile."),
        )]
    );
    // With ~/.bash_profile, sway's bash login reads it instead: each file
    // is named, in the order of the sessions.
    tree.file("/home/user/.bash_profile", "");
    assert_eq!(
        summary(&tree, "LNCH-002"),
        [row(
            "warning",
            "i3,sway",
            &message,
            exports,
            None,
            &format!("Add `{line}` to /home/user/.profile and /home/user/.bash_profile."),
        )]
    );
}

#[test]
fn a_path_only_bashrc_adds_reaches_the_session_through_profile() {
    let tree = Tree::new("path");
    tree.program("/usr/bin/dbus-send");
    tree.with_input_mirrors();
    tree.file("/home/user/.bashrc", "export PATH=\"$HOME/tools:$PATH\"\n")
        .program("/home/user/tools/mytool")
        .file(
            "/home/user/.local/share/applications/mytool.desktop",
            "[Desktop Entry]\nType=Application\nName=My tool\nExec=mytool --flag\n",
        );
    assert_eq!(
        tree.findings(),
        [(
            "LNCH-001".into(),
            "warning".into(),
            "i3,sway".into(),
            "/home/user/.bashrc".into(),
            Some(1)
        )]
    );
    let out = tree.doctor(&["fix", "--yes"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        tree.read("/home/user/.profile").unwrap(),
        "export PATH=\"$HOME/tools:$PATH\"\n"
    );
    assert_eq!(tree.findings(), []);
    assert_eq!(tree.doctor(&["undo"]).status.code(), Some(0));
    assert!(!tree.exists("/home/user/.profile"));
}

#[test]
fn a_path_entry_the_doctor_may_not_look_into_fails_no_check() {
    let tree = Tree::new("closed-path");
    let entry = "/home/user/.local/share/applications/theirs.desktop";
    tree.program("/home/other/bin/theirtool")
        .file(
            "/home/user/.bashrc",
            "export PATH=\"$PATH:/home/other/bin\"\n",
        )
        .file(
            entry,
            "[Desktop Entry]\nType=Application\nName=Theirs\nExec=theirtool\nTryExec=theirtool\n",
        );
    // Another user's home the doctor (not root) may not search.
    let closed = tree.host("/home/other");
    std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o000)).unwrap();
    let denied = std::fs::metadata(closed.join("bin")).is_err();
    let run = |args: &[&str]| tree.json(args);
    // Only ~/.bashrc adds it: the session's PATH lacks it, so the entry
    // is not listed, but where the program is cannot be told.
    let only_bashrc = (run(&["check"]), run(&["fix", "--dry-run"]));
    // ~/.profile adds it too: the program may be there, so no finding.
    tree.file(
        "/home/user/.profile",
        "export PATH=\"$PATH:/home/other/bin\"\n",
    );
    let profile = run(&["check"]);
    std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o755)).unwrap();
    if !denied {
        // Run as root: every directory can be looked into.
        return;
    }
    let ids = |json: &serde_json::Value| -> Vec<(String, String)> {
        json["findings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|f| matches!(f["id"].as_str(), Some("LNCH-001" | "LNCH-002")))
            .map(|f| {
                (
                    f["id"].as_str().unwrap().to_owned(),
                    f["evidence"][0]["path"].as_str().unwrap().to_owned(),
                )
            })
            .collect()
    };
    let ((code, check), (dry_code, plan)) = only_bashrc;
    // (The tree has no apt source, so APT-009 is reported: exit 1.)
    assert!(check.get("failures").is_none(), "{check}");
    assert_eq!(code, 1, "{check}");
    assert_eq!(ids(&check), [("LNCH-002".to_owned(), entry.to_owned())]);
    assert_ne!(dry_code, 3, "{plan}");
    assert!(plan.get("error").is_none(), "{plan}");
    let (code, check) = profile;
    assert!(check.get("failures").is_none(), "{check}");
    assert_eq!(code, 1, "{check}");
    assert_eq!(ids(&check), []);
}

#[test]
fn a_compositor_from_autostart_is_hidden_for_the_user() {
    let tree = Tree::new("compositor");
    tree.program("/usr/bin/dbus-send");
    tree.with_input_mirrors();
    tree.with_archive();
    tree.remove("/etc/xdg/xdg-regolith-x11/autostart/picom.desktop");
    assert_eq!(
        tree.findings(),
        [(
            "COMP-002".into(),
            "warning".into(),
            "i3".into(),
            "/etc/xdg/autostart/picom.desktop".into(),
            None
        )]
    );
    let out = tree.doctor(&["fix", "--dry-run"]);
    let patch = String::from_utf8(out.stdout).unwrap();
    assert_eq!(
        patch,
        "--- /dev/null\n+++ b/home/user/.config/autostart/picom.desktop\n@@ -0,0 +1,5 @@\n+[Desktop Entry]\n+Type=Application\n+Name=picom\n+Exec=picom\n+Hidden=true\n"
    );
    let (_, plan) = tree.json(&["fix", "--dry-run"]);
    let change = &plan["changes"][0];
    assert_eq!(change["action"], "create");
    assert!(change["before_sha256"].is_null());
    assert_eq!(
        change["dirs"],
        serde_json::json!(["/home/user/.config", "/home/user/.config/autostart"])
    );
    let out = tree.doctor(&["fix"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let created = tree.host("/home/user/.config/autostart/picom.desktop");
    assert_eq!(
        std::fs::metadata(&created).unwrap().permissions().mode() & 0o7777,
        0o644
    );
    assert_eq!(tree.findings(), []);
    let (_, history) = tree.json(&["history"]);
    assert_eq!(
        history["transactions"][0]["ids"],
        serde_json::json!(["COMP-002"])
    );
    assert_eq!(tree.doctor(&["undo"]).status.code(), Some(0));
    assert!(!tree.exists("/home/user/.config"));
}

#[test]
fn a_file_over_a_dangling_link_or_through_a_link_is_skipped_and_the_rest_applies() {
    let tree = Tree::new("dangling");
    tree.with_archive();
    let picom = "/home/user/.config/autostart/picom.desktop";
    tree.remove("/etc/xdg/xdg-regolith-x11/autostart/picom.desktop")
        .link(picom, "/nowhere");
    // The only fix cannot be made: nothing is written, no store is made.
    let (code, json) = tree.json(&["fix"]);
    assert_eq!(code, 2, "{json}");
    assert!(json["transaction"].is_null());
    assert_eq!(json["applied"], serde_json::json!([]));
    let skip = &json["skipped"][0];
    assert_eq!(
        (&skip["id"], &skip["path"], &skip["reason"]),
        (&"COMP-002".into(), &picom.into(), &"occupied".into())
    );
    assert!(skip["command"].is_null());
    let detail = skip["detail"].as_str().unwrap();
    assert!(
        detail.starts_with(
            "/home/user/.config/autostart/picom.desktop is already there, a symbolic link that leads nowhere; move it aside and run `regolith-doctor --root "
        ),
        "{detail}"
    );
    assert!(
        detail.ends_with("fix --dry-run --id COMP-002` shows it"),
        "{detail}"
    );
    assert!(!tree.exists("/home/user/.local/state"));
    assert!(tree.is_link(picom));

    // With another fix to make, that one is made and the skip reported.
    let conf = "/home/user/.config/environment.d/10-desk.conf";
    tree.file(conf, "XDG_CURRENT_DESKTOP=GNOME\n");
    let out = tree.doctor(&["fix", "--yes"]);
    let text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(2), "{text}");
    assert!(
        text.starts_with(&format!("changed {conf} (SES-002)\n")),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "\nskipped COMP-002 {picom} (occupied): not created: {picom} is already there, a symbolic link that leads nowhere; move it aside"
        )),
        "{text}"
    );
    assert_eq!(tree.read(conf).unwrap(), "");
    assert!(tree.is_link(picom));
    assert_eq!(tree.doctor(&["undo"]).status.code(), Some(0));
    assert_eq!(tree.read(conf).unwrap(), "XDG_CURRENT_DESKTOP=GNOME\n");

    // A link above the file: nothing is created through it.
    tree.remove(picom);
    std::fs::remove_dir(tree.host("/home/user/.config/autostart")).unwrap();
    tree.dir("/home/user/elsewhere")
        .link("/home/user/.config/autostart", "/home/user/elsewhere");
    let (code, json) = tree.json(&["fix", "--yes"]);
    assert_eq!(code, 2, "{json}");
    assert_eq!(json["applied"][0]["path"], conf);
    let skip = &json["skipped"][0];
    assert_eq!(
        (&skip["id"], &skip["path"], &skip["reason"]),
        (&"COMP-002".into(), &picom.into(), &"through-link".into())
    );
    let detail = skip["detail"].as_str().unwrap();
    assert!(
        detail.starts_with(
            "/home/user/.config/autostart is a symbolic link to /home/user/elsewhere, and the doctor creates no file through a link; make the change yourself: `regolith-doctor --root "
        ),
        "{detail}"
    );
    assert!(!tree.exists("/home/user/elsewhere/picom.desktop"));
    assert_eq!(tree.read(conf).unwrap(), "");
    let (_, history) = tree.json(&["history"]);
    let last = history["transactions"].as_array().unwrap().last().unwrap();
    assert_eq!(last["ids"], serde_json::json!(["SES-002"]));
}

/// The messages and evidence paths of one check's findings.
fn messages(tree: &Tree, id: &str) -> Vec<(String, String)> {
    let (_, json) = tree.json(&["check"]);
    json["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["id"] == id)
        .map(|f| {
            (
                f["message"].as_str().unwrap().to_owned(),
                f["evidence"][0]["path"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

#[test]
fn state_linked_into_a_dotfiles_checkout_is_reported_once() {
    // The stow layout: the folder is a link into a git working tree.
    let tree = Tree::new("stow");
    tree.dir("/home/user/dotfiles/.git")
        .dir("/home/user/dotfiles/config/.config/regolith3/flags")
        .dir("/home/user/dotfiles/config/.config/regolith3/kanshi/profiles")
        .link(
            "/home/user/.config/regolith3",
            "../dotfiles/config/.config/regolith3",
        );
    assert_eq!(
        messages(&tree, "SES-008"),
        [(
            "/home/user/.config/regolith3 is a symbolic link into the git working tree /home/user/dotfiles (/home/user/dotfiles/config/.config/regolith3); the session writes its state (first-login flags, kanshi profiles) there".to_owned(),
            "/home/user/.config/regolith3".to_owned()
        )]
    );
    let out = tree.doctor(&["check"]);
    assert_eq!(out.status.code(), Some(1));
}

#[test]
fn a_linked_regolith3_folder_without_the_sway_file_skips_only_the_move() {
    let tree = Tree::new("stow-move");
    tree.with_archive();
    let conf = "/home/user/.config/environment.d/50-desk.conf";
    let checkout = "/home/user/dotfiles/config/.config/regolith3";
    tree.dir("/home/user/dotfiles/.git")
        .dir(checkout)
        .link(
            "/home/user/.config/regolith3",
            "../dotfiles/config/.config/regolith3",
        )
        .file(conf, "XDG_CURRENT_DESKTOP=sway\nQT_QPA_PLATFORM=wayland\n");
    let (code, json) = tree.json(&["fix", "--yes"]);
    assert_eq!(code, 2, "{json}");
    assert_eq!(json["applied"][0]["path"], conf);
    let skipped = json["skipped"].as_array().unwrap();
    assert_eq!(skipped.len(), 1, "{json}");
    assert_eq!(
        (
            &skipped[0]["id"],
            &skipped[0]["path"],
            &skipped[0]["reason"]
        ),
        (
            &"SES-002".into(),
            &"/home/user/.config/regolith3/sway/env".into(),
            &"through-link".into()
        )
    );
    assert!(
        skipped[0]["detail"].as_str().unwrap().starts_with(&format!(
            "/home/user/.config/regolith3 is a symbolic link to {checkout}, and the doctor creates no file through a link"
        )),
        "{json}"
    );
    // The identity line went; the line to move stays where it was.
    assert_eq!(tree.read(conf).unwrap(), "QT_QPA_PLATFORM=wayland\n");
    assert!(!tree.exists(&format!("{checkout}/sway")));
    assert_eq!(tree.doctor(&["undo"]).status.code(), Some(0));
    assert_eq!(
        tree.read(conf).unwrap(),
        "XDG_CURRENT_DESKTOP=sway\nQT_QPA_PLATFORM=wayland\n"
    );

    // Once the file exists, the fix appends to it through the link.
    tree.file(&format!("{checkout}/sway/env"), "A=1\n");
    let out = tree.doctor(&["fix", "--yes"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(matches!(out.status.code(), Some(0 | 1)), "{text}");
    assert!(!text.contains("skipped"), "{text}");
    assert_eq!(tree.read(conf).unwrap(), "");
    assert_eq!(
        tree.read(&format!("{checkout}/sway/env")).unwrap(),
        "A=1\nQT_QPA_PLATFORM=wayland\n"
    );
}

#[test]
fn state_in_a_folded_config_folder_names_the_link_above_it() {
    let tree = Tree::new("folded");
    tree.file(
        "/home/user/dotfiles/.git",
        "gitdir: /home/user/src/dotfiles.git\n",
    )
    .dir("/home/user/dotfiles/config/.config/regolith3/flags")
    .link("/home/user/.config", "dotfiles/config/.config");
    assert_eq!(
        messages(&tree, "SES-008"),
        [(
            "/home/user/.config/regolith3 leads into the git working tree /home/user/dotfiles through the symbolic link /home/user/.config (/home/user/dotfiles/config/.config); the session writes its state (first-login flags, kanshi profiles) there".to_owned(),
            "/home/user/.config".to_owned()
        )]
    );
}

#[test]
fn relocated_flags_linked_into_a_git_checkout_are_reported() {
    let tree = Tree::new("relocated-flags");
    let flags = "/srv/regolith-settings/regolith3/flags";
    let target = "/home/user/dotfiles/flags";
    tree.file(
        "/home/user/.profile",
        "export XDG_CONFIG_HOME=/srv/regolith-settings\n",
    )
    .dir("/home/user/dotfiles/.git")
    .dir(target)
    .link(flags, target);
    let found = messages(&tree, "SES-008");
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].1, flags);
    assert!(
        found[0]
            .0
            .contains("into the git working tree /home/user/dotfiles"),
        "{found:?}"
    );
}

#[test]
fn state_linked_into_a_git_directory_or_a_plain_folder() {
    let tree = Tree::new("gitdir");
    tree.dir("/home/user/repo/.git/regolith3/flags").link(
        "/home/user/.config/regolith3",
        "/home/user/repo/.git/regolith3",
    );
    let found = messages(&tree, "SES-008");
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0]
            .0
            .contains("into the git directory /home/user/repo/.git ("),
        "{found:?}"
    );

    // A link into a folder outside any repository is fine, and so is a
    // link that stays inside the working tree the home itself is.
    let tree = Tree::new("plain");
    tree.dir("/home/user/sync/regolith3/flags")
        .link("/home/user/.config/regolith3", "/home/user/sync/regolith3");
    assert_eq!(messages(&tree, "SES-008"), []);
    tree.dir("/home/user/.git");
    assert_eq!(messages(&tree, "SES-008"), []);
}

#[test]
fn every_identity_line_of_the_users_environment_d_goes_in_one_run() {
    let tree = Tree::new("identity-twice");
    tree.program("/usr/bin/dbus-send");
    tree.with_input_mirrors();
    let first = "/home/user/.config/environment.d/10-tools.conf";
    let second = "/home/user/.config/environment.d/20-desk.conf";
    tree.file(first, "A=1\nXDG_CURRENT_DESKTOP=sway\n")
        .file(second, "XDG_CURRENT_DESKTOP=sway\n");
    assert_eq!(
        tree.findings(),
        [
            (
                "SES-002".into(),
                "info".into(),
                "i3,sway".into(),
                first.into(),
                Some(2)
            ),
            (
                "SES-002".into(),
                "info".into(),
                "i3,sway".into(),
                second.into(),
                Some(1)
            )
        ]
    );
    let found = messages(&tree, "SES-002");
    assert!(
        found[0].0.ends_with(
            "has no effect: the login environment of the i3 and sway sessions replaces it"
        ),
        "{found:?}"
    );
    let out = tree.doctor(&["fix", "--yes"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(tree.read(first).unwrap(), "A=1\n");
    assert_eq!(tree.read(second).unwrap(), "");
    assert_eq!(tree.findings(), []);
}

#[test]
fn a_hidden_toolkit_line_moves_with_the_one_that_hides_it() {
    let tree = Tree::new("toolkit-twice");
    tree.program("/usr/bin/dbus-send");
    tree.with_input_mirrors();
    let first = "/home/user/.config/environment.d/10-x.conf";
    let second = "/home/user/.config/environment.d/20-w.conf";
    tree.file(first, "QT_QPA_PLATFORM=xcb\n")
        .file(second, "QT_QPA_PLATFORM=wayland\n");
    assert_eq!(
        tree.findings(),
        [
            (
                "SES-002".into(),
                "warning".into(),
                "sway".into(),
                first.into(),
                Some(1)
            ),
            (
                "SES-002".into(),
                "warning".into(),
                "i3".into(),
                second.into(),
                Some(1)
            )
        ]
    );
    let out = tree.doctor(&["fix", "--yes"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        tree.read("/home/user/.config/regolith3/i3/env").unwrap(),
        "QT_QPA_PLATFORM=xcb\n"
    );
    assert_eq!(
        tree.read("/home/user/.config/regolith3/sway/env").unwrap(),
        "QT_QPA_PLATFORM=wayland\n"
    );
    assert_eq!(tree.findings(), []);
}

#[test]
fn a_linked_environment_d_is_named_as_the_user_knows_it() {
    let tree = Tree::new("linked-envd");
    tree.with_input_mirrors();
    tree.with_archive();
    let target = "/home/user/dotfiles/envd/sway_env.conf";
    tree.file(target, "XDG_CURRENT_DESKTOP=sway\n")
        .link("/home/user/.config/environment.d", "../dotfiles/envd");
    let entry = "/home/user/.config/environment.d/sway_env.conf";
    let found = messages(&tree, "SES-002");
    assert_eq!(
        found,
        [(
            format!(
                "XDG_CURRENT_DESKTOP=sway set in {entry} (which leads to {target}) has no effect: the login environment of the i3 and sway sessions replaces it"
            ),
            entry.to_owned()
        )]
    );
    let out = tree.doctor(&["fix", "--dry-run"]);
    let patch = String::from_utf8(out.stdout).unwrap();
    assert!(
        patch.contains("+++ b/home/user/dotfiles/envd/sway_env.conf\n"),
        "{patch}"
    );
    assert_eq!(tree.doctor(&["fix", "--yes"]).status.code(), Some(0));
    assert_eq!(tree.read(target).unwrap(), "");
    assert!(tree.is_link("/home/user/.config/environment.d"));
}

#[test]
fn a_sway_only_system_names_only_sway() {
    let tree = Tree::new("sway-only");
    tree.program("/usr/bin/dbus-send");
    tree.file(
        "/var/lib/dpkg/status",
        "Package: regolith-session-sway\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.0-1regolith-resolute\n\n",
    )
    .remove("/usr/share/xsessions/regolith-x11.desktop")
    .file(
        "/home/user/.config/environment.d/10-desk.conf",
        "XDG_CURRENT_DESKTOP=sway\nQT_QPA_PLATFORM=xcb\n",
    );
    tree.with_sway_inputd("0.6.1-1regolith-resolute");
    assert_eq!(
        tree.findings(),
        [
            (
                "SES-002".into(),
                "warning".into(),
                "sway".into(),
                "/home/user/.config/environment.d/10-desk.conf".into(),
                Some(2)
            ),
            (
                "SES-002".into(),
                "info".into(),
                "sway".into(),
                "/home/user/.config/environment.d/10-desk.conf".into(),
                Some(1)
            )
        ]
    );
    let (code, json) = tree.json(&["check", "--session", "i3"]);
    assert_eq!(code, 0, "{json}");
    assert_eq!(json["findings"], serde_json::json!([]));
}

#[test]
fn an_accounts_service_file_only_root_may_read_fails_no_check() {
    let tree = Tree::new("accounts-closed");
    let path = "/var/lib/AccountsService/users/user";
    tree.file(path, "[User]\nXSession=ubuntu\n");
    let (_, readable) = tree.json(&["check", "--id", "SES-006"]);
    assert_eq!(readable["findings"][0]["id"], "SES-006", "{readable}");
    // AccountsService keeps its users directory readable by root only.
    let dir = tree.host("/var/lib/AccountsService/users");
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o000)).unwrap();
    let denied = std::fs::read(tree.host(path)).is_err();
    let (code, closed) = tree.json(&["check", "--id", "SES-006"]);
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    if !denied {
        // Run as root: the file can be read.
        return;
    }
    assert!(closed.get("failures").is_none(), "{closed}");
    assert_eq!(closed["findings"], serde_json::json!([]), "{closed}");
    assert_eq!(code, 0, "{closed}");
}

#[test]
fn a_crash_report_of_another_user_fails_no_check() {
    let tree = Tree::new("crash-closed");
    let path = "/var/crash/_usr_bin_rofication-daemon.1001.crash";
    tree.file(
        path,
        "ProblemType: Crash\nExecutablePath: /usr/bin/rofication-daemon\nPackage: regolith-rofication 1.6.0-1\n",
    );
    let (_, readable) = tree.json(&["check", "--id", "SES-009"]);
    assert_eq!(readable["findings"][0]["id"], "SES-009", "{readable}");
    // Apport makes a report readable by its user and the whoopsie group only.
    let file = tree.host(path);
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
    let denied = std::fs::read(&file).is_err();
    let (code, closed) = tree.json(&["check", "--id", "SES-009"]);
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    if !denied {
        // Run as root: the report can be read.
        return;
    }
    assert!(closed.get("failures").is_none(), "{closed}");
    assert_eq!(closed["findings"], serde_json::json!([]), "{closed}");
    assert_eq!(code, 0, "{closed}");
}

#[test]
fn a_compositor_crash_names_only_the_session_that_runs_the_compositor() {
    let tree = Tree::new("crash-session");
    // Regolith's i3 partial starts the compositor's init, which runs picom;
    // the sway session hides picom's autostart entry.
    tree.file(
        "/usr/share/regolith/i3/config.d/80_compositor",
        "set_from_resource $wm.program.compositor wm.program.compositor /usr/share/regolith-compositor/init\nexec_always --no-startup-id $wm.program.compositor\n",
    )
    .program("/usr/share/regolith-compositor/init")
    .file(
        "/usr/share/regolith-compositor/init",
        "#!/bin/bash\nexec /usr/bin/picom --config /etc/regolith/picom/config\n",
    )
    .file(
        "/var/crash/_usr_bin_picom.1000.crash",
        "ProblemType: Crash\nExecutablePath: /usr/bin/picom\nPackage: picom 12.5-1\nSignal: 6\n",
    )
    .file(
        "/var/crash/_usr_bin_rofication-daemon.1000.crash",
        "ProblemType: Crash\nExecutablePath: /usr/bin/rofication-daemon\nPackage: regolith-rofication 1.6.0-1\n",
    );
    let sessions = |args: &[&str]| -> Vec<(String, String)> {
        let mut all = vec!["check", "--id", "SES-009"];
        all.extend_from_slice(args);
        let (_, json) = tree.json(&all);
        let mut out: Vec<(String, String)> = json["findings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| {
                let names: Vec<&str> = f["sessions"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|s| s.as_str().unwrap())
                    .collect();
                (
                    f["message"]
                        .as_str()
                        .unwrap()
                        .split(' ')
                        .next()
                        .unwrap()
                        .to_owned(),
                    names.join(","),
                )
            })
            .collect();
        out.sort();
        out
    };
    assert_eq!(
        sessions(&[]),
        [
            ("/usr/bin/picom".to_owned(), "i3".to_owned()),
            // Started by a common partial: both sessions run it.
            (
                "/usr/bin/rofication-daemon".to_owned(),
                "i3,sway".to_owned()
            ),
        ]
    );
    assert_eq!(
        sessions(&["--session", "sway"]),
        [("/usr/bin/rofication-daemon".to_owned(), "sway".to_owned())]
    );
}

const MACHINE: &str = "9c3b3d5554084989a752c32291c948bd";

/// A systemd-coredump entry: crash time in seconds, executable, pid, and
/// the package of the executable's package note.
fn coredump(
    seconds: u64,
    exe: &str,
    pid: &str,
    note: Option<(&str, &str)>,
) -> (u64, Vec<(&'static str, String)>) {
    let mut fields = vec![
        (
            "MESSAGE_ID",
            doctor_core::session::coredump::MESSAGE_ID.to_owned(),
        ),
        ("COREDUMP_EXE", exe.to_owned()),
        ("COREDUMP_PID", pid.to_owned()),
        ("COREDUMP_SIGNAL", "11".to_owned()),
        ("COREDUMP_SIGNAL_NAME", "SIGSEGV".to_owned()),
        ("COREDUMP_TIMESTAMP", (seconds * 1_000_000).to_string()),
    ];
    if let Some((name, version)) = note {
        fields.push(("COREDUMP_PACKAGE_NAME", name.to_owned()));
        fields.push(("COREDUMP_PACKAGE_VERSION", version.to_owned()));
    }
    (seconds * 1_000_000 + 1, fields)
}

/// Turns the tree into a Fedora system: os-release, and an rpm database
/// with the session packages and `extra`.
fn fedora(tree: &Tree, extra: Vec<doctor_core::testutil::Rpm>) {
    use doctor_core::testutil::{Rpm, RpmFile, rpm_database};
    let mut packages: Vec<Rpm> = [
        (
            "regolith-session-flashback",
            "/usr/bin/regolith-session-x11",
        ),
        ("regolith-session-sway", "/usr/bin/regolith-session-wayland"),
        ("regolith-compositor-picom-glx", "/usr/share/regolith/picom"),
    ]
    .into_iter()
    .map(|(name, file)| Rpm::regolith(name).with_files(vec![RpmFile::regular(file, "")]))
    .collect();
    packages.extend(extra);
    tree.file("/etc/os-release", "ID=fedora\nVERSION_ID=44\n");
    tree.bytes(
        "/usr/lib/sysimage/rpm/rpmdb.sqlite",
        &rpm_database(&packages),
    );
}

#[test]
fn fedora_crashes_come_from_systemd_coredump_and_abrt() {
    use doctor_core::testutil::{Rpm, RpmFile, journal_file};
    let tree = Tree::new("crash-fedora");
    let mut i3 = Rpm::new("i3").with_files(vec![RpmFile::regular("/usr/bin/i3", "")]);
    i3.install_time = Some(2_000);
    let mut rofication = Rpm::regolith("regolith-rofication")
        .with_files(vec![RpmFile::regular("/usr/bin/rofication-daemon", "")]);
    rofication.install_time = Some(1_000);
    let foot = Rpm::new("foot").with_files(vec![RpmFile::regular("/usr/bin/foot", "")]);
    fedora(&tree, vec![i3, rofication, foot]);
    let i3_note = Some(("i3", "4.25.1-1.fc44"));
    tree.file("/etc/machine-id", &format!("{MACHINE}\n")).bytes(
        &format!("/var/log/journal/{MACHINE}/system.journal"),
        &journal_file(
            &[
                // Before the installed i3: a crash of an earlier version.
                coredump(1_500, "/usr/bin/i3", "9", i3_note),
                coredump(3_000, "/usr/bin/i3", "10", i3_note),
                coredump(4_000, "/usr/bin/i3", "11", i3_note),
                // Not a Regolith component.
                coredump(4_100, "/usr/bin/foot", "12", None),
                // ABRT made a report of this one.
                coredump(5_000, "/usr/bin/rofication-daemon", "13", None),
                // Owned by no installed package; the note names it.
                coredump(
                    6_000,
                    "/usr/libexec/regolith-powerd",
                    "14",
                    Some(("regolith-powerd", "0.10.0-1.fc44")),
                ),
            ],
            true,
            &[],
        ),
    );
    let abrt = "/var/spool/abrt/ccpp-1970-01-01-01:23:20.1-13";
    for (name, value) in [
        ("type", "CCpp"),
        ("executable", "/usr/bin/rofication-daemon"),
        ("pid", "13"),
        ("time", "5000"),
        ("reason", "rofication-daemon killed by SIGSEGV"),
        ("pkg_name", "regolith-rofication"),
        ("pkg_version", "1.0"),
        ("pkg_release", "1.fc44"),
    ] {
        tree.file(&format!("{abrt}/{name}"), value);
    }
    let journal = format!("/var/log/journal/{MACHINE}/system.journal");
    let mut found = messages(&tree, "SES-009");
    found.sort();
    assert_eq!(
        found,
        [
            (
                "/usr/bin/i3 (i3) crashed 2 times, last on 1970-01-01T01:06:40Z (signal SIGSEGV); systemd-coredump records version 4.25.1-1.fc44, installed is 1.0-1.fc44".to_owned(),
                journal.clone(),
            ),
            (
                "/usr/bin/rofication-daemon (regolith-rofication) left an ABRT CCpp report on 1970-01-01T01:23:20Z (rofication-daemon killed by SIGSEGV); the report records version 1.0-1.fc44, installed is 1.0-1.fc44".to_owned(),
                abrt.to_owned(),
            ),
            (
                "/usr/libexec/regolith-powerd (regolith-powerd) crashed on 1970-01-01T01:40:00Z (signal SIGSEGV); systemd-coredump records version 0.10.0-1.fc44, installed is not installed".to_owned(),
                journal.clone(),
            ),
        ]
    );
    let (_, json) = tree.json(&["check", "--id", "SES-009"]);
    let fixes: Vec<&str> = json["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["fixes"][0]["summary"].as_str().unwrap())
        .collect();
    assert!(
        fixes.contains(&"Read the last crash with `coredumpctl info 11` (`coredumpctl list /usr/bin/i3` lists them all) and report it upstream if it recurs on the installed version."),
        "{fixes:#?}"
    );
    assert!(
        fixes.contains(&format!("Read the report with `abrt info {abrt}` and report the crash upstream if it recurs on the installed version; remove the report with `abrt remove {abrt}` once handled.").as_str()),
        "{fixes:#?}"
    );
    // Debian and Ubuntu keep to apport's reports.
    tree.file("/etc/os-release", "ID=ubuntu\nVERSION_CODENAME=resolute\n");
    assert_eq!(messages(&tree, "SES-009"), []);
}

#[test]
fn fedora_journals_and_abrt_reports_the_user_may_not_read_fail_no_check() {
    use doctor_core::testutil::{Rpm, RpmFile, journal_file};
    let tree = Tree::new("crash-fedora-closed");
    fedora(
        &tree,
        vec![Rpm::new("i3").with_files(vec![RpmFile::regular("/usr/bin/i3", "")])],
    );
    let journal = format!("/var/log/journal/{MACHINE}/system.journal");
    let abrt = "/var/spool/abrt/ccpp-1";
    tree.file("/etc/machine-id", MACHINE)
        .bytes(
            &journal,
            &journal_file(&[coredump(3_000, "/usr/bin/i3", "10", None)], false, &[]),
        )
        .file(&format!("{abrt}/type"), "CCpp")
        .file(&format!("{abrt}/executable"), "/usr/bin/i3")
        .file(&format!("{abrt}/pid"), "20");
    assert_eq!(messages(&tree, "SES-009").len(), 2);
    // The system journal is readable by root and the journal groups only,
    // ABRT's directories by root and the abrt group.
    let closed = [tree.host(&journal), tree.host(abrt)];
    for path in &closed {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o000)).unwrap();
    }
    let denied = std::fs::read(tree.host(&journal)).is_err();
    let (code, json) = tree.json(&["check", "--id", "SES-009"]);
    for path in &closed {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    if !denied {
        // Run as root: everything can be read.
        return;
    }
    assert!(json.get("failures").is_none(), "{json}");
    assert_eq!(json["findings"], serde_json::json!([]), "{json}");
    assert_eq!(code, 0, "{json}");
}

/// Every finding of one check, whole.
fn found(tree: &Tree, id: &str) -> Vec<serde_json::Value> {
    let (_, json) = tree.json(&["check"]);
    json["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["id"] == id)
        .cloned()
        .collect()
}

/// `(severity, sessions, message, first evidence path, its line, fix)`
/// of one check's findings.
fn summary(tree: &Tree, id: &str) -> Vec<(String, String, String, String, Option<u64>, String)> {
    found(tree, id)
        .iter()
        .map(|f| {
            let sessions: Vec<&str> = f["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| s.as_str().unwrap())
                .collect();
            (
                f["severity"].as_str().unwrap().to_owned(),
                sessions.join(","),
                f["message"].as_str().unwrap().to_owned(),
                f["evidence"][0]["path"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                f["evidence"][0]["line"].as_u64(),
                f["fixes"][0]["summary"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
            )
        })
        .collect()
}

#[test]
fn synaptics_sorting_after_libinput_takes_the_touchpad() {
    let tree = Tree::new("synaptics");
    let installed = "Package: xserver-xorg-input-synaptics\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.9.2-1\n\n";
    let status = tree.read("/var/lib/dpkg/status").unwrap() + installed;
    tree.file("/var/lib/dpkg/status", &status)
        .file(
            "/usr/share/X11/xorg.conf.d/40-libinput.conf",
            "Section \"InputClass\"\n  Identifier \"libinput touchpad catchall\"\n  MatchIsTouchpad \"on\"\n  Driver \"libinput\"\nEndSection\n",
        )
        .file(
            "/usr/share/X11/xorg.conf.d/70-synaptics.conf",
            "# comment\nSection \"InputClass\"\n  Identifier \"touchpad catchall\"\n  MatchIsTouchpad \"on\" # yes\n  Driver \"synaptics\"\nEndSection\nSection \"InputClass\"\n  MatchIsTouchpad \"off\"\n  Driver \"evdev\"\nEndSection\nSection \"InputClass\"\n  MatchIsTouchpad \"true\"\nEndSection\n",
        )
        .file("/usr/share/X11/xorg.conf.d/README", "Driver \"evdev\"\n");
    assert_eq!(
        summary(&tree, "INPUT-001"),
        [(
            "warning".to_owned(),
            "i3".to_owned(),
            "xserver-xorg-input-synaptics is installed and /usr/share/X11/xorg.conf.d/70-synaptics.conf sorts after /usr/share/X11/xorg.conf.d/40-libinput.conf, so the synaptics driver takes the touchpad in the i3 session and the touchpad settings do nothing".to_owned(),
            "/usr/share/X11/xorg.conf.d/70-synaptics.conf".to_owned(),
            Some(5),
            "Remove xserver-xorg-input-synaptics (`sudo apt remove xserver-xorg-input-synaptics`) unless you rely on synaptics settings.".to_owned(),
        )]
    );
    // Without a libinput snippet the message names no file to sort after.
    tree.remove("/usr/share/X11/xorg.conf.d/40-libinput.conf");
    let messages = summary(&tree, "INPUT-001");
    assert!(
        messages[0]
            .2
            .contains("70-synaptics.conf sorts, so the synaptics driver"),
        "{messages:?}"
    );
    // libinput sorting last wins the touchpad back: no finding.
    tree.file(
        "/usr/share/X11/xorg.conf.d/90-libinput.conf",
        "Section \"InputClass\"\n  MatchIsTouchpad \"yes\"\n  Driver \"libinput\"\nEndSection\n",
    );
    assert_eq!(summary(&tree, "INPUT-001"), []);
    // Nor is there one without the synaptics package, or without the i3
    // session.
    tree.remove("/usr/share/X11/xorg.conf.d/90-libinput.conf");
    let status = tree.read("/var/lib/dpkg/status").unwrap();
    tree.file(
        "/var/lib/dpkg/status",
        &status.replace(
            "Package: xserver-xorg-input-synaptics\n",
            "Package: other\n",
        ),
    );
    assert_eq!(summary(&tree, "INPUT-001"), []);
}

#[test]
fn synaptics_needs_the_i3_session_and_a_touchpad_section() {
    let tree = Tree::new("synaptics-sway");
    let installed = "Package: xserver-xorg-input-synaptics\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.9.2-1\n\n";
    let status = tree.read("/var/lib/dpkg/status").unwrap() + installed;
    tree.file("/var/lib/dpkg/status", &status).file(
        "/usr/share/X11/xorg.conf.d/70-synaptics.conf",
        "Section \"InputClass\"\n  MatchIsTouchpad \"off\"\n  Driver \"synaptics\"\nEndSection\n",
    );
    // A section that does not match touchpads decides nothing.
    assert_eq!(summary(&tree, "INPUT-001"), []);
    tree.file(
        "/usr/share/X11/xorg.conf.d/70-synaptics.conf",
        "Section \"InputClass\"\n  MatchIsTouchpad \"1\"\n  Driver \"synaptics\"\nEndSection\n",
    )
    .file(
        "/var/lib/dpkg/status",
        &format!("Package: regolith-session-sway\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.0-1regolith-resolute\n\n{installed}"),
    )
    .remove("/usr/share/xsessions/regolith-x11.desktop");
    assert_eq!(summary(&tree, "INPUT-001"), []);
}

/// Adds installed packages to the tree's dpkg status, each with the files
/// it owns.
fn install(tree: &Tree, packages: &[(&str, &[&str])]) {
    let mut status = tree.read("/var/lib/dpkg/status").unwrap();
    for (name, files) in packages {
        status.push_str(&format!(
            "Package: {name}\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.0-1\n\n"
        ));
        let list: String = files.iter().map(|f| format!("{f}\n")).collect();
        tree.file(&format!("/var/lib/dpkg/info/{name}.list"), &list);
    }
    tree.file("/var/lib/dpkg/status", &status);
}

fn row(
    severity: &str,
    sessions: &str,
    message: &str,
    path: &str,
    line: Option<u64>,
    fix: &str,
) -> (String, String, String, String, Option<u64>, String) {
    (
        severity.to_owned(),
        sessions.to_owned(),
        message.to_owned(),
        path.to_owned(),
        line,
        fix.to_owned(),
    )
}

#[test]
fn a_portal_backend_without_its_dbus_service_times_out() {
    let tree = Tree::new("portal-service");
    tree.remove("/usr/share/dbus-1/services/org.freedesktop.impl.portal.desktop.gtk.service");
    let gtk = "/usr/share/xdg-desktop-portal/portals/gtk.portal";
    let rows = summary(&tree, "PORT-001");
    let ifaces: Vec<&str> = rows
        .iter()
        .map(|r| r.2.split_whitespace().next().unwrap())
        .collect();
    assert_eq!(
        ifaces,
        [
            "AppChooser",
            "FileChooser",
            "Inhibit",
            "Notification",
            "Print",
            "Settings"
        ]
    );
    assert_eq!(
        rows[1],
        row(
            "warning",
            "i3,sway",
            "FileChooser requests go to the gtk portal backend, but no D-Bus service file starts org.freedesktop.impl.portal.desktop.gtk, so they time out (in the i3 and sway sessions)",
            gtk,
            None,
            "Install the package that provides the D-Bus service org.freedesktop.impl.portal.desktop.gtk.",
        )
    );
    assert_eq!(
        found(&tree, "PORT-001")[1]["evidence"][0]["note"],
        "org.freedesktop.impl.portal.desktop.gtk"
    );
    // With the package that ships the backend known, it is reinstalled.
    install(&tree, &[("xdg-desktop-portal-gtk", &[gtk])]);
    assert!(summary(&tree, "PORT-001").iter().all(|r| r.5
        == "Reinstall xdg-desktop-portal-gtk: `sudo apt install --reinstall xdg-desktop-portal-gtk`."));
}

#[test]
fn portal_backends_named_but_not_installed() {
    let tree = Tree::new("portal-absent");
    let x11 = "/usr/share/xdg-desktop-portal/regolith-portals.conf";
    let wayland = "/usr/share/xdg-desktop-portal/regolith-wayland-portals.conf";
    tree.file(
        x11,
        "[preferred]\ndefault=gtk\norg.freedesktop.impl.portal.Screenshot=kde\norg.freedesktop.impl.portal.Secret=kde;lxqt\n",
    )
    .file(
        wayland,
        // No default: an interface whose backends are all missing falls
        // back to the backends meant for the session's desktops.
        "[preferred]\norg.freedesktop.impl.portal.FileChooser=kde\n",
    );
    assert_eq!(
        summary(&tree, "PORT-001"),
        [
            row(
                "warning",
                "i3",
                "The portal configuration names kde for Screenshot, but none of them is installed; nothing serves it (in the i3 session)",
                x11,
                Some(3),
                &format!(
                    "Install xdg-desktop-portal-kde or change line 3 of {x11} to name an installed backend (wlr)."
                ),
            ),
            row(
                "warning",
                "i3",
                "The portal configuration names kde, lxqt for Secret, but none of them is installed; nothing serves it (in the i3 session)",
                x11,
                Some(4),
                "Install xdg-desktop-portal-kde.",
            ),
            row(
                "warning",
                "sway",
                "The portal configuration names kde for FileChooser, but none of them is installed; it falls back to gtk (in the sway session)",
                wayland,
                Some(2),
                &format!(
                    "Install xdg-desktop-portal-kde or change line 2 of {wayland} to name an installed backend (gtk)."
                ),
            ),
        ]
    );
}

#[test]
fn a_users_portals_conf_ahead_of_regoliths_replaces_its_choices() {
    let tree = Tree::new("portal-shadow");
    let user = "/home/user/.config/xdg-desktop-portal/portals.conf";
    tree.file(user, "[preferred]\ndefault=gtk\n");
    assert_eq!(
        summary(&tree, "PORT-001"),
        [row(
            "warning",
            "i3,sway",
            &format!(
                "{user} answers before Regolith's /usr/share/xdg-desktop-portal/regolith-portals.conf, so its choices replace Regolith's (in the i3 and sway sessions)"
            ),
            user,
            None,
            &format!("Remove {user}, or keep in it only the interfaces you mean to change."),
        )]
    );
}

#[test]
fn another_notification_daemon_from_a_service_file_or_autostart() {
    let tree = Tree::new("notif-others");
    let service = "/usr/share/dbus-1/services/org.knopwob.dunst.service";
    tree.program("/usr/bin/dunst").file(
        service,
        "[D-BUS Service]\nName=org.freedesktop.Notifications\nExec=/usr/bin/dunst\n",
    );
    let dunst = |fix: &str| {
        row(
            "warning",
            "i3,sway",
            &format!(
                "dunst ({service}) can take org.freedesktop.Notifications in the i3 and sway sessions before or instead of Regolith's rofication-daemon"
            ),
            service,
            Some(2),
            fix,
        )
    };
    assert_eq!(
        summary(&tree, "NOTIF-001"),
        [dunst(&format!("Remove {service}."))]
    );
    install(&tree, &[("dunst", &[service])]);
    tree.file(
        "/etc/xdg/autostart/mako.desktop",
        "[Desktop Entry]\nType=Application\nName=mako\nExec=/usr/bin/mako\n",
    )
    .program("/usr/bin/mako");
    let mako = "/etc/xdg/autostart/mako.desktop";
    assert_eq!(
        summary(&tree, "NOTIF-001"),
        [
            row(
                "warning",
                "i3,sway",
                &format!(
                    "mako ({mako}) can take org.freedesktop.Notifications in the i3 and sway sessions before or instead of Regolith's rofication-daemon"
                ),
                mako,
                None,
                "Create /home/user/.config/autostart/mako.desktop with Hidden=true, which hides the entry for you.",
            ),
            dunst(&format!(
                "Remove dunst, which ships {service}: `sudo apt remove dunst`."
            )),
        ]
    );
    // The user's own autostart file is the entry: it cannot be hidden by
    // another one of the same id.
    let own = "/home/user/.config/autostart/mako.desktop";
    tree.remove(service).file(
        own,
        "[Desktop Entry]\nType=Application\nName=mako\nExec=/usr/bin/mako\n",
    );
    assert_eq!(
        summary(&tree, "NOTIF-001"),
        [row(
            "warning",
            "i3,sway",
            &format!(
                "mako ({own}) can take org.freedesktop.Notifications in the i3 and sway sessions before or instead of Regolith's rofication-daemon"
            ),
            own,
            None,
            "Hide the entry for the user: put Hidden=true in a working copy in ~/.config/autostart.",
        )]
    );
}

#[test]
fn compositor_configuration_regolith_does_not_read() {
    let tree = Tree::new("comp-config");
    let xresources = "/home/user/.config/regolith3/Xresources";
    tree.file("/home/user/.config/picom.conf", "")
        .file("/home/user/.config/regolith2/picom/config", "")
        .dir("/home/user/.config/regolith/picom/config")
        .file(
            xresources,
            "a.b: c\nnot a resource\nregolith.compositor.picom.config: /home/user/p.conf\n",
        );
    // Without Regolith's compositor init nothing is judged.
    assert_eq!(summary(&tree, "COMP-003"), []);
    tree.file("/usr/share/regolith-compositor/init", "");
    let own = "/home/user/.config/regolith3/picom/config";
    let unread = |path: &str, used: &str| {
        row(
            "info",
            "i3",
            &format!("{path} is not read: Regolith's compositor uses {used}"),
            path,
            None,
            &format!("Move the settings you want into {own}."),
        )
    };
    assert_eq!(
        summary(&tree, "COMP-003"),
        [
            unread(
                "/home/user/.config/picom.conf",
                "/etc/regolith/picom/config"
            ),
            unread(
                "/home/user/.config/regolith2/picom/config",
                "/etc/regolith/picom/config"
            ),
            row(
                "info",
                "i3",
                &format!(
                    "{xresources} sets regolith.compositor.picom.config to /home/user/p.conf; the compositor reads it only while {own} does not exist"
                ),
                xresources,
                Some(3),
                &format!("Put the configuration in {own} instead."),
            ),
        ]
    );
    // With the user's own configuration, that is the one in use.
    tree.file(own, "").remove(xresources);
    assert_eq!(
        summary(&tree, "COMP-003"),
        [
            unread("/home/user/.config/picom.conf", own),
            unread("/home/user/.config/regolith2/picom/config", own),
        ]
    );
}

#[test]
fn compositor_checks_without_the_i3_session() {
    let tree = Tree::new("comp-sway");
    tree.file(
        "/var/lib/dpkg/status",
        "Package: regolith-session-sway\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.0-1regolith-resolute\n\n",
    )
    .remove("/usr/share/xsessions/regolith-x11.desktop")
    .file("/usr/share/regolith-compositor/init", "")
    .file("/home/user/.config/picom.conf", "");
    assert_eq!(summary(&tree, "COMP-003"), []);
}

#[test]
fn a_second_compositor_counts_in_i3_only_with_regoliths_compositor() {
    let tree = Tree::new("comp-second");
    tree.file(
        "/etc/xdg/autostart/compton.desktop",
        "[Desktop Entry]\nType=Application\nName=compton\nExec=/usr/bin/compton\n",
    )
    .program("/usr/bin/compton");
    let status = tree.read("/var/lib/dpkg/status").unwrap();
    tree.file(
        "/var/lib/dpkg/status",
        &status.replace(
            "Package: regolith-compositor-picom-glx\n",
            "Package: regolith-compositor-none\n",
        ),
    );
    let rows = summary(&tree, "COMP-002");
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].1, "sway");
    assert_eq!(
        rows[0].2,
        "The autostart entry /etc/xdg/autostart/compton.desktop starts compton in the sway session, next to the compositor Regolith runs itself"
    );
}

#[test]
fn a_forced_input_method_and_a_framework_that_is_not_installed() {
    let tree = Tree::new("input-method");
    let envd = "/home/user/.config/environment.d/60-im.conf";
    tree.file(envd, "GTK_IM_MODULE=xim\n")
        .file(
            "/etc/environment",
            "PATH=\"/usr/local/bin:/usr/bin:/bin\"\nQT_IM_MODULE=xim\n",
        )
        .file(
            "/home/user/.xinputrc",
            "# im-config\nrun_im\nrun_im fcitx5\n",
        );
    let forced = |name: &str, path: &str, line: u64| {
        row(
            "warning",
            "i3,sway",
            &format!(
                "{name}=xim from {path} forces an input method on every application of the i3 and sway sessions; a forced xim breaks dead keys and compose"
            ),
            path,
            Some(line),
            &format!(
                "Remove the {name} line from {path} and choose the input method with im-config instead."
            ),
        )
    };
    assert_eq!(
        summary(&tree, "KBD-005"),
        [
            forced("QT_IM_MODULE", "/etc/environment", 2),
            forced("GTK_IM_MODULE", envd, 1),
            row(
                "warning",
                "i3,sway",
                "/home/user/.xinputrc selects the fcitx5 input method framework, which is not installed, so no input method starts",
                "/home/user/.xinputrc",
                Some(3),
                "Install fcitx5 (`sudo apt install fcitx5`) or pick another framework with im-config.",
            ),
        ]
    );
    assert_eq!(
        found(&tree, "KBD-005")[1]["evidence"][0]["note"],
        "GTK_IM_MODULE=xim"
    );
    // An installed framework, or one im-config does not know, is no
    // finding.
    install(&tree, &[("fcitx5", &[])]);
    tree.remove(envd).file(
        "/etc/environment",
        "PATH=\"/usr/local/bin:/usr/bin:/bin\"\n",
    );
    assert_eq!(summary(&tree, "KBD-005"), []);
    tree.file("/home/user/.xinputrc", "run_im missing-framework\n");
    assert_eq!(summary(&tree, "KBD-005"), []);
}

impl Tree {
    /// `(severity, sessions, message, fix)` of one check's findings, for a
    /// run without a home directory.
    fn homeless(&self, id: &str) -> Vec<(String, String, String, String)> {
        let out = Command::new(env!("CARGO_BIN_EXE_regolith-doctor"))
            .arg("--root")
            .arg(&self.0)
            .args(["--json", "check"])
            .env_clear()
            .envs(std::env::var_os("LLVM_PROFILE_FILE").map(|v| ("LLVM_PROFILE_FILE", v)))
            .output()
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        json["findings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|f| f["id"] == id)
            .map(|f| {
                (
                    f["severity"].as_str().unwrap().to_owned(),
                    f["sessions"][0].as_str().unwrap().to_owned(),
                    f["message"].as_str().unwrap().to_owned(),
                    f["fixes"][0]["summary"].as_str().unwrap().to_owned(),
                )
            })
            .collect()
    }
}

#[test]
fn without_a_home_a_second_compositor_is_hidden_by_hand_and_no_config_is_judged() {
    let tree = Tree::new("comp-homeless");
    tree.file(
        "/etc/xdg/autostart/compton.desktop",
        "[Desktop Entry]\nType=Application\nName=compton\nExec=/usr/bin/compton\n",
    )
    .program("/usr/bin/compton")
    .file("/usr/share/regolith-compositor/init", "")
    .file("/home/user/.config/picom.conf", "");
    assert_eq!(
        tree.homeless("COMP-002"),
        [(
            "warning".to_owned(),
            "i3".to_owned(),
            "The autostart entry /etc/xdg/autostart/compton.desktop starts compton in the i3 and sway sessions, next to the compositor Regolith runs itself".to_owned(),
            "Hide compton.desktop for the user: put Hidden=true in a working ~/.config/autostart/compton.desktop.".to_owned(),
        )]
    );
    assert_eq!(tree.homeless("COMP-003"), []);
}

#[test]
fn a_backend_without_a_bus_name_and_a_users_file_with_nothing_after_it() {
    let tree = Tree::new("portal-odd");
    let user = "/home/user/.config/xdg-desktop-portal/portals.conf";
    // A backend whose .portal file names no D-Bus service is not judged
    // for one; a user portals.conf with no Regolith file after it hides
    // nothing of Regolith's.
    tree.file(
        "/usr/share/xdg-desktop-portal/portals/keyring.portal",
        "[portal]\nInterfaces=org.freedesktop.impl.portal.Secret;\nUseIn=gnome\n",
    )
    .file(
        user,
        "[preferred]\ndefault=gtk\norg.freedesktop.impl.portal.Secret=keyring\n",
    )
    .remove("/usr/share/xdg-desktop-portal/regolith-portals.conf")
    .remove("/usr/share/xdg-desktop-portal/regolith-wayland-portals.conf");
    assert_eq!(summary(&tree, "PORT-001"), []);
}

#[test]
fn moz_enable_wayland_breaks_only_the_i3_session() {
    let tree = Tree::new("moz-wayland");
    tree.program("/usr/bin/dbus-send");
    tree.with_input_mirrors();
    let conf = "/home/user/.config/environment.d/50-firefox.conf";
    tree.file(conf, "MOZ_ENABLE_WAYLAND=1\n");
    assert_eq!(
        tree.findings(),
        [(
            "SES-002".into(),
            "warning".into(),
            "i3".into(),
            conf.into(),
            Some(1)
        )]
    );
}

#[test]
fn a_line_alone_in_its_file_moves_whole_and_one_that_expands_stays_for_the_user() {
    let tree = Tree::new("move-whole");
    let qt = "/home/user/.config/environment.d/50-qt.conf";
    let gdk = "/home/user/.config/environment.d/60-gdk.conf";
    let env = "/home/user/.config/regolith3/sway/env";
    tree.file(qt, "QT_QPA_PLATFORM=wayland")
        .file(gdk, "GDK_BACKEND=way${EMPTY}land\n");
    let fixes: Vec<(String, String)> = summary(&tree, "SES-002")
        .into_iter()
        .map(|r| (r.2, r.5))
        .collect();
    assert_eq!(
        fixes,
        [
            (
                format!(
                    "QT_QPA_PLATFORM=wayland is set for every session in {qt}; it is meant for Wayland and breaks applications in the i3 session"
                ),
                format!("Move line 1 of {qt} to {env}, which only that session reads."),
            ),
            (
                format!(
                    "GDK_BACKEND=wayland is set for every session in {gdk}; it is meant for Wayland and breaks applications in the i3 session"
                ),
                format!("Remove the GDK_BACKEND line from {gdk} and set it in {env} instead."),
            ),
        ]
    );
    // The guided fix is left for the user, so a finding remains.
    let out = tree.doctor(&["fix", "--yes"]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(tree.read(qt).unwrap(), "");
    assert_eq!(tree.read(env).unwrap(), "QT_QPA_PLATFORM=wayland\n");
    assert_eq!(tree.read(gdk).unwrap(), "GDK_BACKEND=way${EMPTY}land\n");
}

#[test]
fn missing_session_files_and_programs_each_stop_their_session() {
    let tree = Tree::new("ses-files");
    tree.remove("/usr/bin/gnome-session")
        .remove("/usr/lib/systemd/user/regolith-x11.service")
        .remove("/usr/lib/systemd/user/regolith-wayland.target")
        .remove("/usr/bin/sway")
        .remove("/usr/share/gnome-session/sessions/regolith-wayland.session")
        .remove("/etc/regolith/i3/config")
        .file(
            "/usr/share/wayland-sessions/regolith-wayland.desktop",
            "[Desktop Entry]\nName=Regolith / Wayland\nExec=\nTryExec=regolith-missing-launch\nType=Application\n",
        )
        .file(
            "/usr/lib/systemd/user/regolith-wayland.service",
            "[Service]\nExecStart=-/usr/bin/regolith-missing-script --flag\n",
        );
    install(
        &tree,
        &[("regolith-i3-config", &["/etc/regolith/i3/config"])],
    );
    let flashback =
        "Install regolith-session-flashback: `sudo apt install regolith-session-flashback`.";
    let sway = "Install regolith-session-sway: `sudo apt install regolith-session-sway`.";
    assert_eq!(
        summary(&tree, "SES-001"),
        [
            row(
                "error",
                "i3",
                "The window manager configuration /etc/regolith/i3/config is missing, so the i3 session cannot start",
                "/etc/regolith/i3/config",
                None,
                "Reinstall regolith-i3-config, which ships it: `sudo apt install --reinstall regolith-i3-config`.",
            ),
            row(
                "error",
                "sway",
                "The window manager `sway` cannot be found, so the sway session cannot start",
                "/usr/bin/regolith-session-wayland",
                None,
                sway,
            ),
            row(
                "error",
                "i3,sway",
                "The session manager `gnome-session` cannot be found, so the i3 and sway sessions cannot start",
                "/usr/bin/regolith-session-x11-launch",
                None,
                flashback,
            ),
            row(
                "error",
                "sway",
                "The session script the user unit runs, `/usr/bin/regolith-missing-script` cannot be found, so the sway session cannot start",
                "/usr/lib/systemd/user/regolith-wayland.service",
                Some(2),
                sway,
            ),
            row(
                "error",
                "sway",
                "The user unit /usr/lib/systemd/user/regolith-wayland.target is missing, so the sway session cannot start",
                "/usr/lib/systemd/user/regolith-wayland.target",
                None,
                sway,
            ),
            row(
                "error",
                "i3",
                "The user unit /usr/lib/systemd/user/regolith-x11.service is missing, so the i3 session cannot start",
                "/usr/lib/systemd/user/regolith-x11.service",
                None,
                flashback,
            ),
            row(
                "error",
                "sway",
                "gnome-session's session file /usr/share/gnome-session/sessions/regolith-wayland.session is missing, so the sway session cannot start",
                "/usr/share/gnome-session/sessions/regolith-wayland.session",
                None,
                sway,
            ),
            row(
                "error",
                "sway",
                "The launcher the session file's TryExec names, `regolith-missing-launch` cannot be found, so the sway session cannot start",
                "/usr/share/wayland-sessions/regolith-wayland.desktop",
                Some(4),
                sway,
            ),
        ]
    );
}

#[test]
fn a_missing_session_file_stops_its_session() {
    let tree = Tree::new("ses-file");
    tree.remove("/usr/share/xsessions/regolith-x11.desktop")
        .file(
            "/usr/lib/systemd/user/regolith-wayland.service",
            "[Service]\nType=simple\n",
        );
    assert_eq!(
        summary(&tree, "SES-001"),
        [row(
            "error",
            "i3",
            "The session file /usr/share/xsessions/regolith-x11.desktop is missing, so the i3 session cannot start",
            "/usr/share/xsessions/regolith-x11.desktop",
            None,
            "Install regolith-session-flashback: `sudo apt install regolith-session-flashback`.",
        )]
    );
}

#[test]
fn the_nvidia_driver_needs_the_unsupported_gpu_resource_for_sway() {
    let tree = Tree::new("nvidia");
    let xresources = "/home/user/.config/regolith3/Xresources";
    let fix = format!("Add the line `regolith.sway.unsupported_gpu: true` to {xresources}.");
    let message = "The proprietary NVIDIA driver is loaded, and sway refuses to start on it without --unsupported-gpu";
    // No driver loaded: nothing to say.
    tree.file(xresources, "regolith.sway.unsupported_gpu: false\n")
        .file("/proc/modules", "snd 1 0 - Live\n");
    assert_eq!(summary(&tree, "SES-003"), []);
    tree.file("/proc/modules", "snd 1 0 - Live\nnvidia 123 0 - Live\n");
    assert_eq!(
        summary(&tree, "SES-003"),
        [row(
            "warning",
            "sway",
            message,
            "/proc/modules",
            Some(2),
            &fix
        )]
    );
    tree.dir("/sys/module/nvidia");
    assert_eq!(
        summary(&tree, "SES-003"),
        [row(
            "warning",
            "sway",
            message,
            "/sys/module/nvidia",
            None,
            &fix
        )]
    );
    tree.file(xresources, "regolith.sway.unsupported_gpu:  TRUE\n");
    assert_eq!(summary(&tree, "SES-003"), []);
    // Without a home there is no resource file to judge.
    tree.file(xresources, "");
    assert_eq!(tree.homeless("SES-003"), []);
    // Nor without the sway session.
    tree.file(
        "/var/lib/dpkg/status",
        "Package: regolith-session-flashback\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.0-1regolith-resolute\n\n",
    )
    .remove("/usr/share/wayland-sessions/regolith-wayland.desktop");
    assert_eq!(summary(&tree, "SES-003"), []);
}

#[test]
fn sessions_without_a_polkit_agent() {
    let tree = Tree::new("polkit");
    let unit = "/usr/lib/systemd/user/gnome-flashback-polkit.service";
    let gnome = "Install gnome-flashback: `sudo apt install gnome-flashback`.";
    let i3 = "The i3 session has no polkit agent: gnome-flashback-polkit.service or the program it runs is missing, so administrative actions never ask for a password";
    let sway = "The sway session has no polkit agent: no installed polkit partial starts a program that exists, and no autostart entry starts one, so administrative actions never ask for a password";
    let sway_fix = "Install regolith-sway-polkit and the agent it starts: `sudo apt install regolith-sway-polkit mate-polkit-bin`.";
    let partial = "/usr/share/regolith/sway/config.d/85_polkit";
    tree.remove(unit).remove("/usr/bin/mate-polkit");
    assert_eq!(
        summary(&tree, "SES-004"),
        [
            row("error", "i3", i3, unit, None, gnome),
            row("error", "sway", sway, partial, Some(1), sway_fix),
        ]
    );
    // A unit without ExecStart, or whose program is gone; a sway session
    // without the partial at all.
    tree.file(unit, "[Service]\nType=simple\n").remove(partial);
    assert_eq!(
        summary(&tree, "SES-004"),
        [
            row("error", "i3", i3, unit, None, gnome),
            row("error", "sway", sway, partial, None, sway_fix),
        ]
    );
    tree.file(
        unit,
        "[Unit]\n[Service]\nExecStart=/usr/libexec/no-such-agent\n",
    );
    assert_eq!(
        summary(&tree, "SES-004")[0],
        row("error", "i3", i3, unit, Some(3), gnome)
    );
    // An agent started from autostart serves the sway session.
    tree.file(
        unit,
        "[Service]\nExecStart=/usr/libexec/gnome-flashback-polkit\n",
    )
    .file(
        "/etc/xdg/autostart/lxpolkit.desktop",
        "[Desktop Entry]\nType=Application\nName=LXPolkit\nExec=/usr/bin/lxpolkit\n",
    )
    .program("/usr/bin/lxpolkit");
    assert_eq!(summary(&tree, "SES-004"), []);
}

#[test]
fn accounts_service_remembers_another_session_or_one_that_is_gone() {
    let tree = Tree::new("accounts");
    let path = "/var/lib/AccountsService/users/user";
    let pick = "Pick a Regolith session in the display manager's session menu at the next login.";
    tree.file(
        path,
        "[User]\nSession=\nXSession=ubuntu\nIcon=/x\n[Other]\nSession=regolith-gone\n",
    );
    assert_eq!(
        summary(&tree, "SES-006"),
        [row(
            "info",
            "i3,sway",
            "AccountsService's XSession=ubuntu makes the display manager start ubuntu, not a Regolith session, by default",
            path,
            Some(3),
            pick,
        )]
    );
    // A Regolith session that is there is fine; one whose file is gone is
    // not.
    tree.file(
        path,
        "[User]\nSession=regolith-x11\nXSession=regolith-wayland\n",
    )
    .remove("/usr/share/wayland-sessions/regolith-wayland.desktop");
    assert_eq!(
        summary(&tree, "SES-006"),
        // The sway session is no longer installed, so only i3 is named.
        [row(
            "info",
            "i3",
            "AccountsService's XSession=regolith-wayland names a session whose session file is gone, so the display manager falls back to another session",
            path,
            Some(3),
            pick,
        )]
    );
}

#[test]
fn systemd_oomd_set_to_kill_the_session() {
    let tree = Tree::new("oomd");
    tree.file(
        "/etc/systemd/system/user@.service.d/10-oomd.conf",
        "[Service]\nManagedOOMMemoryPressure=kill\nManagedOOMSwap=auto\n",
    )
    // The file of the same name in /etc hides this one.
    .file(
        "/usr/lib/systemd/system/user@.service.d/10-oomd.conf",
        "[Service]\nManagedOOMSwap=kill\n",
    )
    .file(
        "/usr/lib/systemd/system/-.slice.d/10-oomd.conf",
        "[Slice]\nManagedOOMSwap=kill\n",
    )
    .file(
        "/usr/lib/systemd/system/-.slice.d/README",
        "ManagedOOMSwap=kill\n",
    );
    // Without systemd-oomd enabled nothing kills anything.
    assert_eq!(summary(&tree, "SES-010"), []);
    tree.link(
        "/etc/systemd/system/multi-user.target.wants/systemd-oomd.service",
        "/usr/lib/systemd/system/systemd-oomd.service",
    );
    assert_eq!(
        summary(&tree, "SES-010"),
        [
            row(
                "info",
                "i3,sway",
                "systemd-oomd is enabled and ManagedOOMMemoryPressure=kill covers user@.service, so under memory pressure it kills the whole session, not one program",
                "/etc/systemd/system/user@.service.d/10-oomd.conf",
                Some(2),
                "To keep the session alive, override it in /etc/systemd/system/user@.service.d/ with `ManagedOOMMemoryPressure=auto`, or disable systemd-oomd.",
            ),
            row(
                "info",
                "i3,sway",
                "systemd-oomd is enabled and ManagedOOMSwap=kill covers -.slice, so under memory pressure it kills the whole session, not one program",
                "/usr/lib/systemd/system/-.slice.d/10-oomd.conf",
                Some(2),
                "To keep the session alive, override it in /etc/systemd/system/-.slice.d/ with `ManagedOOMSwap=auto`, or disable systemd-oomd.",
            ),
        ]
    );
}

#[test]
fn crash_reports_by_package_with_dates_uploads_and_ones_that_are_not_regoliths() {
    let tree = Tree::new("crash-kinds");
    let ilia = "/var/crash/ilia.1000.crash";
    let trawld = "/var/crash/_usr_bin_trawld.1000.crash";
    install(&tree, &[("trawld", &["/usr/bin/trawld"])]);
    tree.file(
        ilia,
        "ProblemType: Hang\nDate: Tue Dec  1 10:38:19 2026\nPackage: ilia 0.15.0-1\n",
    )
    .file("/var/crash/ilia.1000.uploaded", "")
    .file(
        trawld,
        "ProblemType: Crash\nExecutablePath: /usr/bin/trawld\nPackage: trawld 0.2.0-1\n",
    )
    .file("/var/crash/_usr_bin_trawld.1000.upload", "")
    // Another program's crash, and a report that names no program at all.
    .file(
        "/var/crash/_usr_bin_foot.1000.crash",
        "ProblemType: Crash\nExecutablePath: /usr/bin/foot\nPackage: foot 1.20-1\n",
    )
    .file("/var/crash/empty.1000.crash", "ProblemType: Crash\n");
    assert_eq!(
        summary(&tree, "SES-009"),
        [
            row(
                "warning",
                "i3,sway",
                "/usr/bin/trawld (trawld) left a Crash report; the report records version 0.2.0-1, installed is 1.0-1; it is queued for upload",
                trawld,
                None,
                &format!(
                    "Read the report with `apport-cli {trawld}` and report the crash upstream if it recurs on the installed version; remove the report once handled."
                ),
            ),
            row(
                "warning",
                "i3,sway",
                "ilia (ilia) left a Hang report on Tue Dec  1 10:38:19 2026; the report records version 0.15.0-1, installed is not installed; it was uploaded",
                ilia,
                None,
                &format!(
                    "Read the report with `apport-cli {ilia}` and report the crash upstream if it recurs on the installed version; remove the report once handled."
                ),
            ),
        ]
    );
}

#[test]
fn ilias_schema_not_compiled_or_compiled_before_it_changed() {
    let tree = Tree::new("ilia-schema");
    let xml = "/usr/share/glib-2.0/schemas/org.regolith-linux.ilia.gschema.xml";
    let compiled = "/usr/share/glib-2.0/schemas/gschemas.compiled";
    let fix = "Compile the schemas: `sudo glib-compile-schemas /usr/share/glib-2.0/schemas`.";
    tree.file(xml, "<schemalist/>\n");
    // Without ilia installed its schema is not judged.
    assert_eq!(summary(&tree, "LNCH-003"), []);
    install(&tree, &[("ilia", &[xml])]);
    assert_eq!(
        summary(&tree, "LNCH-003"),
        [row(
            "warning",
            "i3,sway",
            "gschemas.compiled is missing, so ilia's settings schema is not available and ilia does not start",
            compiled,
            None,
            fix,
        )]
    );
    let file = std::fs::File::create(tree.host(compiled)).unwrap();
    let schema_time = std::fs::metadata(tree.host(xml))
        .unwrap()
        .modified()
        .unwrap();
    file.set_modified(schema_time - std::time::Duration::from_secs(60))
        .unwrap();
    let found = found(&tree, "LNCH-003");
    assert_eq!(
        found[0]["message"],
        "gschemas.compiled is older than ilia's schema, so ilia runs with settings that do not match it"
    );
    assert_eq!(found[0]["evidence"][1]["path"], xml);
    file.set_modified(schema_time + std::time::Duration::from_secs(60))
        .unwrap();
    assert_eq!(summary(&tree, "LNCH-003"), []);
    tree.remove(xml);
    assert_eq!(summary(&tree, "LNCH-003"), []);
}

#[test]
fn a_path_from_environment_d_and_the_login_file_each_shell_reads() {
    let tree = Tree::new("path-shells");
    let conf = "/home/user/.config/environment.d/30-path.conf";
    tree.file(conf, "PATH=/home/user/bin:$PATH\n")
        .program("/home/user/bin/mytool")
        .file("/home/user/.bash_login", "# login\n")
        .file(
            "/home/user/.local/share/applications/mytool.desktop",
            "[Desktop Entry]\nType=Application\nName=My tool\nExec=mytool --flag\n",
        );
    let message = format!(
        "`mytool`, named by the application /home/user/.local/share/applications/mytool.desktop, is not on the i3 and sway sessions' PATH; it is in /home/user/bin, which only {conf} adds, and the session does not read that file"
    );
    let fix = |shell: &str| {
        tree.file(
            "/etc/passwd",
            &format!("user:x:1000:1000:U:/home/user:{shell}\n"),
        );
        let rows = summary(&tree, "LNCH-001");
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(
            (&rows[0].1, &rows[0].2, &rows[0].3, rows[0].4),
            (&"i3,sway".to_owned(), &message, &conf.to_owned(), Some(1))
        );
        rows[0].5.clone()
    };
    // bash reads the first of its login files that exists; zsh its own;
    // sh .profile; a shell that is no login shell, none on Wayland.
    assert_eq!(
        fix("/bin/bash"),
        "Append `export PATH=\"$HOME/bin:$PATH\"` to /home/user/.profile and /home/user/.bash_login."
    );
    assert_eq!(
        fix("/usr/bin/zsh"),
        "Append `export PATH=\"$HOME/bin:$PATH\"` to /home/user/.profile and /home/user/.zprofile."
    );
    assert_eq!(
        fix("/bin/sh"),
        "Append `export PATH=\"$HOME/bin:$PATH\"` to /home/user/.profile."
    );
    assert_eq!(
        fix("/usr/sbin/nologin"),
        "Add /home/user/bin to PATH in a file the session reads."
    );
}

#[test]
fn applications_missing_from_the_launcher_for_each_reason() {
    let tree = Tree::new("apps-kinds");
    tree.file(
        "/home/user/.bashrc",
        "if [ -d \"$HOME/bin\" ] ; then\n    PATH=\"$HOME/bin:$PATH\"\nfi\n",
    )
    .program("/home/user/bin/mytool")
    .file(
        "/usr/share/applications/foo.desktop",
        "[Desktop Entry]\nType=Application\nName=Foo\nExec=foo\n",
    )
    .program("/usr/bin/foo")
    .file(
        "/home/user/.local/share/applications/foo.desktop",
        "[Desktop Entry]\nType=Application\nName=Foo\nExec=foo\nHidden=true\n",
    )
    .file(
        "/home/user/.local/share/applications/kdeonly.desktop",
        "[Desktop Entry]\nType=Application\nName=K\nExec=foo\nOnlyShowIn=KDE;\n",
    )
    .file(
        "/usr/share/applications/hidden.desktop",
        "[Desktop Entry]\nType=Application\nName=H\nExec=foo\nHidden=true\n",
    )
    .file(
        "/usr/share/applications/tool.desktop",
        "[Desktop Entry]\nType=Application\nName=T\nExec=mytool\nTryExec=mytool\n",
    )
    .file(
        "/usr/share/applications/absent.desktop",
        "[Desktop Entry]\nType=Application\nName=A\nExec=absent-tool\nTryExec=absent-tool\n",
    )
    .file(
        "/home/user/.config/autostart/tool.desktop",
        "[Desktop Entry]\nType=Application\nName=T\nExec=mytool --start\n",
    );
    let user = "/home/user/.local/share/applications";
    let apps = "/usr/share/applications";
    let missing = |id: &str, why: &str| {
        format!("{id} is missing from the i3 and sway sessions' applications: {why}")
    };
    let path_fix = "Append `export PATH=\"$HOME/bin:$PATH\"` to /home/user/.profile.";
    assert_eq!(
        summary(&tree, "LNCH-002"),
        [
            row(
                "warning",
                "i3,sway",
                &missing(
                    "foo.desktop",
                    &format!("{user}/foo.desktop shadows {apps}/foo.desktop and hides it")
                ),
                &format!("{user}/foo.desktop"),
                None,
                &format!("Remove or correct {user}/foo.desktop, which hides the other entry."),
            ),
            row(
                "warning",
                "i3,sway",
                &missing(
                    "kdeonly.desktop",
                    "its OnlyShowIn/NotShowIn keys exclude the session"
                ),
                &format!("{user}/kdeonly.desktop"),
                None,
                &format!("Adjust the OnlyShowIn/NotShowIn keys of {user}/kdeonly.desktop."),
            ),
            row(
                "warning",
                "i3,sway",
                &missing(
                    "absent.desktop",
                    "its TryExec program is not on the session's PATH"
                ),
                &format!("{apps}/absent.desktop"),
                None,
                &format!(
                    "Install the program {apps}/absent.desktop names in TryExec, or add its directory to PATH in a file the session reads."
                ),
            ),
            row(
                "warning",
                "i3,sway",
                &missing("hidden.desktop", "it is marked Hidden=true"),
                &format!("{apps}/hidden.desktop"),
                None,
                &format!(
                    "Remove the Hidden=true line from {apps}/hidden.desktop, or the file itself if it is your own."
                ),
            ),
            row(
                "warning",
                "i3,sway",
                &missing(
                    "tool.desktop",
                    "its TryExec program is not on the session's PATH"
                ),
                &format!("{apps}/tool.desktop"),
                None,
                path_fix,
            ),
        ]
    );
    let notes: Vec<serde_json::Value> = found(&tree, "LNCH-002")
        .iter()
        .map(|f| f["evidence"][0]["note"].clone())
        .collect();
    assert_eq!(
        notes,
        serde_json::json!(["shadowed", "not-shown", "try-exec", "hidden", "try-exec"])
            .as_array()
            .unwrap()
            .clone()
    );
    // The program the autostart entry runs is in the folder only .bashrc
    // adds, with the `if [ -d … ]` idiom.
    assert_eq!(
        summary(&tree, "LNCH-001"),
        [row(
            "warning",
            "i3,sway",
            "`mytool`, named by the autostart entry /home/user/.config/autostart/tool.desktop, is not on the i3 and sway sessions' PATH; it is in /home/user/bin, which only /home/user/.bashrc adds, and the session does not read that file",
            "/home/user/.bashrc",
            Some(2),
            path_fix,
        )]
    );
    // One fix adds the folder for both checks.
    let out = tree.doctor(&["fix", "--yes"]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        tree.read("/home/user/.profile").unwrap(),
        "export PATH=\"$HOME/bin:$PATH\"\n"
    );
    assert!(summary(&tree, "LNCH-001").is_empty());
}

/// Stock Regolith 3.5 on Ubuntu 26.04: Super+Enter runs the
/// `x-terminal-emulator` alternative, which leads to plain Ptyxis, while
/// xdg-terminal-exec 0.14.0 opens Ptyxis's new-window action.
fn stock_terminals(tree: &Tree) {
    let mut status = tree.read("/var/lib/dpkg/status").unwrap();
    status.push_str(
        "Package: xdg-terminal-exec\nStatus: install ok installed\nArchitecture: all\nVersion: 0.14.0-1ubuntu0.1\n\n",
    );
    tree.file("/var/lib/dpkg/status", &status)
        .file(
            "/usr/share/regolith/common/config.d/15_base_launchers",
            "set_from_resource $wm.program.terminal wm.program.terminal /usr/bin/x-terminal-emulator\nbindsym Mod4+Return exec $wm.program.terminal\n",
        )
        .file(
            "/etc/regolith/i3/config",
            "include /usr/share/regolith/common/config.d/*\ninclude /usr/share/regolith/i3/config.d/*\n",
        )
        .file(
            "/etc/regolith/sway/config",
            "include /usr/share/regolith/common/config.d/*\ninclude /usr/share/regolith/sway/config.d/*\n",
        )
        .program("/usr/bin/ptyxis")
        .program("/usr/bin/xdg-terminal-exec")
        .link("/etc/alternatives/x-terminal-emulator", "/usr/bin/ptyxis")
        .link("/usr/bin/x-terminal-emulator", "/etc/alternatives/x-terminal-emulator")
        .file(
            "/usr/share/applications/org.gnome.Ptyxis.desktop",
            "[Desktop Entry]\nType=Application\nName=Ptyxis\nExec=ptyxis\nCategories=System;TerminalEmulator;\nDBusActivatable=true\nActions=new-window;\n\n[Desktop Action new-window]\nExec=ptyxis --new-window\n",
        )
        .file(
            "/usr/share/xdg-terminal-exec/regolith-xdg-terminals.list",
            "-foot.desktop\n-footclient.desktop\n-foot-server.desktop\n",
        )
        .file("/usr/share/xdg-terminal-exec/gnome-xdg-terminals.list", "org.gnome.Ptyxis.desktop:new-window\n")
        .file("/usr/share/xdg-terminal-exec/sway-xdg-terminals.list", "org.gnome.Ptyxis.desktop:new-window\n");
}

#[test]
fn super_enter_on_plain_ptyxis_is_fixed_through_xdg_terminal_exec() {
    let tree = Tree::new("terminal-single-instance");
    stock_terminals(&tree);
    let (code, json) = tree.json(&["check", "--id", "LNCH-005"]);
    assert_eq!(code, 1);
    let findings = json["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 2, "{json:#}");
    for (finding, session) in findings.iter().zip(["i3", "sway"]) {
        assert_eq!(finding["severity"], "warning");
        assert_eq!(finding["sessions"], serde_json::json!([session]));
        assert!(
            finding["message"]
                .as_str()
                .unwrap()
                .starts_with("Super+Enter in the")
        );
        assert_eq!(
            finding["evidence"][0]["path"],
            "/etc/alternatives/x-terminal-emulator"
        );
        assert_eq!(finding["evidence"][0]["note"], "/usr/bin/ptyxis");
        assert_eq!(finding["evidence"][1]["path"], "/usr/bin/ptyxis");
        assert_eq!(finding["fixes"][0]["class"], "guided");
    }
    let text = String::from_utf8(tree.doctor(&["check", "--id", "LNCH-005"]).stdout).unwrap();
    assert!(
        text.contains("LNCH-005 warning [i3]: Super+Enter in the i3 session opens `ptyxis`"),
        "{text}"
    );
    assert!(
        text.contains("  at /etc/alternatives/x-terminal-emulator\n  found: /usr/bin/ptyxis\n"),
        "{text}"
    );
    // One edit for both findings.
    let (_, plan) = tree.json(&["fix", "--id", "LNCH-005", "--dry-run"]);
    let paths: Vec<&str> = plan["changes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["path"].as_str().unwrap())
        .collect();
    assert_eq!(
        paths,
        ["/home/user/.config/regolith3/Xresources"],
        "{plan:#}"
    );
    let out = tree.doctor(&["fix", "--id", "LNCH-005", "--yes"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        tree.read("/home/user/.config/regolith3/Xresources")
            .as_deref(),
        Some("wm.program.terminal: /usr/bin/xdg-terminal-exec\n")
    );
    // Every path now opens a new Ptyxis window: nothing is left.
    let (code, json) = tree.json(&["check", "--id", "LNCH-005"]);
    assert_eq!(code, 0, "{json:#}");
    assert_eq!(json["findings"], serde_json::json!([]));
}

#[test]
fn a_foot_list_breaks_only_the_x11_session_and_the_session_model_is_unchanged() {
    let tree = Tree::new("terminal-foot");
    stock_terminals(&tree);
    // xdg-terminal-exec 0.14.4: an explicit pick of an excluded id works.
    let status = tree.read("/var/lib/dpkg/status").unwrap();
    tree.file(
        "/var/lib/dpkg/status",
        &status.replace("0.14.0-1ubuntu0.1", "0.14.4-1"),
    )
    .file(
        "/usr/share/regolith/common/config.d/15_base_launchers",
        "set_from_resource $wm.program.terminal wm.program.terminal /usr/bin/xdg-terminal-exec\n",
    );
    let before = tree.doctor(&["--json", "session"]).stdout;
    tree.program("/usr/bin/foot")
        .file(
            "/usr/share/applications/foot.desktop",
            "[Desktop Entry]\nType=Application\nName=Foot\nExec=foot\nCategories=System;TerminalEmulator;\n",
        )
        .file("/home/user/.config/xdg-terminals.list", "foot.desktop\n");
    let (code, json) = tree.json(&["check", "--id", "LNCH-005"]);
    assert_eq!(code, 2);
    let findings = json["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 3, "{json:#}");
    for finding in findings {
        assert_eq!(finding["severity"], "error");
        assert_eq!(finding["sessions"], serde_json::json!(["i3"]));
        assert_eq!(
            finding["evidence"][0]["path"],
            "/home/user/.config/xdg-terminals.list"
        );
        assert_eq!(finding["evidence"][0]["line"], 1);
        assert_eq!(
            finding["evidence"][1]["path"],
            "/usr/share/applications/foot.desktop"
        );
        assert_eq!(finding["evidence"][1]["line"], 4);
    }
    // The fix has nothing to edit for these.
    let (_, plan) = tree.json(&["fix", "--id", "LNCH-005", "--dry-run"]);
    assert_eq!(plan["changes"], serde_json::json!([]));
    // The session command's output does not move.
    assert_eq!(tree.doctor(&["--json", "session"]).stdout, before);
}
