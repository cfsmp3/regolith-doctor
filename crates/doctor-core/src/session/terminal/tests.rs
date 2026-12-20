use std::os::unix::fs::PermissionsExt;

use super::*;
use crate::registry::Context;
use crate::testutil::{Rpm, TempTree, rpm_database};

const HOME: &str = "/home/user";
const LIST: &str = "/home/user/.config/xdg-terminals.list";
const XTE: &str = "/usr/bin/xdg-terminal-exec";
const APPS: &str = "/usr/share/applications";

/// The fixture user's `/etc/passwd` line, its home taken from `HOME`.
fn passwd() -> String {
    format!("user:x:1000:1000:U:{HOME}:/bin/bash\n")
}

fn stanza(name: &str, version: &str) -> String {
    format!(
        "Package: {name}\nStatus: install ok installed\nArchitecture: amd64\nVersion: {version}\n\n"
    )
}

/// Both sessions on a dpkg system, `extra` appended to the status file.
fn tree(extra: &str) -> TempTree {
    let tree = TempTree::new();
    let status = format!(
        "{}{}{extra}",
        stanza("regolith-session-flashback", "1.0-1"),
        stanza("regolith-session-sway", "1.0-1")
    );
    tree.file("/var/lib/dpkg/status", status)
        .file("/etc/os-release", "ID=ubuntu\nVERSION_CODENAME=resolute\n")
        .file("/etc/passwd", passwd())
        .file(
            "/usr/share/xsessions/regolith-x11.desktop",
            "[Desktop Entry]\nDesktopNames=Regolith;GNOME-Flashback;GNOME\n",
        )
        .file(
            "/usr/share/wayland-sessions/regolith-wayland.desktop",
            "[Desktop Entry]\nDesktopNames=Regolith-Wayland;GNOME;sway\n",
        )
        .dir(HOME);
    tree
}

/// The helper script and its package at `version`.
fn helper(version: &str) -> TempTree {
    let tree = tree(&stanza(HELPER, version));
    program(&tree, XTE);
    tree
}

fn program(tree: &TempTree, path: &str) {
    tree.file(path, "#!/bin/sh\n");
    std::fs::set_permissions(tree.path(path), std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// The launchers partial with `default` for the terminal.
fn launchers(tree: &TempTree, default: &str) {
    for wm in ["i3", "sway"] {
        tree.file(
            &format!("/etc/regolith/{wm}/config"),
            format!("include /usr/share/regolith/common/config.d/*\ninclude /usr/share/regolith/{wm}/config.d/*\n"),
        );
    }
    tree.file(
        "/usr/share/regolith/common/config.d/15_base_launchers",
        format!(
            "set_from_resource $wm.program.terminal wm.program.terminal {default}\nbindsym Mod4+Return exec $wm.program.terminal\n"
        ),
    );
}

/// A terminal entry `id` in `dir`, its `Exec` on line 4.
fn entry(tree: &TempTree, dir: &str, id: &str, exec: &str, extra: &str) {
    tree.file(
        &format!("{dir}/{id}"),
        format!("[Desktop Entry]\nType=Application\nName={id}\nExec={exec}\n{extra}"),
    );
}

/// A terminal entry with the TerminalEmulator category, and its program.
fn terminal(tree: &TempTree, id: &str, exec: &str) {
    program(tree, &format!("/usr/bin/{exec}"));
    entry(
        tree,
        APPS,
        id,
        exec,
        "Categories=System;TerminalEmulator;\n",
    );
}

fn ptyxis(tree: &TempTree) {
    program(tree, "/usr/bin/ptyxis");
    entry(
        tree,
        APPS,
        "org.gnome.Ptyxis.desktop",
        "ptyxis",
        "Categories=TerminalEmulator;\nDBusActivatable=true\nActions=new-window;\n\n[Desktop Action new-window]\nExec=ptyxis --new-window\n",
    );
}

/// The `x-terminal-emulator` alternative to `target`.
fn alternative(tree: &TempTree, target: &str) {
    program(tree, target);
    tree.link(ALTERNATIVE, target)
        .link("/usr/bin/x-terminal-emulator", ALTERNATIVE);
}

fn context(tree: &TempTree, home: bool) -> Context {
    let mut cx = Context::new(RootFs::new(tree.root()).unwrap());
    if home {
        cx.home = Some(HOME.into());
    }
    cx
}

fn evaluated(tree: &TempTree, home: bool) -> Vec<SessionTerminals> {
    let inputs = Inputs::read(&context(tree, home)).unwrap();
    let models = SessionModel::all(&inputs).unwrap();
    evaluate(&inputs, &models).unwrap()
}

fn terminals(tree: &TempTree) -> Vec<SessionTerminals> {
    evaluated(tree, true)
}

fn session(all: &[SessionTerminals], session: Session) -> &SessionTerminals {
    all.iter().find(|s| s.session == session).unwrap()
}

/// The program each path of the i3 session ends at.
fn programs_of(all: &[SessionTerminals], which: Session) -> Vec<Option<String>> {
    session(all, which)
        .paths
        .iter()
        .map(|p| p.terminal().map(|t| t.program.clone()))
        .collect()
}

fn item(path: &str, line: Option<u32>, note: &str) -> Item {
    Item {
        path: path.into(),
        line,
        note: note.into(),
    }
}

#[test]
fn versions_select_rule_sets() {
    assert_eq!(upstream_version("2:0.14.0-2ubuntu3"), "0.14.0");
    assert_eq!(upstream_version("0.14.4"), "0.14.4");
    assert_eq!(upstream_version("x:1.0-1"), "x:1.0");
    for (version, rules, print_id) in [
        (Some("0~20230318-1"), RuleSet::Snapshot, false),
        (Some("0.12.3-1"), RuleSet::Middle, false),
        (Some("0.9"), RuleSet::Middle, false),
        (Some("0.13.0-1"), RuleSet::Middle, true),
        (Some("0.14"), RuleSet::Middle, true),
        (Some("0.14.0-1ubuntu0.1"), RuleSet::Middle, true),
        (Some("2:0.14.0-2ubuntu3"), RuleSet::Middle, true),
        (Some("0.14.1"), RuleSet::Newest, true),
        (Some("0.14.4-1"), RuleSet::Newest, true),
        (Some("1.0+ds-2"), RuleSet::Newest, true),
        (None, RuleSet::Newest, true),
    ] {
        assert_eq!(RuleSet::of(version), rules, "{version:?}");
        assert_eq!(has_print_id(version), print_id, "{version:?}");
    }
}

#[test]
fn paths_normalize_and_words() {
    assert_eq!(normalize("/usr/bin/../lib/./x"), "/usr/lib/x");
    assert_eq!(normalize("/../x"), "/x");
    assert_eq!(LaunchPath::SuperEnter.words(), "Super+Enter");
    assert_eq!(LaunchPath::Ilia.words(), "ilia");
    assert_eq!(LaunchPath::Glib.words(), "a Terminal=true application");
    assert_eq!(LaunchPath::Glib.scope(), Scope::Session);
    assert_eq!(LaunchPath::Ilia.scope(), Scope::WindowManager);
}

#[test]
fn list_lines() {
    let pick = |raw, rules| match parse_line(raw, rules) {
        Some((Line::Pick { id, action }, text)) => Some((id, action, text)),
        _ => None,
    };
    assert!(parse_line("", RuleSet::Newest).is_none());
    assert!(parse_line("  # comment", RuleSet::Newest).is_none());
    assert!(parse_line("/execarg_default:x:-e", RuleSet::Newest).is_none());
    assert!(matches!(
        parse_line(" -foot.desktop ", RuleSet::Middle),
        Some((Line::Sign { plus: false, .. }, _))
    ));
    assert!(matches!(
        parse_line("+foot.desktop", RuleSet::Middle),
        Some((Line::Sign { plus: true, .. }, _))
    ));
    assert_eq!(
        pick("  a.desktop:new-window ", RuleSet::Newest),
        Some((
            "a.desktop".into(),
            Some("new-window".into()),
            "a.desktop:new-window".into()
        ))
    );
    assert_eq!(
        pick("a.desktop # why", RuleSet::Snapshot),
        Some(("a.desktop".into(), None, "a.desktop".into()))
    );
    assert_eq!(
        pick("-a.desktop:x", RuleSet::Snapshot),
        Some(("-a.desktop:x".into(), None, "-a.desktop:x".into()))
    );
    assert!(parse_line("   # only", RuleSet::Snapshot).is_none());
}

#[test]
fn malformed_list_lines_do_not_pick_or_exclude_entries() {
    let tree = helper("0.14.0-1");
    launchers(&tree, XTE);
    terminal(&tree, "kitty.desktop", "kitty");
    tree.file(
        LIST,
        concat!(
            "kitty\n",
            ".desktop\n",
            "bad/id.desktop\n",
            "kitty.desktop:new_window\n",
            "+\n",
            "+.desktop\n",
            "-bad/id.desktop\n",
            "-kitty.desktop:new:window\n",
            "kitty.desktop\n",
        ),
    );

    let all = terminals(&tree);
    let resolved = session(&all, Session::I3).wm_resolution.as_ref().unwrap();
    assert!(resolved.skipped.is_empty(), "{resolved:?}");
    assert!(matches!(
        &resolved.settled,
        Settled::Picked(at, entry)
            if *at == item(LIST, Some(9), "kitty.desktop") && entry.id == "kitty.desktop"
    ));
}

#[test]
fn a_listed_action_needs_its_own_exec() {
    let tree = helper("0.14.4-1");
    launchers(&tree, XTE);
    program(&tree, "/usr/bin/kitty");
    entry(
        &tree,
        APPS,
        "kitty.desktop",
        "kitty",
        "Categories=TerminalEmulator;\nActions=new-window;\n\n[Desktop Action new-window]\nName=New Window\n",
    );
    tree.file(LIST, "kitty.desktop:new-window\nkitty.desktop\n");

    let all = terminals(&tree);
    let resolved = session(&all, Session::I3).wm_resolution.as_ref().unwrap();
    assert_eq!(
        resolved.skipped,
        [Skipped {
            path: LIST.into(),
            line: 1,
            text: "kitty.desktop:new-window".into(),
            reason: "try-exec",
        }]
    );
    assert!(matches!(
        &resolved.settled,
        Settled::Picked(at, entry)
            if *at == item(LIST, Some(2), "kitty.desktop") && entry.action.is_none()
    ));
}

#[test]
fn execarg_mode_uses_the_environment_then_the_first_directive() {
    let tree = helper("0.14.4-1");
    launchers(&tree, XTE);
    terminal(&tree, "kitty.desktop", "kitty");
    let dist_list = "/usr/share/xdg-terminal-exec/xdg-terminals.list";
    tree.file(dist_list, "/execarg_compat\nkitty.desktop\n");
    let profile = "/home/user/.profile";
    for (environment, local_list, picked) in [
        ("", "", true),
        ("", "/execarg_strict\n", false),
        ("export XTE_EXECARG_COMPAT=\n", "/execarg_strict\n", false),
        ("export XTE_EXECARG_COMPAT=YES\n", "/execarg_strict\n", true),
        ("export XTE_EXECARG_COMPAT=false\n", "", false),
    ] {
        tree.file(profile, environment).file(LIST, local_list);
        let all = terminals(&tree);
        let resolved = session(&all, Session::I3).wm_resolution.as_ref().unwrap();
        if picked {
            assert!(matches!(
                &resolved.settled,
                Settled::Picked(at, entry)
                    if *at == item(dist_list, Some(2), "kitty.desktop")
                        && entry.id == "kitty.desktop"
            ));
            assert!(resolved.skipped.is_empty());
        } else {
            assert_eq!(resolved.settled, Settled::Nothing, "{environment:?}");
            assert_eq!(
                resolved.skipped,
                [Skipped {
                    path: dist_list.into(),
                    line: 2,
                    text: "kitty.desktop".into(),
                    reason: "no-execarg",
                }]
            );
        }
    }

    tree.file(profile, "export XTE_EXECARG_COMPAT=$(choose-mode)\n");
    let all = terminals(&tree);
    let resolved = session(&all, Session::I3).wm_resolution.as_ref().unwrap();
    assert_eq!(resolved.settled, Settled::Unjudged);
    assert!(resolved.skipped.is_empty());
}

#[test]
fn strict_execarg_fallback_requires_a_current_key() {
    let tree = helper("0.14.4-1");
    launchers(&tree, XTE);
    terminal(&tree, "kitty.desktop", "kitty");
    for (id, key) in [
        ("legacy.desktop", "X-ExecArg"),
        ("current.desktop", "X-TerminalArgExec"),
    ] {
        entry(
            &tree,
            APPS,
            id,
            "kitty",
            &format!("Categories=TerminalEmulator;\n{key}=-e\n"),
        );
    }
    tree.file(LIST, "/execarg_strict\nlegacy.desktop\n");
    let all = terminals(&tree);
    let resolved = session(&all, Session::I3).wm_resolution.as_ref().unwrap();
    assert!(matches!(&resolved.settled, Settled::Fallback(entry) if entry.id == "current.desktop"));
    assert_eq!(
        resolved.skipped,
        [Skipped {
            path: LIST.into(),
            line: 2,
            text: "legacy.desktop".into(),
            reason: "no-execarg",
        }]
    );

    // An empty setting without a directive allows legacy keys but not defaults.
    tree.file("/home/user/.profile", "export XTE_EXECARG_COMPAT=\n")
        .file(LIST, "");
    std::fs::remove_file(tree.path("/usr/share/applications/current.desktop")).unwrap();
    let all = terminals(&tree);
    let resolved = session(&all, Session::I3).wm_resolution.as_ref().unwrap();
    assert!(matches!(&resolved.settled, Settled::Fallback(entry) if entry.id == "legacy.desktop"));
    assert!(resolved.skipped.is_empty());
}

#[test]
fn super_enter_through_the_alternative() {
    let tree = tree("");
    launchers(&tree, "/usr/bin/x-terminal-emulator");
    alternative(&tree, "/usr/bin/ptyxis");
    let all = terminals(&tree);
    for s in [Session::I3, Session::Sway] {
        let t = session(&all, s)
            .path(LaunchPath::SuperEnter)
            .terminal()
            .unwrap()
            .clone();
        assert_eq!(
            t.evidence,
            [
                item(ALTERNATIVE, None, "/usr/bin/ptyxis"),
                item("/usr/bin/ptyxis", None, "ptyxis")
            ]
        );
        assert_eq!(t.cause, Cause::Alternative);
        assert!(t.is_single_instance());
        assert!(!t.is_wayland_only());
    }
    // ilia's fourth source and GLib's list (no helper, no GLib terminal).
    let i3 = session(&all, Session::I3);
    assert_eq!(
        i3.path(LaunchPath::Ilia).terminal().unwrap().program,
        "ptyxis"
    );
    assert_eq!(i3.path(LaunchPath::Glib).outcome, Outcome::Nothing);
    assert!(i3.resolutions.is_empty());
    assert!(i3.wm_resolution.is_none());
}

#[test]
fn a_broken_alternative_ends_at_nothing() {
    // Unregistered: the administrative file lists another program.
    let tree = tree("");
    launchers(&tree, "x-terminal-emulator");
    alternative(&tree, "/usr/bin/ptyxis");
    program(&tree, "/usr/bin/other");
    tree.file(
        "/var/lib/dpkg/alternatives/x-terminal-emulator",
        "auto\n/usr/bin/x-terminal-emulator\n\n/usr/bin/other\n40\n\n",
    );
    let all = terminals(&tree);
    assert_eq!(programs_of(&all, Session::I3), [None, None, None]);
    // Registered: fine.
    tree.file(
        "/var/lib/dpkg/alternatives/x-terminal-emulator",
        "auto\n/usr/bin/x-terminal-emulator\n\n/usr/bin/ptyxis\n40\n\n",
    );
    let all = terminals(&tree);
    assert_eq!(programs_of(&all, Session::I3)[0].as_deref(), Some("ptyxis"));
    // Not executable: the link resolves, but nothing can start it.
    std::fs::remove_file(tree.path("/var/lib/dpkg/alternatives/x-terminal-emulator")).unwrap();
    std::fs::set_permissions(
        tree.path("/usr/bin/ptyxis"),
        std::fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    let all = terminals(&tree);
    assert_eq!(programs_of(&all, Session::I3), [None, None, None]);
}

#[test]
fn the_alternative_is_followed_through_relative_links() {
    let tree = tree("");
    launchers(&tree, "/usr/local/bin/term");
    program(&tree, "/usr/bin/kitty");
    tree.link(ALTERNATIVE, "/usr/bin/kitty").link(
        "/usr/local/bin/term",
        "../../../etc/alternatives/x-terminal-emulator",
    );
    let all = terminals(&tree);
    let t = session(&all, Session::I3)
        .path(LaunchPath::SuperEnter)
        .terminal()
        .unwrap()
        .clone();
    assert_eq!(t.cause, Cause::Alternative);
    assert_eq!(t.program, "kitty");
    // A dangling alternative behind an existing link: resolve finds no
    // program at all.
    std::fs::remove_file(tree.path("/usr/bin/kitty")).unwrap();
    let all = terminals(&tree);
    assert_eq!(
        session(&all, Session::I3)
            .path(LaunchPath::SuperEnter)
            .outcome,
        Outcome::Nothing
    );
}

#[test]
fn alternative_checks_on_a_link_that_resolves_to_a_canonical_target() {
    let tree = tree("");
    let fs = RootFs::new(tree.root()).unwrap();
    let inputs = Inputs::read(&Context::new(fs)).unwrap();
    let resolver = Resolver::new(&inputs);
    // No link at the alternative: not through it.
    program(&tree, "/usr/bin/kitty");
    assert!(matches!(
        resolver.alternative("/usr/bin/kitty").unwrap(),
        Alternative::NotThrough
    ));
    // The alternative's own path, dangling.
    tree.link(ALTERNATIVE, "/nowhere");
    assert!(matches!(
        resolver.alternative(ALTERNATIVE).unwrap(),
        Alternative::Broken
    ));
}

#[test]
fn rpm_systems_have_no_alternative() {
    let tree = TempTree::new();
    let db = rpm_database(&[
        Rpm::regolith("regolith-session-flashback"),
        Rpm::regolith("regolith-session-sway"),
        Rpm {
            version: "0.14.4".into(),
            ..Rpm::new(HELPER)
        },
    ]);
    tree.file("/usr/lib/sysimage/rpm/rpmdb.sqlite", db)
        .file("/etc/os-release", "ID=fedora\nVERSION_ID=44\n")
        .file("/etc/passwd", passwd())
        .dir(HOME);
    launchers(&tree, "x-terminal-emulator");
    alternative(&tree, "/usr/bin/ptyxis");
    program(&tree, XTE);
    let all = terminals(&tree);
    let t = session(&all, Session::I3)
        .path(LaunchPath::SuperEnter)
        .terminal()
        .unwrap()
        .clone();
    // The program itself is the terminal: a plain program named
    // x-terminal-emulator, found through its link.
    assert_eq!(t.program, "x-terminal-emulator");
    assert_eq!(t.cause, Cause::Default);
    assert_eq!(
        t.evidence[0],
        item(
            "/usr/share/regolith/common/config.d/15_base_launchers",
            Some(1),
            "x-terminal-emulator"
        )
    );
}

#[test]
fn super_enter_takes_the_resource_then_the_default() {
    let tree = tree("");
    launchers(&tree, "\"/usr/bin/kitty\" -1");
    program(&tree, "/usr/bin/kitty");
    program(&tree, "/usr/bin/foot");
    let all = terminals(&tree);
    let t = session(&all, Session::I3)
        .path(LaunchPath::SuperEnter)
        .terminal()
        .unwrap()
        .clone();
    assert_eq!(t.program, "kitty");
    assert_eq!(t.words, ["/usr/bin/kitty", "-1"]);
    assert_eq!(t.evidence[0].note, "\"/usr/bin/kitty\" -1");
    // A resource line wins in both sessions.
    tree.file(
        "/home/user/.config/regolith3/Xresources",
        "wm.program.terminal: foot\n",
    );
    let all = terminals(&tree);
    for s in [Session::I3, Session::Sway] {
        let t = session(&all, s)
            .path(LaunchPath::SuperEnter)
            .terminal()
            .unwrap()
            .clone();
        assert_eq!(t.cause, Cause::Resource);
        assert_eq!(
            t.evidence,
            [
                item("/home/user/.config/regolith3/Xresources", Some(1), "foot"),
                item("/usr/bin/foot", None, "foot")
            ]
        );
        assert!(t.is_wayland_only());
    }
    // Without a home, the user's file is not read.
    let all = evaluated(&tree, false);
    assert_eq!(programs_of(&all, Session::I3)[0].as_deref(), Some("kitty"));
}

#[test]
fn super_enter_ends_at_nothing_or_is_unjudged() {
    // Nothing declares the key.
    let tree = tree("");
    for wm in ["i3", "sway"] {
        tree.file(&format!("/etc/regolith/{wm}/config"), "# empty\n");
    }
    let all = terminals(&tree);
    assert_eq!(
        session(&all, Session::I3)
            .path(LaunchPath::SuperEnter)
            .outcome,
        Outcome::Nothing
    );
    // A missing program.
    launchers(&tree, "/opt/gone");
    let all = terminals(&tree);
    assert_eq!(
        session(&all, Session::I3)
            .path(LaunchPath::SuperEnter)
            .outcome,
        Outcome::Nothing
    );
    // An empty value.
    launchers(&tree, "\"\"");
    let all = terminals(&tree);
    assert_eq!(
        session(&all, Session::I3)
            .path(LaunchPath::SuperEnter)
            .outcome,
        Outcome::Nothing
    );
    // A variable in the program word.
    launchers(&tree, "$HOME/bin/term");
    let all = terminals(&tree);
    assert_eq!(
        session(&all, Session::I3)
            .path(LaunchPath::SuperEnter)
            .outcome,
        Outcome::Unjudged
    );
    // A PATH the model cannot follow.
    launchers(&tree, "kitty");
    tree.file("/home/user/.profile", "export PATH=$(pick)\n");
    let all = terminals(&tree);
    let i3 = session(&all, Session::I3);
    assert_eq!(i3.path(LaunchPath::SuperEnter).outcome, Outcome::Unjudged);
    assert_eq!(i3.path(LaunchPath::Ilia).outcome, Outcome::Unjudged);
    assert_eq!(i3.path(LaunchPath::Glib).outcome, Outcome::Unjudged);
}

#[test]
fn helper_picks_from_the_lists_in_priority_order() {
    let tree = helper("0.14.4-1");
    launchers(&tree, "xdg-terminal-exec");
    terminal(&tree, "org.gnome.Terminal.desktop", "gnome-terminal");
    terminal(&tree, "kitty.desktop", "kitty");
    ptyxis(&tree);
    tree.file(
        "/usr/share/xdg-terminal-exec/gnome-xdg-terminals.list",
        "org.gnome.Ptyxis.desktop:new-window\n",
    )
    .file(
        "/home/user/.config/sway-xdg-terminals.list",
        "kitty.desktop\n",
    )
    // Lists in XDG_DATA_HOME are not read.
    .file(
        "/home/user/.local/share/xdg-terminal-exec/xdg-terminals.list",
        "org.gnome.Terminal.desktop\n",
    );
    let all = terminals(&tree);
    let i3 = session(&all, Session::I3);
    let t = i3.path(LaunchPath::SuperEnter).terminal().unwrap().clone();
    assert_eq!(t.cause, Cause::List);
    assert_eq!(
        t.evidence,
        [
            item(
                "/usr/share/xdg-terminal-exec/gnome-xdg-terminals.list",
                Some(1),
                "org.gnome.Ptyxis.desktop:new-window"
            ),
            item(
                "/usr/share/applications/org.gnome.Ptyxis.desktop",
                Some(10),
                "org.gnome.Ptyxis.desktop:new-window"
            ),
        ]
    );
    assert!(!t.is_single_instance());
    assert!(
        i3.wm_resolution
            .as_ref()
            .unwrap()
            .entry()
            .unwrap()
            .is_new_window()
    );
    assert!(i3.wm_resolution.as_ref().unwrap().is_defined());
    let sway = session(&all, Session::Sway);
    assert_eq!(
        sway.path(LaunchPath::SuperEnter)
            .terminal()
            .unwrap()
            .program,
        "kitty"
    );
    assert_eq!(
        sway.path(LaunchPath::Ilia).terminal().unwrap().program,
        "kitty"
    );
    assert_eq!(
        sway.path(LaunchPath::Glib).terminal().unwrap().program,
        "kitty"
    );
    assert_eq!(sway.path(LaunchPath::Ilia).consulted.as_deref(), Some(XTE));
    assert_eq!(
        sway.resolution(Scope::Session).unwrap().entry().unwrap().id,
        "kitty.desktop"
    );
    // An explicit pick of plain Ptyxis is single-instance.
    tree.file(
        "/home/user/.config/xdg-terminals.list",
        "org.gnome.Ptyxis.desktop\n",
    );
    let all = terminals(&tree);
    let t = session(&all, Session::I3)
        .path(LaunchPath::SuperEnter)
        .terminal()
        .unwrap()
        .clone();
    assert!(t.is_single_instance());
    assert_eq!(t.entry.unwrap().label(), "org.gnome.Ptyxis.desktop");
}

#[test]
fn skip_reasons_and_the_first_sign() {
    let tree = helper("0.14.0-1ubuntu0.1");
    launchers(&tree, XTE);
    terminal(&tree, "foot.desktop", "foot");
    terminal(&tree, "org.gnome.Terminal.desktop", "gnome-terminal");
    entry(
        &tree,
        APPS,
        "hidden.desktop",
        "gnome-terminal",
        "Categories=TerminalEmulator;\nHidden=true\n",
    );
    entry(
        &tree,
        APPS,
        "editor.desktop",
        "gnome-terminal",
        "Categories=Utility;\n",
    );
    entry(&tree, APPS, "nocat.desktop", "gnome-terminal", "");
    entry(
        &tree,
        APPS,
        "tryexec.desktop",
        "gnome-terminal",
        "Categories=TerminalEmulator;\nTryExec=gone\n",
    );
    entry(
        &tree,
        APPS,
        "noexec.desktop",
        "gone-program",
        "Categories=TerminalEmulator;\n",
    );
    tree.file(
        &format!("{APPS}/blank.desktop"),
        "[Desktop Entry]\nType=Application\nCategories=TerminalEmulator;\n",
    );
    entry(
        &tree,
        APPS,
        "noact.desktop",
        "gnome-terminal",
        "Categories=TerminalEmulator;\nActions=new-window;\n",
    );
    entry(
        &tree,
        APPS,
        "emptyexec.desktop",
        "",
        "Categories=TerminalEmulator;\n",
    );
    tree.file(
        LIST,
        "-foot.desktop\ngone.desktop\nhidden.desktop\neditor.desktop\nnocat.desktop\ntryexec.desktop\nnoexec.desktop\nblank.desktop\nnoact.desktop:bogus\nnoact.desktop:new-window\nemptyexec.desktop\nfoot.desktop\norg.gnome.Terminal.desktop\nlate.desktop\n",
    );
    tree.file("/etc/xdg/xdg-terminals.list", "+foot.desktop\n");
    let all = terminals(&tree);
    let resolved = session(&all, Session::I3).wm_resolution.clone().unwrap();
    let reasons: Vec<(u32, &str)> = resolved
        .skipped
        .iter()
        .map(|s| (s.line, s.reason))
        .collect();
    assert_eq!(
        reasons,
        [
            (2, "missing"),
            (3, "hidden"),
            (4, "not-terminal"),
            (5, "not-terminal"),
            (6, "try-exec"),
            (7, "try-exec"),
            (8, "try-exec"),
            (9, "no-action"),
            (10, "try-exec"),
            (11, "try-exec"),
            (12, "excluded"),
        ]
    );
    assert_eq!(resolved.skipped[0].item(), item(LIST, Some(2), "missing"));
    assert_eq!(resolved.skipped[0].text, "gone.desktop");
    assert_eq!(resolved.entry().unwrap().id, "org.gnome.Terminal.desktop");
    // 0.14.1 and newer pick the excluded id.
    let status = std::fs::read_to_string(tree.path("/var/lib/dpkg/status")).unwrap();
    tree.file(
        "/var/lib/dpkg/status",
        status.replace("0.14.0-1ubuntu0.1", "0.14.1-1"),
    );
    let all = terminals(&tree);
    let resolved = session(&all, Session::I3).wm_resolution.clone().unwrap();
    assert_eq!(resolved.entry().unwrap().id, "foot.desktop");
    assert_eq!(resolved.skipped.len(), 10);
}

#[test]
fn the_fallback_takes_the_first_directory_with_candidates() {
    let tree = helper("0.14.4-1");
    launchers(&tree, XTE);
    terminal(&tree, "kitty.desktop", "kitty");
    terminal(&tree, "foot.desktop", "foot");
    // Only in KDE: not a candidate; excluded: not a candidate either.
    entry(
        &tree,
        APPS,
        "konsole.desktop",
        "kitty",
        "Categories=TerminalEmulator;\nOnlyShowIn=KDE;\n",
    );
    tree.file("/etc/xdg/xdg-terminals.list", "-foot.desktop\n");
    let all = terminals(&tree);
    let t = session(&all, Session::I3)
        .path(LaunchPath::SuperEnter)
        .terminal()
        .unwrap()
        .clone();
    assert_eq!(t.cause, Cause::Fallback);
    assert_eq!(t.evidence[0], item(XTE, None, "fallback"));
    assert_eq!(t.program, "kitty");
    // The user's own folder comes first, a subfolder file maps to an id.
    program(&tree, "/usr/bin/alacritty");
    entry(
        &tree,
        "/home/user/.local/share/applications/sub",
        "alacritty.desktop",
        "alacritty",
        "Categories=TerminalEmulator;\n",
    );
    let all = terminals(&tree);
    let entry = session(&all, Session::I3)
        .wm_resolution
        .clone()
        .unwrap()
        .entry()
        .unwrap()
        .clone();
    assert_eq!(entry.id, "sub-alacritty.desktop");
    assert_eq!(
        entry.file,
        "/home/user/.local/share/applications/sub/alacritty.desktop"
    );
}

#[test]
fn undefined_and_nothing() {
    let tree = helper("0.14.4-1");
    launchers(&tree, XTE);
    terminal(&tree, "kitty.desktop", "kitty");
    terminal(&tree, "alacritty.desktop", "alacritty");
    let all = terminals(&tree);
    let i3 = session(&all, Session::I3);
    match &i3.path(LaunchPath::SuperEnter).outcome {
        Outcome::Undefined { script, candidates } => {
            assert_eq!(script, XTE);
            let ids: Vec<&str> = candidates.iter().map(|c| c.id.as_str()).collect();
            assert_eq!(ids, ["alacritty.desktop", "kitty.desktop"]);
        }
        other => panic!("{other:?}"),
    }
    // ilia's third source does not apply to an undefined result; GLib
    // reaches the helper.
    let ilia = i3.path(LaunchPath::Ilia);
    assert!(matches!(ilia.outcome, Outcome::Undefined { .. }));
    assert_eq!(ilia.reached.as_deref(), Some(XTE));
    assert!(!i3.wm_resolution.as_ref().unwrap().is_defined());
    // No terminal at all.
    for id in ["kitty.desktop", "alacritty.desktop"] {
        std::fs::remove_file(tree.path(&format!("{APPS}/{id}"))).unwrap();
    }
    let all = terminals(&tree);
    let i3 = session(&all, Session::I3);
    assert_eq!(i3.path(LaunchPath::SuperEnter).outcome, Outcome::Nothing);
    assert_eq!(
        i3.path(LaunchPath::SuperEnter).reached.as_deref(),
        Some(XTE)
    );
    assert_eq!(
        i3.resolution(Scope::WindowManager).unwrap().settled,
        Settled::Nothing
    );
}

#[test]
fn unknown_variables_leave_the_resolution_unjudged() {
    let tree = helper("0.14.4-1");
    launchers(&tree, XTE);
    terminal(&tree, "kitty.desktop", "kitty");
    tree.file("/home/user/.profile", "export XDG_DATA_DIRS=$(pick)\n");
    let all = terminals(&tree);
    let i3 = session(&all, Session::I3);
    assert_eq!(i3.path(LaunchPath::SuperEnter).outcome, Outcome::Unjudged);
    assert_eq!(i3.path(LaunchPath::Ilia).outcome, Outcome::Unjudged);
    // The sway session does not read ~/.profile through its login shell
    // here only when bash finds no profile of its own: it reads it too.
    tree.file(
        "/home/user/.profile",
        "export XDG_CURRENT_DESKTOP=$(pick)\n",
    );
    let all = terminals(&tree);
    assert_eq!(
        session(&all, Session::I3).path(LaunchPath::Glib).outcome,
        Outcome::Unjudged
    );
}

#[test]
fn ilia_validates_terminal_and_the_resource() {
    let tree = tree("");
    launchers(&tree, "/usr/bin/kitty");
    program(&tree, "/usr/bin/kitty");
    program(&tree, "/usr/bin/foot");
    tree.dir("/usr/bin/a-dir");
    let env = "/home/user/.config/environment.d/50-term.conf";
    let cases = [
        ("foot", None),
        ("/usr/bin/foot", None),
        ("kitty -1", Some("whitespace")),
        ("local/bin/kitty", Some("relative")),
        ("gone", Some("not-on-path")),
        ("/usr/bin/a-dir", Some("not-executable")),
        ("/usr/bin/gone", Some("not-executable")),
    ];
    for (value, reason) in cases {
        tree.file(env, format!("TERMINAL={value}\n"));
        let all = terminals(&tree);
        let i3 = session(&all, Session::I3);
        let ilia = i3.path(LaunchPath::Ilia);
        match reason {
            None => {
                let ilia = ilia.terminal().unwrap();
                assert_eq!(ilia.program, "foot", "{value}");
                assert_eq!(ilia.cause, Cause::Environment);
                assert_eq!(ilia.evidence[0], item(env, Some(1), value));
                assert!(i3.ignored.is_none());
            }
            Some(reason) => {
                let ignored = i3.ignored.clone().unwrap();
                assert_eq!(ignored.reason, reason, "{value}");
                assert_eq!(ignored.item, item(env, Some(1), reason));
                assert_eq!(ignored.value, value);
                // No other source: no resource line, no helper, no
                // alternative, and nothing of GLib's list.
                assert_eq!(ilia.outcome, Outcome::Nothing, "{value}");
            }
        }
    }
    // An empty value is absent.
    tree.file(env, "TERMINAL=\n");
    let all = terminals(&tree);
    assert!(session(&all, Session::I3).ignored.is_none());
}

#[test]
fn ilia_without_terminal_uses_a_supplied_resource_only() {
    let tree = tree("");
    launchers(&tree, "/usr/bin/foot");
    program(&tree, "/usr/bin/foot");
    program(&tree, "/usr/bin/kgx");
    let all = terminals(&tree);
    let i3 = session(&all, Session::I3);
    // The default never reaches ilia: GLib's list gives kgx.
    let ilia = i3.path(LaunchPath::Ilia).terminal().unwrap().clone();
    assert_eq!(ilia.evidence, [item("/usr/bin/kgx", None, "kgx")]);
    assert_eq!(ilia.cause, Cause::GlibList);
    // A supplied, valid resource is taken.
    tree.file(
        "/home/user/.config/regolith3/Xresources",
        "wm.program.terminal: /usr/bin/foot\n",
    );
    let all = terminals(&tree);
    let ilia = session(&all, Session::I3)
        .path(LaunchPath::Ilia)
        .terminal()
        .unwrap()
        .clone();
    assert_eq!(ilia.cause, Cause::Resource);
    assert_eq!(ilia.words, ["/usr/bin/foot"]);
    // One with options is passed over silently.
    tree.file(
        "/home/user/.config/regolith3/Xresources",
        "wm.program.terminal: foot --server\n",
    );
    let all = terminals(&tree);
    let i3 = session(&all, Session::I3);
    assert_eq!(i3.path(LaunchPath::Ilia).terminal().unwrap().program, "kgx");
    assert!(i3.ignored.is_none());
    // Super+Enter takes it; its words name no new window.
    let t = i3.path(LaunchPath::SuperEnter).terminal().unwrap().clone();
    assert_eq!(t.words, ["foot", "--server"]);
}

#[test]
fn ilia_with_an_unknown_terminal_is_unjudged() {
    let tree = tree("");
    launchers(&tree, "/usr/bin/kitty");
    program(&tree, "/usr/bin/kitty");
    tree.file("/home/user/.xprofile", "export TERMINAL=$(pick)\n");
    let all = terminals(&tree);
    let i3 = session(&all, Session::I3);
    assert_eq!(i3.path(LaunchPath::Ilia).outcome, Outcome::Unjudged);
    assert!(i3.ignored.is_none());
}

#[test]
fn ilia_third_source_needs_print_id_and_a_defined_entry() {
    for (version, expected) in [("0.12.3-1", "ptyxis"), ("0.13.0-1", "kitty")] {
        let tree = helper(version);
        launchers(&tree, "/usr/bin/x-terminal-emulator");
        alternative(&tree, "/usr/bin/ptyxis");
        terminal(&tree, "kitty.desktop", "kitty");
        tree.file(LIST, "kitty.desktop\n");
        let all = terminals(&tree);
        let i3 = session(&all, Session::I3);
        let ilia = i3.path(LaunchPath::Ilia);
        assert_eq!(ilia.terminal().unwrap().program, expected, "{version}");
        assert_eq!(ilia.consulted.is_some(), version != "0.12.3-1");
    }
}

#[test]
fn ilia_fourth_source_without_the_alternative() {
    let tree = tree("");
    launchers(&tree, "/usr/bin/kitty");
    program(&tree, "/usr/bin/kitty");
    program(&tree, "/usr/bin/x-terminal-emulator");
    let all = terminals(&tree);
    let ilia = session(&all, Session::I3)
        .path(LaunchPath::Ilia)
        .terminal()
        .unwrap()
        .clone();
    assert_eq!(ilia.program, "x-terminal-emulator");
    assert_eq!(
        ilia.evidence,
        [item(
            "/usr/bin/x-terminal-emulator",
            None,
            "x-terminal-emulator"
        )]
    );
    // A broken alternative behind it: nothing.
    std::fs::remove_file(tree.path("/usr/bin/x-terminal-emulator")).unwrap();
    program(&tree, "/usr/bin/ptyxis");
    tree.link(ALTERNATIVE, "/usr/bin/ptyxis")
        .link("/usr/bin/x-terminal-emulator", ALTERNATIVE)
        .file(
            "/var/lib/dpkg/alternatives/x-terminal-emulator",
            "auto\n/usr/bin/x-terminal-emulator\n\n/usr/bin/other\n40\n\n",
        );
    let all = terminals(&tree);
    assert_eq!(
        session(&all, Session::I3).path(LaunchPath::Ilia).outcome,
        Outcome::Nothing
    );
}

#[test]
fn snapshot_rules() {
    let tree = helper("0~20230318-1");
    launchers(&tree, XTE);
    program(&tree, "/usr/bin/foot");
    tree.file(
        "/usr/share/xdg-terminals/foot.desktop",
        "[Desktop Entry]\nType=Application\nName=foot\nExec=foot\n",
    )
    .file(
        "/usr/share/xdg-terminals/kde.desktop",
        "[Desktop Entry]\nType=Application\nName=k\nExec=foot\nOnlyShowIn=KDE;\n",
    )
    .file(
        "/usr/share/xdg-terminals/hidden.desktop",
        "[Desktop Entry]\nType=Application\nName=h\nExec=foot\nHidden=true\n",
    )
    .file(
        "/usr/share/xdg-terminals/tryexec.desktop",
        "[Desktop Entry]\nType=Application\nName=t\nExec=foot\nTryExec=gone\n",
    )
    // Data-directory lists do not exist yet.
    .file(
        "/usr/share/xdg-terminal-exec/xdg-terminals.list",
        "foot.desktop\n",
    )
    .file(
        "/etc/xdg/xdg-terminals.list",
        "-foot.desktop\nhidden.desktop\ntryexec.desktop\nkde.desktop # KDE only\n",
    );
    let all = terminals(&tree);
    let i3 = session(&all, Session::I3);
    let resolved = i3.resolution(Scope::WindowManager).unwrap().clone();
    assert_eq!(resolved.rules, RuleSet::Snapshot);
    // No xterm: nothing.
    assert_eq!(resolved.settled, Settled::Nothing);
    assert_eq!(resolved.skipped.len(), 4);
    // ilia: no --print-id; GLib reaches the helper.
    assert_eq!(i3.path(LaunchPath::Ilia).consulted, Some(XTE.into()));
    program(&tree, "/usr/bin/xterm");
    let all = terminals(&tree);
    let sway = session(&all, Session::Sway);
    let resolved = sway.resolution(Scope::Session).unwrap().clone();
    let reasons: Vec<(&str, &str)> = resolved
        .skipped
        .iter()
        .map(|s| (s.text.as_str(), s.reason))
        .collect();
    assert_eq!(
        reasons,
        [
            ("-foot.desktop", "missing"),
            ("hidden.desktop", "hidden"),
            ("tryexec.desktop", "try-exec"),
            ("kde.desktop", "not-shown")
        ]
    );
    let t = sway.path(LaunchPath::Glib).terminal().unwrap().clone();
    assert_eq!(
        t.evidence,
        [
            item(XTE, None, "fallback"),
            item("/usr/bin/xterm", None, "xterm")
        ]
    );
    // A pick from the configuration lists, entry in xdg-terminals/.
    tree.file(LIST, "foot.desktop\n");
    let all = terminals(&tree);
    let t = session(&all, Session::Sway)
        .path(LaunchPath::Glib)
        .terminal()
        .unwrap()
        .clone();
    assert_eq!(
        t.evidence[1],
        item(
            "/usr/share/xdg-terminals/foot.desktop",
            Some(4),
            "foot.desktop"
        )
    );
}

#[test]
fn glib_takes_the_first_of_its_list() {
    let tree = tree("");
    launchers(&tree, "/usr/bin/xterm");
    for name in ["xterm", "konsole", "tilix"] {
        program(&tree, &format!("/usr/bin/{name}"));
    }
    let all = terminals(&tree);
    let glib = session(&all, Session::Sway)
        .path(LaunchPath::Glib)
        .terminal()
        .unwrap()
        .clone();
    assert_eq!(glib.evidence, [item("/usr/bin/tilix", None, "tilix")]);
    assert_eq!(glib.cause, Cause::GlibList);
}

#[test]
fn terminal_identity_and_single_instance() {
    let picked = |id: &str, action: Option<&str>, program: &str| Picked {
        id: id.into(),
        action: action.map(Into::into),
        file: "/f".into(),
        line: 1,
        program: program.into(),
    };
    let t = |entry: Option<Picked>, program: &str, words: &[&str]| Terminal {
        evidence: Vec::new(),
        program: program.into(),
        entry,
        words: words.iter().map(|w| (*w).to_owned()).collect(),
        cause: Cause::List,
    };
    assert!(
        t(
            Some(picked(PTYXIS_ID, Some("new-tab"), "ptyxis")),
            "ptyxis",
            &[]
        )
        .is_single_instance()
    );
    assert!(
        !t(
            Some(picked(PTYXIS_ID, Some(NEW_WINDOW), "ptyxis")),
            "ptyxis",
            &[]
        )
        .is_single_instance()
    );
    assert!(t(Some(picked("my.desktop", None, "ptyxis")), "ptyxis", &[]).is_single_instance());
    assert!(!t(None, "ptyxis", &["ptyxis", "--new-window"]).is_single_instance());
    assert!(t(None, "ptyxis", &["ptyxis"]).is_single_instance());
    assert!(!t(None, "kitty", &[]).is_single_instance());
    assert!(t(Some(picked("footclient.desktop", None, "x")), "x", &[]).is_wayland_only());
    assert!(t(None, "footclient", &[]).is_wayland_only());
    assert!(!t(None, "kitty", &[]).is_wayland_only());
    assert_eq!(
        picked("a.desktop", Some("x"), "p").item(),
        item("/f", Some(1), "a.desktop:x")
    );
}

#[test]
fn no_sessions_no_paths() {
    let tree = TempTree::new();
    tree.file("/var/lib/dpkg/status", "");
    let inputs = Inputs::read(&context(&tree, true)).unwrap();
    assert!(evaluate(&inputs, &[]).unwrap().is_empty());
}

#[test]
fn snapshot_stock_configuration_directories() {
    let tree = helper("0~20230318-1");
    program(&tree, "/usr/bin/foot");
    tree.file(
        "/usr/share/xdg-terminals/foot.desktop",
        "[Desktop Entry]\nType=Application\nName=foot\nExec=foot\n",
    )
    .file("/usr/etc/xdg/xdg-terminals.list", "foot.desktop\n");
    let inputs = Inputs::read(&context(&tree, true)).unwrap();
    let mut models = SessionModel::all(&inputs).unwrap();
    for model in &mut models {
        model.env.session.remove("XDG_CONFIG_DIRS");
        let resolved = resolve_helper(&inputs, model, Scope::Session, RuleSet::Snapshot).unwrap();
        assert_eq!(resolved.entry().unwrap().id, "foot.desktop");
        // The newer rule sets do not read /usr/etc/xdg.
        let resolved = resolve_helper(&inputs, model, Scope::Session, RuleSet::Newest).unwrap();
        assert_eq!(resolved.settled, Settled::Nothing);
    }
}

#[test]
fn ilia_values_naming_a_launcher_follow_it() {
    let tree = helper("0.14.0-1");
    launchers(&tree, "/usr/bin/x-terminal-emulator");
    alternative(&tree, "/usr/bin/ptyxis");
    ptyxis(&tree);
    tree.file(
        "/usr/share/xdg-terminal-exec/gnome-xdg-terminals.list",
        "org.gnome.Ptyxis.desktop:new-window\n",
    );
    // The resource the guided fix writes: both paths go through the helper.
    tree.file(
        "/home/user/.config/regolith3/Xresources",
        "wm.program.terminal: /usr/bin/xdg-terminal-exec\n",
    );
    let all = terminals(&tree);
    let i3 = session(&all, Session::I3);
    for path in [LaunchPath::SuperEnter, LaunchPath::Ilia] {
        let result = i3.path(path);
        let t = result.terminal().unwrap();
        assert_eq!(t.program, "ptyxis", "{path:?}");
        assert!(t.entry.as_ref().unwrap().is_new_window());
        assert_eq!(result.consulted.as_deref(), Some(XTE));
    }
    // TERMINAL naming the alternative's link ends at its target.
    tree.file(
        "/home/user/.config/environment.d/50-term.conf",
        "TERMINAL=x-terminal-emulator\n",
    );
    let all = terminals(&tree);
    let t = session(&all, Session::Sway)
        .path(LaunchPath::Ilia)
        .terminal()
        .unwrap()
        .clone();
    assert_eq!(t.cause, Cause::Alternative);
    assert_eq!(t.evidence[0], item(ALTERNATIVE, None, "/usr/bin/ptyxis"));
}

/// The models of a tree, with every scope's `PATH` set by a line the model
/// cannot follow.
fn unknown_path_models(tree: &TempTree) -> (Inputs, Vec<SessionModel>) {
    let inputs = Inputs::read(&context(tree, true)).unwrap();
    let mut models = SessionModel::all(&inputs).unwrap();
    for model in &mut models {
        for vars in [&mut model.env.session, &mut model.env.window_manager] {
            vars.insert(
                "PATH".into(),
                super::super::env::Var {
                    value: Value::Unknown,
                    origin: Vec::new(),
                },
            );
        }
    }
    (inputs, models)
}

#[test]
fn an_unknown_path_leaves_every_lookup_unjudged() {
    let tree = helper("0.14.4-1");
    launchers(&tree, XTE);
    terminal(&tree, "kitty.desktop", "kitty");
    entry(
        &tree,
        APPS,
        "try.desktop",
        "kitty",
        "Categories=TerminalEmulator;\nTryExec=kitty\n",
    );
    let (inputs, models) = unknown_path_models(&tree);
    let resolver = Resolver::new(&inputs);
    for model in &models {
        // The fallback cannot judge its candidates; nor can a pick.
        let fallback = resolve_helper(&inputs, model, Scope::Session, RuleSet::Newest).unwrap();
        assert_eq!(fallback.settled, Settled::Unjudged);
        tree.file(LIST, "try.desktop\n");
        let pick = resolve_helper(&inputs, model, Scope::Session, RuleSet::Newest).unwrap();
        assert_eq!(pick.settled, Settled::Unjudged);
        tree.file(LIST, "kitty.desktop\n");
        let pick = resolve_helper(&inputs, model, Scope::Session, RuleSet::Newest).unwrap();
        assert_eq!(pick.settled, Settled::Unjudged);
        // The snapshot cannot look for xterm.
        tree.file(LIST, "# nothing\n");
        let snapshot = resolve_helper(&inputs, model, Scope::Session, RuleSet::Snapshot).unwrap();
        assert_eq!(snapshot.settled, Settled::Unjudged);
        // ilia's helper source cannot be looked up either.
        let paths = resolver.session(model).unwrap();
        assert_eq!(paths.path(LaunchPath::Ilia).outcome, Outcome::Unjudged);
    }
    // TERMINAL and a resource value name bare programs nobody can look up.
    tree.file(
        "/home/user/.config/environment.d/50-term.conf",
        "TERMINAL=kitty\n",
    );
    let (inputs, models) = unknown_path_models(&tree);
    let resolver = Resolver::new(&inputs);
    for model in &models {
        let paths = resolver.session(model).unwrap();
        assert_eq!(paths.path(LaunchPath::Ilia).outcome, Outcome::Unjudged);
        assert!(paths.ignored.is_none());
    }
    std::fs::remove_file(tree.path("/home/user/.config/environment.d/50-term.conf")).unwrap();
    tree.file(
        "/home/user/.config/regolith3/Xresources",
        "wm.program.terminal: kitty\n",
    );
    let (inputs, models) = unknown_path_models(&tree);
    let resolver = Resolver::new(&inputs);
    for model in &models {
        let paths = resolver.session(model).unwrap();
        assert_eq!(paths.path(LaunchPath::Ilia).outcome, Outcome::Unjudged);
    }
}

#[test]
fn a_try_exec_found_and_the_session_desktops() {
    let tree = helper("0.14.4-1");
    launchers(&tree, XTE);
    program(&tree, "/usr/bin/kitty");
    entry(
        &tree,
        APPS,
        "kitty.desktop",
        "kitty",
        "Categories=TerminalEmulator;\nTryExec=kitty\nOnlyShowIn=Regolith-Wayland;\n",
    );
    let inputs = Inputs::read(&context(&tree, true)).unwrap();
    let mut models = SessionModel::all(&inputs).unwrap();
    for model in &mut models {
        // Unset, the session's desktop names apply.
        model.env.session.remove("XDG_CURRENT_DESKTOP");
        let resolved = resolve_helper(&inputs, model, Scope::Session, RuleSet::Newest).unwrap();
        let wayland = model.spec.session == Session::Sway;
        assert_eq!(
            resolved.entry().is_some(),
            wayland,
            "{:?}",
            model.spec.session
        );
    }
}

#[test]
fn an_empty_x11_resource_runs_nothing() {
    let tree = tree("");
    launchers(&tree, "/usr/bin/kitty");
    program(&tree, "/usr/bin/kitty");
    tree.file(
        "/home/user/.config/regolith3/Xresources",
        "wm.program.terminal:\n",
    );
    let all = terminals(&tree);
    // i3 takes the empty value; for sway it counts as unset.
    assert_eq!(
        session(&all, Session::I3)
            .path(LaunchPath::SuperEnter)
            .outcome,
        Outcome::Nothing
    );
    assert_eq!(
        programs_of(&all, Session::Sway)[0].as_deref(),
        Some("kitty")
    );
}
