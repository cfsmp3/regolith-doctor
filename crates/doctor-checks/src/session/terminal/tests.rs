use std::os::unix::fs::PermissionsExt;

use doctor_core::testutil::TempTree;
use doctor_core::{Check, Context, RootFs};

use super::super::TerminalPaths;
use super::super::fixture::{HOME, context, fixes as proposals, package, regolith, run};
use super::*;

const XRES: &str = "/home/user/.config/regolith3/Xresources";
const LIST: &str = "/home/user/.config/xdg-terminals.list";
const ENV: &str = "/home/user/.config/environment.d/50-term.conf";
const APPS: &str = "/usr/share/applications";
const XTE: &str = "/usr/bin/xdg-terminal-exec";

fn program(tree: &TempTree, path: &str) {
    tree.file(path, "#!/bin/sh\n");
    std::fs::set_permissions(tree.path(path), std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn launchers(tree: &TempTree, default: &str) {
    for wm in ["i3", "sway"] {
        tree.file(
            &format!("/etc/regolith/{wm}/config"),
            format!("include /usr/share/regolith/common/config.d/*\ninclude /usr/share/regolith/{wm}/config.d/*\n"),
        );
    }
    tree.file(
        "/usr/share/regolith/common/config.d/15_base_launchers",
        format!("set_from_resource $wm.program.terminal wm.program.terminal {default}\n"),
    );
}

fn terminal(tree: &TempTree, id: &str, exec: &str) {
    program(tree, &format!("/usr/bin/{exec}"));
    tree.file(
        &format!("{APPS}/{id}"),
        format!(
            "[Desktop Entry]\nType=Application\nName=t\nExec={exec}\nCategories=TerminalEmulator;\n"
        ),
    );
}

fn ptyxis(tree: &TempTree) {
    program(tree, "/usr/bin/ptyxis");
    tree.file(
        &format!("{APPS}/org.gnome.Ptyxis.desktop"),
        "[Desktop Entry]\nType=Application\nName=Ptyxis\nExec=ptyxis\nCategories=TerminalEmulator;\nActions=new-window;\n\n[Desktop Action new-window]\nExec=ptyxis --new-window\n",
    );
}

/// Stock 3.5 on Ubuntu 26.04: the alternative leads to plain Ptyxis,
/// xdg-terminal-exec 0.14.0 picks its new-window action.
fn stock() -> TempTree {
    let tree = regolith(&package("xdg-terminal-exec", "0.14.0-1ubuntu0.1"));
    launchers(&tree, "/usr/bin/x-terminal-emulator");
    ptyxis(&tree);
    program(&tree, XTE);
    tree.link("/etc/alternatives/x-terminal-emulator", "/usr/bin/ptyxis")
        .link(
            "/usr/bin/x-terminal-emulator",
            "/etc/alternatives/x-terminal-emulator",
        )
        .file(
            "/usr/share/xdg-terminal-exec/regolith-xdg-terminals.list",
            "-foot.desktop\n-footclient.desktop\n-foot-server.desktop\n",
        )
        .file(
            "/usr/share/xdg-terminal-exec/gnome-xdg-terminals.list",
            "org.gnome.Ptyxis.desktop:new-window\n",
        )
        .file(
            "/usr/share/xdg-terminal-exec/sway-xdg-terminals.list",
            "org.gnome.Ptyxis.desktop:new-window\n",
        );
    tree
}

/// The helper alone, at a version, as Super+Enter's program.
fn helper(version: &str) -> TempTree {
    let tree = regolith(&package("xdg-terminal-exec", version));
    launchers(&tree, XTE);
    program(&tree, XTE);
    tree
}

fn findings(tree: &TempTree) -> Vec<Finding> {
    run(&TerminalPaths, tree)
}

type Row = (
    Severity,
    Vec<Session>,
    String,
    Vec<(Option<String>, Option<u32>, Option<String>)>,
);

fn rows(found: &[Finding]) -> Vec<Row> {
    found
        .iter()
        .map(|f| {
            (
                f.severity,
                f.sessions.clone(),
                f.message.clone(),
                f.evidence
                    .iter()
                    .map(|e| (e.path.clone(), e.line, e.note.clone()))
                    .collect(),
            )
        })
        .collect()
}

fn ev(path: &str, line: Option<u32>, note: &str) -> (Option<String>, Option<u32>, Option<String>) {
    (Some(path.into()), line, Some(note.into()))
}

fn starting<'r>(rows: &'r [Row], words: &str) -> Vec<&'r Row> {
    rows.iter().filter(|r| r.2.starts_with(words)).collect()
}

#[test]
fn stock_resolute_appends_the_resource() {
    let tree = stock();
    let found = rows(&findings(&tree));
    assert_eq!(found.len(), 2, "{found:#?}");
    for (row, session) in found.iter().zip([Session::I3, Session::Sway]) {
        assert_eq!(row.0, Severity::Warning);
        assert_eq!(row.1, [session]);
        assert!(row.2.starts_with("Super+Enter in the"), "{}", row.2);
        assert!(row.2.contains("without a new-window request"), "{}", row.2);
        assert_eq!(
            row.3,
            [
                ev(
                    "/etc/alternatives/x-terminal-emulator",
                    None,
                    "/usr/bin/ptyxis"
                ),
                ev("/usr/bin/ptyxis", None, "ptyxis")
            ]
        );
    }
    for proposal in proposals(&TerminalPaths, &tree) {
        assert_eq!(
            proposal.repair,
            Repair::Edits(vec![FileEdit {
                path: XRES.into(),
                edit: Edit::Append {
                    line: b"wm.program.terminal: /usr/bin/xdg-terminal-exec\n".to_vec()
                },
            }])
        );
        assert!(
            proposal.finding.fixes[0]
                .summary
                .contains("~/.config/regolith3/Xresources")
        );
    }
}

#[test]
fn an_existing_line_is_spliced_and_other_lines_appended_to() {
    let tree = stock();
    tree.file(XRES, "! mine\nwm.program.files: nautilus\n");
    let edit = &proposals(&TerminalPaths, &tree)[0].repair;
    assert!(
        matches!(edit, Repair::Edits(e) if matches!(&e[0].edit, Edit::Append { .. })),
        "{edit:?}"
    );
    let text = "! mine\nwm.program.terminal: /usr/bin/ptyxis\n";
    tree.file(XRES, text);
    let found = rows(&findings(&tree));
    assert_eq!(found[0].3[0], ev(XRES, Some(2), "/usr/bin/ptyxis"));
    let start = text.find("wm.program").unwrap();
    assert_eq!(
        proposals(&TerminalPaths, &tree)[0].repair,
        Repair::Edits(vec![FileEdit {
            path: XRES.into(),
            edit: Edit::Splice {
                range: start..text.len() - 1,
                expect: b"wm.program.terminal: /usr/bin/ptyxis".to_vec(),
                with: b"wm.program.terminal: /usr/bin/xdg-terminal-exec".to_vec(),
            },
        }])
    );
}

#[test]
fn a_file_with_preprocessor_lines_is_left_to_the_user() {
    let tree = stock();
    tree.file(XRES, "#include \"colors\"\n");
    for proposal in proposals(&TerminalPaths, &tree) {
        assert_eq!(proposal.repair, Repair::None);
        assert!(
            proposal.finding.fixes[0]
                .summary
                .contains("preprocessor lines")
        );
    }
}

#[test]
fn the_single_instance_fix_uses_both_sessions_user_layers() {
    let tree = stock();
    let i3 = "/home/user/.config-i3/regolith3/Xresources";
    let sway = "/home/user/.config-sway/regolith3/Xresources";
    tree.file(
        "/home/user/.xsessionrc",
        "export XDG_CONFIG_HOME=/home/user/.config-i3\n",
    )
    .file(
        "/home/user/.profile",
        "export XDG_CONFIG_HOME=/home/user/.config-sway\n",
    )
    .dir("/etc/X11/Xsession.d")
    .file(i3, "wm.gaps: 1\n")
    .file(sway, "wm.gaps: 2\n");
    let fixes = proposals(&TerminalPaths, &tree);
    assert_eq!(fixes.len(), 2);
    let edits = [i3, sway]
        .into_iter()
        .map(|path| FileEdit {
            path: path.into(),
            edit: Edit::Append {
                line: b"wm.program.terminal: /usr/bin/xdg-terminal-exec\n".to_vec(),
            },
        })
        .collect();
    let expected = Repair::Edits(edits);
    assert!(fixes.iter().all(|p| p.repair == expected), "{fixes:?}");

    tree.file(sway, "#define SMALL_GAPS 2\nwm.gaps: SMALL_GAPS\n");
    let fixes = proposals(&TerminalPaths, &tree);
    assert_eq!(fixes.len(), 2);
    for proposal in fixes {
        assert_eq!(proposal.repair, Repair::None);
        assert!(
            proposal.finding.fixes[0]
                .summary
                .contains("preprocessor lines")
        );
    }
}

#[test]
fn advice_when_a_session_does_not_resolve_to_a_new_window() {
    let tree = stock();
    tree.file(
        "/home/user/.config/regolith-wayland-xdg-terminals.list",
        "org.gnome.Ptyxis.desktop\n",
    );
    let all = proposals(&TerminalPaths, &tree);
    assert_eq!(all.len(), 2);
    for proposal in all {
        assert_eq!(proposal.repair, Repair::None);
        let summary = &proposal.finding.fixes[0].summary;
        assert!(
            summary.contains("org.gnome.Ptyxis.desktop:new-window"),
            "{summary}"
        );
        assert!(
            summary.contains("~/.config/xdg-terminals.list"),
            "{summary}"
        );
    }
    // Without the helper at /usr/bin, and without a home, too.
    let tree = stock();
    std::fs::remove_file(tree.path(XTE)).unwrap();
    assert!(
        proposals(&TerminalPaths, &tree)
            .iter()
            .all(|p| p.repair == Repair::None)
    );
    let tree = stock();
    let cx = Context::new(RootFs::new(tree.root()).unwrap());
    let all = TerminalPaths.fixes(&cx).unwrap();
    assert_eq!(all.len(), 2);
    assert!(all.iter().all(|p| p.repair == Repair::None));
}

#[test]
fn wayland_only_in_the_x11_session() {
    let tree = helper("0.14.4-1");
    terminal(&tree, "foot.desktop", "foot");
    tree.file(LIST, "foot.desktop\n");
    let found = rows(&findings(&tree));
    assert_eq!(found.len(), 3, "{found:#?}");
    for words in ["Super+Enter", "ilia", "a Terminal=true application"] {
        let row = starting(&found, words)[0];
        assert_eq!(row.0, Severity::Error);
        assert_eq!(row.1, [Session::I3]);
        assert_eq!(
            row.3,
            [
                ev(LIST, Some(1), "foot.desktop"),
                ev(&format!("{APPS}/foot.desktop"), Some(4), "foot.desktop")
            ]
        );
    }
    let summaries: Vec<String> = findings(&tree)
        .iter()
        .map(|f| f.fixes[0].summary.clone())
        .collect();
    assert!(
        summaries[0].contains("ahead of `foot.desktop`"),
        "{summaries:?}"
    );
}

#[test]
fn wayland_only_advice_follows_the_cause() {
    // The environment line, for ilia.
    let tree = stock();
    program(&tree, "/usr/bin/foot");
    tree.file(ENV, "TERMINAL=foot\n");
    let all = findings(&tree);
    let error = all.iter().find(|f| f.severity == Severity::Error).unwrap();
    assert!(
        error
            .message
            .starts_with("ilia in the i3 session (X11) ends at `foot`"),
        "{}",
        error.message
    );
    assert!(error.fixes[0].summary.contains("sway/env"));
    // Differences: Super+Enter against ilia in both sessions.
    let infos: Vec<&Finding> = all
        .iter()
        .filter(|f| f.severity == Severity::Info)
        .collect();
    assert_eq!(infos.len(), 2);
    assert!(
        infos[0].message.contains("whereas ilia opens `foot`"),
        "{}",
        infos[0].message
    );
    // The resource line, for Super+Enter and ilia.
    let tree = stock();
    program(&tree, "/usr/bin/foot");
    tree.file(XRES, "wm.program.terminal: /usr/bin/foot\n");
    let all = findings(&tree);
    let errors: Vec<&Finding> = all
        .iter()
        .filter(|f| f.severity == Severity::Error)
        .collect();
    assert_eq!(errors.len(), 2);
    assert!(
        errors[0].fixes[0]
            .summary
            .contains("Set wm.program.terminal at")
    );
    // The alternative.
    let tree = stock();
    program(&tree, "/usr/bin/foot");
    std::fs::remove_file(tree.path("/etc/alternatives/x-terminal-emulator")).unwrap();
    tree.link("/etc/alternatives/x-terminal-emulator", "/usr/bin/foot");
    let all = findings(&tree);
    let error = all.iter().find(|f| f.severity == Severity::Error).unwrap();
    assert!(
        error.fixes[0]
            .summary
            .contains("update-alternatives --config")
    );
    // The fallback.
    let tree = helper("0.14.4-1");
    terminal(&tree, "foot.desktop", "foot");
    let all = findings(&tree);
    let error = all.iter().find(|f| f.severity == Severity::Error).unwrap();
    assert_eq!(error.evidence[0].note.as_deref(), Some("fallback"));
    assert!(
        error.fixes[0]
            .summary
            .contains("regolith-xdg-terminals.list")
    );
    // The binding's default.
    let tree = regolith("");
    launchers(&tree, "foot");
    program(&tree, "/usr/bin/foot");
    let all = findings(&tree);
    let error = all
        .iter()
        .find(|f| f.message.starts_with("Super+Enter"))
        .unwrap();
    assert_eq!(
        error.evidence[0].path.as_deref(),
        Some("/usr/share/regolith/common/config.d/15_base_launchers")
    );
    assert_eq!(error.evidence[0].note.as_deref(), Some("foot"));
}

#[test]
fn an_undefined_fallback_with_foot() {
    let tree = helper("0.14.4-1");
    terminal(&tree, "foot.desktop", "foot");
    terminal(&tree, "org.gnome.Terminal.desktop", "gnome-terminal");
    let found = rows(&findings(&tree));
    let candidates = [
        ev(XTE, None, "fallback"),
        ev(&format!("{APPS}/foot.desktop"), Some(4), "foot.desktop"),
        ev(
            &format!("{APPS}/org.gnome.Terminal.desktop"),
            Some(4),
            "org.gnome.Terminal.desktop",
        ),
    ];
    let errors: Vec<&Row> = found.iter().filter(|r| r.0 == Severity::Error).collect();
    assert_eq!(errors.len(), 3);
    assert!(
        errors
            .iter()
            .all(|r| r.3 == candidates && r.2.contains("may end at foot.desktop"))
    );
    let warnings: Vec<&Row> = found.iter().filter(|r| r.0 == Severity::Warning).collect();
    assert_eq!(warnings.len(), 2);
    for row in warnings {
        assert!(
            row.2.starts_with("Super+Enter reaches xdg-terminal-exec"),
            "{}",
            row.2
        );
        assert!(
            row.2
                .contains("2 candidates (foot.desktop, org.gnome.Terminal.desktop)")
        );
        assert_eq!(row.3, candidates);
    }
}

#[test]
fn skipped_lines_name_the_earliest_consulting_path() {
    let tree = stock();
    program(&tree, "/usr/bin/foot");
    terminal(&tree, "foot.desktop", "foot");
    tree.file(LIST, "foot.desktop\n");
    let found = rows(&findings(&tree));
    let skipped: Vec<&Row> = found
        .iter()
        .filter(|r| r.3[0].2.as_deref() == Some("excluded"))
        .collect();
    assert_eq!(skipped.len(), 1, "{found:#?}");
    assert_eq!(skipped[0].1, [Session::I3]);
    assert!(
        skipped[0]
            .2
            .starts_with("ilia reaches xdg-terminal-exec in the i3 session"),
        "{}",
        skipped[0].2
    );
    // Across the sessions, ilia and the application path differ.
    let across: Vec<&Row> = found.iter().filter(|r| r.1.len() == 2).collect();
    assert_eq!(across.len(), 2);
    assert!(
        across
            .iter()
            .any(|r| r.2.starts_with("ilia opens `ptyxis` in the i3 session"))
    );
    assert!(
        across
            .iter()
            .any(|r| r.2.starts_with("a Terminal=true application opens"))
    );
}

#[test]
fn every_skip_reason_has_its_words() {
    let tree = helper("0.14.0-1");
    terminal(&tree, "foot.desktop", "foot");
    terminal(&tree, "org.gnome.Terminal.desktop", "gnome-terminal");
    tree.file(&format!("{APPS}/hidden.desktop"), "[Desktop Entry]\nHidden=true\n")
        .file(&format!("{APPS}/editor.desktop"), "[Desktop Entry]\nExec=foot\n")
        .file(&format!("{APPS}/try.desktop"), "[Desktop Entry]\nExec=gone\nCategories=TerminalEmulator;\n")
        .file(LIST, "-foot.desktop\ngone.desktop\nhidden.desktop\neditor.desktop\ntry.desktop\nfoot.desktop:x\nfoot.desktop\norg.gnome.Terminal.desktop\n");
    let found = rows(&findings(&tree));
    let i3: Vec<&Row> = found.iter().filter(|r| r.1 == [Session::I3]).collect();
    let notes: Vec<&str> = i3.iter().map(|r| r.3[0].2.as_deref().unwrap()).collect();
    assert_eq!(
        notes,
        [
            "missing",
            "hidden",
            "not-terminal",
            "try-exec",
            "excluded",
            "excluded"
        ]
    );
    for (row, words) in i3.iter().zip([
        "no desktop entry carries that id",
        "Hidden=true",
        "do not hold TerminalEmulator",
        "TryExec or Exec program is not on PATH",
        "refuses an explicit pick",
    ]) {
        assert!(row.2.contains(words), "{}", row.2);
    }
    // Check action validation and strict execarg handling on the newest rule set.
    let tree = helper("0.14.4-1");
    terminal(&tree, "foot.desktop", "foot");
    tree.file(
        LIST,
        "/execarg_strict\nfoot.desktop:new-window\nfoot.desktop\n",
    );
    let found = rows(&findings(&tree));
    for (reason, words) in [
        ("no-action", "Actions do not list the action"),
        (
            "no-execarg",
            "no command argument key recognized in this execarg mode",
        ),
    ] {
        let skipped: Vec<&Row> = found
            .iter()
            .filter(|r| r.3[0].2.as_deref() == Some(reason))
            .collect();
        assert_eq!(skipped.len(), 2, "{reason}");
        assert!(
            skipped.iter().all(|row| row.2.contains(words)),
            "{skipped:?}"
        );
    }
}

#[test]
fn unresolved_and_the_snapshot() {
    let tree = helper("0.14.0-1");
    let found = rows(&findings(&tree));
    assert_eq!(found.len(), 2, "{found:#?}");
    for row in &found {
        assert_eq!(row.0, Severity::Error);
        assert_eq!(row.3, [ev(XTE, None, "no applicable entry")]);
        assert!(row.2.starts_with("Super+Enter reaches xdg-terminal-exec"));
    }
    let tree = helper("0~20230318-1");
    program(&tree, "/usr/bin/termonly");
    tree.file(
        "/usr/share/xdg-terminals/termonly.desktop",
        "[Desktop Entry]\nType=Application\nName=t\nExec=termonly\nOnlyShowIn=KDE;\n",
    )
    .file(LIST, "termonly.desktop\n");
    let found = rows(&findings(&tree));
    let notes: Vec<&str> = found.iter().map(|r| r.3[0].2.as_deref().unwrap()).collect();
    assert_eq!(
        notes.iter().filter(|n| **n == "xterm not on PATH").count(),
        2,
        "{found:#?}"
    );
    assert_eq!(notes.iter().filter(|n| **n == "not-shown").count(), 2);
    assert!(
        found
            .iter()
            .any(|r| r.2.contains("OnlyShowIn or NotShowIn"))
    );
    assert!(found.iter().any(|r| r.2.contains("fallback program xterm")));
}

#[test]
fn unresolved_words_and_script_can_differ() {
    // Super+Enter ends at the alternative; ilia consults the helper first.
    let tree = regolith(&package("xdg-terminal-exec", "0.14.4-1"));
    launchers(&tree, "/usr/bin/kitty");
    program(&tree, "/usr/bin/kitty");
    program(&tree, XTE);
    let found = rows(&findings(&tree));
    let unresolved: Vec<&Row> = found.iter().filter(|r| r.0 == Severity::Error).collect();
    assert_eq!(unresolved.len(), 2, "{found:#?}");
    assert!(
        unresolved[0]
            .2
            .starts_with("ilia reaches xdg-terminal-exec"),
        "{}",
        unresolved[0].2
    );
    assert_eq!(unresolved[0].3, [ev(XTE, None, "no applicable entry")]);
}

#[test]
fn differs_across_the_sessions() {
    let tree = helper("0.14.0-1");
    terminal(&tree, "org.gnome.Terminal.desktop", "gnome-terminal");
    ptyxis(&tree);
    tree.file(
        "/home/user/.config/regolith-xdg-terminals.list",
        "org.gnome.Terminal.desktop\n",
    )
    .file(
        "/home/user/.config/sway-xdg-terminals.list",
        "org.gnome.Ptyxis.desktop:new-window\n",
    );
    let found = rows(&findings(&tree));
    assert_eq!(found.len(), 3, "{found:#?}");
    for row in &found {
        assert_eq!(row.0, Severity::Info);
        assert_eq!(row.1, [Session::I3, Session::Sway]);
        assert!(
            row.2
                .contains("whereas it opens `ptyxis` in the sway session"),
            "{}",
            row.2
        );
        assert_eq!(
            row.3,
            [
                ev(
                    "/home/user/.config/regolith-xdg-terminals.list",
                    Some(1),
                    "org.gnome.Terminal.desktop"
                ),
                ev(
                    "/home/user/.config/sway-xdg-terminals.list",
                    Some(1),
                    "org.gnome.Ptyxis.desktop:new-window"
                )
            ]
        );
    }
}

#[test]
fn ignored_terminal_values() {
    for (value, reason, words) in [
        ("kitty -1", "whitespace", "holds whitespace"),
        ("local/kitty", "relative", "relative path"),
        ("kitty", "not-on-path", "no directory of the session's PATH"),
        (
            "/usr/bin/kitty",
            "not-executable",
            "not an executable regular file",
        ),
    ] {
        let tree = stock();
        tree.file(ENV, format!("TERMINAL={value}\n"));
        let found = rows(&findings(&tree));
        let ignored: Vec<&Row> = found
            .iter()
            .filter(|r| r.2.starts_with("ilia ignores"))
            .collect();
        assert_eq!(ignored.len(), 2, "{found:#?}");
        for row in ignored {
            assert_eq!(row.0, Severity::Warning);
            assert_eq!(row.3, [ev(ENV, Some(1), reason)]);
            assert!(row.2.contains(words), "{}", row.2);
        }
    }
}

#[test]
fn nothing_terminal_related_reports_nothing() {
    let tree = regolith("");
    assert!(findings(&tree).is_empty());
    let empty = TempTree::new();
    empty.file("/var/lib/dpkg/status", "");
    assert!(run(&TerminalPaths, &empty).is_empty());
    assert!(proposals(&TerminalPaths, &empty).is_empty());
    let cx: Context = context(&empty);
    assert_eq!(cx.home.as_deref(), Some(std::path::Path::new(HOME)));
}

#[test]
fn places_and_descriptions() {
    let item = Item {
        path: "/a".into(),
        line: None,
        note: String::new(),
    };
    assert_eq!(place(&item), "/a");
    assert_eq!(
        reason_text("other"),
        "its OnlyShowIn or NotShowIn keys hide it from this session"
    );
    assert!(wayland_advice(Cause::GlibList, &item).contains("regolith-xdg-terminals.list"));
}
