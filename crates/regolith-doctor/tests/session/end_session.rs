use super::{Tree, fedora};
use doctor_core::gvariant::Value;
use doctor_core::testutil::{Rpm, gvdb, variant};
use serde_json::{Value as Json, json};
use std::os::unix::fs::PermissionsExt;

const I3: &str = "/home/user/.config/regolith3/i3/config";
const SWAY: &str = "/home/user/.config/regolith3/sway/config";
const XRESOURCES: &str = "/home/user/.config/regolith3/Xresources";
const X11_SESSION: &str = "/usr/share/gnome-session/sessions/regolith-x11.session";
const FLASHBACK: &str = "/usr/share/glib-2.0/schemas/end-session.gschema.xml";
const OVERRIDE: &str = "/usr/share/glib-2.0/schemas/45-end-session.gschema.override";
const USER_SETTINGS: &str = "/home/user/.config/dconf/user";
const SITE_SETTINGS: &str = "/etc/dconf/db/site";
const DIALOG_KEY: &str = "/org/gnome/gnome-flashback/end-session-dialog";
const POWERD: &str = "/usr/bin/regolith-powerd";
const POWER_UNIT: &str = "/usr/lib/systemd/user/regolith-init-powerd.service";
const POWER_WANTS: &str =
    "/usr/lib/systemd/user/regolith-wayland.target.wants/regolith-init-powerd.service";
const X11_UNIT: &str = "/usr/lib/systemd/user/regolith-x11.service";
const WAYLAND_UNIT: &str = "/usr/lib/systemd/user/regolith-wayland.service";
const POST_SCRIPT: &str = "/home/user/.config/regolith3/logout";
const OLD_SCRIPT: &str = "/home/user/.config/regolith2/logout";
const POST_UNIT: &str = "/usr/lib/systemd/user/regolith-post-logout.service";

fn findings(tree: &Tree, id: &str) -> Vec<Json> {
    let (_, report) = tree.json(&["check", "--id", id]);
    assert!(report.get("failures").is_none(), "{report}");
    report["findings"].as_array().unwrap().clone()
}

fn flashback(tree: &Tree, default: bool) {
    tree.file(
        X11_SESSION,
        "[GNOME Session]\nRequiredComponents=gnome-flashback;\n",
    )
    .file("/usr/share/glib-2.0/schemas/gschemas.compiled", "")
    .file(
        FLASHBACK,
        &format!(
            r#"<schemalist><schema id="org.gnome.gnome-flashback" path="/org/gnome/gnome-flashback/">
<key name="end-session-dialog" type="b"><default>{default}</default></key>
</schema></schemalist>"#
        ),
    );
}

fn package(tree: &Tree, name: &str, version: &str, state: &str) {
    let database = "/var/lib/dpkg/status";
    let previous = tree.read(database).unwrap_or_default();
    tree.file(
        database,
        &format!(
            "{previous}\nPackage: {name}\nStatus: {state}\nArchitecture: amd64\nVersion: {version}\n\n"
        ),
    );
}

fn powerd(tree: &Tree) {
    package(tree, "regolith-powerd", "0.12.7", "install ok installed");
    tree.file(
        POWER_UNIT,
        "[Service]\nExecStart=/usr/bin/regolith-powerd\n",
    )
    .link(POWER_WANTS, POWER_UNIT)
    .program(POWERD)
    .file(POWERD, "# org.gnome.SessionManager.EndSessionDialog\n");
}

#[test]
fn x11_confirmation_reads_the_winning_flashback_layer() {
    let tree = Tree::new("confirmation-layers");
    tree.file(
        I3,
        "bindsym Mod4+Shift+F6 exec gnome-session-quit --logout\nbindsym Mod4+F7 exec gnome-session-quit --force\n",
    );
    flashback(&tree, true);
    assert!(findings(&tree, "EXIT-001").is_empty());

    flashback(&tree, false);
    let report = findings(&tree, "EXIT-001");
    assert_eq!(report.len(), 1, "{report:?}");
    assert_eq!(report[0]["evidence"][1]["path"], FLASHBACK);
    assert_eq!(report[0]["evidence"][1]["layer"], "schema default");

    flashback(&tree, true);
    tree.file(
        OVERRIDE,
        "[org.gnome.gnome-flashback]\nend-session-dialog=false\n",
    );
    let report = findings(&tree, "EXIT-001");
    assert_eq!(report[0]["evidence"][1]["path"], OVERRIDE);
    assert_eq!(report[0]["evidence"][1]["line"], 2);

    let stored = |value| gvdb(&[(DIALOG_KEY, variant(&Value::Bool(value)))], &[]);
    tree.file("/etc/dconf/profile/user", "user-db:user\nsystem-db:site\n")
        .bytes(SITE_SETTINGS, &stored(true));
    assert!(findings(&tree, "EXIT-001").is_empty());
    tree.bytes(USER_SETTINGS, &stored(false));
    let report = findings(&tree, "EXIT-001");
    assert_eq!(report.len(), 1, "{report:?}");
    assert_eq!(report[0]["sessions"], json!(["i3"]));
    assert_eq!(report[0]["severity"], "error");
    assert_eq!(report[0]["evidence"][0]["line"], 1);
    assert_eq!(report[0]["evidence"][1]["path"], USER_SETTINGS);

    tree.file(X11_SESSION, "[GNOME Session]\nRequiredComponents=i3;\n");
    assert!(findings(&tree, "EXIT-001").is_empty());
}

#[test]
fn sway_confirmation_uses_the_enabled_power_daemon_and_its_marker() {
    let tree = Tree::new("powerd-confirmation");
    let controls = "bindsym Mod4+F6 exec gnome-session-quit --reboot --no-prompt\n\
                    bindsym Mod4+F7 exec gnome-session-quit --logout --force\n";
    tree.file(SWAY, controls)
        .file("/etc/systemd/logind.conf", "[Login]\nHandlePowerKey=halt\n");
    package(&tree, "update-notifier", "3.201", "install ok installed");
    package(
        &tree,
        "update-manager",
        "1.202",
        "deinstall ok config-files",
    );
    let report = findings(&tree, "EXIT-001");
    assert_eq!(report.len(), 2, "{report:?}");
    assert_eq!(report[0]["sessions"], json!(["sway"]));
    assert_eq!(report[0]["evidence"][0]["path"], SWAY);
    assert_eq!(report[1]["evidence"][0]["package"], "update-notifier");

    powerd(&tree);
    const SLEEP: &str = "/etc/systemd/sleep.conf";
    tree.file("/usr/share/glib-2.0/schemas/gschemas.compiled", "")
        .file(
            "/usr/share/glib-2.0/schemas/button-action.gschema.xml",
            r#"<schemalist><schema id="org.gnome.settings-daemon.plugins.power" path="/org/gnome/settings-daemon/plugins/power/">
<key name="power-button-action" type="s"><default>'suspend'</default></key>
</schema></schemalist>"#,
        )
        .file(SLEEP, "[Sleep]\nAllowSuspend=no\n");
    let report = findings(&tree, "PWR-008");
    assert_eq!(report.len(), 1, "{report:?}");
    assert_eq!(report[0]["sessions"], json!(["sway"]));
    assert_eq!(report[0]["evidence"][0]["path"], SLEEP);
    assert!(findings(&tree, "EXIT-001").is_empty());
    tree.remove(POWER_WANTS);
    assert_eq!(findings(&tree, "EXIT-001").len(), 2);
    tree.link(POWER_WANTS, POWER_UNIT);
    std::fs::set_permissions(tree.host(POWERD), std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(findings(&tree, "EXIT-001").len(), 2);
    tree.program(POWERD);
    let report = findings(&tree, "EXIT-001");
    assert_eq!(report[0]["evidence"][1]["path"], POWERD);
    assert!(
        report[0]["evidence"][1]["note"]
            .as_str()
            .unwrap()
            .contains("marker")
    );
}

#[test]
fn nag_buttons_only_warn_about_a_second_dialog_when_it_answers() {
    let tree = Tree::new("nag-confirmation");
    tree.file(
        I3,
        "bindsym Mod4+F8 exec i3-nagbar -m 'Restart now?' -B Restart 'gnome-session-quit --reboot'\n",
    )
    .file(
        SWAY,
        "bindsym Mod4+F8 exec swaynag -m 'Shut down?' -b Confirm 'gnome-session-quit --power-off'\n\
         bindsym Mod4+F9 exec swaynag -m 'Restart?' -b Confirm 'gnome-session-quit --force --reboot'\n",
    );
    flashback(&tree, false);
    assert_eq!(findings(&tree, "EXIT-001").len(), 3);
    assert!(findings(&tree, "EXIT-004").is_empty());
    flashback(&tree, true);
    powerd(&tree);
    assert!(findings(&tree, "EXIT-001").is_empty());
    let report = findings(&tree, "EXIT-004");
    assert_eq!(report.len(), 2, "{report:?}");
    for (row, session, path) in [(&report[0], "i3", I3), (&report[1], "sway", SWAY)] {
        assert_eq!(row["sessions"], json!([session]));
        assert_eq!(row["severity"], "info");
        assert_eq!(row["evidence"][0]["path"], path);
        assert_eq!(row["evidence"][0]["line"], 1);
    }
}

#[test]
fn x11_launchers_and_the_rpm_requester_keep_separate_evidence() {
    const ENTRY: &str = "/usr/share/applications/leave-desktop.desktop";
    const UNLISTED: &str = "/usr/share/applications/private-exit.desktop";
    const DB: &str = "/usr/lib/sysimage/rpm/rpmdb.sqlite";
    let tree = Tree::new("rpm-session-requester");
    fedora(&tree, vec![Rpm::regolith("gnome-software")]);
    flashback(&tree, false);
    tree.program("/usr/bin/gnome-session-quit")
        .file(
            ENTRY,
            "[Desktop Entry]\nType=Application\nName=Leave desktop\nOnlyShowIn=GNOME-Flashback;\nExec=/usr/bin/gnome-session-quit --logout\n",
        )
        .file(
            UNLISTED,
            "[Desktop Entry]\nType=Application\nName=Private exit\nNoDisplay=true\nExec=/usr/bin/gnome-session-quit --reboot\n",
        );
    let (_, report) = tree.json(&["check", "--id", "EXIT-001", "--session", "i3"]);
    let found = report["findings"].as_array().unwrap();
    assert_eq!(found.len(), 2, "{report}");
    assert_eq!(found[0]["evidence"][0]["path"], ENTRY);
    assert_eq!(found[0]["evidence"][0]["line"], 5);
    assert_eq!(found[1]["evidence"][0]["package"], "gnome-software");
    assert_eq!(found[1]["evidence"][0]["path"], DB);
}

#[test]
fn sway_prompt_entries_and_mirrored_keys_follow_the_active_config() {
    const ENTRY: &str = "/usr/share/applications/reboot-wayland.desktop";
    const MEDIA: &str = "/usr/share/glib-2.0/schemas/session-shortcuts.gschema.xml";
    const SHIPPED: &str = "/usr/share/regolith/sway/config.d/55_session_keybindings";
    const COPY: &str = "/home/user/.config/regolith3/sway/config.d/55_session_keybindings";
    const REBOOT_PROMPT: &str =
        "set_from_resource $sway.prompt.reboot wm.program.reboot gnome-session-quit --reboot\n";
    let tree = Tree::new("active-session-prompts");
    package(
        &tree,
        "regolith-wm-config",
        "1.31.2",
        "install ok installed",
    );
    tree.file(
        "/var/lib/dpkg/info/regolith-wm-config.list",
        &format!("{SHIPPED}\n"),
    )
    .file(
        "/etc/regolith/sway/config",
        "include $(/usr/bin/regolith-wm-partials sway)\n",
    )
    .file(SHIPPED, REBOOT_PROMPT)
    .file(
        ENTRY,
        r#"[Desktop Entry]
Type=Application
Name=Restart Regolith
OnlyShowIn=Regolith-Wayland;
Exec=swaymsg "exec \\$sway.prompt.reboot"
"#,
    )
    .program("/usr/bin/swaymsg")
    .file("/usr/share/glib-2.0/schemas/gschemas.compiled", "")
    .file(
        MEDIA,
        r#"<schemalist><schema id="org.gnome.settings-daemon.plugins.media-keys" path="/org/gnome/settings-daemon/plugins/media-keys/">
<key name="reboot" type="as"><default>['&lt;Super&gt;F6']</default></key>
</schema></schemalist>"#,
    )
    .with_sway_inputd("0.6.3-2");
    assert!(findings(&tree, "EXIT-002").is_empty());
    let report = findings(&tree, "EXIT-001");
    assert_eq!(report.len(), 2, "{report:?}");
    tree.file(XRESOURCES, "wm.program.reboot: true\n");
    assert!(findings(&tree, "EXIT-001").is_empty());
    assert!(findings(&tree, "EXIT-002").is_empty());

    tree.file(SWAY, "set $Sway.prompt.reboot false\n");
    let report = findings(&tree, "EXIT-002");
    assert_eq!(report.len(), 2, "{report:?}");
    for (row, path) in report.iter().zip([ENTRY, MEDIA]) {
        assert_eq!(row["sessions"], json!(["sway"]));
        assert_eq!(row["evidence"][0]["path"], path);
        assert_eq!(row["evidence"][1]["path"], SWAY);
        assert!(row["message"].as_str().unwrap().contains("CFG-004"));
    }
    assert!(findings(&tree, "EXIT-001").is_empty());

    tree.remove("/usr/bin/regolith-inputd");
    assert_eq!(findings(&tree, "EXIT-002").len(), 1);
    tree.remove(SWAY)
        .file(COPY, "bindsym Mod4+F6 nop restart\n");
    let report = findings(&tree, "EXIT-002");
    assert_eq!(report.len(), 1, "{report:?}");
    assert_eq!(report[0]["evidence"][1]["path"], COPY);
    assert!(report[0]["message"].as_str().unwrap().contains("CFG-002"));

    tree.remove(COPY).link(COPY, "/dev/null");
    let report = findings(&tree, "EXIT-002");
    assert_eq!(report.len(), 1, "{report:?}");
    assert_eq!(report[0]["evidence"][1]["path"], COPY);
    assert!(
        report[0]["message"]
            .as_str()
            .unwrap()
            .contains("CFG-002: the user switched off")
    );

    tree.remove(COPY)
        .file("/etc/regolith/sway/config", "focus_follows_mouse no\n")
        .file(SWAY, "nop\n");
    let report = findings(&tree, "EXIT-002");
    assert_eq!(report.len(), 1, "{report:?}");
    assert_eq!(report[0]["evidence"].as_array().unwrap().len(), 1);
    assert!(
        report[0]["message"]
            .as_str()
            .unwrap()
            .contains("no definition is in force")
    );
}

#[test]
fn confirmation_evidence_follows_the_effective_binding_and_resource() {
    let tree = Tree::new("effective-confirmation-source");
    tree.file(
        SWAY,
        "set_from_resource $leave wm.program.leave true\n\
         bindsym Mod4+F2 exec gnome-session-quit --power-off\n\
         bindsym Mod4+F2 exec $leave, exec $leave\n",
    )
    .file(
        XRESOURCES,
        "wm.program.leave: gnome-session-quit --logout\n",
    );
    let report = findings(&tree, "EXIT-001");
    assert_eq!(report.len(), 1, "{report:?}");
    assert_eq!(report[0]["evidence"][0]["path"], SWAY);
    assert_eq!(report[0]["evidence"][0]["line"], 3);
    assert_eq!(report[0]["evidence"][1]["path"], XRESOURCES);
    assert_eq!(report[0]["evidence"][1]["line"], 1);
    assert_eq!(report[0]["evidence"].as_array().unwrap().len(), 3);
    assert!(report[0]["message"].as_str().unwrap().contains("appears"));
}

#[test]
fn the_user_exit_binding_tracks_the_session_shutdown_marker() {
    const MARKER: &str = "OnSuccess=gnome-session-shutdown.target";
    const DROPIN: &str = "/home/user/.config/systemd/user/regolith-x11.service.d/50-exit.conf";
    let tree = Tree::new("window-manager-shutdown");
    tree.file(I3, "bindsym Mod4+F10 [class=\"Editor\"] focus, exit\n")
        .file(SWAY, "bindsym Mod4+F10 exec swaymsg -- exit\n")
        .file(
            "/etc/regolith/i3/config",
            "include /usr/share/regolith/i3/config.d/*\n",
        )
        .file(
            "/usr/share/regolith/i3/config.d/74_local",
            "bindsym Mod4+F12 exit\n",
        );
    let report = findings(&tree, "EXIT-003");
    assert_eq!(report.len(), 1, "{report:?}");
    assert_eq!(report[0]["sessions"], json!(["i3"]));
    assert_eq!(report[0]["evidence"][0]["path"], I3);
    assert_eq!(report[0]["evidence"][1]["path"], X11_UNIT);
    assert!(
        report[0]["message"]
            .as_str()
            .unwrap()
            .contains("restarts i3")
    );

    tree.file(DROPIN, &format!("[Unit]\n{MARKER}\n"))
        .file(WAYLAND_UNIT, &format!("[Unit]\n{MARKER}\n"));
    let report = findings(&tree, "EXIT-003");
    assert_eq!(report.len(), 2, "{report:?}");
    for (row, origin) in report.iter().zip([DROPIN, WAYLAND_UNIT]) {
        assert_eq!(row["severity"], "warning");
        assert_eq!(row["evidence"][1]["path"], origin);
        assert_eq!(row["evidence"][1]["line"], 2);
        assert_eq!(row["fixes"][0]["class"], "report-only");
    }
    let (_, plan) = tree.json(&["fix", "--dry-run", "--id", "EXIT-003"]);
    assert_eq!(plan["changes"], json!([]), "{plan}");

    for (name, version, release) in [
        (
            "builtin-exit-jammy",
            "1.1.15-1regolith-jammy",
            "ID=ubuntu\nVERSION_CODENAME=jammy\n",
        ),
        (
            "builtin-exit-bookworm",
            "1.1.14-1regolith-bookworm",
            "ID=debian\nVERSION_CODENAME=bookworm\n",
        ),
    ] {
        let old = Tree::builtin(name, version);
        old.file("/etc/os-release", release)
            .file(I3, "bindsym Mod4+Shift+F10 exit\n")
            .file(SWAY, "bindsym Mod4+Shift+F10 exit\n")
            .file(WAYLAND_UNIT, &format!("[Unit]\n{MARKER}\n"));
        let report = findings(&old, "EXIT-003");
        assert_eq!(report.len(), 1, "{report:?}");
        assert_eq!(report[0]["sessions"], json!(["i3"]));
    }
}

#[test]
fn direct_power_actions_are_reported_without_flagging_sleep_or_stock_resources() {
    let tree = Tree::new("direct-power-controls");
    tree.file(
        I3,
        "set $force-off /usr/bin/shutdown now\n\
         bindsym Mod4+F5 exec --no-startup-id systemctl reboot\n\
         bindsym Mod4+F6 exec systemctl hibernate\n\
         exec_always loginctl suspend\n\
         set_from_resource $power-down wm.program.power-down true\n",
    )
    .file(
        SWAY,
        "bindsym Mod4+F5 exec env LANG=C /usr/bin/systemctl poweroff\n\
         bindsym Mod4+F6 exec systemctl suspend-then-hibernate\n\
         exec_always /usr/bin/loginctl kill-session 8\n",
    )
    .file(
        XRESOURCES,
        "wm.program.power-down: /usr/bin/poweroff\n\
         wm.program.logout: gnome-session-quit --force && swaymsg exit\n",
    )
    .file(
        "/etc/xdg/regolith3/Xresources",
        "wm.program.sleep: /usr/bin/systemctl suspend\n",
    );
    let report = findings(&tree, "EXIT-004");
    assert_eq!(report.len(), 7, "{report:?}");
    for (session, path, line, severity) in [
        ("i3", I3, 1, "info"),
        ("i3", I3, 2, "info"),
        ("i3", XRESOURCES, 1, "info"),
        ("i3", XRESOURCES, 2, "warning"),
        ("sway", SWAY, 1, "info"),
        ("sway", SWAY, 3, "info"),
        ("sway", XRESOURCES, 1, "info"),
    ] {
        assert!(
            report.iter().any(|row| {
                row["sessions"] == json!([session])
                    && row["evidence"][0]["path"] == path
                    && row["evidence"][0]["line"] == line
                    && row["severity"] == severity
            }),
            "{session} {path}:{line} {report:?}"
        );
    }
    assert!(findings(&tree, "EXIT-003").is_empty());
}

#[test]
fn logout_runner_checks_the_service_and_session_dependencies() {
    const TARGET: &str = "/usr/lib/systemd/user/regolith-x11.target";
    const DROPIN: &str = "/etc/systemd/user/regolith-x11.target.d/80-logout.conf";
    const LINK: &str =
        "/usr/lib/systemd/user/regolith-wayland.target.wants/regolith-post-logout.service";
    const MASK: &str = "/etc/systemd/user/regolith-post-logout.service";
    let tree = Tree::new("logout-runner");
    assert!(findings(&tree, "EXIT-005").is_empty());
    tree.file(OLD_SCRIPT, "#!/bin/bash\nprintf done\n");
    let report = findings(&tree, "EXIT-005");
    assert_eq!(report.len(), 2, "{report:?}");
    assert!(
        report
            .iter()
            .all(|row| row["evidence"][0]["path"] == OLD_SCRIPT && row["severity"] == "info")
    );

    // The runner reads this as bash input even without an executable bit.
    tree.file(POST_SCRIPT, "#!/bin/bash\nprintf done\n").file(
        X11_UNIT,
        "[Service]\nExecStart=regolith-session-x11\nExecStopPost=/bin/bash -c true\n",
    );
    let report = findings(&tree, "EXIT-005");
    assert_eq!(report.len(), 2, "{report:?}");
    assert!(
        report
            .iter()
            .all(|row| row["evidence"][1]["path"] == POST_UNIT)
    );
    tree.file(
        POST_UNIT,
        "[Service]\nExecStart=/usr/bin/regolith-post-logout\n",
    )
    .file(TARGET, "[Unit]\nWants=regolith-post-logout.service\n")
    .link(LINK, POST_UNIT);
    assert!(findings(&tree, "EXIT-005").is_empty());
    tree.file(DROPIN, "[Unit]\nWants=\nWants=another.service\n");
    let report = findings(&tree, "EXIT-005");
    assert_eq!(report.len(), 1, "{report:?}");
    assert_eq!(report[0]["sessions"], json!(["i3"]));
    assert!(
        report[0]["message"]
            .as_str()
            .unwrap()
            .contains("not wanted")
    );
    tree.file(
        DROPIN,
        "[Unit]\nWants=\nWants=another.service \\\n# Other session cleanup\n regolith-post-logout.service\n",
    )
    .link(MASK, "/dev/null");
    let report = findings(&tree, "EXIT-005");
    assert_eq!(report.len(), 2, "{report:?}");
    assert!(report.iter().all(|row| row["evidence"][1]["path"] == MASK));
    tree.remove(MASK).file(
        POST_SCRIPT,
        "#!/usr/bin/env -S ruby -w\nswaymsg exit\nxset q\nsleep 4.5s\nsleep 1s 4s\nrclone check remote: local\n# xclip\ngit fetch mirror\ngit status --short\n",
    );
    let report = findings(&tree, "EXIT-005");
    let mut lines: Vec<_> = report
        .iter()
        .map(|row| {
            assert_eq!(row["evidence"][0]["path"], POST_SCRIPT);
            (
                row["sessions"][0].as_str().unwrap(),
                row["evidence"][0]["line"].as_u64().unwrap(),
                row["severity"].as_str().unwrap(),
            )
        })
        .collect();
    lines.sort_unstable();
    assert_eq!(
        lines,
        [
            ("i3", 1, "warning"),
            ("i3", 2, "warning"),
            ("i3", 5, "info"),
            ("i3", 6, "info"),
            ("i3", 8, "info"),
            ("sway", 1, "warning"),
            ("sway", 2, "warning"),
            ("sway", 3, "warning"),
            ("sway", 5, "info"),
            ("sway", 6, "info"),
            ("sway", 8, "info"),
        ]
    );
}

#[test]
fn quiet_session_trees_and_system_commands_without_a_home() {
    for (name, release, version) in [
        (
            "quiet-noble",
            "ID=ubuntu\nVERSION_CODENAME=noble\n",
            "1.3.31",
        ),
        (
            "quiet-trixie",
            "ID=debian\nVERSION_CODENAME=trixie\n",
            "1.3.5",
        ),
        ("quiet-feedora", "ID=fedora\nVERSION_ID=44\n", "1.3.33"),
    ] {
        let tree = Tree::new(name);
        if name == "quiet-feedora" {
            fedora(&tree, Vec::new());
        } else {
            package(&tree, "regolith-wm-config", version, "install ok installed");
        }
        tree.file("/etc/os-release", release);
        let (code, report) = tree.json(&["check", "--area", "exit"]);
        assert_eq!(code, 0, "{report}");
        assert_eq!(report["findings"], json!([]));
    }

    let tree = Tree::new("logout-without-home");
    std::fs::remove_dir(tree.host(super::HOME)).unwrap();
    tree.remove("/etc/passwd").file(
        "/etc/regolith/sway/config",
        "bindsym Mod4+F11 exec gnome-session-quit --power-off\n",
    );
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_regolith-doctor"))
        .args(["--json", "check", "--area", "exit", "--root"])
        .arg(&tree.0)
        .env_clear()
        .envs(std::env::var_os("LLVM_PROFILE_FILE").map(|v| ("LLVM_PROFILE_FILE", v)))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let report: Json = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["findings"].as_array().unwrap().len(), 1, "{report}");
    assert_eq!(report["findings"][0]["id"], "EXIT-001");
    assert_eq!(report["findings"][0]["sessions"], json!(["sway"]));
    assert_eq!(
        report["findings"][0]["evidence"][0]["path"],
        "/etc/regolith/sway/config"
    );
}
