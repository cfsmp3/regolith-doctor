use std::path::PathBuf;

use doctor_core::fix::{Command, Repair};
use doctor_core::testutil::{Rpm, rpm_database};
use doctor_core::{Check, Context, Severity};

use super::super::testing::{dpkg, installed};
use super::*;
use crate::apt::testing::Tree;

const V: &str = "4.13.1-1regolith-resolute";
const HOME: &str = "/var/lib/u";

const ROOT_INCLUDES: &str = "include /usr/share/regolith/common/config.d/*\ninclude /usr/share/regolith/{wm}/config.d/*\ninclude $HOME/.config/regolith3/common-wm/config.d/*\ninclude $HOME/.config/regolith3/{wm}/config.d/*\n";

/// A tree with both sessions, whose shipped partials provide every
/// feature, and the packages that recommend their providers.
fn tree() -> Tree {
    let tree = Tree::new();
    for wm in ["i3", "sway"] {
        tree.file(
            &format!("/etc/regolith/{wm}/config"),
            format!("set $mod Mod4\n{}", ROOT_INCLUDES.replace("{wm}", wm)),
        );
    }
    tree.file(
        "/usr/share/regolith/common/config.d/15_base_launchers",
        "bindsym $mod+Return exec --no-startup-id systemd-run --user --scope /usr/bin/x-terminal-emulator\n",
    )
    .file(
        "/usr/share/regolith/common/config.d/82_rofication-ilia",
        "bindsym $mod+n exec --no-startup-id ilia -p notifications\n",
    )
    .file(
        "/usr/share/regolith/i3/config.d/70_bar",
        "bar {\n  status_command i3xrocks -u ~/.config/regolith3/i3xrocks/conf.d -d /usr/share/i3xrocks/conf.d\n}\n",
    )
    .file(
        "/usr/share/regolith/sway/config.d/70_bar_i3status-rs",
        "bar {\n  status_command i3status-rs /etc/regolith/i3status-rust/config.toml\n}\n",
    )
    .file(
        "/usr/share/i3xrocks/conf.d/90_time",
        "[time]\ncommand=date\n",
    )
    .file(COMPOSITOR_INIT, "#!/bin/sh\n")
    .file(
        "/usr/share/regolith/i3/config.d/80_compositor",
        "exec_always --no-startup-id regolith-compositor-stop-replaced; /usr/share/regolith-compositor/init\n",
    );
    for wm in ["i3", "sway"] {
        tree.file(
            &format!("/usr/share/regolith/{wm}/config.d/20_ilia"),
            "bindsym $mod+space exec --no-startup-id ilia -p apps -t /x.css\n",
        )
        .file(
            &format!("/usr/share/regolith/{wm}/config.d/60_config_keybindings"),
            "bindsym $mod+c exec --no-startup-id regolith-control-center\n",
        );
    }
    tree.file(&format!("{HOME}/.config/.keep"), "");
    tree.file("/var/lib/dpkg/status", status(&[]));
    tree
}

/// The status file of [`tree`] without the packages named in `without`.
fn status(without: &[&str]) -> String {
    let packages = [
        installed(
            "regolith-session-flashback",
            V,
            &[
                "Recommends: regolith-i3-i3xrocks, i3xrocks-time, regolith-compositor-picom-glx, regolith-i3-control-center-regolith | regolith-i3-control-center",
            ],
        ),
        installed("regolith-session-sway", V, &[]),
        installed(
            "regolith-i3-root-config",
            V,
            &["Recommends: regolith-i3-i3xrocks, regolith-i3-ilia, regolith-i3-compositor"],
        ),
        installed(
            "regolith-sway-root-config",
            V,
            &[
                "Recommends: regolith-sway-i3status-rs, regolith-sway-ilia, regolith-sway-control-center-default | regolith-sway-control-center",
            ],
        ),
        installed(
            "regolith-wm-config",
            V,
            &["Recommends: regolith-wm-base-launchers"],
        ),
        installed("regolith-wm-base-launchers", V, &[]),
        installed("regolith-i3-i3xrocks", V, &[]),
        installed("regolith-sway-i3status-rs", V, &[]),
        installed("regolith-i3-ilia", V, &[]),
        installed("regolith-sway-ilia", V, &[]),
        installed("regolith-i3-compositor", V, &[]),
        installed(
            "regolith-compositor-picom-glx",
            V,
            &["Provides: regolith-compositor"],
        ),
        installed("regolith-i3-control-center-regolith", V, &[]),
        installed(
            "regolith-sway-control-center-regolith",
            V,
            &["Provides: regolith-sway-control-center"],
        ),
        installed("regolith-control-center", V, &[]),
        installed("i3xrocks-time", V, &[]),
    ];
    let mut text = dpkg();
    for package in packages {
        let name = package
            .lines()
            .next()
            .unwrap()
            .trim_start_matches("Package: ");
        if !without.contains(&name) {
            text.push_str(&package);
        }
    }
    text
}

fn context(tree: &Tree) -> Context {
    let mut cx = tree.context();
    cx.home = Some(PathBuf::from(HOME));
    cx
}

/// `(sessions, severity, notes, packages)` of each finding: the evidence
/// notes and packages in order.
type Row = (String, Severity, Vec<Option<String>>, Vec<Option<String>>);

fn rows(tree: &Tree) -> Vec<Row> {
    MissingProvider
        .run(&context(tree))
        .unwrap()
        .iter()
        .map(|f| {
            let sessions: Vec<String> = f.sessions.iter().map(ToString::to_string).collect();
            (
                sessions.join(","),
                f.severity,
                f.evidence.iter().map(|e| e.note.clone()).collect(),
                f.evidence.iter().map(|e| e.package.clone()).collect(),
            )
        })
        .collect()
}

fn s(text: &str) -> Option<String> {
    Some(text.to_owned())
}

#[test]
fn every_feature_provided_is_quiet() {
    assert_eq!(rows(&tree()), []);
}

#[test]
fn a_removed_bar_package_with_its_recommenders() {
    let tree = tree();
    tree.file("/var/lib/dpkg/status", status(&["regolith-i3-i3xrocks"]));
    std::fs::remove_file(tree.host("/usr/share/regolith/i3/config.d/70_bar")).unwrap();
    assert_eq!(
        rows(&tree),
        [(
            "i3".to_owned(),
            Severity::Warning,
            vec![s("bar"), s("recommends"), s("recommends")],
            vec![
                s("regolith-i3-i3xrocks"),
                s("regolith-i3-root-config"),
                s("regolith-session-flashback")
            ],
        )]
    );
    let found = MissingProvider.fixes(&context(&tree)).unwrap();
    assert_eq!(
        found[0].repair,
        Repair::Command(Command {
            command: "sudo apt install regolith-i3-i3xrocks".into(),
            undo: Some("sudo apt remove regolith-i3-i3xrocks".into()),
        })
    );
    let first = &found[0].finding.evidence[0];
    assert_eq!((first.path.as_deref(), first.line), (None, None));
    let line = &found[0].finding.evidence[1];
    assert_eq!(line.path.as_deref(), Some("/var/lib/dpkg/status"));
    assert!(found[0].finding.message.contains("i3 session"), "{found:?}");
    assert!(
        found[0].finding.message.contains("regolith-i3-i3xrocks"),
        "{found:?}"
    );
}

#[test]
fn a_bar_from_an_exec_line_or_an_autostart_entry() {
    let tree = tree();
    std::fs::remove_file(tree.host("/usr/share/regolith/sway/config.d/70_bar_i3status-rs"))
        .unwrap();
    tree.file(
        &format!("{HOME}/.config/regolith3/sway/config.d/70_mine"),
        "exec_always pkill waybar; waybar -c ~/.config/waybar/config\n",
    );
    assert_eq!(rows(&tree), []);
    std::fs::remove_file(tree.host(&format!("{HOME}/.config/regolith3/sway/config.d/70_mine")))
        .unwrap();
    assert_eq!(rows(&tree).len(), 1);

    tree.file(
        "/etc/xdg/autostart/panel.desktop",
        "[Desktop Entry]\nType=Application\nName=Panel\nExec=/usr/bin/waybar\nOnlyShowIn=sway;\n",
    );
    assert_eq!(rows(&tree), []);
}

#[test]
fn the_notification_key_is_no_launcher_and_page_options_decide() {
    let tree = tree();
    for wm in ["i3", "sway"] {
        std::fs::remove_file(tree.host(&format!("/usr/share/regolith/{wm}/config.d/20_ilia")))
            .unwrap();
    }
    tree.file(
        "/var/lib/dpkg/status",
        status(&["regolith-i3-ilia", "regolith-sway-ilia"]),
    );
    let found = rows(&tree);
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(found.iter().all(|r| r.2[0] == s("launcher")), "{found:?}");

    let bind = |line: &str| {
        tree.file(
            &format!("{HOME}/.config/regolith3/common-wm/config.d/20_mine"),
            line,
        );
        rows(&tree).len()
    };
    assert_eq!(bind("bindsym $mod+space exec rofi -show window\n"), 2);
    assert_eq!(
        bind("bindsym $mod+space exec rofi -show window -show drun\n"),
        0
    );
    assert_eq!(bind("bindsym $mod+space exec ilia\n"), 0);
    assert_eq!(bind("bindsym $mod+space exec ilia --page=apps\n"), 0);
    assert_eq!(bind("bindsym $mod+space exec ilia -pterminal\n"), 2);
    assert_eq!(bind("bindsym $mod+space exec \"wofi --show drun\"\n"), 0);
    assert_eq!(
        bind("mode \"menu\" {\n  bindsym f exec fuzzel\n}\nbindsym $mod+m mode menu\n"),
        2
    );
    assert_eq!(
        bind("bindsym $mod+space [class=\"x\"] focus; exec fuzzel\n"),
        0
    );
}

#[test]
fn the_binding_in_force_differs_between_i3_and_sway() {
    let tree = tree();
    tree.file(
        &format!("{HOME}/.config/regolith3/common-wm/config.d/16_mine"),
        "bindsym $mod+Return exec --no-startup-id notify-send hello\n",
    );
    let found = rows(&tree);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(
        (found[0].0.as_str(), found[0].2[0].clone()),
        ("sway", s("terminal"))
    );
    assert_eq!(found[0].3[1], s("regolith-wm-config"));
}

#[test]
fn a_key_switched_off_with_none_provides_nothing() {
    let tree = tree();
    tree.file(
        &format!("{HOME}/.config/regolith3/Xresources"),
        "wm.binding.launcher.app: none\n",
    );
    for wm in ["i3", "sway"] {
        tree.file(
            &format!("/usr/share/regolith/{wm}/config.d/20_ilia"),
            "set_from_resource $wm.binding.launcher.app wm.binding.launcher.app space\nbindsym $mod+$wm.binding.launcher.app exec --no-startup-id ilia -p apps\n",
        );
    }
    let found = rows(&tree);
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(found.iter().all(|r| r.2[0] == s("launcher")), "{found:?}");
}

#[test]
fn the_users_own_terminal_resource_counts() {
    let tree = tree();
    tree.file(
        "/var/lib/dpkg/status",
        status(&["regolith-wm-base-launchers"]),
    );
    std::fs::remove_file(tree.host("/usr/share/regolith/common/config.d/15_base_launchers"))
        .unwrap();
    assert_eq!(rows(&tree).len(), 2);
    tree.file(
        &format!("{HOME}/.config/regolith3/common-wm/config.d/15_mine"),
        "bindsym $mod+Return exec myterm\n",
    );
    assert_eq!(rows(&tree).len(), 2);
    tree.file(
        "/usr/share/regolith-look/default/root",
        "wm.program.terminal: myterm\n",
    );
    assert_eq!(rows(&tree).len(), 2);
    tree.file(
        &format!("{HOME}/.config/regolith3/Xresources"),
        "wm.program.terminal: myterm\n",
    );
    assert_eq!(rows(&tree), []);
}

#[test]
fn settings_keys_and_their_provider() {
    let tree = tree();
    for wm in ["i3", "sway"] {
        std::fs::remove_file(tree.host(&format!(
            "/usr/share/regolith/{wm}/config.d/60_config_keybindings"
        )))
        .unwrap();
    }
    let removed = [
        "regolith-i3-control-center-regolith",
        "regolith-sway-control-center-regolith",
    ];
    tree.file("/var/lib/dpkg/status", status(&removed));
    let found = rows(&tree);
    assert_eq!(
        found,
        [
            (
                "i3".to_owned(),
                Severity::Warning,
                vec![s("settings"), s("recommends")],
                vec![
                    s("regolith-i3-control-center-regolith"),
                    s("regolith-session-flashback")
                ],
            ),
            (
                "sway".to_owned(),
                Severity::Warning,
                vec![s("settings")],
                vec![s("regolith-sway-control-center-regolith")],
            ),
        ]
    );
    // GNOME's settings application only: the GNOME keybindings package.
    let mut text = status(&[removed[0], removed[1], "regolith-control-center"]);
    text.push_str(&installed("gnome-control-center", "1:50.0-1", &[]));
    tree.file("/var/lib/dpkg/status", text);
    let found = rows(&tree);
    assert_eq!(found[0].3[0], s("regolith-i3-control-center-gnome"));
    assert_eq!(found[1].3[0], s("regolith-sway-control-center-gnome"));
    // Neither application: the keys are not looked for.
    tree.file(
        "/var/lib/dpkg/status",
        status(&[removed[0], removed[1], "regolith-control-center"]),
    );
    assert_eq!(rows(&tree), []);
}

#[test]
fn the_compositor_and_its_start_script() {
    let tree = tree();
    std::fs::remove_file(tree.host(COMPOSITOR_INIT)).unwrap();
    tree.file(
        "/var/lib/dpkg/status",
        status(&["regolith-compositor-picom-glx"]),
    );
    let found = rows(&tree);
    assert_eq!(
        found,
        [(
            "i3".to_owned(),
            Severity::Warning,
            vec![s("compositor"), s("recommends")],
            vec![
                s("regolith-compositor-picom-glx"),
                s("regolith-session-flashback")
            ],
        )]
    );
    let mut text = status(&["regolith-compositor-picom-glx"]);
    text.push_str(&installed(
        "regolith-compositor-none",
        "1.0.5-1-1regolith-resolute",
        &[],
    ));
    tree.file("/var/lib/dpkg/status", text);
    assert_eq!(rows(&tree), []);
    tree.file(
        "/var/lib/dpkg/status",
        status(&["regolith-compositor-picom-glx"]),
    );
    tree.file(
        &format!("{HOME}/.config/regolith3/i3/config.d/99_picom"),
        "exec_always picom -b\n",
    );
    assert_eq!(rows(&tree), []);
}

#[test]
fn the_clock_needs_the_shipped_folder() {
    let tree = tree();
    std::fs::remove_file(tree.host("/usr/share/i3xrocks/conf.d/90_time")).unwrap();
    tree.file("/usr/share/i3xrocks/conf.d/10_cpu", "[cpu]\ncommand=x\n");
    tree.file("/var/lib/dpkg/status", status(&["i3xrocks-time"]));
    let found = rows(&tree);
    assert_eq!(
        found,
        [(
            "i3".to_owned(),
            Severity::Info,
            vec![s("clock"), s("recommends")],
            vec![s("i3xrocks-time"), s("regolith-session-flashback")],
        )]
    );
    tree.file(
        &format!("{HOME}/.config/regolith3/i3xrocks/conf.d/10_cpu"),
        "[cpu]\ncommand=x\n",
    );
    assert_eq!(rows(&tree), []);
    tree.file(
        &format!("{HOME}/.config/regolith3/i3xrocks/conf.d/20_bad"),
        "not a line\n",
    );
    assert_eq!(rows(&tree).len(), 1);
}

#[test]
fn a_different_status_program_needs_no_i3xrocks_clock() {
    let tree = tree();
    std::fs::remove_file(tree.host("/usr/share/i3xrocks/conf.d/90_time")).unwrap();
    tree.file(
        &format!("{HOME}/.config/regolith3/Xresources"),
        "wm.bar.status_command: my-status\n",
    );
    assert_eq!(rows(&tree), []);
}

#[test]
fn unreadable_session_inputs_are_reported() {
    let tree = tree();
    std::fs::remove_file(tree.host("/usr/share/regolith/sway/config.d/70_bar_i3status-rs"))
        .unwrap();
    tree.link(
        "/usr/share/wayland-sessions/regolith-wayland.desktop",
        "regolith-wayland.desktop",
    );
    assert!(MissingProvider.run(&context(&tree)).is_err());
}

#[test]
fn an_unreadable_compositor_provider_is_reported() {
    let tree = tree();
    std::fs::remove_file(tree.host(COMPOSITOR_INIT)).unwrap();
    tree.link(COMPOSITOR_INIT, "init");
    assert!(MissingProvider.run(&context(&tree)).is_err());
}

#[test]
fn a_replacing_partial_that_supplies_no_bar_is_named() {
    let tree = tree();
    let replacement = format!("{HOME}/.config/regolith3/sway/config.d/70_bar_i3status-rs");
    tree.file(
        "/etc/regolith/sway/config",
        "set $mod Mod4\ninclude $(/usr/bin/regolith-wm-partials sway)\n",
    )
    .file(&replacement, "set $alternative value\n");
    let findings = MissingProvider.run(&context(&tree)).unwrap();
    assert_eq!(findings.len(), 1, "{findings:?}");
    let evidence = &findings[0].evidence[1];
    assert_eq!(evidence.path.as_deref(), Some(replacement.as_str()));
    assert_eq!(evidence.note.as_deref(), Some("replaced"));
}

#[test]
fn a_switched_off_partial_is_named_in_the_replacement_model() {
    let tree = tree();
    tree.file(
        "/etc/regolith/sway/config",
        "set $mod Mod4\ninclude $(/usr/bin/regolith-wm-partials sway)\n",
    )
    .file(
        &format!("{HOME}/.config/regolith3/sway/config.d/70_bar_i3status-rs"),
        "",
    );
    let found = MissingProvider.fixes(&context(&tree)).unwrap();
    assert_eq!(found.len(), 1, "{found:?}");
    let evidence = &found[0].finding.evidence;
    assert_eq!(evidence[0].package, s("regolith-sway-i3status-rs"));
    assert_eq!(
        (
            evidence[1].path.as_deref(),
            evidence[1].line,
            evidence[1].note.as_deref()
        ),
        (
            Some(format!("{HOME}/.config/regolith3/sway/config.d/70_bar_i3status-rs").as_str()),
            None,
            Some("switched-off")
        )
    );
    assert_eq!(evidence[2].package, s("regolith-sway-root-config"));
    assert_eq!(found[0].repair, Repair::None);

    // A replacement that provides the feature itself draws nothing.
    tree.file(
        &format!("{HOME}/.config/regolith3/sway/config.d/70_bar_i3status-rs"),
        "bar {\n  status_command i3status-rs ~/my.toml\n}\n",
    );
    assert_eq!(rows(&tree), []);
}

#[test]
fn nothing_without_a_judged_session() {
    let tree = tree();
    tree.file(
        "/var/lib/dpkg/status",
        status(&["regolith-session-flashback", "regolith-session-sway"]),
    );
    std::fs::remove_file(tree.host("/usr/share/regolith/i3/config.d/70_bar")).unwrap();
    assert_eq!(rows(&tree), []);
}

#[test]
fn a_session_that_reads_no_shipped_partial_is_not_judged() {
    let tree = tree();
    tree.file("/etc/regolith/i3/config", "");
    tree.file(
        "/etc/regolith/sway/config",
        "set $mod Mod4\ninclude $HOME/.config/regolith3/sway/config.d/*\n",
    )
    .file(
        &format!("{HOME}/.config/regolith3/sway/config.d/10_mine"),
        "bindsym $mod+x nop\n",
    );
    assert_eq!(rows(&tree), []);
    // One shipped partial is enough to judge the session.
    tree.file(
        "/etc/regolith/sway/config",
        "set $mod Mod4\ninclude /usr/share/regolith/sway/config.d/20_ilia\n",
    );
    let found = rows(&tree);
    assert_eq!(
        found
            .iter()
            .map(|r| (r.0.as_str(), r.2[0].clone()))
            .collect::<Vec<_>>(),
        [
            ("sway", s("bar")),
            ("sway", s("terminal")),
            ("sway", s("settings"))
        ]
    );
}

#[test]
fn commands_are_cut_and_unquoted() {
    assert_eq!(
        split_commands("exec a \"b;c\", exec d; nop"),
        ["exec a \"b;c\"", " exec d", " nop"]
    );
    assert_eq!(drop_criteria("[class=\"a]b\"] exec x"), Some("exec x"));
    assert_eq!(drop_criteria("[class=x exec y"), None);
    assert_eq!(unquote_whole("\"foot -e top\""), "foot -e top");
    assert_eq!(unquote_whole("\"a\" \"b\""), "\"a\" \"b\"");
    assert_eq!(unquote_whole(r#""a\"b""#), r#"a\"b"#);
    assert_eq!(split_commands(r"exec a\;b; nop"), [r"exec a\;b", " nop"]);
    assert_eq!(
        binding_runs(
            "exec --no-startup-id env A=1 systemd-run --user --scope /usr/bin/foot -e top"
        ),
        [Run {
            program: "foot".into(),
            args: vec!["-e".into(), "top".into()],
        }]
    );
    assert_eq!(binding_runs("exec $wm.program.terminal"), []);
    assert_eq!(binding_runs("[class=x exec foot"), []);
    assert_eq!(binding_runs("exec"), []);
    assert_eq!(binding_runs("workspace 1"), []);
    assert_eq!(
        exec_words("--no-startup-id a; /b/c && d|e"),
        ["--no-startup-id", "a", "/b/c", "d", "e"]
    );
}

#[test]
fn the_last_page_option_decides() {
    let args = |text: &str| -> Vec<String> { text.split(' ').map(str::to_owned).collect() };
    let ilia = |text: &str| {
        is_launcher(&Run {
            program: "ilia".into(),
            args: args(text),
        })
    };
    assert!(ilia("-t x.css"));
    assert!(ilia("-p notifications --page apps"));
    assert!(!ilia("--page=apps -p windows"));
    assert!(!ilia("-pwindows"));
    assert!(ilia("-papps"));
    let wofi = |text: &str| {
        is_launcher(&Run {
            program: "wofi".into(),
            args: args(text),
        })
    };
    assert!(wofi("-S run"));
    assert!(wofi("--show=drun"));
    assert!(!wofi("--show dmenu"));
}

// rpm systems (Fedora): packages and recommenders from rpm's database.

const DB: &str = "/usr/lib/sysimage/rpm/rpmdb.sqlite";

/// A package of the Regolith COPR that recommends `recommends`.
fn copr(name: &str, recommends: &[&str]) -> Rpm {
    Rpm {
        recommends: recommends.iter().map(|r| (*r).to_owned()).collect(),
        ..Rpm::regolith(name)
    }
}

/// The rpm packages of [`tree`] as Fedora ships them (only the first
/// alternative of a weak dependency is kept), without the packages named
/// in `without`, then `extra`.
fn rpms(without: &[&str], extra: Vec<Rpm>) -> Vec<Rpm> {
    let provides = |name: &str, provided: &str| Rpm {
        provides: vec![provided.to_owned()],
        ..Rpm::regolith(name)
    };
    let mut all = vec![
        copr(
            "regolith-session-flashback",
            &[
                "regolith-i3-i3xrocks",
                "i3xrocks-time",
                "regolith-compositor-picom-glx",
                "regolith-i3-control-center-regolith",
            ],
        ),
        copr("regolith-session-sway", &[]),
        copr(
            "regolith-i3-root-config",
            &[
                "regolith-i3-i3xrocks",
                "regolith-i3-ilia",
                "regolith-i3-compositor",
                "regolith-i3-control-center-default",
            ],
        ),
        copr(
            "regolith-sway-root-config",
            &[
                "regolith-sway-i3status-rs",
                "regolith-sway-ilia",
                "regolith-sway-control-center-default",
            ],
        ),
        copr("regolith-wm-config", &["regolith-wm-base-launchers"]),
        copr("regolith-wm-base-launchers", &[]),
        copr("regolith-i3-i3xrocks", &[]),
        copr("regolith-sway-i3status-rs", &[]),
        copr("regolith-i3-ilia", &[]),
        copr("regolith-sway-ilia", &[]),
        copr("regolith-i3-compositor", &[]),
        provides("regolith-compositor-picom-glx", "regolith-compositor"),
        provides(
            "regolith-i3-control-center-regolith",
            "regolith-i3-control-center-default",
        ),
        provides(
            "regolith-sway-control-center-regolith",
            "regolith-sway-control-center-default",
        ),
        copr("regolith-control-center", &[]),
        copr("i3xrocks-time", &[]),
    ];
    all.retain(|p| !without.contains(&p.name.as_str()));
    all.extend(extra);
    all
}

/// [`tree`] as a Fedora root: rpm's database at `database` instead of
/// dpkg's status file.
fn rpm_tree_at(database: &str, without: &[&str], extra: Vec<Rpm>) -> Tree {
    let tree = tree();
    std::fs::remove_file(tree.host("/var/lib/dpkg/status")).unwrap();
    tree.file("/etc/os-release", "ID=fedora\nVERSION_ID=44\n")
        .file(database, rpm_database(&rpms(without, extra)));
    tree
}

fn rpm_tree(without: &[&str], extra: Vec<Rpm>) -> Tree {
    rpm_tree_at(DB, without, extra)
}

#[test]
fn every_feature_provided_is_quiet_on_rpm() {
    assert_eq!(MissingProvider.package_system(), None);
    assert_eq!(rows(&rpm_tree(&[], Vec::new())), []);
}

#[test]
fn an_rpm_bar_provider_with_its_recommenders_and_dnf() {
    let tree = rpm_tree(&["regolith-i3-i3xrocks"], Vec::new());
    std::fs::remove_file(tree.host("/usr/share/regolith/i3/config.d/70_bar")).unwrap();
    assert_eq!(
        rows(&tree),
        [(
            "i3".to_owned(),
            Severity::Warning,
            vec![s("bar"), s("recommends"), s("recommends")],
            vec![
                s("regolith-i3-i3xrocks"),
                s("regolith-i3-root-config"),
                s("regolith-session-flashback")
            ],
        )]
    );
    let found = MissingProvider.fixes(&context(&tree)).unwrap();
    assert_eq!(
        found[0].repair,
        Repair::Command(Command {
            command: "sudo dnf install regolith-i3-i3xrocks".into(),
            undo: Some("sudo dnf remove regolith-i3-i3xrocks".into()),
        })
    );
    let evidence = &found[0].finding.evidence;
    assert_eq!(
        (evidence[0].path.as_deref(), evidence[0].line),
        (None, None)
    );
    for recommender in &evidence[1..] {
        assert_eq!(
            (recommender.path.as_deref(), recommender.line),
            (Some(DB), None)
        );
    }
    assert!(
        found[0]
            .finding
            .message
            .contains("regolith-i3-i3xrocks, which usually provides it, is not installed"),
        "{found:?}"
    );
    assert!(
        found[0].finding.fixes[0]
            .summary
            .contains("sudo dnf install")
    );
}

#[test]
fn an_installed_rpm_provider_gets_a_plain_manual_item() {
    let tree = rpm_tree(
        &["regolith-i3-i3xrocks"],
        vec![Rpm::new("regolith-i3-i3xrocks")],
    );
    std::fs::remove_file(tree.host("/usr/share/regolith/i3/config.d/70_bar")).unwrap();
    let found = MissingProvider.fixes(&context(&tree)).unwrap();
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].repair, Repair::None);
    assert!(
        found[0]
            .finding
            .message
            .contains("is installed but provides nothing here"),
        "{found:?}"
    );
}

#[test]
fn rpm_settings_follow_the_installed_application_whatever_its_vendor() {
    let without_keys = |tree: &Tree| {
        for wm in ["i3", "sway"] {
            std::fs::remove_file(tree.host(&format!(
                "/usr/share/regolith/{wm}/config.d/60_config_keybindings"
            )))
            .unwrap();
        }
    };
    let tree = rpm_tree(
        &["regolith-control-center"],
        vec![Rpm::new("gnome-control-center")],
    );
    without_keys(&tree);
    let packages: Vec<Vec<Option<String>>> = rows(&tree).into_iter().map(|r| r.3).collect();
    assert_eq!(
        packages,
        [
            vec![s("regolith-i3-control-center-gnome")],
            vec![s("regolith-sway-control-center-gnome")],
        ]
    );
    // The sway provider is only recommended through a name it provides.
    let tree = rpm_tree(
        &["regolith-control-center"],
        vec![Rpm::new("regolith-control-center")],
    );
    without_keys(&tree);
    let packages: Vec<Vec<Option<String>>> = rows(&tree).into_iter().map(|r| r.3).collect();
    assert_eq!(
        packages,
        [
            vec![
                s("regolith-i3-control-center-regolith"),
                s("regolith-session-flashback")
            ],
            vec![s("regolith-sway-control-center-regolith")],
        ]
    );
    let tree = rpm_tree(&["regolith-control-center"], Vec::new());
    without_keys(&tree);
    assert_eq!(rows(&tree), []);
}

#[test]
fn rich_and_odd_rpm_recommends() {
    let tree = rpm_tree(
        &[
            "regolith-i3-i3xrocks",
            "regolith-i3-root-config",
            "regolith-session-flashback",
        ],
        vec![
            copr("regolith-i3-root-config", &[]),
            copr("regolith-session-flashback", &[]),
            copr("a-choice", &["(foo or (bar or regolith-i3-i3xrocks))"]),
            copr("a-condition", &["(foo if regolith-i3-i3xrocks)"]),
            copr("a-path", &["/usr/share/regolith-i3-i3xrocks"]),
            copr(
                "a-result",
                &["(regolith-i3-i3xrocks if regolith-session-flashback)"],
            ),
            copr("a-result", &["regolith-i3-i3xrocks"]),
            copr("broken", &["(regolith-i3-i3xrocks or"]),
        ],
    );
    std::fs::remove_file(tree.host("/usr/share/regolith/i3/config.d/70_bar")).unwrap();
    let packages: Vec<Vec<Option<String>>> = rows(&tree).into_iter().map(|r| r.3).collect();
    assert_eq!(
        packages,
        [vec![
            s("regolith-i3-i3xrocks"),
            s("a-choice"),
            s("a-result")
        ]]
    );
}

#[test]
fn what_an_rpm_recommends_entry_names() {
    let p = "regolith-x";
    for (entry, named) in [
        ("regolith-x", true),
        ("regolith-x-extra", false),
        ("/usr/bin/regolith-x", false),
        ("(a or (b or regolith-x >= 2))", true),
        ("(regolith-x if c)", true),
        ("(a if regolith-x)", false),
        ("(a if c else regolith-x)", true),
        ("(regolith-x unless c)", true),
        ("(a unless regolith-x else b)", false),
        ("(a unless c else regolith-x)", true),
        ("(regolith-x and b)", true),
        ("(b with regolith-x)", true),
        ("(regolith-x without b)", true),
        ("(b without regolith-x)", false),
        ("(regolith-x or", false),
    ] {
        assert_eq!(recommends_package(entry, p), named, "{entry}");
    }
}

#[test]
fn the_fallback_database_is_cited_where_it_is() {
    let legacy = "/var/lib/rpm/rpmdb.sqlite";
    let tree = rpm_tree_at(legacy, &["regolith-wm-base-launchers"], Vec::new());
    std::fs::remove_file(tree.host("/usr/share/regolith/common/config.d/15_base_launchers"))
        .unwrap();
    let found = MissingProvider.run(&context(&tree)).unwrap();
    assert_eq!(found.len(), 2, "{found:?}");
    for finding in &found {
        assert_eq!(finding.evidence[1].path.as_deref(), Some(legacy));
        assert_eq!(
            finding.evidence[1].package.as_deref(),
            Some("regolith-wm-config")
        );
    }
}

#[test]
fn an_rpm_root_without_its_database_is_quiet() {
    let tree = rpm_tree(&[], Vec::new());
    std::fs::remove_file(tree.host(DB)).unwrap();
    std::fs::remove_file(tree.host("/usr/share/regolith/i3/config.d/70_bar")).unwrap();
    assert_eq!(rows(&tree), []);
    std::fs::create_dir_all(tree.host(DB)).unwrap();
    assert_eq!(rows(&tree), []);
}
