use super::*;
use crate::rootfs::MAX_FILE_SIZE;
use crate::testutil::TempTree;
use std::fs::{File, Permissions, set_permissions};
use std::os::unix::fs::PermissionsExt;

const HOME: &str = "/home/user";
const SCRIPT: &str = "/home/user/panel.sh";

fn executable(tree: &TempTree, path: &str, text: &str) {
    tree.file(path, text);
    set_permissions(tree.path(path), Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn bar_programs_have_their_session_classes() {
    for (bar, expected) in [
        ("waybar", Class::Wayland),
        ("ironbar", Class::Wayland),
        ("polybar", Class::X11),
        ("lemonbar", Class::X11),
        ("yambar", Class::Both),
        ("eww", Class::Unknown),
    ] {
        assert_eq!(class(bar), expected, "{bar}");
        assert_eq!(started_bar(&format!("/usr/bin/{bar}"), &[]), Some(bar));
    }
}

#[test]
fn program_words_peel_shell_and_launch_prefixes() {
    for prefix in [
        "if",
        "then",
        "else",
        "elif",
        "do",
        "while",
        "until",
        "!",
        "{",
        "A=b",
        "nohup",
        "/usr/bin/setsid",
        "exec",
        "--no-startup-id",
        "env A=b",
        "systemd-run --user --scope",
        "if A=b env X=y nohup setsid exec --no-startup-id",
    ] {
        let words = format!("{prefix} polybar main")
            .split_whitespace()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        assert_eq!(program_words(&words), ["polybar", "main"], "{prefix}");
    }
    assert!(program_words(&["then", "A=b", "exec"].map(String::from)).is_empty());
}

#[test]
fn assignment_names_have_shell_identifier_syntax() {
    for word in ["A=x", "_A2=x", "a=", "_=x"] {
        assert!(assignment(word), "{word}");
    }
    for word in ["1A=x", "A-B=x", "=x", "A"] {
        assert!(!assignment(word), "{word}");
    }
}

#[test]
fn shell_lines_split_at_operators_and_discard_redirect_descriptors() {
    assert_eq!(
        line_commands(
            "polybar 'main; &' 2>&1; waybar & yambar && eww || lemonbar 2>/dev/null | ironbar 1>log"
        ),
        [
            vec!["polybar", "main; &"],
            vec!["waybar"],
            vec!["yambar"],
            vec!["eww"],
            vec!["lemonbar"],
            vec!["ironbar"],
        ]
    );
}

#[test]
fn launch_checks_search_for_bare_names_and_leave_unknown_words_possible() {
    let tree = TempTree::new();
    executable(&tree, "/custom/polybar", "");
    executable(&tree, "/usr/bin/waybar", "");
    let fs = RootFs::new(tree.root()).unwrap();
    let path = ["/custom".into()];
    for (word, search, expected) in [
        ("polybar", Some(&path[..]), true),
        ("polybar", None, false),
        ("lemonbar", Some(&path[..]), false),
        ("/absent/polybar", Some(&path[..]), false),
        ("waybar", None, true),
        ("$APP", None, true),
        ("echo", None, true),
    ] {
        assert_eq!(
            launch_may_exist(&fs, word.into(), Some(HOME), search).unwrap(),
            expected,
            "{word}"
        );
    }
}

#[test]
fn print_options_do_not_start_polybar_or_waybar() {
    for flag in [
        "-h",
        "--help",
        "-v",
        "--version",
        "-m",
        "-M",
        "--list-monitors",
        "--list-all-monitors",
        "-d",
        "--dump",
        "--dump=x",
        "-d=x",
    ] {
        assert_eq!(started_bar("polybar", &[flag.into()]), None, "{flag}");
        assert_eq!(started_bar("lemonbar", &[flag.into()]), Some("lemonbar"));
    }
    for flag in ["-h", "-v", "--help", "--version"] {
        assert_eq!(started_bar("waybar", &[flag.into()]), None, "{flag}");
    }
    assert_eq!(started_bar("/$BIN/polybar", &[]), None);
    assert_eq!(started_bar("clock", &[]), None);
}

#[test]
fn kill_commands_name_only_the_bars_they_stop() {
    for (command, bars) in [
        ("killall -q polybar", &["polybar"][..]),
        ("pkill -x waybar", &["waybar"]),
        ("pkill -u 1000 waybar", &["waybar"]),
        (
            "/usr/bin/killall lemonbar waybar clock",
            &["waybar", "lemonbar"],
        ),
        ("polybar-msg cmd quit", &["polybar"]),
        ("polybar-msg cmd restart", &[]),
        ("polybar-msg cmd", &[]),
        ("pgrep polybar", &[]),
        ("", &[]),
    ] {
        let words = command
            .split_whitespace()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        assert_eq!(killed_bars(&words), bars, "{command}");
    }
}

#[test]
fn shell_scripts_require_a_shell_in_the_first_line() {
    for text in [
        "#!/bin/sh",
        "#!/bin/bash",
        "#! /bin/dash -e",
        "#!/usr/bin/env sh",
        "#!/usr/bin/env -S bash",
    ] {
        assert!(is_shell_script(text), "{text}");
    }
    for text in [
        "#!/usr/bin/python3",
        "#!/usr/bin/env -S",
        "#!",
        "polybar\n#!/bin/sh",
        "",
    ] {
        assert!(!is_shell_script(text), "{text:?}");
    }
}

#[test]
fn script_lookup_requires_a_readable_shell_script_in_the_home() {
    let tree = TempTree::new();
    let text = "#!/bin/sh\npolybar\n";
    executable(&tree, SCRIPT, text);
    executable(&tree, "/home/user/bin/custom", text);
    executable(&tree, "/home/user2/panel.sh", text);
    executable(&tree, "/home/user/plain", "polybar");
    let fs = RootFs::new(tree.root()).unwrap();
    let launch = Launch {
        fs: &fs,
        home: Some("/home/user/"),
    };
    let search = ["/home/user/bin".into()];
    assert!(launch.in_home(SCRIPT));
    assert!(!launch.in_home(HOME));
    assert!(!launch.in_home("/home/user2/panel.sh"));
    assert_eq!(
        launch.resolved("custom", Some(&search)).unwrap().as_deref(),
        Some("/home/user/bin/custom")
    );
    assert_eq!(launch.resolved("custom", None).unwrap(), None);
    assert_eq!(launch.resolved("./panel.sh", None).unwrap(), None);
    for (word, args) in [
        (SCRIPT, &[][..]),
        ("bash", &["~/panel.sh"]),
        ("dash", &[SCRIPT]),
    ] {
        let args = args.iter().map(|arg| (*arg).into()).collect::<Vec<_>>();
        assert_eq!(
            launch.script(word, &args, None).unwrap(),
            Some((SCRIPT.into(), text.into()))
        );
    }
    for (word, args) in [
        ("sh", &[][..]),
        ("sh", &["-c", SCRIPT]),
        ("dash", &["$HOME/panel.sh"]),
        ("/home/user/plain", &[]),
        ("/home/user2/panel.sh", &[]),
        ("/home/user/absent", &[]),
        ("sh", &["/home/user/absent"]),
    ] {
        let args = args.iter().map(|arg| (*arg).into()).collect::<Vec<_>>();
        assert_eq!(
            launch.script(word, &args, None).unwrap(),
            None,
            "{word} {args:?}"
        );
    }
    let closed = "/home/user/closed";
    executable(&tree, closed, text);
    set_permissions(tree.path(closed), Permissions::from_mode(0o111)).unwrap();
    if File::open(tree.path(closed)).is_err() {
        assert_eq!(launch.script(closed, &[], None).unwrap(), None);
    }
    assert_eq!(expand_home(None, "~/panel.sh"), "~/panel.sh");
}

#[test]
fn shell_and_single_command_sources_keep_their_own_word_boundaries() {
    let tree = TempTree::new();
    executable(&tree, "/usr/bin/polybar", "");
    let fs = RootFs::new(tree.root()).unwrap();
    let launch = Launch {
        fs: &fs,
        home: Some(HOME),
    };
    for (kind, command, expected) in [
        (
            Kind::Exec,
            Command::Line("killall -q polybar; polybar first; polybar second".into()),
            "first",
        ),
        (
            Kind::ExecAlways,
            Command::Line("killall -q polybar; polybar first".into()),
            "first",
        ),
        (
            Kind::Autostart,
            Command::Line("killall -q polybar; polybar first".into()),
            "first",
        ),
        (
            Kind::Unit,
            Command::Line("killall -q polybar; polybar first".into()),
            "first",
        ),
        (
            Kind::Autostart,
            Command::One("polybar 'my bar'".into()),
            "my bar",
        ),
        (
            Kind::Unit,
            Command::Words(vec!["polybar".into(), "my bar".into()]),
            "my bar",
        ),
    ] {
        let starts = launch
            .starts(&Source {
                kind,
                command,
                origin: vec![],
                search: None,
            })
            .unwrap();
        assert_eq!(starts.len(), 1, "{kind:?}");
        assert_eq!(starts[0].bar, "polybar");
        assert_eq!(starts[0].args, [expected]);
        assert_eq!(
            starts[0].self_replacing,
            matches!(kind, Kind::Exec | Kind::ExecAlways)
        );
    }
}

#[test]
fn launch_scripts_keep_first_start_lines_and_prior_kills_as_evidence() {
    let tree = TempTree::new();
    for program in ["/usr/bin/polybar", "/usr/bin/waybar", "/usr/bin/bash"] {
        executable(&tree, program, "");
    }
    executable(
        &tree,
        SCRIPT,
        "#!/bin/sh\n  # polybar ignored\nthen; echo harmless\npkill -x polybar\nlemonbar missing\npolybar main\npolybar later\nwaybar\n",
    );
    let fs = RootFs::new(tree.root()).unwrap();
    let launch = Launch {
        fs: &fs,
        home: Some(HOME),
    };
    let origin = Place {
        path: "/etc/regolith/sway/config".into(),
        line: Some(2),
        note: "the exec line".into(),
    };
    let source = |line: &str, kind| Source {
        kind,
        command: Command::Line(line.into()),
        origin: vec![origin.clone()],
        search: None,
    };
    let starts = launch
        .starts(&source(
            "then; $APP; missing; lemonbar; pkill waybar; bash ~/panel.sh",
            Kind::ExecAlways,
        ))
        .unwrap();
    assert_eq!(starts.len(), 2);
    for (start, bar, line) in [(&starts[0], "polybar", 6), (&starts[1], "waybar", 8)] {
        assert_eq!(start.bar, bar);
        assert!(start.self_replacing);
        assert_eq!(
            start.places(),
            [
                origin.clone(),
                Place {
                    path: SCRIPT.into(),
                    line: Some(line),
                    note: format!("the script line that starts {bar}")
                }
            ]
        );
    }
    assert_eq!(starts[0].args, ["main"]);

    let starts = launch
        .starts(&source("polybar direct; ~/panel.sh", Kind::Exec))
        .unwrap();
    assert_eq!(starts.len(), 2);
    assert_eq!(starts[0].args, ["direct"]);
    assert_eq!(starts[0].script, None);
    assert!(!starts[1].self_replacing);
    let starts = launch.starts(&source(SCRIPT, Kind::Autostart)).unwrap();
    assert!(!starts[0].self_replacing);
}

#[test]
fn configured_text_ignores_absent_invalid_oversized_and_unreadable_files() {
    let tree = TempTree::new();
    tree.file("/plain", "text")
        .file("/invalid", [0xff])
        .file("/closed", "secret")
        .link("/loop", "loop");
    File::create(tree.path("/large"))
        .unwrap()
        .set_len(MAX_FILE_SIZE + 1)
        .unwrap();
    let fs = RootFs::new(tree.root()).unwrap();
    for path in ["/plain", "/invalid", "/large"] {
        assert!(exists(&fs, path).unwrap(), "{path}");
    }
    assert!(!exists(&fs, "/absent").unwrap());
    assert_eq!(
        readable_text(&fs, "/plain").unwrap().as_deref(),
        Some("text")
    );
    for path in ["/absent", "/invalid", "/large"] {
        assert_eq!(readable_text(&fs, path).unwrap(), None, "{path}");
    }
    assert!(matches!(
        readable_text(&fs, "/loop"),
        Err(FsError::TooManyLinks(_))
    ));
    set_permissions(tree.path("/closed"), Permissions::from_mode(0o000)).unwrap();
    if File::open(tree.path("/closed")).is_err() {
        assert_eq!(readable_text(&fs, "/closed").unwrap(), None);
    }
}
