use serde_json::{Value, json};

use super::{Tree, fedora, install};

const I3: &str = "/etc/regolith/i3/config";
const SWAY: &str = "/etc/regolith/sway/config";
const POWERD: &str = "/usr/bin/regolith-powerd";
const POWERD_UNIT: &str = "/usr/lib/systemd/user/regolith-init-powerd.service";
const FLASHBACK: &str = "/usr/bin/gnome-flashback";
const GNOME_SESSION: &str = "/usr/bin/gnome-session";
const PROXY: &str = "org.gnome.SettingsDaemon.ScreensaverProxy";
const PROXY_PROGRAM: &str = "/usr/libexec/gsd-screensaver-proxy";
const AUDIO: &str = "sway-audio-idle-inhibit";
const AUDIO_PROGRAM: &str = "/usr/bin/sway-audio-idle-inhibit";
const AUDIO_UNIT: &str = "/usr/lib/systemd/user/sway-audio-idle-inhibit.service";
const AUTOSTART: &str = "/home/user/.config/autostart";

fn powerd(tree: &Tree) {
    install(tree, &[("regolith-powerd", &[POWERD, POWERD_UNIT])]);
    tree.program(POWERD)
        .file(
            POWERD_UNIT,
            "[Service]\nExecStart=/usr/bin/regolith-powerd\n",
        )
        .link(
            "/etc/systemd/user/regolith-wayland.target.wants/regolith-init-powerd.service",
            POWERD_UNIT,
        );
}

fn findings(tree: &Tree, id: &str, session: &str) -> Vec<Value> {
    let (_, report) = tree.json(&["check", "--id", id, "--session", session]);
    assert_eq!(report["checks"], json!([id]), "{report}");
    assert!(report.get("failures").is_none(), "{report}");
    let rows = report["findings"].as_array().unwrap();
    for row in rows {
        assert_eq!(row["sessions"], json!([session]), "{row}");
    }
    rows.clone()
}

fn kind(row: &Value) -> &str {
    row["evidence"][0]["note"].as_str().unwrap()
}

fn has_path(row: &Value, path: &str) -> bool {
    row["evidence"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["path"] == path)
}

fn locations(rows: &[Value]) -> Vec<(&str, &str, u64)> {
    let mut sources: Vec<_> = rows
        .iter()
        .map(|row| {
            let source = &row["evidence"][1];
            (
                kind(row),
                source["path"].as_str().unwrap(),
                source["line"].as_u64().unwrap(),
            )
        })
        .collect();
    sources.sort_unstable();
    sources
}

#[test]
fn keep_awake_pages_match_and_builtin_sessions_stay_quiet() {
    for (id, page) in [
        (
            "PWR-014",
            include_str!("../../../../docs/checks/PWR-014.md"),
        ),
        (
            "PWR-015",
            include_str!("../../../../docs/checks/PWR-015.md"),
        ),
        (
            "PWR-016",
            include_str!("../../../../docs/checks/PWR-016.md"),
        ),
        (
            "PWR-017",
            include_str!("../../../../docs/checks/PWR-017.md"),
        ),
    ] {
        let tree = Tree::builtin(id, "3.0.0");
        let out = tree.doctor(&["explain", id]);
        assert!(out.status.success(), "{out:?}");
        assert_eq!(out.stdout, page.as_bytes());
    }
    for version in ["3.0.0", "3.1.0"] {
        let tree = Tree::builtin(version, version);
        tree.program(FLASHBACK)
            .file(I3, "exec xset -dpms\nexec systemd-inhibit sleep 5\n")
            .file(SWAY, "exec xdotool click 1\n");
        for session in ["i3", "sway"] {
            let (_, report) = tree.json(&[
                "check",
                "--session",
                session,
                "--id",
                "PWR-014",
                "--id",
                "PWR-015",
                "--id",
                "PWR-016",
                "--id",
                "PWR-017",
            ]);
            assert_eq!(
                report["checks"],
                json!(["PWR-014", "PWR-015", "PWR-016", "PWR-017"])
            );
            assert_eq!(report["findings"], json!([]), "{report}");
            assert!(
                report.get("skipped").is_none_or(|rows| rows == &json!([])),
                "{report}"
            );
            assert!(report.get("failures").is_none(), "{report}");
        }
    }
}

#[test]
fn xset_uses_each_launch_location_and_reports_each_kind_once() {
    let tree = Tree::new("keep-awake-xset");
    let desktop = format!("{AUTOSTART}/display.desktop");
    tree.file(
        I3,
        "exec --no-startup-id \"xset s off && env DISPLAY=:0 xset -dpms && xset -dpms && xset s 120 && xset s on\"\nbindsym Mod4+x nop; [class=\"Display\"] exec /usr/bin/xset dpms 4 5 6\nexec xset -display -dpms q -dpms\n",
    )
    .file(SWAY, "exec xset -dpms && xset s 120\nexec xset dpms force off\n")
    .file(&desktop, "[Desktop Entry]\nType=Application\nName=Display\nExec=xset s expose\n")
    .file(
        &format!("{AUTOSTART}/disabled.desktop"),
        "[Desktop Entry]\nType=Application\nName=Disabled\nHidden=true\nExec=xset -dpms\n",
    )
    .file("/home/user/.xprofile", "# xset -dpms\n xset -dpms\nxset -dpms\r\n")
    .file("/home/user/.xsessionrc", "xset s reset\nxset s 120\n");
    assert_eq!(
        locations(&findings(&tree, "PWR-014", "i3")),
        [
            ("dpms-disabled", I3, 1),
            ("dpms-disabled", "/home/user/.xprofile", 3),
            ("undone", I3, 1),
            ("undone", I3, 2),
            ("undone", "/home/user/.config/autostart/display.desktop", 4),
            ("undone", "/home/user/.xsessionrc", 2),
        ],
    );
    assert!(findings(&tree, "PWR-014", "sway").is_empty());
    powerd(&tree);
    assert_eq!(
        locations(&findings(&tree, "PWR-014", "sway")),
        [("no-effect", SWAY, 1), ("no-effect", desktop.as_str(), 4)],
    );
    tree.file("/etc/X11/xinit/xinitrc-common", "");
    assert_eq!(
        locations(&findings(&tree, "PWR-014", "i3")),
        [
            ("dpms-disabled", I3, 1),
            ("undone", I3, 1),
            ("undone", I3, 2),
            ("undone", desktop.as_str(), 4),
        ],
    );
}

#[test]
fn proxy_reports_the_first_problem_and_names_the_deciding_file() {
    let tree = Tree::new("keep-awake-proxy");
    tree.program(FLASHBACK);
    powerd(&tree);
    let service = format!("/usr/lib/systemd/user/{PROXY}.service");
    let target = format!("/usr/lib/systemd/user/{PROXY}.target");
    let wants = format!("[Unit]\nWants={PROXY}.target\n");
    let required = format!("[GNOME Session]\nRequiredComponents={PROXY};\n");
    for (session, spec) in [("i3", "regolith-x11"), ("sway", "regolith-wayland")] {
        let session_file = format!("/usr/share/gnome-session/sessions/{spec}.session");
        let folder = format!("gnome-session@{spec}.target.d");
        let shipped = format!("/usr/lib/systemd/user/{folder}/20-proxy.conf");
        let masked = format!("/home/user/.config/systemd/user/{folder}/20-proxy.conf");
        let reset = format!("/etc/systemd/user/{folder}/40-reset.conf");
        let expect = |reason, path| {
            let rows = findings(&tree, "PWR-015", session);
            assert_eq!(rows.len(), 1, "{rows:?}");
            assert_eq!(kind(&rows[0]), reason, "{rows:?}");
            assert!(has_path(&rows[0], path), "{rows:?}");
        };
        expect("service", PROXY_PROGRAM);
        tree.link(&service, "/dev/null");
        expect("service", &service);
        tree.remove(&service)
            .file(&service, "[Service]\nExecStart=/usr/bin/true\n")
            .program("/usr/bin/true");
        expect("service", PROXY_PROGRAM);
        tree.program(PROXY_PROGRAM);
        expect("target", &target);
        tree.link(&target, "/dev/null");
        expect("target", &target);
        tree.remove(&target)
            .file(&target, "[Unit]\n")
            .file(&shipped, &wants);
        expect("not-wanted", &session_file);
        tree.file(&session_file, &required)
            .link(&masked, "/dev/null");
        expect("not-wanted", &masked);
        tree.remove(&masked).file(&reset, "[Unit]\nWants=\n");
        expect("not-wanted", &reset);
        tree.remove(&reset);
        assert!(findings(&tree, "PWR-015", session).is_empty());
        tree.remove(&service).remove(&target).remove(PROXY_PROGRAM);
    }
    tree.remove(GNOME_SESSION);
    assert!(findings(&tree, "PWR-015", "i3").is_empty());
    tree.program(GNOME_SESSION).remove(FLASHBACK).remove(POWERD);
    assert!(findings(&tree, "PWR-015", "i3").is_empty());
    assert!(findings(&tree, "PWR-015", "sway").is_empty());
}

#[test]
fn proxy_recovery_names_the_fedora_package() {
    let tree = Tree::new("keep-awake-fedora");
    fedora(&tree, Vec::new());
    tree.program(FLASHBACK).program(PROXY_PROGRAM);
    let rows = findings(&tree, "PWR-015", "i3");
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(kind(&rows[0]), "service");
    assert_eq!(
        rows[0]["fixes"][0]["summary"],
        "Restore the screensaver proxy and its session activation from gnome-settings-daemon.",
    );
    assert!(!has_path(&rows[0], PROXY_PROGRAM));
}

#[test]
fn audio_copies_use_the_packaged_activation_and_own_the_duplicate() {
    let tree = Tree::new("keep-awake-audio");
    let user_unit = "/home/user/.config/systemd/user/listen.service";
    let override_unit = "/home/user/.config/systemd/user/sway-audio-idle-inhibit.service";
    let exec = "[Service]\nExecStart=/usr/bin/sway-audio-idle-inhibit\n";
    tree.file(&format!("{AUTOSTART}/listen.desktop"), &format!(
        "[Desktop Entry]\nType=Application\nName=Listen\nExec={AUDIO} --ignore-source-outputs webcam\n"
    ))
    .file(user_unit, exec)
    .link("/home/user/.config/systemd/user/default.target.wants/listen.service", user_unit)
    .file(I3, &format!("exec {AUDIO} --dry-print-both\n"));
    assert!(findings(&tree, "PWR-016", "i3").is_empty());
    assert!(findings(&tree, "PWR-016", "sway").is_empty());

    install(&tree, &[(AUDIO, &[AUDIO_PROGRAM, AUDIO_UNIT])]);
    tree.program(AUDIO_PROGRAM)
        .file(AUDIO_PROGRAM, "org.freedesktop.login1");
    let rows = findings(&tree, "PWR-016", "i3");
    assert_eq!(
        rows.iter().map(kind).collect::<Vec<_>>(),
        ["no-effect", "no-effect"]
    );
    assert!(rows.iter().all(|row| has_path(row, AUDIO_PROGRAM)));
    assert!(findings(&tree, "PWR-016", "sway").is_empty());

    tree.file(AUDIO_PROGRAM, "org.gnome.SessionManager")
        .file(AUDIO_UNIT, exec)
        .link(
            "/usr/lib/systemd/user/graphical-session.target.wants/sway-audio-idle-inhibit.service",
            AUDIO_UNIT,
        );
    for session in ["i3", "sway"] {
        let mut kinds: Vec<_> = findings(&tree, "PWR-016", session)
            .iter()
            .map(|row| kind(row).to_owned())
            .collect();
        kinds.sort_unstable();
        assert_eq!(kinds, ["duplicate", "options-defeated"]);
        assert!(findings(&tree, "AUTO-002", session).is_empty());
    }

    tree.file(override_unit, &format!("[Unit]\nConditionEnvironment=XDG_SESSION_DESKTOP=regolith-wayland\n{exec}"))
        .link("/home/user/.config/systemd/user/graphical-session.target.wants/sway-audio-idle-inhibit.service", override_unit);
    assert!(findings(&tree, "PWR-016", "i3").is_empty());
    let rows = findings(&tree, "PWR-016", "sway");
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert!(
        rows.iter()
            .all(|row| row["evidence"][2]["path"] == override_unit)
    );
}

#[test]
fn idle_rules_and_pointer_commands_depend_on_the_session_and_xwayland() {
    let tree = Tree::new("keep-awake-pointer");
    let config = "inhibit_idle focus\nfor_window [app_id=\"viewer\"] inhibit_idle fullscreen\nexec xdotool mousemove --sync 42 100 click 1\nexec xdotool mousemove 1 2 key Escape\nexec caffeine\nexec xdg-screensaver suspend 1234\n";
    tree.file(SWAY, config).file(I3, "exec xdotool click 1\n");
    assert_eq!(
        locations(&findings(&tree, "PWR-017", "sway")),
        [
            ("inhibit-idle-rule", SWAY, 1),
            ("inhibit-idle-rule", SWAY, 2),
            ("x11-only", SWAY, 3)
        ],
    );
    assert!(findings(&tree, "PWR-017", "i3").is_empty());
    tree.file(SWAY, &format!("xwayland disable\n{config}"));
    assert_eq!(
        locations(&findings(&tree, "PWR-017", "sway")),
        [
            ("inhibit-idle-rule", SWAY, 2),
            ("inhibit-idle-rule", SWAY, 3)
        ],
    );
    tree.file("/var/lib/dpkg/status", "Package: regolith-session-sway\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.0\n\n");
    assert!(findings(&tree, "PWR-017", "sway").is_empty());
}

#[test]
fn wayland_backends_and_logind_locks_are_judged_in_i3() {
    let tree = Tree::new("keep-awake-locks");
    tree.file("/etc/environment", "XDG_CONFIG_HOME=/home/user/cfg\n")
        .file(
            "/home/user/cfg/wayland-pipewire-idle-inhibit/config.toml",
            "idle_inhibitor = 'dbus'\n",
        )
        .file("/home/user/wayland.toml", "idle_inhibitor = 'wayland'\n");
    let commands = [
        "wayland-pipewire-idle-inhibit",
        "wayland-pipewire-idle-inhibit -w",
        "wayland-pipewire-idle-inhibit --wayland",
        "wayland-pipewire-idle-inhibit -iwayland",
        "wayland-pipewire-idle-inhibit --idle-inhibitor=wayland",
        "wayland-pipewire-idle-inhibit -i wayland",
        "wayland-pipewire-idle-inhibit -c wayland.toml",
        "wayland-pipewire-idle-inhibit -b",
        "wayland-pipewire-idle-inhibit --d-bus",
        "wayland-pipewire-idle-inhibit -n",
        "wayland-pipewire-idle-inhibit --dry-run",
        "wayland-pipewire-idle-inhibit -i d-bus",
        "wayland-pipewire-idle-inhibit -i dbus",
        "wayland-pipewire-idle-inhibit -i dry-run",
        "systemd-inhibit sleep 5",
        "systemd-inhibit --what idle --mode block -- sleep 5",
        "systemd-inhibit --what=idle:sleep --mode=block-weak sleep 5",
        "systemd-inhibit --what=idle --mode=delay sleep 5",
        "systemd-inhibit --what sleep sleep 5",
        "systemd-inhibit --list",
        "caffeine",
        "xdg-screensaver suspend 1234",
    ];
    let config: String = commands
        .iter()
        .map(|command| format!("exec {command}\n"))
        .collect();
    tree.file(I3, &config).file(SWAY, &config);
    let mut expected: Vec<_> = (15..=17).map(|line| ("logind-lock", I3, line)).collect();
    expected.extend((2..=7).map(|line| ("wayland-only", I3, line)));
    assert_eq!(locations(&findings(&tree, "PWR-017", "i3")), expected);
    assert!(findings(&tree, "PWR-017", "sway").is_empty());
}
