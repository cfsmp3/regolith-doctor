use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use doctor_core::fix::{Edit, FileEdit, Repair};
use doctor_core::probe::action::Kind;
use doctor_core::probe::{self, Answer, Probes, Recording};
use doctor_core::testutil::{TempTree, Value, json};
use doctor_core::{Check, Context, RootFs, Session, Severity};

use super::*;

const X11_SESSION: &str = "/usr/share/xsessions/regolith-x11.desktop";
const WAYLAND_SESSION: &str = "/usr/share/wayland-sessions/regolith-wayland.desktop";

/// A tree with both sessions installed and a home.
fn tree() -> TempTree {
    let tree = TempTree::new();
    tree.file(X11_SESSION, "[Desktop Entry]\nName=Regolith on X11\n");
    tree.file(
        WAYLAND_SESSION,
        "[Desktop Entry]\nName=Regolith on Wayland\n",
    );
    tree.dir("/home/u");
    tree
}

fn context(tree: &TempTree, session: Option<Session>, probes: &[(&str, Value)]) -> Context {
    let mut cx = Context::new(RootFs::new(tree.root()).unwrap());
    cx.home = Some(PathBuf::from("/home/u"));
    cx.probes = Arc::new(Probes::replay(Recording {
        session,
        socket: Some("/run/user/1000/wm.sock".to_owned()),
        recorded_at: None,
        probes: probes
            .iter()
            .map(|(n, d)| ((*n).to_owned(), Answer::ok(d.clone())))
            .collect::<BTreeMap<_, _>>(),
    }));
    cx
}

fn messages(check: &dyn Check, cx: &Context) -> Vec<String> {
    check
        .run(cx)
        .unwrap()
        .into_iter()
        .map(|f| f.message)
        .collect()
}

#[test]
fn words_and_lines() {
    assert_eq!(
        words(r#"workspace "1: www" output 'HDMI 1' eDP-1"#),
        ["workspace", "1: www", "output", "HDMI 1", "eDP-1"]
    );
    assert_eq!(
        config_lines("# c\n\nset $a \\\n  b\nbar {\n"),
        [(3, "set $a   b".to_owned()), (5, "bar {".to_owned())]
    );
}

#[test]
fn globs_match_like_the_window_managers() {
    assert!(glob_match("*", "a"));
    assert!(!glob_match("*", ".hidden"));
    assert!(glob_match(".*", ".hidden"));
    assert!(glob_match("[0-9]?_x", "40_x"));
    assert!(!glob_match("[!0-9]*", "40_x"));
    assert!(glob_match("[]a]", "]"));
    assert!(glob_match("a[", "a["));
    assert!(!glob_match("a?", "a"));
}

#[test]
fn include_words_expand_in_byte_order() {
    let tree = tree();
    tree.file("/etc/wm/config.d/20_b", "")
        .file("/etc/wm/config.d/10_a", "")
        .file("/etc/wm/config.d/.hidden", "")
        .dir("/etc/wm/config.d/30_dir")
        .file("/home/u/.config/wm/x", "")
        .file("/etc/wm/partials/p", "");
    let cx = context(&tree, None, &[]);
    let expand = |word| expand_include(&cx, word, "/etc/wm", Some("/home/u")).unwrap();
    assert_eq!(
        expand("/etc/wm/config.d/*"),
        ["/etc/wm/config.d/10_a", "/etc/wm/config.d/20_b"]
    );
    assert_eq!(expand("config.d/1*"), ["/etc/wm/config.d/10_a"]);
    assert_eq!(expand("~/.config/wm/*"), ["/home/u/.config/wm/x"]);
    assert_eq!(expand("$HOME/.config/wm/x"), ["/home/u/.config/wm/x"]);
    assert_eq!(expand("partials"), ["/etc/wm/partials/p"]);
    assert!(expand("missing").is_empty());
    assert!(expand_include(&cx, "~/x", "/", None).unwrap().is_empty());
}

#[test]
fn live_checks_are_skipped_without_session_data() {
    let tree = tree();
    let cx = Context::new(RootFs::new(tree.root()).unwrap());
    let report = crate::registry().run(&cx, &doctor_core::Selection::default());
    let skipped = |report: &doctor_core::Report, reason: &str| -> Vec<String> {
        report
            .skipped
            .iter()
            .filter(|s| s.reason == reason)
            .map(|s| s.id.to_string())
            .collect()
    };
    assert_eq!(
        skipped(&report, "needs-session"),
        [
            "BAR-004",
            "CFG-015",
            "COMP-004",
            "DISP-003",
            "DISP-004",
            "DISP-005",
            "DISP-006",
            "NOTIF-002",
            "PORT-002",
            "XRES-009"
        ]
    );
    // The tree is no Fedora system: the DNF checks are skipped too.
    assert_eq!(
        skipped(&report, "needs-rpm"),
        [
            "DNF-001", "DNF-002", "DNF-003", "DNF-004", "DNF-005", "DNF-006"
        ]
    );
    // The checks that start programs are skipped too: the root is not `/`.
    assert_eq!(
        skipped(&report, "needs-programs"),
        ["BAR-006", "CFG-011", "LOOK-004", "LOOK-007", "SES-005"]
    );
    assert_eq!(report.skipped.len(), 21);
    // A snapshot without a session is session data: no live check is
    // skipped, but nothing is started for a snapshot.
    let cx = context(&tree, None, &[]);
    let report = crate::registry().run(&cx, &doctor_core::Selection::default());
    assert!(skipped(&report, "needs-session").is_empty());
    assert_eq!(
        skipped(&report, "needs-programs"),
        ["BAR-006", "CFG-011", "LOOK-004", "LOOK-007", "SES-005"]
    );
}

#[test]
fn a_session_that_is_not_installed_is_not_judged() {
    let tree = TempTree::new();
    tree.file(X11_SESSION, "[Desktop Entry]\n");
    let outputs = json!([{"name": "HEADLESS-1", "active": true,
        "rect": {"x": 0, "y": 0, "width": 0, "height": 0}}]);
    let cx = context(
        &tree,
        Some(Session::Sway),
        &[
            (probe::WM_OUTPUTS, outputs),
            (probe::WM_WORKSPACES, json!([])),
        ],
    );
    assert!(messages(&PhantomOutputs, &cx).is_empty());
}

fn i3_config(root: &str, files: &[(&str, &str)]) -> Value {
    let mut included = vec![json!({"path": "/etc/i3/config", "raw_contents": root,
        "variable_replaced_contents": root})];
    included.extend(
        files
            .iter()
            .map(|(p, c)| json!({"path": p, "raw_contents": c, "variable_replaced_contents": c})),
    );
    json!({"config": root, "included_configs": included})
}

#[test]
fn running_config_on_i3_judges_the_listed_files_only() {
    let tree = tree();
    let root = "include /etc/i3/config.d/*\n";
    tree.file("/etc/i3/config", root)
        .file("/etc/i3/config.d/10_same", "a\n")
        .file("/etc/i3/config.d/20_changed", "new\n")
        .file("/etc/i3/config.d/30_added", "x\n");
    let cx = context(
        &tree,
        Some(Session::I3),
        &[(
            probe::WM_CONFIG,
            i3_config(
                root,
                &[
                    ("/etc/i3/config.d/10_same", "a\n"),
                    ("/etc/i3/config.d/20_changed", "old\n"),
                    ("/etc/i3/config.d/25_deleted", "d\n"),
                ],
            ),
        )],
    );
    let proposals = RunningConfig.fixes(&cx).unwrap();
    let paths: Vec<&str> = proposals
        .iter()
        .map(|p| p.finding.evidence[0].path.as_deref().unwrap())
        .collect();
    // 30_added is not listed; i3 leaves out files it read with errors,
    // so its absence is no finding.
    assert_eq!(
        paths,
        ["/etc/i3/config.d/20_changed", "/etc/i3/config.d/25_deleted"]
    );
    assert!(
        proposals
            .iter()
            .all(|p| p.finding.evidence[0].line.is_none())
    );
    assert!(matches!(&proposals[0].repair,
        Repair::Action(a) if a.kind == Kind::Reload && a.target == "/run/user/1000/wm.sock"));
    assert_eq!(proposals[0].finding.sessions, [Session::I3]);
}

#[test]
fn running_config_on_sway_compares_the_root_only() {
    let tree = tree();
    tree.file("/etc/sway/config", "include /etc/sway/config.d/*\n")
        .file("/etc/sway/config.d/x", "changed\n");
    let version = json!({"variant": "sway", "loaded_config_file_name": "/etc/sway/config"});
    let same = context(
        &tree,
        Some(Session::Sway),
        &[
            (probe::WM_VERSION, version.clone()),
            (
                probe::WM_CONFIG,
                json!({"config": "include /etc/sway/config.d/*\n"}),
            ),
        ],
    );
    assert!(messages(&RunningConfig, &same).is_empty());
    let changed = context(
        &tree,
        Some(Session::Sway),
        &[
            (probe::WM_VERSION, version),
            (probe::WM_CONFIG, json!({"config": "old\n"})),
        ],
    );
    assert_eq!(messages(&RunningConfig, &changed).len(), 1);
}

#[test]
fn running_config_on_sway_is_the_root_with_its_continued_lines_joined() {
    // Seen live: sway reports its root configuration with each backslash
    // at the end of a line dropped with its newline, so a root that
    // continues a line differed from the files even after a reload and a
    // new login, and the reload was reported as failed.
    let tree = tree();
    let root = "# a comment \\\nexec [ -z \"$X\" ] \\\n  && a \\\n  || b\nbar {\n}\n";
    tree.file("/etc/sway/config", root);
    let version = json!({"variant": "sway", "loaded_config_file_name": "/etc/sway/config"});
    let running = |config: &str| {
        context(
            &tree,
            Some(Session::Sway),
            &[
                (probe::WM_VERSION, version.clone()),
                (probe::WM_CONFIG, json!({ "config": config })),
            ],
        )
    };
    // A comment starting at the first byte is never continued.
    let joined = "# a comment \\\nexec [ -z \"$X\" ]   && a   || b\nbar {\n}\n";
    assert!(messages(&RunningConfig, &running(joined)).is_empty());
    // The file as stored still counts as the same.
    assert!(messages(&RunningConfig, &running(root)).is_empty());
    // Another text is still a change.
    let other = "# a comment \\\nexec [ -z \"$X\" ]   && a   || c\nbar {\n}\n";
    assert_eq!(
        messages(&RunningConfig, &running(other)),
        ["/etc/sway/config changed after sway loaded it; sway still runs the old configuration"]
    );
}

#[test]
fn running_config_started_from_another_root_than_the_files_select() {
    // The user staged their own root configuration after the session
    // started: the window manager still runs the shipped one.
    let tree = tree();
    let shipped = "include /usr/share/regolith/i3/config.d/*\n";
    tree.file("/etc/regolith/i3/config", shipped)
        .file("/home/u/.config/regolith3/i3/config", shipped);
    let i3 = |root_path: &str| {
        json!({"config": shipped, "included_configs": [
            {"path": root_path, "raw_contents": shipped, "variable_replaced_contents": shipped}
        ]})
    };
    let cx = context(
        &tree,
        Some(Session::I3),
        &[(probe::WM_CONFIG, i3("/etc/regolith/i3/config"))],
    );
    let proposals = RunningConfig.fixes(&cx).unwrap();
    assert_eq!(proposals.len(), 1, "{proposals:?}");
    let found = &proposals[0].finding;
    assert_eq!(
        found.evidence[0].path.as_deref(),
        Some("/home/u/.config/regolith3/i3/config")
    );
    assert!(
        found.message.contains("/etc/regolith/i3/config"),
        "{}",
        found.message
    );
    assert!(
        matches!(proposals[0].repair, Repair::None),
        "a reload keeps the root"
    );
    assert!(
        found.fixes[0].summary.contains("Log out"),
        "{:?}",
        found.fixes
    );

    // Running the root the files select: nothing.
    let cx = context(
        &tree,
        Some(Session::I3),
        &[(probe::WM_CONFIG, i3("/home/u/.config/regolith3/i3/config"))],
    );
    assert!(messages(&RunningConfig, &cx).is_empty());

    // sway names its root in the version reply; a user root that is not a
    // regular file does not count for sway.
    tree.file("/etc/regolith/sway/config", shipped)
        .file("/home/u/.config/regolith3/sway/config", shipped);
    let sway = |root_path: &str| {
        context(
            &tree,
            Some(Session::Sway),
            &[
                (
                    probe::WM_VERSION,
                    json!({"variant": "sway", "loaded_config_file_name": root_path}),
                ),
                (probe::WM_CONFIG, json!({"config": shipped})),
            ],
        )
    };
    assert_eq!(
        messages(&RunningConfig, &sway("/etc/regolith/sway/config")).len(),
        1
    );
    assert!(
        messages(
            &RunningConfig,
            &sway("/home/u/.config/regolith3/sway/config")
        )
        .is_empty()
    );
    // A configuration Regolith does not select at all is CFG-004's, not this check's.
    tree.file("/etc/sway/config", shipped);
    assert!(messages(&RunningConfig, &sway("/etc/sway/config")).is_empty());
    // A loaded root that was deleted is reported as deleted, not as
    // another root than the files select.
    std::fs::remove_file(tree.path("/home/u/.config/regolith3/i3/config")).unwrap();
    let cx = context(
        &tree,
        Some(Session::I3),
        &[(probe::WM_CONFIG, i3("/home/u/.config/regolith3/i3/config"))],
    );
    assert_eq!(
        messages(&RunningConfig, &cx),
        [
            "/home/u/.config/regolith3/i3/config was deleted after i3 loaded it; i3 still runs its contents"
        ]
    );
}

#[test]
fn loaded_resources_against_the_file() {
    let tree = tree();
    tree.file(
        "/home/u/.config/regolith3/Xresources",
        "a.b: 1\nc.d:  two words \nmissing: x\n*wild: y\nlong: one \\\ncontinued: z\nempty:\n",
    );
    let cx = context(
        &tree,
        Some(Session::Sway),
        &[(
            probe::TRAWL_RESOURCES,
            json!("a.b :\t2\nc.d :\ttwo words\nempty :\t"),
        )],
    );
    let proposals = LoadedResources.fixes(&cx).unwrap();
    let lines: Vec<Option<u32>> = proposals
        .iter()
        .map(|p| p.finding.evidence[0].line)
        .collect();
    assert_eq!(lines, [Some(1), Some(3)]);
    let second = &proposals[0].finding.evidence[1];
    assert_eq!(second.probe.as_deref(), Some("trawl.resources"));
    assert_eq!(second.note.as_deref(), Some("loaded: 2"));
    assert_eq!(second.line, None);
    assert_eq!(
        proposals[1].finding.evidence[1].note.as_deref(),
        Some("not loaded")
    );
    assert!(matches!(&proposals[0].repair,
        Repair::Command(c) if c.command == "regolith-look refresh" && c.undo.is_none()));
    // A preprocessor line silences the check.
    tree.file(
        "/home/u/.config/regolith3/Xresources",
        "#include \"x\"\na.b: 1\n",
    );
    assert!(messages(&LoadedResources, &cx).is_empty());
}

#[test]
fn workspace_rules_on_i3_and_sway() {
    let tree = tree();
    let root = "workspace 1 output HDMI-9 hdmi-1\nworkspace 2 output nowhere\nworkspace 3 output primary\n";
    let outputs = json!([
        {"name": "xroot-0", "active": false, "primary": false},
        {"name": "HDMI-1", "active": true, "primary": false}
    ]);
    let cx = context(
        &tree,
        Some(Session::I3),
        &[
            (probe::WM_CONFIG, i3_config(root, &[])),
            (probe::WM_OUTPUTS, outputs),
        ],
    );
    let found = DispFindings::of(&WorkspaceOutputs, &cx);
    assert_eq!(
        found,
        [
            ("/etc/i3/config".to_owned(), Some(2)),
            ("/etc/i3/config".to_owned(), Some(3))
        ]
    );

    tree.file(
        "/etc/sway/config.d/50_ws",
        "set $out HEADLESS-2\nset_from_resource $other wm.x DP-1\nworkspace 1 output $out\nworkspace 2 output $other\nworkspace 3 output \"headless headless Unknown\"\n",
    );
    let sway_root = "set $dir /etc/sway/config.d\ninclude $dir/*\nworkspace 4 output *\n";
    let cx = context(
        &tree,
        Some(Session::Sway),
        &[
            (
                probe::WM_VERSION,
                json!({"variant": "sway", "loaded_config_file_name": "/etc/sway/config"}),
            ),
            (probe::WM_CONFIG, json!({"config": sway_root})),
            (
                probe::WM_OUTPUTS,
                json!([
                    {"name": "HEADLESS-1", "active": true, "make": "headless", "model": "headless", "serial": "Unknown"},
                    {"name": "HEADLESS-2", "active": false}
                ]),
            ),
        ],
    );
    let found = DispFindings::of(&WorkspaceOutputs, &cx);
    assert_eq!(
        found,
        [
            ("/etc/sway/config.d/50_ws".to_owned(), Some(3)),
            ("/etc/sway/config.d/50_ws".to_owned(), Some(4))
        ]
    );
}

#[test]
fn workspace_rules_of_files_i3_read_but_does_not_list() {
    // AriAbr--dotfiles: i3 leaves the user's partial out of its list of
    // loaded files because a duplicate binding in it is a configuration
    // error, but its `set $wspBrowser "🌎 I"` and `workspace $wspBrowser
    // output eDP-1` are in effect.
    let tree = tree();
    let root = "set $dir /etc/i3/config.d\nset_from_resource $out wm.out HDMI-1\ninclude $dir/*\ninclude ~/.config/i3/*\nworkspace 1 output nowhere\n";
    let listed = "workspace 2 output gone\ninclude /etc/i3/config.d/*\n";
    tree.file("/etc/i3/config", root)
        .file("/etc/i3/config.d/10_listed", listed)
        .file(
            "/etc/i3/config.d/20_errors",
            "bindsym Mod4+Print exec peek\nset $wsp \"🌎 I\"\nworkspace $wsp output eDP-1\nworkspace 3 output $out\nworkspace 4 output $unset\nworkspace 5 output Virtual-1\nset $late eDP-2\nworkspace 6 output $late\n",
        )
        .file("/home/u/.config/i3/50_more", "workspace 7 output HDMI-1\n");
    let outputs = json!([
        {"name": "xroot-0", "active": false, "primary": false},
        {"name": "Virtual-1", "active": true, "primary": true}
    ]);
    let probes = |resources: Option<&str>| {
        let mut probes = vec![
            (
                probe::WM_CONFIG,
                i3_config(root, &[("/etc/i3/config.d/10_listed", listed)]),
            ),
            (probe::WM_OUTPUTS, outputs.clone()),
        ];
        if let Some(text) = resources {
            probes.push((probe::X11_RESOURCES, json!(text)));
        }
        probes
    };
    let cx = context(&tree, Some(Session::I3), &probes(None));
    assert_eq!(
        messages(&WorkspaceOutputs, &cx),
        [
            "workspace 1 is assigned to nowhere, which i3 does not have (active outputs: Virtual-1)",
            "workspace 2 is assigned to gone, which i3 does not have (active outputs: Virtual-1)",
            "workspace 🌎 I is assigned to eDP-1, which i3 does not have (active outputs: Virtual-1)",
            "workspace 3 is assigned to HDMI-1, which i3 does not have (active outputs: Virtual-1)",
            "workspace 6 is assigned to eDP-2, which i3 does not have (active outputs: Virtual-1)",
            "workspace 7 is assigned to HDMI-1, which i3 does not have (active outputs: Virtual-1)",
        ]
    );
    let found = DispFindings::of(&WorkspaceOutputs, &cx);
    assert_eq!(found[2], ("/etc/i3/config.d/20_errors".to_owned(), Some(3)));
    assert_eq!(found[5], ("/home/u/.config/i3/50_more".to_owned(), Some(1)));
    // The loaded resource gives the variable its value.
    let cx = context(
        &tree,
        Some(Session::I3),
        &probes(Some("wm.out:\tVirtual-1\n")),
    );
    let lines: Vec<String> = messages(&WorkspaceOutputs, &cx)
        .into_iter()
        .filter(|m| m.starts_with("workspace 3 "))
        .collect();
    assert!(lines.is_empty(), "{lines:?}");
    // Once i3 lists the file, its rules come from the loaded text, once.
    let cx = context(
        &tree,
        Some(Session::I3),
        &[
            (
                probe::WM_CONFIG,
                i3_config(
                    root,
                    &[
                        ("/etc/i3/config.d/10_listed", listed),
                        ("/etc/i3/config.d/20_errors", "workspace 8 output eDP-1\n"),
                    ],
                ),
            ),
            (probe::WM_OUTPUTS, outputs.clone()),
        ],
    );
    let found = DispFindings::of(&WorkspaceOutputs, &cx);
    assert_eq!(
        found,
        [
            ("/etc/i3/config".to_owned(), Some(5)),
            ("/etc/i3/config.d/10_listed".to_owned(), Some(1)),
            ("/etc/i3/config.d/20_errors".to_owned(), Some(1)),
            ("/home/u/.config/i3/50_more".to_owned(), Some(1)),
        ]
    );
}

struct DispFindings;

impl DispFindings {
    fn of(check: &dyn Check, cx: &Context) -> Vec<(String, Option<u32>)> {
        check
            .run(cx)
            .unwrap()
            .into_iter()
            .map(|f| {
                (
                    f.evidence[0].path.clone().unwrap_or_default(),
                    f.evidence[0].line,
                )
            })
            .collect()
    }
}

#[test]
fn phantom_outputs() {
    let tree = tree();
    let cx = context(
        &tree,
        Some(Session::I3),
        &[
            (
                probe::WM_OUTPUTS,
                json!([
                    {"name": "xroot-0", "active": false, "rect": {"width": 0, "height": 0}},
                    {"name": "A", "active": true, "rect": {"width": 0, "height": 1080}},
                    {"name": "B", "active": false},
                    {"name": "C", "active": true, "rect": {"width": 10, "height": 10}}
                ]),
            ),
            (
                probe::WM_WORKSPACES,
                json!([
                    {"name": "1", "output": "B"},
                    {"name": "2", "output": "GONE"},
                    {"name": "3", "output": "C"}
                ]),
            ),
        ],
    );
    let findings = PhantomOutputs.run(&cx).unwrap();
    assert_eq!(findings.len(), 3);
    assert_eq!(findings[0].evidence.len(), 1);
    assert_eq!(findings[0].evidence[0].probe.as_deref(), Some("wm.outputs"));
    assert_eq!(
        findings[1].evidence[1].probe.as_deref(),
        Some("wm.workspaces")
    );
    assert!(findings[2].message.contains("GONE"));
}

#[test]
fn the_tray_rules_and_the_fix() {
    let tree = tree();
    let bars = |tray: Value| {
        vec![
            (probe::WM_BAR_IDS, json!(["bar-0"])),
            (
                probe::WM_BARS,
                json!({"bar-0": {"id": "bar-0", "tray_outputs": tray}}),
            ),
            (
                probe::WM_OUTPUTS,
                json!([
                    {"name": "xroot-0", "active": false},
                    {"name": "screen", "active": true, "primary": false}
                ]),
            ),
        ]
    };
    let cx = context(&tree, Some(Session::I3), &bars(json!(["primary"])));
    let proposals = TrayOutput.fixes(&cx).unwrap();
    assert_eq!(proposals.len(), 1);
    assert_eq!(proposals[0].finding.severity, Severity::Warning);
    assert_eq!(
        proposals[0].finding.evidence[0].probe.as_deref(),
        Some("wm.bars")
    );
    assert_eq!(
        proposals[0].repair,
        Repair::Edits(vec![FileEdit {
            path: "/home/u/.config/regolith3/Xresources".to_owned(),
            edit: Edit::Append {
                line: b"wm.bar.trayoutput: screen\n".to_vec()
            }
        }])
    );
    tree.file(
        "/home/u/.config/regolith3/Xresources",
        "wm.bar.trayoutput: a\nx: y\nwm.bar.trayoutput:  primary\n",
    );
    assert_eq!(
        TrayOutput.fixes(&cx).unwrap()[0].repair,
        Repair::Edits(vec![FileEdit {
            path: "/home/u/.config/regolith3/Xresources".to_owned(),
            edit: Edit::Splice {
                range: 26..53,
                expect: b"wm.bar.trayoutput:  primary".to_vec(),
                with: b"wm.bar.trayoutput: screen".to_vec()
            }
        }])
    );
    let none = context(&tree, Some(Session::I3), &bars(json!(["None"])));
    let proposals = TrayOutput.fixes(&none).unwrap();
    assert_eq!(proposals[0].finding.severity, Severity::Info);
    assert!(matches!(proposals[0].repair, Repair::None));
    let empty = context(&tree, Some(Session::I3), &bars(json!([])));
    assert!(TrayOutput.run(&empty).unwrap().is_empty());
    // On sway, primary means nothing and names match byte for byte.
    let sway = context(&tree, Some(Session::Sway), &bars(json!(["Screen"])));
    assert_eq!(TrayOutput.run(&sway).unwrap().len(), 1);
    let mut all = bars(json!(null));
    all[1] = (probe::WM_BARS, json!({"bar-0": {"id": "bar-0"}}));
    let sway = context(&tree, Some(Session::Sway), &all);
    assert!(TrayOutput.run(&sway).unwrap().is_empty());
}

fn with_package(tree: &TempTree, package: &str) {
    tree.file(
        "/var/lib/dpkg/status",
        format!(
            "Package: {package}\nStatus: install ok installed\nVersion: 1\nArchitecture: all\n\n"
        ),
    );
}

#[test]
fn the_compositor_unit() {
    let tree = tree();
    let unit = |state: &str, sub: &str, result: &str, restarts: u32| {
        json!([{"unit": "regolith-compositor-picom.service", "load_state": "loaded",
            "active_state": state, "sub_state": sub, "result": result, "n_restarts": restarts}])
    };
    let journal = json!([
        {"_SYSTEMD_USER_UNIT": "regolith-compositor-picom.service", "PRIORITY": "3", "MESSAGE": "first"},
        {"_SYSTEMD_USER_UNIT": "regolith-compositor-picom.service", "PRIORITY": "6", "MESSAGE": "info"},
        {"USER_UNIT": "x", "UNIT": "regolith-compositor-picom.service", "PRIORITY": "4", "MESSAGE": "last"}
    ]);
    let cx = context(
        &tree,
        Some(Session::I3),
        &[
            (
                probe::SYSTEMD_UNITS,
                unit("failed", "failed", "start-limit-hit", 5),
            ),
            (probe::JOURNAL, journal),
        ],
    );
    // Without the package, nothing.
    assert!(CompositorUnit.run(&cx).unwrap().is_empty());
    with_package(&tree, "regolith-compositor-picom-glx");
    let proposals = CompositorUnit.fixes(&cx).unwrap();
    assert_eq!(proposals.len(), 1);
    let finding = &proposals[0].finding;
    assert_eq!(finding.severity, Severity::Error);
    assert!(finding.message.contains("crash loop"));
    assert_eq!(finding.evidence[1].note.as_deref(), Some("last"));
    assert!(matches!(&proposals[0].repair,
        Repair::Action(a) if a.kind == Kind::RestartUnit && a.target == "regolith-compositor-picom.service"));
    for (state, sub, restarts, expected) in [
        ("activating", "auto-restart", 1, 1),
        ("active", "running", 1, 1),
        ("active", "running", 0, 0),
        ("inactive", "dead", 0, 1),
    ] {
        let cx = context(
            &tree,
            Some(Session::I3),
            &[(probe::SYSTEMD_UNITS, unit(state, sub, "success", restarts))],
        );
        assert_eq!(CompositorUnit.run(&cx).unwrap().len(), expected, "{state}");
    }
    // sway is not judged.
    let sway = context(
        &tree,
        Some(Session::Sway),
        &[(probe::SYSTEMD_UNITS, unit("inactive", "dead", "success", 0))],
    );
    assert!(CompositorUnit.run(&sway).unwrap().is_empty());
}

#[test]
fn the_portal_answers() {
    let tree = tree();
    with_package(&tree, "xdg-desktop-portal");
    let portal = |data: Value| context(&tree, Some(Session::Sway), &[(probe::BUS_PORTAL, data)]);
    let dead = portal(
        json!({"owner": null, "activatable": false, "interfaces": null,
        "settings_version": null, "color_scheme": {"timeout": true}}),
    );
    assert_eq!(messages(&PortalAnswers, &dead).len(), 1);
    let broken = portal(json!({"owner": ":1.4", "activatable": true,
        "interfaces": ["org.freedesktop.portal.Settings"], "settings_version": 2,
        "color_scheme": {"error": {"name": "org.freedesktop.portal.Error.NotFound", "message": "no"}}}));
    let findings = PortalAnswers.run(&broken).unwrap();
    assert_eq!(findings.len(), 2);
    assert_eq!(
        findings[0].evidence[0].note.as_deref(),
        Some(
            "ReadOne(org.freedesktop.appearance, color-scheme): org.freedesktop.portal.Error.NotFound: no"
        )
    );
    let healthy = portal(json!({"owner": ":1.4", "activatable": true,
        "interfaces": ["org.freedesktop.portal.FileChooser"], "settings_version": 2,
        "color_scheme": {"value": 1}}));
    assert!(messages(&PortalAnswers, &healthy).is_empty());
}

#[test]
fn two_rofication_daemons() {
    let tree = tree();
    let server = json!(["rofication", "https://regolith-desktop.com", "1.6.0", "1.2"]);
    let cx = context(
        &tree,
        Some(Session::I3),
        &[(
            probe::BUS_NOTIFICATIONS,
            json!({"owner": ":1.5", "queue": [
                {"name": ":1.5", "pid": 100, "server": server},
                {"name": ":1.7", "pid": 200, "server": ["dunst", "x", "1", "1.2"]},
                {"name": ":1.9", "pid": 300, "server": server},
                {"name": ":1.11", "pid": 400, "server": server}
            ]}),
        )],
    );
    let proposals = Rofications.fixes(&cx).unwrap();
    assert_eq!(proposals.len(), 1);
    assert!(proposals[0].finding.message.contains(":1.5 (pid 100)"));
    assert!(proposals[0].finding.message.contains(":1.11 (pid 400)"));
    assert!(matches!(&proposals[0].repair,
        Repair::Command(c) if c.command == "kill 100 300" && c.undo.is_none()));
}

#[test]
fn words_lines_globs_and_includes_at_their_edges() {
    // A final line that continues into nothing still counts; a backslash
    // in double quotes keeps the next character.
    assert_eq!(config_lines("a \\\n  b \\"), [(1, "a   b".to_owned())]);
    assert_eq!(config_lines("# only \\"), []);
    assert_eq!(words(r#"say "a \"b\" c" x"#), ["say", "a \"b\" c", "x"]);
    assert_eq!(words(r#""ends in \"#), ["ends in "]);
    // A bracket with nothing left to match fails.
    assert!(!glob_match("a[b]", "a"));
    assert!(!glob_match("[", "x"));
    assert_eq!(parent("/top"), "/");
    assert_eq!(parent("relative"), "/");
    assert_eq!(parent("/a/b"), "/a");
    let tree = tree();
    tree.file("/etc/wm/partials/p", "")
        .dir("/etc/wm/partials/sub")
        .file("/home/u/f", "");
    let cx = context(&tree, None, &[]);
    let expand = |word, dir| expand_include(&cx, word, dir, Some("/home/u")).unwrap();
    // A folder stands for the files in it, not its folders.
    assert_eq!(expand("partials", "/etc/wm"), ["/etc/wm/partials/p"]);
    // `..` goes up, never above the top.
    assert_eq!(expand("../wm/partials/p", "/etc/x"), ["/etc/wm/partials/p"]);
    assert_eq!(
        expand("../../../etc/wm/partials/p", "/etc"),
        ["/etc/wm/partials/p"]
    );
    // `~` alone is the home folder.
    assert_eq!(expand("~", "/"), ["/home/u/f"]);
}

#[test]
fn the_tray_fix_without_an_output_with_preprocessor_lines_and_a_file_without_the_resource() {
    let tree = tree();
    let probes = |outputs: Value| {
        vec![
            (probe::WM_BAR_IDS, json!(["bar-0"])),
            (
                probe::WM_BARS,
                json!({"bar-0": {"id": "bar-0", "tray_outputs": ["DP-9"]}}),
            ),
            (probe::WM_OUTPUTS, outputs),
        ]
    };
    let primary = json!([{"name": "eDP-1", "active": true, "primary": true}]);
    let cx = context(&tree, Some(Session::I3), &probes(primary.clone()));
    // A file without the resource: the line is added.
    tree.file(
        "/home/u/.config/regolith3/Xresources",
        "! colours\nx.y: z\n",
    );
    let proposals = TrayOutput.fixes(&cx).unwrap();
    assert_eq!(
        proposals[0].finding.evidence[1].note.as_deref(),
        Some("active outputs: eDP-1 (primary)")
    );
    assert_eq!(
        proposals[0].repair,
        Repair::Edits(vec![FileEdit {
            path: "/home/u/.config/regolith3/Xresources".to_owned(),
            edit: Edit::Append {
                line: b"wm.bar.trayoutput: eDP-1\n".to_vec()
            }
        }])
    );
    // A file with preprocessor lines is left to the user.
    tree.file("/home/u/.config/regolith3/Xresources", "#define C 1\n");
    let proposals = TrayOutput.fixes(&cx).unwrap();
    assert_eq!(proposals[0].repair, Repair::None);
    assert_eq!(
        proposals[0].finding.fixes[0].summary,
        "Set wm.bar.trayoutput to eDP-1 in /home/u/.config/regolith3/Xresources; the change takes effect after `regolith-look refresh` and a window manager reload. The file has preprocessor lines, so the doctor leaves the change to you."
    );
    // No active output: nothing to set it to.
    let dark = context(
        &tree,
        Some(Session::I3),
        &probes(json!([{"name": "eDP-1", "active": false}])),
    );
    let proposals = TrayOutput.fixes(&dark).unwrap();
    assert_eq!(
        proposals[0].finding.evidence[1].note.as_deref(),
        Some("active outputs: none")
    );
    assert_eq!(proposals[0].repair, Repair::None);
    // A home at the top of the root.
    let mut top = context(&tree, Some(Session::I3), &probes(primary));
    top.home = Some(PathBuf::from("/"));
    assert!(matches!(&TrayOutput.fixes(&top).unwrap()[0].repair,
        Repair::Edits(edits) if edits[0].path == "/.config/regolith3/Xresources"));
    // Entries that select an output draw the tray; without the bars or the
    // outputs nothing is judged.
    let shown = |session, tray: Value| {
        let probes = vec![
            (probe::WM_BAR_IDS, json!(["bar-0"])),
            (
                probe::WM_BARS,
                json!({"bar-0": {"id": "bar-0", "tray_outputs": tray}}),
            ),
            (
                probe::WM_OUTPUTS,
                json!([{"name": "eDP-1", "active": true}]),
            ),
        ];
        TrayOutput
            .run(&context(&tree, Some(session), &probes))
            .unwrap()
            .is_empty()
    };
    assert!(shown(Session::I3, json!(["DP-9", "EDP-1"])));
    assert!(shown(Session::Sway, json!(["DP-9", "eDP-1"])));
    let bars_only = vec![
        (probe::WM_BAR_IDS, json!(["bar-0"])),
        (
            probe::WM_BARS,
            json!({"bar-0": {"id": "bar-0", "tray_outputs": ["x"]}}),
        ),
    ];
    assert!(
        TrayOutput
            .run(&context(&tree, Some(Session::I3), &bars_only))
            .unwrap()
            .is_empty()
    );
    assert!(
        TrayOutput
            .run(&context(&tree, Some(Session::I3), &[]))
            .unwrap()
            .is_empty()
    );
}

/// Bars with their configuration replies, in order, and the outputs.
fn bars_and_outputs(bars: Value, outputs: Value) -> Vec<(&'static str, Value)> {
    let ids: Vec<Value> = bars.as_object().unwrap().keys().map(|k| json!(k)).collect();
    vec![
        (probe::WM_BAR_IDS, Value::Array(ids)),
        (probe::WM_BARS, bars),
        (probe::WM_OUTPUTS, outputs),
    ]
}

/// A laptop panel (primary on i3) and a monitor on the right.
fn laptop_and_monitor() -> Value {
    json!([
        {"name": "xroot-0", "active": false, "rect": {"width": 3840, "height": 1080}},
        {"name": "eDP-1", "active": true, "primary": true,
         "rect": {"x": 0, "y": 0, "width": 1920, "height": 1080},
         "make": "BOE", "model": "0x0a1c", "serial": "Unknown"},
        {"name": "HDMI-1", "active": true, "primary": false,
         "rect": {"x": 1920, "y": 0, "width": 1920, "height": 1080},
         "make": "Dell Inc.", "model": "U2720Q", "serial": "ABC123"}
    ])
}

#[test]
fn the_tray_must_land_on_an_output_the_bar_is_drawn_on() {
    let tree = tree();
    let one = |session: Session, bar: Value| {
        let cx = context(
            &tree,
            Some(session),
            &bars_and_outputs(json!({ "bar-0": bar }), laptop_and_monitor()),
        );
        TrayOutput.fixes(&cx).unwrap()
    };
    // i3: the bar is on HDMI-1 only, the tray on the primary output.
    let proposals = one(
        Session::I3,
        json!({"id": "bar-0", "outputs": ["HDMI-1"], "tray_outputs": ["primary"]}),
    );
    assert_eq!(proposals.len(), 1);
    let finding = &proposals[0].finding;
    assert_eq!(finding.severity, Severity::Warning);
    assert!(finding.message.contains("HDMI-1"), "{}", finding.message);
    let probes: Vec<_> = finding
        .evidence
        .iter()
        .map(|e| e.probe.as_deref())
        .collect();
    assert_eq!(probes, [Some("wm.bars"), Some("wm.outputs")]);
    match &proposals[0].repair {
        Repair::Edits(edits) => assert_eq!(
            edits[0].edit,
            Edit::Append {
                line: b"wm.bar.trayoutput: HDMI-1\n".to_vec()
            }
        ),
        other => panic!("{other:?}"),
    }
    // i3 names match in any letter case, and nonprimary is every output
    // but the primary one.
    for outputs in [json!(["hdmi-1"]), json!(["NonPrimary"])] {
        let bar = json!({"id": "bar-0", "outputs": outputs, "tray_outputs": ["primary"]});
        assert_eq!(one(Session::I3, bar).len(), 1);
    }
    for (outputs, tray) in [
        (json!(["primary"]), json!(["primary"])),
        (json!(["hdmi-1"]), json!(["HDMI-1"])),
        (json!(["nonprimary"]), json!([])),
    ] {
        let bar = json!({"id": "bar-0", "outputs": outputs, "tray_outputs": tray});
        assert!(one(Session::I3, bar).is_empty());
    }
    // A bar on no active output is a manual item.
    let proposals = one(
        Session::I3,
        json!({"id": "bar-0", "outputs": ["DP-9"], "tray_outputs": []}),
    );
    assert!(matches!(proposals[0].repair, Repair::None));
    // sway: names and identifiers byte for byte, `*` every output.
    let sway = |outputs: Value, tray: Value| {
        one(
            Session::Sway,
            json!({"id": "bar-0", "outputs": outputs, "tray_outputs": tray}),
        )
        .len()
    };
    assert_eq!(sway(json!(["HDMI-1"]), json!(["eDP-1"])), 1);
    assert_eq!(sway(json!(["hdmi-1"]), json!(["HDMI-1"])), 1);
    assert_eq!(
        sway(json!(["Dell Inc. U2720Q ABC123"]), json!(["HDMI-1"])),
        0
    );
    assert_eq!(
        sway(json!(["HDMI-1"]), json!(["Dell Inc. U2720Q ABC123"])),
        0
    );
    assert_eq!(sway(json!(["*"]), json!(["eDP-1"])), 0);
    // The existing outcome comes first: a tray list selecting nothing.
    let proposals = one(
        Session::I3,
        json!({"id": "bar-0", "outputs": ["HDMI-1"], "tray_outputs": ["DP-9"]}),
    );
    assert!(
        proposals[0]
            .finding
            .message
            .contains("selects no active output")
    );
}

#[test]
fn workspace_rules_that_are_no_rules_unset_variables_and_missing_answers() {
    let tree = tree();
    let root = "workspace 5 gaps inner 4\nbindsym $mod+1 workspace 1\nworkspace 6 output nonprimary\nworkspace 7 output primary\n";
    let outputs = json!([{"name": "HDMI-1", "active": true, "primary": false}]);
    let cx = context(
        &tree,
        Some(Session::I3),
        &[
            (probe::WM_CONFIG, i3_config(root, &[])),
            (probe::WM_OUTPUTS, outputs.clone()),
        ],
    );
    let findings = WorkspaceOutputs.run(&cx).unwrap();
    assert_eq!(
        findings
            .iter()
            .map(|f| f.message.as_str())
            .collect::<Vec<_>>(),
        ["workspace 7 is assigned to primary, which i3 does not have (active outputs: HDMI-1)"]
    );
    // No active output at all.
    let dark = context(
        &tree,
        Some(Session::I3),
        &[
            (
                probe::WM_CONFIG,
                i3_config("workspace 1 output HDMI-1\n", &[]),
            ),
            (
                probe::WM_OUTPUTS,
                json!([{"name": "HDMI-1", "active": false}]),
            ),
        ],
    );
    assert_eq!(
        messages(&WorkspaceOutputs, &dark),
        ["workspace 1 is assigned to HDMI-1, which i3 does not have (active outputs: none)"]
    );
    // `set` of a name that is no variable assigns nothing.
    let sway = context(
        &tree,
        Some(Session::Sway),
        &[
            (
                probe::WM_VERSION,
                json!({"variant": "sway", "loaded_config_file_name": "/etc/sway/config"}),
            ),
            (
                probe::WM_CONFIG,
                json!({"config": "set out DP-1\nworkspace 1 output out\n"}),
            ),
            (probe::WM_OUTPUTS, json!([{"name": "DP-1", "active": true}])),
        ],
    );
    assert_eq!(
        messages(&WorkspaceOutputs, &sway),
        ["workspace 1 is assigned to out, which sway does not have (active outputs: DP-1)"]
    );
    // Without the outputs, the configuration, or the root's name, nothing.
    let without = |probes: &[(&str, Value)]| {
        WorkspaceOutputs
            .run(&context(&tree, Some(Session::Sway), probes))
            .unwrap()
            .is_empty()
    };
    assert!(without(&[(
        probe::WM_CONFIG,
        json!({"config": "workspace 1 output X\n"})
    )]));
    assert!(without(&[(probe::WM_OUTPUTS, outputs.clone())]));
    assert!(without(&[
        (
            probe::WM_CONFIG,
            json!({"config": "workspace 1 output X\n"})
        ),
        (probe::WM_OUTPUTS, outputs),
    ]));
}

#[test]
fn phantom_outputs_without_answers_and_workspaces_without_an_output() {
    let tree = tree();
    let cx = context(
        &tree,
        Some(Session::I3),
        &[
            (
                probe::WM_OUTPUTS,
                json!([{"name": "A", "active": true, "rect": {"width": 10, "height": 10}}]),
            ),
            (
                probe::WM_WORKSPACES,
                json!([
                    {"name": "1", "output": "GONE"},
                    {"name": "2", "output": "GONE"},
                    {"name": "3"}
                ]),
            ),
        ],
    );
    // One finding for the missing output, naming both of its workspaces.
    assert_eq!(
        messages(&PhantomOutputs, &cx),
        ["workspace 1, 2 is on output GONE, which i3 does not list"]
    );
    let without = |probes: &[(&str, Value)]| {
        PhantomOutputs
            .run(&context(&tree, Some(Session::I3), probes))
            .unwrap()
            .is_empty()
    };
    assert!(without(&[(
        probe::WM_WORKSPACES,
        json!([{"name": "1", "output": "GONE"}])
    )]));
    assert!(without(&[(
        probe::WM_OUTPUTS,
        json!([{"name": "A", "active": true}])
    )]));
}

#[test]
fn running_config_deleted_unreadable_or_not_a_file() {
    let tree = tree();
    let version = json!({"variant": "sway", "loaded_config_file_name": "/etc/sway/config"});
    let sway = |probes: &[(&str, Value)]| {
        messages(&RunningConfig, &context(&tree, Some(Session::Sway), probes))
    };
    let config = (probe::WM_CONFIG, json!({"config": "old\n"}));
    assert_eq!(
        sway(&[(probe::WM_VERSION, version.clone()), config.clone()]),
        ["/etc/sway/config was deleted after sway loaded it; sway still runs it"]
    );
    // A folder where the file was cannot be compared.
    tree.dir("/etc/sway/config");
    assert!(sway(&[(probe::WM_VERSION, version), config.clone()]).is_empty());
    // Without the root's name, or the configuration, nothing.
    assert!(sway(&[config]).is_empty());
    assert!(sway(&[]).is_empty());
    // A file that cannot be read cannot be compared either.
    tree.file("/etc/i3/config", "")
        .file("/etc/i3/config.d/secret", "x\n");
    std::fs::set_permissions(
        tree.path("/etc/i3/config.d/secret"),
        std::os::unix::fs::PermissionsExt::from_mode(0o000),
    )
    .unwrap();
    let i3 = context(
        &tree,
        Some(Session::I3),
        &[(
            probe::WM_CONFIG,
            i3_config("", &[("/etc/i3/config.d/secret", "y\n")]),
        )],
    );
    // As root the file can be read anyway, and it changed.
    let expected = usize::from(std::fs::read(tree.path("/etc/i3/config.d/secret")).is_ok());
    assert_eq!(messages(&RunningConfig, &i3).len(), expected);
}

#[test]
fn loaded_resources_judge_the_last_line_of_a_name() {
    let tree = tree();
    tree.file(
        "/home/u/.config/regolith3/Xresources",
        "gtk.font_name: JetBrains Mono 20\nother: x\ngtk.font_name: Tahoma 12\nc.d: 1\nc.d: 2\nc.d: 3\n",
    );
    let cx = context(
        &tree,
        Some(Session::I3),
        &[(
            probe::X11_RESOURCES,
            json!("gtk.font_name:\tTahoma 12\nother:\tx\nc.d:\t4"),
        )],
    );
    // xrdb keeps the last line of a name: the earlier ones are not loaded,
    // so they are not compared.
    let proposals = LoadedResources.fixes(&cx).unwrap();
    assert_eq!(proposals.len(), 1);
    let finding = &proposals[0].finding;
    assert_eq!(
        finding.message,
        "c.d is \"3\" in /home/u/.config/regolith3/Xresources but \"4\" in the running session"
    );
    assert_eq!(finding.evidence[0].line, Some(6));
    assert_eq!(finding.evidence[1].note.as_deref(), Some("loaded: 4"));
    // The lines the last one replaces are named.
    let earlier: Vec<(Option<u32>, Option<&str>)> = finding.evidence[2..]
        .iter()
        .map(|e| (e.line, e.note.as_deref()))
        .collect();
    assert_eq!(
        earlier,
        [
            (
                Some(4),
                Some("c.d is set again on line 6, which replaces this line")
            ),
            (
                Some(5),
                Some("c.d is set again on line 6, which replaces this line")
            ),
        ]
    );
}

#[test]
fn loaded_resources_compare_the_winning_layer() {
    let tree = tree();
    let administrator = "/etc/xdg/regolith3/Xresources";
    let user = "/home/user/.config/regolith3/Xresources";
    tree.file(administrator, "a.b: weak\nx.y: admin\n");
    tree.file(user, "a.b: strong\n");
    let mut cx = context(
        &tree,
        Some(Session::Sway),
        &[(probe::TRAWL_RESOURCES, json!("a.b: stale\nx.y: old"))],
    );
    cx.home = Some(PathBuf::from("/home/user"));
    let findings = LoadedResources.run(&cx).unwrap();
    assert_eq!(findings.len(), 2);
    assert_eq!(findings[0].evidence[0].path.as_deref(), Some(administrator));
    assert_eq!(findings[1].evidence[0].path.as_deref(), Some(user));
    assert_eq!(findings[1].evidence[2].path.as_deref(), Some(administrator));
}

#[test]
fn loaded_resources_without_a_home_a_file_or_an_answer() {
    let tree = tree();
    let answer = [(probe::TRAWL_RESOURCES, json!("a.b :\t2"))];
    // No file.
    let cx = context(&tree, Some(Session::Sway), &answer);
    assert!(messages(&LoadedResources, &cx).is_empty());
    // A line that is no resource is passed over; no answer, nothing.
    tree.file(
        "/home/u/.config/regolith3/Xresources",
        "! a comment\na.b: 1\n",
    );
    assert_eq!(messages(&LoadedResources, &cx).len(), 1);
    assert!(messages(&LoadedResources, &context(&tree, Some(Session::Sway), &[])).is_empty());
    // No home.
    let mut homeless = context(&tree, Some(Session::Sway), &answer);
    homeless.home = None;
    assert!(messages(&LoadedResources, &homeless).is_empty());
}

#[test]
fn the_compositor_unit_the_session_does_not_start() {
    let tree = tree();
    with_package(&tree, "regolith-compositor-picom-glx");
    let inactive = json!([{"unit": "regolith-compositor-picom.service", "load_state": "loaded",
        "active_state": "inactive", "sub_state": "dead", "result": "success", "n_restarts": 0}]);
    let fixes = |units: &Value, resources: &str| {
        CompositorUnit
            .fixes(&context(
                &tree,
                Some(Session::I3),
                &[
                    (probe::SYSTEMD_UNITS, units.clone()),
                    (probe::X11_RESOURCES, json!(resources)),
                ],
            ))
            .unwrap()
    };
    // The user's Xresources replaces the shipped compositor command with
    // a script copied from another home, which does not exist here: the
    // session never starts the unit, and a restart is no fix.
    let script = "/home/other/.local/bin/picom-restart";
    tree.file(
        "/home/u/.config/regolith3/Xresources",
        format!("! our own compositor\nwm.program.compositor: {script}\n"),
    );
    let loaded = format!("wm.program.compositor:\t{script}\nother:\tx");
    let proposals = fixes(&inactive, &loaded);
    assert_eq!(proposals.len(), 1);
    let finding = &proposals[0].finding;
    assert_eq!(finding.severity, Severity::Warning);
    assert_eq!(
        finding.message,
        format!(
            "the compositor regolith-compositor-picom.service is not running: wm.program.compositor makes the session start `{script}` instead of Regolith's compositor, and {script} does not exist"
        )
    );
    assert_eq!(
        finding.evidence[0].note.as_deref(),
        Some(
            "regolith-compositor-picom.service: inactive (dead), result success, restarted 0 times"
        )
    );
    assert_eq!(finding.evidence[1].probe.as_deref(), Some("x11.resources"));
    assert_eq!(
        finding.evidence[1].note.as_deref(),
        Some(format!("wm.program.compositor: {script}").as_str())
    );
    assert_eq!(
        finding.evidence[2].path.as_deref(),
        Some("/home/u/.config/regolith3/Xresources")
    );
    assert_eq!(finding.evidence[2].line, Some(2));
    assert_eq!(finding.fixes[0].class, FixClass::ReportOnly);
    assert_eq!(
        finding.fixes[0].summary,
        "Remove the wm.program.compositor line so that the session starts Regolith's compositor, or point it at a program that exists."
    );
    assert_eq!(proposals[0].repair, Repair::None);

    // A command that exists runs instead of Regolith's compositor: the
    // finding only says so. Without the line in the user's file, the
    // evidence is the session's.
    tree.file("/home/u/.config/regolith3/Xresources", "other: x\n");
    tree.file("/usr/bin/my-picom", "");
    let executable = std::os::unix::fs::PermissionsExt::from_mode(0o755);
    std::fs::set_permissions(tree.path("/usr/bin/my-picom"), executable).unwrap();
    let proposals = fixes(
        &inactive,
        "wm.program.compositor:\tmy-picom --config ~/.picom",
    );
    let finding = &proposals[0].finding;
    assert_eq!(finding.severity, Severity::Info);
    assert_eq!(
        finding.message,
        "the compositor regolith-compositor-picom.service is not running: wm.program.compositor makes the session start `my-picom --config ~/.picom` instead of Regolith's compositor"
    );
    assert_eq!(finding.evidence.len(), 2);
    assert_eq!(
        finding.fixes[0].summary,
        "Nothing to do if `my-picom --config ~/.picom` starts the compositor you want; otherwise remove the wm.program.compositor line so that the session starts Regolith's compositor."
    );
    assert_eq!(proposals[0].repair, Repair::None);

    // The shipped command, an empty value, no such resource or no answer
    // for the resources: the unit should run, and a restart is offered.
    for resources in [
        "wm.program.compositor:\t/usr/share/regolith-compositor/init",
        "wm.program.compositor:\t",
        "other:\tx",
    ] {
        let proposals = fixes(&inactive, resources);
        assert!(
            matches!(&proposals[0].repair, Repair::Action(a) if a.kind == Kind::RestartUnit),
            "{resources}"
        );
    }
    let proposals = CompositorUnit
        .fixes(&context(
            &tree,
            Some(Session::I3),
            &[(probe::SYSTEMD_UNITS, inactive.clone())],
        ))
        .unwrap();
    assert!(matches!(&proposals[0].repair, Repair::Action(_)));
    // A unit that was started and failed is judged as before.
    let failed = json!([{"unit": "regolith-compositor-picom.service",
        "active_state": "failed", "sub_state": "failed", "result": "exit-code", "n_restarts": 5}]);
    let proposals = fixes(&failed, &loaded);
    assert_eq!(proposals[0].finding.severity, Severity::Error);
    assert!(matches!(&proposals[0].repair, Repair::Action(_)));
}

#[test]
fn the_compositor_unit_without_its_answers_or_with_another_failure() {
    let tree = tree();
    with_package(&tree, "regolith-compositor-picom-glx");
    let units = |units: Value| {
        CompositorUnit
            .fixes(&context(
                &tree,
                Some(Session::I3),
                &[(probe::SYSTEMD_UNITS, units)],
            ))
            .unwrap()
    };
    assert!(
        CompositorUnit
            .run(&context(&tree, Some(Session::I3), &[]))
            .unwrap()
            .is_empty()
    );
    assert!(units(json!([{"unit": "other.service", "active_state": "failed"}])).is_empty());
    let proposals = units(json!([{"unit": "regolith-compositor-picom.service",
        "active_state": "failed", "sub_state": null, "result": null, "n_restarts": null}]));
    assert_eq!(
        proposals[0].finding.message,
        "the compositor regolith-compositor-picom.service failed (result: unknown), so windows are not composited"
    );
    assert_eq!(
        proposals[0].finding.evidence[0].note.as_deref(),
        Some("regolith-compositor-picom.service: failed (unknown)")
    );
    let proposals = units(json!([{"unit": "regolith-compositor-picom.service",
        "active_state": "failed", "sub_state": "failed", "result": "signal", "n_restarts": null}]));
    assert_eq!(
        proposals[0].finding.message,
        "the compositor regolith-compositor-picom.service failed (result: signal), so windows are not composited"
    );
}

#[test]
fn the_portal_without_its_package_or_its_answer_and_a_silent_settings_read() {
    let tree = tree();
    let answer = [(
        probe::BUS_PORTAL,
        json!({"owner": ":1.4", "activatable": true,
        "interfaces": null, "settings_version": 2, "color_scheme": {"timeout": true}}),
    )];
    assert!(
        messages(
            &PortalAnswers,
            &context(&tree, Some(Session::Sway), &answer)
        )
        .is_empty()
    );
    with_package(&tree, "xdg-desktop-portal");
    assert!(messages(&PortalAnswers, &context(&tree, Some(Session::Sway), &[])).is_empty());
    assert_eq!(
        messages(
            &PortalAnswers,
            &context(&tree, Some(Session::Sway), &answer)
        ),
        [
            "the portal does not answer a Settings read in time, so dark mode does not reach GTK4 and sandboxed applications"
        ]
    );
}

#[test]
fn rofication_daemons_one_none_or_without_pids() {
    let tree = tree();
    let server = json!(["rofication", "https://regolith-desktop.com", "1.6.0", "1.2"]);
    let queue = |queue: Value| {
        Rofications
            .fixes(&context(
                &tree,
                Some(Session::I3),
                &[(
                    probe::BUS_NOTIFICATIONS,
                    json!({"owner": ":1.5", "queue": queue}),
                )],
            ))
            .unwrap()
    };
    assert!(
        Rofications
            .run(&context(&tree, Some(Session::I3), &[]))
            .unwrap()
            .is_empty()
    );
    assert!(
        queue(json!([{"name": ":1.5", "pid": 1, "server": ["dunst", "x", "1", "1.2"]}])).is_empty()
    );
    assert!(queue(json!([{"name": ":1.5", "pid": 1, "server": server}])).is_empty());
    let proposals = queue(json!([
        {"name": ":1.5", "pid": null, "server": server},
        {"name": ":1.9", "pid": null, "server": server}
    ]));
    assert_eq!(
        proposals[0].finding.message,
        "2 rofication daemons queue for org.freedesktop.Notifications: notifications are delivered to :1.5, but the bar and the viewer talk to the newest, :1.9"
    );
    assert_eq!(proposals[0].repair, Repair::None);
}

#[test]
fn x11_bars_compete_for_the_tray_and_invisible_bars_hide_it() {
    let tree = tree();
    let run = |session: Session, bars: Value| {
        let cx = context(
            &tree,
            Some(session),
            &bars_and_outputs(bars, laptop_and_monitor()),
        );
        TrayOutput.fixes(&cx).unwrap()
    };
    let two = json!({
        "bar-0": {"id": "bar-0"},
        "bar-1": {"id": "bar-1", "mode": "invisible", "outputs": ["HDMI-1"]}
    });
    let proposals = run(Session::I3, two.clone());
    assert_eq!(proposals.len(), 1);
    assert_eq!(proposals[0].finding.severity, Severity::Warning);
    assert!(proposals[0].finding.message.contains("bar-0, bar-1"));
    assert!(matches!(proposals[0].repair, Repair::None));
    // On sway every output shows its own tray; the invisible bar remains.
    let proposals = run(Session::Sway, two);
    assert_eq!(proposals.len(), 1);
    assert_eq!(proposals[0].finding.severity, Severity::Info);
    assert!(proposals[0].finding.message.contains("bar-1"));
    // One bar: invisible is an info finding, hide nothing.
    let mode = |mode: &str| {
        run(
            Session::I3,
            json!({"bar-0": {"id": "bar-0", "mode": mode, "tray_outputs": ["primary"]}}),
        )
    };
    assert_eq!(mode("invisible")[0].finding.severity, Severity::Info);
    assert!(mode("hide").is_empty());
    // A bar whose tray is off does not compete.
    let off = json!({
        "bar-0": {"id": "bar-0", "tray_outputs": ["primary"]},
        "bar-1": {"id": "bar-1", "tray_outputs": ["none"]}
    });
    let proposals = run(Session::I3, off);
    assert_eq!(proposals.len(), 1);
    assert_eq!(proposals[0].finding.severity, Severity::Info);
}

/// The X11 screen probe's data.
fn screen(size: [i64; 4], monitors: Value) -> Value {
    json!({"width": size[0], "height": size[1], "width_mm": size[2], "height_mm": size[3],
           "randr": "1.6", "monitors": monitors})
}

fn monitor(name: &str, primary: bool, rect: [i64; 4], mm: [i64; 2]) -> Value {
    json!({"name": name, "primary": primary, "automatic": true,
           "x": rect[0], "y": rect[1], "width": rect[2], "height": rect[3],
           "width_mm": mm[0], "height_mm": mm[1]})
}

const INTERFACE_SCHEMA: &str = r#"<schemalist>
  <schema id="org.gnome.desktop.interface" path="/org/gnome/desktop/interface/">
    <key name="scaling-factor" type="u"><default>0</default></key>
  </schema>
</schemalist>
"#;

#[test]
fn the_bar_scale_on_monitors_of_different_density() {
    let tree = tree();
    tree.file("/usr/share/glib-2.0/schemas/gschemas.compiled", "")
        .file(
            "/usr/share/glib-2.0/schemas/org.gnome.desktop.interface.gschema.xml",
            INTERFACE_SCHEMA,
        );
    let panel_and_monitor = json!([
        monitor("eDP-1", true, [0, 0, 3840, 2160], [344, 194]),
        monitor("HDMI-1", false, [3840, 0, 1920, 1080], [527, 296])
    ]);
    let probes = |resources: Value, monitors: Value| {
        vec![
            (probe::X11_SCREEN, screen([5760, 2160, 1524, 571], monitors)),
            (probe::X11_RESOURCES, resources),
        ]
    };
    let cx = context(
        &tree,
        Some(Session::I3),
        &probes(json!("Xft.dpi:\t192\n"), panel_and_monitor.clone()),
    );
    let findings = BarScale.run(&cx).unwrap();
    assert_eq!(findings.len(), 1);
    let message = &findings[0].message;
    for part in [
        "Xft.dpi 192",
        "eDP-1 (primary) scale 2",
        "HDMI-1 scale 1",
        "96 for scale 1",
        "192 for scale 2",
    ] {
        assert!(message.contains(part), "{part}: {message}");
    }
    let evidence: Vec<_> = findings[0]
        .evidence
        .iter()
        .map(|e| e.probe.as_deref().or(e.path.as_deref()))
        .collect();
    assert_eq!(
        evidence,
        [
            Some("x11.screen"),
            Some("x11.resources"),
            Some("/usr/share/glib-2.0/schemas/org.gnome.desktop.interface.gschema.xml")
        ]
    );
    // Nothing publishes a DPI: the screen's 96 does not scale, the panel's
    // 282 does.
    let cx = context(
        &tree,
        Some(Session::I3),
        &probes(Value::Null, panel_and_monitor.clone()),
    );
    let findings = BarScale.run(&cx).unwrap();
    assert_eq!(findings.len(), 1);
    assert!(findings[0].message.contains("96 DPI (does not scale)"));
    assert!(
        findings[0]
            .message
            .contains("eDP-1 (primary) 282 DPI (scales)")
    );
    assert_eq!(findings[0].evidence.len(), 2);
    // A monitor of 0 mm does not count, and one monitor is not enough.
    let zero = json!([
        monitor("eDP-1", true, [0, 0, 3840, 2160], [344, 194]),
        monitor("HDMI-1", false, [3840, 0, 1920, 1080], [0, 0])
    ]);
    let cx = context(&tree, Some(Session::I3), &probes(Value::Null, zero));
    assert!(BarScale.run(&cx).unwrap().is_empty());
    // A non-zero scaling-factor wins over the automatic scale.
    tree.file(
        "/usr/share/glib-2.0/schemas/20_test.gschema.override",
        "[org.gnome.desktop.interface]\nscaling-factor=2\n",
    );
    let cx = context(
        &tree,
        Some(Session::I3),
        &probes(json!("Xft.dpi:\t192\n"), panel_and_monitor.clone()),
    );
    assert!(BarScale.run(&cx).unwrap().is_empty());
    // Xft.dpi pinned in the user's files: the user chose.
    let xresources = cx
        .home
        .as_ref()
        .unwrap()
        .join(".config/regolith3/Xresources");
    tree.file(xresources.to_str().unwrap(), "Xft.dpi: 96\n");
    let cx = context(
        &tree,
        Some(Session::I3),
        &probes(Value::Null, panel_and_monitor),
    );
    assert!(BarScale.run(&cx).unwrap().is_empty());
}

#[test]
fn layouts_with_dark_areas_overlaps_and_unreachable_outputs() {
    let tree = tree();
    let i3 = |screen_data: Value, outputs: Value| {
        let cx = context(
            &tree,
            Some(Session::I3),
            &[
                (probe::X11_SCREEN, screen_data),
                (probe::WM_OUTPUTS, outputs),
            ],
        );
        messages(&MonitorLayout, &cx)
    };
    let output = |name: &str, rect: [i64; 4]| {
        json!({"name": name, "active": true,
               "rect": {"x": rect[0], "y": rect[1], "width": rect[2], "height": rect[3]}})
    };
    // Two 1080p monitors side by side on a screen twice as high.
    let side_by_side = json!([
        output("A", [0, 0, 1920, 1080]),
        output("B", [1920, 0, 1920, 1080])
    ]);
    let dark = screen(
        [3840, 2160, 1016, 571],
        json!([
            monitor("A", true, [0, 0, 1920, 1080], [508, 286]),
            monitor("B", false, [1920, 0, 1920, 1080], [508, 286])
        ]),
    );
    let found = i3(dark.clone(), side_by_side);
    assert_eq!(found.len(), 1);
    assert!(found[0].contains("3840x1080+0+1080"), "{}", found[0]);
    // Different heights side by side are fine.
    let found = i3(
        screen(
            [4480, 1440, 1185, 381],
            json!([
                monitor("A", true, [0, 0, 2560, 1440], [597, 336]),
                monitor("B", false, [2560, 0, 1920, 1080], [508, 286])
            ]),
        ),
        json!([
            output("A", [0, 0, 2560, 1440]),
            output("B", [2560, 0, 1920, 1080])
        ]),
    );
    assert!(found.is_empty(), "{found:?}");
    // Overlap on sway, mirrors are fine, a corner does not link, no dark area.
    let sway = |outputs: Value| {
        let probes = [
            (probe::X11_SCREEN, dark.clone()),
            (probe::WM_OUTPUTS, outputs),
        ];
        let cx = context(&tree, Some(Session::Sway), &probes);
        let findings = MonitorLayout.run(&cx).unwrap();
        assert!(findings.iter().all(|f| f.sessions == [Session::Sway]));
        findings.into_iter().map(|f| f.message).collect::<Vec<_>>()
    };
    let found = sway(json!([
        output("A", [0, 0, 1920, 1080]),
        output("B", [1000, 0, 1920, 1080])
    ]));
    assert_eq!(found.len(), 1);
    assert!(found[0].contains("A (1920x1080+0+0) and B (1920x1080+1000+0)"));
    assert!(
        sway(json!([
            output("A", [0, 0, 1920, 1080]),
            output("B", [0, 0, 1920, 1080]),
            output("C", [0, 0, 1280, 720])
        ]))
        .is_empty()
    );
    let found = sway(json!([
        output("A", [0, 0, 1920, 1080]),
        output("B", [1920, 1080, 1920, 1080])
    ]));
    assert_eq!(found.len(), 1);
    assert!(found[0].contains("[A], [B]"), "{}", found[0]);
    assert!(
        sway(json!([
            output("A", [0, 0, 1920, 1080]),
            output("B", [1920, 1079, 1920, 1080])
        ]))
        .is_empty()
    );
    let found = sway(json!([
        output("A", [0, 0, 1920, 1080]),
        output("B", [2500, 0, 1920, 1080]),
        output("C", [1920, 0, 580, 1080]),
        output("D", [5000, 0, 1920, 1080])
    ]));
    assert!(found[0].contains("[A, B, C], [D]"), "{}", found[0]);
    // On i3 without the screen probe only the outputs count; xroot-0
    // and outputs without a size never do.
    let cx = context(
        &tree,
        Some(Session::I3),
        &[(
            probe::WM_OUTPUTS,
            json!([
                {"name": "xroot-0", "active": true, "rect": {"width": 3840, "height": 1080}},
                output("A", [0, 0, 1920, 1080]),
                output("B", [1920, 0, 1920, 1080]),
                output("Z", [9000, 0, 0, 1080])
            ]),
        )],
    );
    assert!(MonitorLayout.run(&cx).unwrap().is_empty());
}

#[test]
fn layout_and_tray_findings_keep_their_order() {
    let keeping: Vec<String> = crate::registry()
        .iter()
        .filter(|c| c.keeps_order())
        .map(|c| c.info().id.to_string())
        .collect();
    assert_eq!(
        keeping,
        [
            "APT-015", "BAR-004", "DISP-006", "DISP-022", "DISP-024", "EXIT-001"
        ]
    );
}
