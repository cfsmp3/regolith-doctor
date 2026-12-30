use super::*;
use crate::bar::tests::{cx, executable, i3, sway, tree};
use crate::session::fixture::package;
use doctor_core::testutil::TempTree;
use doctor_core::{Context, Finding};

const I3: &str = "/etc/regolith/i3/config";
const SWAY: &str = "/etc/regolith/sway/config";
const POLYBAR: &str = "/home/user/.config/polybar/config.ini";
const WAYBAR: &str = "/etc/xdg/waybar/config.jsonc";
const STYLE: &str = "/etc/xdg/waybar/style.css";

type Evaluate = fn(&mut Desktop<'_>) -> Result<Vec<Proposal>, CheckError>;

fn findings(tree: &TempTree, evaluate: Evaluate) -> Vec<Finding> {
    let cx = cx(tree);
    evaluate(&mut Desktop::load(&cx).unwrap())
        .unwrap()
        .into_iter()
        .map(|proposal| proposal.finding)
        .collect()
}

fn assert_kind(finding: &Finding, kind: &str, session: Session, severity: Severity) {
    assert_eq!(finding.evidence[0], Evidence::default().with_note(kind));
    assert_eq!(finding.sessions, [session]);
    assert_eq!(finding.severity, severity);
}

fn panel(tree: &TempTree, name: &str) {
    executable(tree, &format!("/usr/bin/{name}"));
}

fn bar_tree(sessions: &[Session]) -> TempTree {
    let tree = tree();
    let mut status = String::new();
    for session in sessions {
        let name = match session {
            Session::I3 => {
                i3(&tree);
                "regolith-session-flashback"
            }
            Session::Sway => {
                sway(&tree);
                "regolith-session-sway"
            }
            _ => unreachable!("this fixture needs a Regolith session"),
        };
        status.push_str(&package(name, "1.0-1"));
    }
    tree.file("/var/lib/dpkg/status", status);
    tree
}

fn polybar_start(args: &str, config: Option<&[u8]>) -> TempTree {
    let tree = bar_tree(&[Session::I3]);
    panel(&tree, "polybar");
    tree.file(I3, format!("exec polybar {args}\n"));
    if let Some(config) = config {
        tree.file(POLYBAR, config);
    }
    tree
}

fn waybar_start(args: &str, config: Option<&[u8]>, style: bool) -> TempTree {
    let tree = bar_tree(&[Session::Sway]);
    panel(&tree, "waybar");
    tree.file(SWAY, format!("exec waybar {args}\n"));
    if let Some(config) = config {
        tree.file(WAYBAR, config);
    }
    if style {
        tree.file(STYLE, "");
    }
    tree
}

#[test]
fn bar_classes_determine_which_sessions_can_host_each_start() {
    for session in [Session::I3, Session::Sway] {
        for xwayland_off in [false, true] {
            let bars = SessionBars {
                session,
                xwayland_off,
                starts: vec![],
                shipped_bar: None,
                model: None,
                config_home: None,
            };
            for (bar, expected) in [
                ("waybar", session == Session::Sway),
                ("polybar", session == Session::I3 || !xwayland_off),
                ("yambar", true),
                ("eww", true),
            ] {
                let start = Start {
                    bar,
                    args: vec![],
                    kind: Kind::Exec,
                    origin: vec![],
                    script: None,
                    self_replacing: false,
                };
                assert_eq!(bars.can_run(&start), expected, "{session:?} {bar}");
            }
            assert_eq!(bars.sessions(), [session]);
        }
    }
}

#[test]
fn origins_keep_the_kind_first_and_include_each_place_once() {
    let place = Place {
        path: I3.into(),
        line: Some(4),
        note: "the exec line".into(),
    };
    let script = Place {
        path: "/home/user/panel".into(),
        line: Some(2),
        note: "the script line".into(),
    };
    let start = Start {
        bar: "polybar",
        args: vec![],
        kind: Kind::Exec,
        origin: vec![place.clone()],
        script: Some(script.clone()),
        self_replacing: false,
    };
    assert_eq!(
        origins("stacked", [&start, &start]),
        [
            Evidence::default().with_note("stacked"),
            at(I3, Some(4), "the exec line"),
            at(&script.path, Some(2), "the script line"),
        ]
    );
}

#[test]
fn no_regolith_session_means_no_external_bar_checks() {
    let tree = tree();
    panel(&tree, "polybar");
    tree.file(I3, "exec polybar\n");
    assert!(
        session_bars(&mut Desktop::load(&cx(&tree)).unwrap())
            .unwrap()
            .is_empty()
    );
}

#[test]
fn shipped_bar_duplicates_name_the_partial_and_adapt_the_advice_to_the_root() {
    let tree = bar_tree(&[Session::I3]);
    panel(&tree, "polybar");
    let launch = "/home/user/.config/regolith3/i3/config.d/99_panel";
    let shipped = "/usr/share/regolith/i3/config.d/70_bar";
    tree.file(launch, "exec polybar main\n")
        .file(POLYBAR, "[bar/main]\n");

    for (root, advice) in [
        (
            "include /usr/share/regolith/i3/config.d/*\ninclude /home/user/.config/regolith3/i3/config.d/*\n",
            "Remove the shipped bar package",
        ),
        (
            "include $(/usr/bin/regolith-wm-partials i3)\n",
            "Replace the shipped bar partial",
        ),
    ] {
        tree.file(I3, root);
        let found = findings(&tree, evaluate_duplicates);
        assert_eq!(found.len(), 1, "{root}: {found:?}");
        let finding = &found[0];
        assert_kind(finding, "beside-shipped", Session::I3, Severity::Warning);
        assert_eq!(finding.evidence[1], at(launch, Some(1), "the exec line"));
        assert_eq!(
            finding.evidence[2],
            at(shipped, Some(2), "the shipped bar block")
        );
        assert!(finding.fixes[0].summary.starts_with(advice), "{finding:?}");
    }
    tree.file(I3, "include /home/user/.config/regolith3/i3/config.d/*\n")
        .file(
            launch,
            "bar {\n status_command custom\n}\nexec polybar main\n",
        );
    assert!(findings(&tree, evaluate_duplicates).is_empty());
}

#[test]
fn duplicate_check_ignores_bars_in_sessions_that_cannot_host_them() {
    let tree = bar_tree(&[Session::I3, Session::Sway]);
    panel(&tree, "waybar");
    panel(&tree, "polybar");
    tree.file("/usr/share/regolith/i3/config.d/99_panel", "exec waybar\n")
        .file(
            "/usr/share/regolith/sway/config.d/99_panel",
            "xwayland disable\nexec polybar\n",
        );
    assert!(findings(&tree, evaluate_duplicates).is_empty());
}

#[test]
fn multiple_starts_stack_unless_each_stops_its_previous_copy() {
    let tree = polybar_start("main", Some(b"[bar/main]\n"));
    let desktop = "/home/user/.config/autostart/panel.desktop";
    tree.file(
        desktop,
        "[Desktop Entry]\nType=Application\nName=Panel\nExec=polybar main\n",
    );
    let found = findings(&tree, evaluate_duplicates);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_kind(&found[0], "stacked", Session::I3, Severity::Warning);
    assert_eq!(found[0].evidence[1], at(I3, Some(1), "the exec line"));
    assert_eq!(
        found[0].evidence[2],
        at(desktop, None, "the autostart entry")
    );
    assert!(found[0].message.contains("more than once"));

    tree.file(desktop, "[Desktop Entry]\nHidden=true\n").file(
        I3,
        "exec_always killall -q polybar; polybar main\nexec pkill -x polybar; polybar main\n",
    );
    assert!(findings(&tree, evaluate_duplicates).is_empty());
}

#[test]
fn a_lone_exec_always_start_can_stack_on_reload() {
    let tree = polybar_start("main", Some(b"[bar/main]\n"));
    tree.file(I3, "exec_always polybar main\n");
    let found = findings(&tree, evaluate_duplicates);
    assert_eq!(found.len(), 1);
    assert_kind(&found[0], "stacked", Session::I3, Severity::Warning);
    assert!(found[0].message.contains("every reload"));
}

#[test]
fn starts_refused_for_extra_names_or_missing_bases_are_discarded() {
    let tree = polybar_start("main extra", Some(b"[bar/main]\n"));
    assert!(
        session_bars(&mut Desktop::load(&cx(&tree)).unwrap()).unwrap()[0]
            .starts
            .is_empty()
    );
    tree.file(I3, "exec polybar main\n")
        .file(POLYBAR, "[bar/main]\ninherit = absent\n");
    assert!(
        session_bars(&mut Desktop::load(&cx(&tree)).unwrap()).unwrap()[0]
            .starts
            .is_empty()
    );
    tree.file(POLYBAR, "[bar/main]\ninherit = base\n[base]\n");
    let sessions = session_bars(&mut Desktop::load(&cx(&tree)).unwrap()).unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].starts.len(), 1);
    assert_eq!(sessions[0].starts[0].bar, "polybar");
}

#[test]
fn wayland_only_launches_in_i3_point_to_both_enable_links_and_exec_start_lines() {
    let tree = bar_tree(&[Session::I3]);
    let system = "/usr/lib/systemd/user/waybar.service";
    let system_link = "/etc/systemd/user/graphical-session.target.wants/waybar.service";
    let home = "/home/user/.config/systemd/user/ironbar.service";
    let home_link =
        "/home/user/.config/systemd/user/graphical-session.target.wants/ironbar.service";
    for (bar, unit, link) in [
        ("waybar", system, system_link),
        ("ironbar", home, home_link),
    ] {
        panel(&tree, bar);
        tree.file(unit, format!("[Service]\nExecStart=/usr/bin/{bar}\n"))
            .link(link, unit);
    }
    let found = findings(&tree, evaluate_compatibility);
    assert_eq!(found.len(), 2, "{found:?}");
    for (finding, bar, unit, link) in [
        (&found[0], "ironbar", home, home_link),
        (&found[1], "waybar", system, system_link),
    ] {
        assert_kind(finding, "wayland-only", Session::I3, Severity::Error);
        assert!(finding.message.contains(&format!("starts {bar}")));
        assert_eq!(finding.evidence[1].path.as_deref(), Some(link));
        assert_eq!(finding.evidence[2], at(unit, Some(2), "ExecStart"));
    }
    sway(&tree);
    tree.file(
        "/var/lib/dpkg/status",
        package("regolith-session-sway", "1.0-1"),
    );
    std::fs::remove_file(tree.path("/usr/share/xsessions/regolith-x11.desktop")).unwrap();
    let cx = Context::new(RootFs::new(tree.root()).unwrap());
    let sessions = session_bars(&mut Desktop::load(&cx).unwrap()).unwrap();
    assert!(sessions.iter().any(|bars| bars.session == Session::Sway
        && bars.starts.iter().any(|start| start.bar == "waybar")));
}

#[test]
fn polybar_requires_a_dock_under_sway_with_or_without_override_redirect() {
    let tree = bar_tree(&[Session::Sway]);
    panel(&tree, "polybar");
    tree.file(SWAY, "exec polybar main\n");
    let found = findings(&tree, evaluate_compatibility);
    assert!(found[0].message.contains("floating managed window"));
    for (config, unmanaged) in [
        (
            &b"[bar/main]\noverride-redirect = true\n"[..],
            Some("override-redirect"),
        ),
        (&b"[bar/main]\ndock = yes\n"[..], Some("dock")),
        (&b"[bar/main]\noverride-redirect = false\n"[..], None),
        (&b"[bar/other]\n"[..], None),
        (&[0xff][..], None),
    ] {
        tree.file(POLYBAR, config);
        let found = findings(&tree, evaluate_compatibility);
        assert_eq!(found.len(), 1);
        assert_kind(&found[0], "no-dock", Session::Sway, Severity::Warning);
        match unmanaged {
            Some(key) => {
                assert!(found[0].message.contains("sits unmanaged"));
                assert_eq!(
                    found[0].evidence[2],
                    at(POLYBAR, Some(2), format!("{key} makes the bar unmanaged"))
                );
            }
            None => {
                assert!(found[0].message.contains("floating managed window"));
                assert_eq!(found[0].evidence.len(), 2);
            }
        }
    }
}

#[test]
fn lemonbar_needs_a_dock_only_when_xwayland_is_available() {
    let tree = bar_tree(&[Session::Sway]);
    for bar in ["lemonbar", "yambar", "eww"] {
        panel(&tree, bar);
    }
    let launches = "exec lemonbar\nexec yambar\nexec eww\n";
    tree.file(SWAY, launches);
    let found = findings(&tree, evaluate_compatibility);
    assert_eq!(found.len(), 1);
    assert_kind(&found[0], "no-dock", Session::Sway, Severity::Warning);
    assert!(found[0].message.contains("lemonbar"));
    tree.file(SWAY, format!("xwayland disable\n{launches}"));
    assert!(findings(&tree, evaluate_compatibility).is_empty());
}

#[test]
fn polybar_missing_or_refused_config_names_the_reason() {
    for (args, expected) in [
        ("main", "none of its search paths exists"),
        ("-c /absent.ini main", "/absent.ini, which does not exist"),
        (
            "--config /absent.ini main",
            "only written as --config=/absent.ini",
        ),
    ] {
        let tree = polybar_start(args, None);
        let found = findings(&tree, evaluate_load);
        assert_eq!(found.len(), 1, "{args}");
        assert_kind(&found[0], "no-config", Session::I3, Severity::Error);
        assert!(found[0].message.contains(expected), "{found:?}");
    }
}

#[test]
fn polybar_configs_without_a_selectable_bar_explain_each_lookup_failure() {
    for (args, config, expected) in [
        (
            "absent",
            &b"[bar/main]\n"[..],
            "has no [bar/absent] section",
        ),
        ("", &b"[settings]\n"[..], "contains no bar section"),
        (
            "",
            &b"[bar/one]\n[bar/two]\n"[..],
            "contains several bar sections",
        ),
    ] {
        let tree = polybar_start(args, Some(config));
        let found = findings(&tree, evaluate_load);
        assert_eq!(found.len(), 1);
        assert_kind(&found[0], "no-bar", Session::I3, Severity::Error);
        assert!(found[0].message.contains(expected), "{found:?}");
        assert_eq!(found[0].evidence[2].path.as_deref(), Some(POLYBAR));
    }
}

#[test]
fn polybar_load_stays_quiet_for_unknown_unreadable_and_valid_configs() {
    for (args, config) in [
        ("-c relative main", None),
        ("main", Some(&[0xff][..])),
        ("main", Some(&b"[bar/main]\n"[..])),
    ] {
        let tree = polybar_start(args, config);
        assert!(findings(&tree, evaluate_load).is_empty(), "{args}");
    }
}

#[test]
fn waybar_reports_missing_config_or_style() {
    for (args, config, expected) in [
        (
            "-c /absent",
            None,
            "configuration /absent, which does not exist",
        ),
        (
            "",
            None,
            "no directory on its search list holds a configuration",
        ),
        (
            "-s /absent.css",
            Some(&b"{}"[..]),
            "style sheet /absent.css, which does not exist",
        ),
        (
            "",
            Some(&b"{}"[..]),
            "no directory on its search list holds a style.css",
        ),
    ] {
        let tree = waybar_start(args, config, false);
        let found = findings(&tree, evaluate_load);
        assert_eq!(found.len(), 1);
        assert_kind(&found[0], "no-config", Session::Sway, Severity::Error);
        assert!(found[0].message.contains(expected), "{found:?}");
    }
}

#[test]
fn an_invalid_waybar_config_produces_one_finding_for_two_starts() {
    let tree = waybar_start("", Some(b"# comment\n{}"), true);
    tree.file(
        SWAY,
        "exec waybar\nexec waybar --config=/etc/xdg/waybar/config.jsonc\n",
    );
    let found = findings(&tree, evaluate_load);
    assert_eq!(found.len(), 1);
    assert_kind(&found[0], "invalid", Session::Sway, Severity::Error);
    assert_eq!(found[0].evidence[1], at(SWAY, Some(1), "the exec line"));
    assert_eq!(found[0].evidence[2], at(SWAY, Some(2), "the exec line"));
    assert_eq!(found[0].evidence[3].path.as_deref(), Some(WAYBAR));
    assert!(findings(&tree, evaluate_components).is_empty());
}

#[test]
fn waybar_load_skips_unknown_paths_unreadable_config_and_other_bars() {
    for (args, config) in [
        ("-c relative", &b"{}"[..]),
        ("-s relative", &b"{}"[..]),
        ("", &[0xff][..]),
        ("", &b"{}"[..]),
    ] {
        let tree = waybar_start(args, Some(config), true);
        panel(&tree, "yambar");
        tree.file(
            "/usr/share/regolith/sway/config.d/99_yambar",
            "exec yambar\n",
        )
        .file(
            SWAY,
            format!("include /usr/share/regolith/sway/config.d/*\nexec waybar {args}\n"),
        );
        assert!(findings(&tree, evaluate_load).is_empty(), "{args}");
    }
}

#[test]
fn waybar_modules_for_other_compositors_are_grouped_by_config_line() {
    let tree = waybar_start("", Some(b"[\n{\"modules-left\": [\"clock\", \"hyprland/workspaces#one\", \"niri/window\"]},\n{\"modules-right\": [\"sway/workspaces\"]}\n]"), true);
    tree.file(SWAY, "exec waybar -b left\nexec waybar -b right\n");
    let found = findings(&tree, evaluate_components);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_kind(
        &found[0],
        "other-compositor",
        Session::Sway,
        Severity::Warning,
    );
    assert_eq!(found[0].evidence[1], at(SWAY, Some(1), "the exec line"));
    assert_eq!(found[0].evidence[2], at(SWAY, Some(2), "the exec line"));
    assert_eq!(
        found[0].evidence[3],
        at(WAYBAR, Some(2), "hyprland/workspaces#one, niri/window")
    );
}

#[test]
fn sway_polybar_reports_i3_and_ewmh_modules_with_their_own_severities() {
    let tree = bar_tree(&[Session::Sway]);
    panel(&tree, "polybar");
    tree.file(SWAY, "exec polybar main\n").file(
        POLYBAR,
        "[bar/main]\ntray-position = right\nmodules-left = old work clock tray\n\
         [module/old]\ntype = internal/i3\n[module/work]\ntype = internal/xworkspaces\n\
         [module/clock]\ntype = internal/date\n[module/tray]\ntype = internal/tray\n",
    );
    let found = findings(&tree, evaluate_components);
    assert_eq!(found.len(), 2, "{found:?}");
    assert_kind(&found[0], "ewmh-only", Session::Sway, Severity::Info);
    assert_eq!(
        found[0].evidence[2],
        at(POLYBAR, Some(7), "internal/xworkspaces")
    );
    assert_kind(&found[1], "i3-module", Session::Sway, Severity::Warning);
    assert_eq!(found[1].evidence[2], at(POLYBAR, Some(5), "internal/i3"));
}

#[test]
fn i3_tray_conflicts_require_both_a_polybar_tray_and_the_shipped_bar() {
    let tree = bar_tree(&[Session::I3]);
    panel(&tree, "polybar");
    tree.file(
        "/usr/share/regolith/i3/config.d/99_panel",
        "exec polybar main\n",
    )
    .file(
        POLYBAR,
        "[bar/main]\ntray-position = right\nmodules-left = tray clock\n\
              [module/tray]\ntype = internal/tray\n[module/clock]\ntype = internal/date\n",
    );
    let found = findings(&tree, evaluate_components);
    assert_eq!(found.len(), 2, "{found:?}");
    for (finding, line, note) in [
        (&found[0], 2, "tray-position"),
        (&found[1], 5, "internal/tray"),
    ] {
        assert_kind(finding, "tray-taken", Session::I3, Severity::Warning);
        assert_eq!(finding.evidence[2], at(POLYBAR, Some(line), note));
    }
    tree.file(
        "/home/user/.config/regolith3/Xresources",
        "wm.bar.trayoutput: none\n",
    );
    assert!(findings(&tree, evaluate_components).is_empty());
    tree.file(
        "/home/user/.config/regolith3/Xresources",
        "wm.bar.trayoutput: primary\n",
    )
    .file(I3, "exec polybar main\n");
    assert!(findings(&tree, evaluate_components).is_empty());
}
