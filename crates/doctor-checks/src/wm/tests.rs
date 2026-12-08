//! The window manager configuration checks against a small 3.5-like tree.

use doctor_core::fix::{Edit, Repair};
use doctor_core::testutil::TempTree;
use doctor_core::{Check, Context, RootFs, Session, Severity};

use super::*;

const HOME: &str = "/home/user";
const UC: &str = "/home/user/.config/regolith3/common-wm/config.d";
const US: &str = "/home/user/.config/regolith3/sway/config.d";
const UI: &str = "/home/user/.config/regolith3/i3/config.d";

/// A dpkg status entry.
fn package(name: &str) -> String {
    format!("Package: {name}\nStatus: install ok installed\nArchitecture: all\nVersion: 1\n\n")
}

const ROOT_I3: &str = "\
set_from_resource $mod wm.mod Mod4
set_from_resource $alt wm.alt Mod1
include /usr/share/regolith/common/config.d/*
include /usr/share/regolith/i3/config.d/*
include ~/.config/regolith3/common-wm/config.d/*
include ~/.config/regolith3/i3/config.d/*
";

/// Both sessions with a shipped common partial, a bar each and the sway
/// clamshell partial.
fn tree(packages: &[&str]) -> TempTree {
    let t = TempTree::new();
    let mut status = String::new();
    for name in packages {
        status.push_str(&package(name));
    }
    t.file("/var/lib/dpkg/status", &status)
        .file(
            "/var/lib/dpkg/info/regolith-wm-config.list",
            "/usr/share/regolith/common/config.d/15_base\n/usr/share/regolith/common/config.d/82_daemon\n",
        )
        .file(
            "/var/lib/dpkg/info/regolith-sway-clamshell.list",
            "/usr/share/regolith/sway/config.d/96_clamshell\n",
        )
        .file("/etc/regolith/i3/config", ROOT_I3)
        .file("/etc/regolith/sway/config", ROOT_I3.replace("/i3/", "/sway/"))
        .file(
            "/usr/share/regolith/common/config.d/15_base",
            "set_from_resource $term wm.program.terminal /usr/bin/x-terminal-emulator\n\
             bindsym $mod+Return exec $term\nbindsym $mod+q kill\n",
        )
        .file(
            "/usr/share/regolith/common/config.d/82_daemon",
            "exec --no-startup-id /usr/bin/rofication-daemon\n",
        )
        .file("/usr/share/regolith/i3/config.d/70_bar", "set $bar_font mono\nbar {\n  status_command i3xrocks\n}\n")
        .file("/usr/share/regolith/sway/config.d/70_bar", "bar {\n}\n")
        .file(
            "/usr/share/regolith/sway/config.d/96_clamshell",
            "bindswitch --locked --reload lid:on exec regolith-sway-clamshell LID_CLOSE\n",
        )
        .dir(HOME);
    t
}

const BOTH_INSTALLED: &[&str] = &[
    "regolith-session-flashback",
    "regolith-session-sway",
    "regolith-wm-config",
    "regolith-sway-clamshell",
];

/// An executable file at `path`.
fn program(t: &TempTree, path: &str) {
    use std::os::unix::fs::PermissionsExt;
    t.file(
        path,
        "#!/bin/sh
",
    );
    std::fs::set_permissions(t.path(path), std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn context(t: &TempTree) -> Context {
    let mut cx = Context::new(RootFs::new(t.root()).unwrap());
    cx.home = Some(HOME.into());
    cx
}

fn findings(check: &dyn Check, t: &TempTree) -> Vec<Finding> {
    check.run(&context(t)).unwrap()
}

/// (severity, sessions, first evidence path, line) of each finding.
fn summary(found: &[Finding]) -> Vec<(Severity, Vec<Session>, String, Option<u32>)> {
    found
        .iter()
        .map(|f| {
            let first = f.evidence.first().cloned().unwrap_or_default();
            (
                f.severity,
                f.sessions.clone(),
                first.path.unwrap_or_default(),
                first.line,
            )
        })
        .collect()
}

#[test]
fn infos_match_the_docs() {
    for check in checks() {
        let info = check.info();
        let doc = crate::docs::doc(info.id).unwrap();
        assert!(
            doc.starts_with(&format!("# {}: {}\n", info.id, info.title)),
            "{}",
            info.id
        );
        assert!(doc.contains("| Status | implemented |"), "{}", info.id);
    }
}

#[test]
fn a_healthy_tree_is_silent() {
    let t = tree(BOTH_INSTALLED);
    for check in checks() {
        assert!(
            findings(check.as_ref(), &t).is_empty(),
            "{}",
            check.info().id
        );
    }
}

#[test]
fn duplicate_bindings_follow_each_session() {
    let t = tree(BOTH_INSTALLED);
    t.file(&format!("{UC}/50_keys"), "bindsym Mod4+q exec mine\n")
        .file(
            &format!("{US}/50_keys"),
            "bindsym --no-warn Mod4+Return exec foot\nbindsym --to-code Mod4+q exec bar\n",
        );
    // The `--no-warn` override draws nothing, and a `--to-code` binding is
    // a different key from the plain one.
    let found = findings(&DuplicateBinding, &t);
    assert_eq!(
        summary(&found),
        [
            (
                Severity::Error,
                vec![Session::I3],
                format!("{UC}/50_keys"),
                Some(1)
            ),
            (
                Severity::Warning,
                vec![Session::Sway],
                format!("{UC}/50_keys"),
                Some(1)
            ),
        ]
    );
    assert_eq!(
        found[0].evidence[1].package.as_deref(),
        Some("regolith-wm-config")
    );
    // i3 reads the common file too: no `--no-warn` for it.
    let proposals = DuplicateBinding.fixes(&context(&t)).unwrap();
    assert!(proposals.iter().all(|p| p.repair == Repair::None));
}

#[test]
fn a_sway_only_duplicate_gets_no_warn() {
    let t = tree(&BOTH_INSTALLED[1..]);
    t.file(&format!("{UC}/50_keys"), "  bindsym Mod4+q exec mine\n");
    let proposals = DuplicateBinding.fixes(&context(&t)).unwrap();
    assert_eq!(proposals.len(), 1);
    let Repair::Edits(edits) = &proposals[0].repair else {
        panic!("{:?}", proposals[0].repair);
    };
    assert_eq!(
        edits[0].edit,
        Edit::Splice {
            range: 9..9,
            expect: Vec::new(),
            with: b" --no-warn".to_vec()
        }
    );
}

#[test]
fn a_duplicate_in_the_users_own_sway_config_says_nothing_of_i3() {
    // The user's own sway root configuration, which i3 never reads.
    let t = tree(BOTH_INSTALLED);
    t.file(
        "/home/user/.config/regolith3/sway/config",
        format!(
            "{}bindsym Mod4+q exec mine\n",
            ROOT_I3.replace("/i3/", "/sway/")
        ),
    );
    let proposals = DuplicateBinding.fixes(&context(&t)).unwrap();
    let sway: Vec<_> = proposals
        .iter()
        .filter(|p| p.finding.sessions == [Session::Sway])
        .collect();
    assert_eq!(sway.len(), 1);
    let finding = &sway[0].finding;
    assert_eq!(
        finding.evidence[0].path.as_deref(),
        Some("/home/user/.config/regolith3/sway/config")
    );
    assert_eq!(
        finding.fixes[0].summary,
        "Under sway the user binding wins anyway: to end the swaynag warning, remove it, bind it to another key, or add --no-warn to it."
    );
}

#[test]
fn same_names_load_on_top_and_move_aside() {
    let t = tree(BOTH_INSTALLED);
    t.file(&format!("{UI}/70_bar"), "bar {\n}\n");
    let proposals = SameName.fixes(&context(&t)).unwrap();
    assert_eq!(proposals.len(), 1);
    let finding = &proposals[0].finding;
    assert_eq!(finding.severity, Severity::Warning);
    assert!(finding.message.contains("$bar_font"), "{}", finding.message);
    assert_eq!(
        finding.evidence[1].path.as_deref(),
        Some("/usr/share/regolith/i3/config.d/70_bar")
    );
    assert_eq!(
        proposals[0].repair,
        Repair::Edits(vec![FileEdit {
            path: format!("{UI}/70_bar"),
            edit: Edit::Move {
                to: "/home/user/.config/regolith3/i3/disabled/70_bar".into()
            }
        }])
    );
    // Two bars in i3, with the user's file moved aside as well.
    let bars = SecondBar.fixes(&context(&t)).unwrap();
    assert_eq!(bars.len(), 1);
    assert_eq!(bars[0].finding.evidence.len(), 2);
    assert_eq!(bars[0].repair, proposals[0].repair);
}

#[test]
fn leftovers_and_directories() {
    let t = tree(BOTH_INSTALLED);
    t.file(&format!("{UC}/30_nav~"), "bindsym Mod4+F1 nop\n")
        .dir(&format!("{US}/snippets"))
        .file("/home/user/.i3/config", "")
        .file(&format!("{US}/.hidden~"), "");
    // A common-wm leftover: one finding per session, both with the same
    // move.
    let leftovers = Leftovers.fixes(&context(&t)).unwrap();
    assert_eq!(
        summary(
            &leftovers
                .iter()
                .map(|p| p.finding.clone())
                .collect::<Vec<_>>()
        ),
        [
            (
                Severity::Warning,
                vec![Session::I3],
                format!("{UC}/30_nav~"),
                None
            ),
            (
                Severity::Warning,
                vec![Session::Sway],
                format!("{UC}/30_nav~"),
                None
            ),
        ]
    );
    assert_eq!(leftovers[0].repair, leftovers[1].repair);
    assert_eq!(
        summary(&findings(&NeverRead, &t)),
        [
            (
                Severity::Warning,
                vec![Session::I3],
                "/home/user/.i3/config".into(),
                None
            ),
            (
                Severity::Warning,
                vec![Session::Sway],
                format!("{US}/snippets"),
                None
            ),
        ]
    );
}

#[test]
fn execs_regolith_2_names_and_parity() {
    let t = tree(BOTH_INSTALLED);
    t.file(
        &format!("{UC}/90_mine"),
        "exec --no-startup-id rofication-daemon \\\n  --x\n\
         bindsym --locked Mod4+F9 exec $nothing\n",
    )
    .file(
        &format!("{UI}/80_old"),
        "set_from_resource $i3-wm.bar.font i3-wm.bar.font mono\nbindsym Mod4+F2 exec $i3-wm.bar.font $i3-wm.gone\n\
         set_from_resource $term wm.program.terminal /usr/bin/foot\n",
    );
    let execs = DoubleExec.fixes(&context(&t)).unwrap();
    assert_eq!(execs.len(), 2);
    let Repair::Edits(edits) = &execs[0].repair else {
        panic!("{:?}", execs[0].repair);
    };
    let Edit::Splice { with, .. } = &edits[0].edit else {
        panic!();
    };
    assert_eq!(
        with,
        b"# exec --no-startup-id rofication-daemon \\\n#   --x"
    );

    let names = UndefinedVariable.fixes(&context(&t)).unwrap();
    let lines: Vec<(Option<u32>, Vec<Session>, bool)> = names
        .iter()
        .map(|p| {
            (
                p.finding.evidence[0].line,
                p.finding.sessions.clone(),
                matches!(p.repair, Repair::Edits(_)),
            )
        })
        .collect();
    assert_eq!(
        lines,
        [
            (Some(3), vec![Session::I3], false),
            (Some(1), vec![Session::I3], true),
            (Some(2), vec![Session::I3], true),
            (Some(3), vec![Session::Sway], false),
        ]
    );
    assert!(
        names[2]
            .finding
            .message
            .contains("$i3-wm.gone (now $wm.gone)")
    );

    // The user's terminal is installed, so the Xresources line may name it.
    program(&t, "/usr/bin/foot");
    let parity = findings(&OneSession, &t);
    assert_eq!(
        summary(&parity),
        [
            (
                Severity::Warning,
                vec![Session::I3],
                format!("{UI}/80_old"),
                Some(3)
            ),
            (
                Severity::Warning,
                vec![Session::I3],
                format!("{UI}/80_old"),
                Some(2)
            ),
            (
                Severity::Warning,
                vec![Session::I3],
                format!("{UC}/90_mine"),
                Some(3)
            ),
            (
                Severity::Warning,
                vec![Session::Sway],
                format!("{UC}/90_mine"),
                Some(3)
            ),
        ]
    );
    assert!(
        parity[0]
            .message
            .contains("`wm.program.terminal: /usr/bin/foot`")
    );
}

#[test]
fn the_lid_switch() {
    let t = tree(BOTH_INSTALLED);
    t.file(
        &format!("{US}/97_lid"),
        "bindswitch --locked lid:on output eDP-1 disable\n",
    );
    let found = findings(&LidSwitch, &t);
    assert_eq!(found.len(), 1);
    assert!(found[0].message.contains("eDP-1"));
    assert_eq!(found[0].evidence[1].line, Some(1));
    // With the power daemon, the binding in force does not suspend.
    let mut packages = BOTH_INSTALLED.to_vec();
    packages.push("regolith-powerd");
    let t = tree(&packages);
    t.file(
        &format!("{US}/97_lid"),
        "bindswitch lid:on output eDP-1 disable\n",
    );
    assert_eq!(
        summary(&findings(&LidSwitch, &t)),
        [(
            Severity::Warning,
            vec![Session::Sway],
            format!("{US}/97_lid"),
            Some(1)
        )]
    );
    // A plain binding and a `--locked` one are separate keys: the last
    // default-mode one is in force, whichever kind it is.
    t.file(
        &format!("{US}/97_lid"),
        "bindswitch lid:on output eDP-1 disable\nmode \"m\" {\n  bindswitch lid:on exec systemctl suspend\n}\n",
    );
    let found = findings(&LidSwitch, &t);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].evidence[0].line, Some(1));
    let t = tree(&packages);
    t.file(
        &format!("{US}/97_lid"),
        "bindswitch lid:on exec systemctl suspend\n",
    );
    assert!(findings(&LidSwitch, &t).is_empty());
    // A clamshell partial on disk counts, owned or not.
    let t = tree(&["regolith-session-sway", "regolith-powerd"]);
    assert!(findings(&LidSwitch, &t).is_empty());
    // Without it, no binding handles the lid at all.
    std::fs::remove_file(t.path("/usr/share/regolith/sway/config.d/96_clamshell")).unwrap();
    let found = findings(&LidSwitch, &t);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].evidence[0].path, None);
}

#[test]
fn literal_modifiers_against_swapped_resources() {
    let t = tree(BOTH_INSTALLED);
    t.file(
        "/home/user/.config/regolith3/Xresources",
        "wm.mod: Mod1\nwm.alt: Mod4\n",
    )
    .file(
        &format!("{UI}/50_keys"),
        "bindsym Mod4+F3 nop\nbindsym $mod+F4 nop\n",
    );
    let found = findings(&LiteralModifiers, &t);
    assert_eq!(
        summary(&found),
        [(
            Severity::Warning,
            vec![Session::I3],
            format!("{UI}/50_keys"),
            Some(1)
        )]
    );
    assert_eq!(found[0].evidence.len(), 3);
    assert_eq!(
        found[0].evidence[1].path.as_deref(),
        Some("/home/user/.config/regolith3/Xresources")
    );
}

/// The tree of [`tree`] as a Fedora system: os-release, an rpm database
/// with both sessions and the shipped partials, Fedora's terminal default
/// and an installed `xdg-terminal-exec`; `extra` packages too.
fn fedora_tree(extra: Vec<doctor_core::testutil::Rpm>) -> TempTree {
    use doctor_core::testutil::{Rpm, RpmFile, rpm_database};
    let t = tree(&[]);
    std::fs::remove_file(t.path("/var/lib/dpkg/status")).unwrap();
    let shipped = |paths: &[&str]| -> Vec<RpmFile> {
        paths.iter().map(|p| RpmFile::regular(p, "")).collect()
    };
    let mut packages = vec![
        Rpm::regolith("regolith-session-flashback"),
        Rpm::regolith("regolith-session-sway"),
        Rpm::regolith("regolith-wm-config").with_files(shipped(&[
            "/usr/share/regolith/common/config.d/15_base",
            "/usr/share/regolith/common/config.d/82_daemon",
        ])),
        Rpm::regolith("regolith-sway-clamshell")
            .with_files(shipped(&["/usr/share/regolith/sway/config.d/96_clamshell"])),
    ];
    packages.extend(extra);
    t.file("/etc/os-release", "ID=fedora\nVERSION_ID=44\n")
        .file(
            "/usr/lib/sysimage/rpm/rpmdb.sqlite",
            rpm_database(&packages),
        )
        .file(
            "/usr/share/regolith/common/config.d/15_base",
            "set_from_resource $term wm.program.terminal /usr/bin/xdg-terminal-exec\n\
             bindsym $mod+Return exec $term\nbindsym $mod+q kill\n",
        );
    program(&t, "/usr/bin/xdg-terminal-exec");
    t
}

/// (session, path, line, note) of each finding's first evidence.
fn places(found: &[Finding]) -> Vec<(Session, String, Option<u32>, String)> {
    found
        .iter()
        .map(|f| {
            let first = f.evidence.first().cloned().unwrap_or_default();
            (
                f.sessions[0],
                first.path.unwrap_or_default(),
                first.line,
                first.note.unwrap_or_default(),
            )
        })
        .collect()
}

/// User partials with one Debian-only word of each kind.
const DEBIAN_PARTIAL: &str = "\
set_from_resource $term wm.program.terminal /usr/bin/x-terminal-emulator
bindsym $mod+Shift+u exec x-terminal-emulator -e 'sudo apt update && batcat x'
exec --no-startup-id /usr/lib/policykit-1-gnome/polkit-gnome-authentication-agent-1
bindsym $mod+s exec /snap/bin/slack
bindsym $mod+w exec sensible-browser
# exec fdfind is only a comment
set $apt_word apt
";

#[test]
fn debian_commands_on_fedora() {
    let t = fedora_tree(vec![]);
    t.file(&format!("{UI}/50_debian"), DEBIAN_PARTIAL);
    let found = findings(&DebianCommands, &t);
    let i3 = |line: u32, word: &str| {
        (
            Session::I3,
            format!("{UI}/50_debian"),
            Some(line),
            word.to_owned(),
        )
    };
    assert_eq!(
        places(&found),
        [
            i3(1, "/usr/bin/x-terminal-emulator"),
            i3(2, "x-terminal-emulator"),
            i3(2, "apt"),
            i3(2, "batcat"),
            i3(
                3,
                "/usr/lib/policykit-1-gnome/polkit-gnome-authentication-agent-1"
            ),
            i3(4, "/snap/bin/slack"),
            i3(5, "sensible-browser"),
        ]
    );
    assert!(found.iter().all(|f| f.severity == Severity::Warning));
    let fix = |at: usize| found[at].fixes[0].summary.clone();
    // The copied default may go: the shipped one resolves.
    assert!(fix(0).contains("`xdg-terminal-exec`"), "{}", fix(0));
    assert!(
        fix(0).contains("shipped default `/usr/bin/xdg-terminal-exec`"),
        "{}",
        fix(0)
    );
    assert!(fix(2).contains("`dnf`"), "{}", fix(2));
    assert!(fix(3).contains("`sudo dnf install bat`"), "{}", fix(3));
    assert!(
        fix(4).contains("`sudo dnf install mate-polkit`")
            && fix(4).contains("/usr/libexec/polkit-mate-authentication-agent-1"),
        "{}",
        fix(4)
    );
    assert!(
        fix(5).contains("flatpak install flathub com.slack.Slack"),
        "{}",
        fix(5)
    );
    assert!(fix(6).contains("xdg-open <URL>"), "{}", fix(6));
    assert!(
        found[0]
            .message
            .contains("Debian's alternative for the default terminal")
    );
}

#[test]
fn debian_commands_are_silent_on_debian_and_without_them() {
    // The same partial on a dpkg system.
    let t = tree(BOTH_INSTALLED);
    t.file(&format!("{UI}/50_debian"), DEBIAN_PARTIAL);
    assert!(findings(&DebianCommands, &t).is_empty());
    // A Fedora configuration without Debian-only words.
    let t = fedora_tree(vec![]);
    t.file(
        &format!("{UC}/50_mine"),
        "bindsym $mod+Shift+u exec xdg-terminal-exec -e 'sudo dnf upgrade'\nexec /usr/libexec/polkit-mate-authentication-agent-1\n",
    );
    assert!(findings(&DebianCommands, &t).is_empty());
}

#[test]
fn debian_commands_respect_stand_ins_and_unused_defaults() {
    let t = fedora_tree(vec![]);
    t.file(&format!("{UI}/50_debian"), DEBIAN_PARTIAL).file(
        "/home/user/.config/regolith3/Xresources",
        "wm.program.terminal: alacritty\n",
    );
    // A stand-in someone installed resolves, so it is not reported.
    program(&t, "/usr/local/bin/x-terminal-emulator");
    program(&t, "/home/user/.local/bin/batcat");
    let notes: Vec<String> = places(&findings(&DebianCommands, &t))
        .into_iter()
        .map(|(_, _, _, note)| note)
        .collect();
    // The set_from_resource default is not in use (the resource is set),
    // and the two stand-ins resolve.
    assert_eq!(
        notes,
        [
            "apt",
            "/usr/lib/policykit-1-gnome/polkit-gnome-authentication-agent-1",
            "/snap/bin/slack",
            "sensible-browser",
        ]
    );
}

#[test]
fn debian_program_resources_and_installed_helpers() {
    use doctor_core::testutil::{Rpm, RpmFile};
    let agent = "/usr/libexec/polkit-mate-authentication-agent-1";
    let t = fedora_tree(vec![
        Rpm::new("mate-polkit").with_files(vec![RpmFile::regular(agent, "")]),
    ]);
    program(&t, agent);
    program(&t, "/usr/bin/firefox");
    t.file(
        "/home/user/.config/regolith3/Xresources",
        "wm.program.terminal: x-terminal-emulator -e tmux\nwm.program.browser: /snap/bin/firefox\n",
    )
    .file(
        &format!("{UC}/40_browser"),
        "set_from_resource $browser wm.program.browser firefox\n\
         exec /usr/lib/x86_64-linux-gnu/polkit-mate/polkit-mate-authentication-agent-1\n",
    );
    let found = findings(&DebianCommands, &t);
    let xres = "/home/user/.config/regolith3/Xresources".to_owned();
    let partial = format!("{UC}/40_browser");
    let helper = "/usr/lib/x86_64-linux-gnu/polkit-mate/polkit-mate-authentication-agent-1";
    assert_eq!(
        places(&found),
        [
            (Session::I3, partial.clone(), Some(2), helper.to_owned()),
            (
                Session::I3,
                xres.clone(),
                Some(1),
                "x-terminal-emulator".into()
            ),
            (
                Session::I3,
                xres.clone(),
                Some(2),
                "/snap/bin/firefox".into()
            ),
            (Session::Sway, partial.clone(), Some(2), helper.to_owned()),
            (
                Session::Sway,
                xres.clone(),
                Some(1),
                "x-terminal-emulator".into()
            ),
            (
                Session::Sway,
                xres.clone(),
                Some(2),
                "/snap/bin/firefox".into()
            ),
        ]
    );
    let fix = |at: usize| found[at].fixes[0].summary.clone();
    assert!(
        fix(0).contains(&format!("Use {agent} instead; mate-polkit has it")),
        "{}",
        fix(0)
    );
    assert!(
        fix(1).contains("Use `xdg-terminal-exec` instead."),
        "{}",
        fix(1)
    );
    assert!(fix(1).contains("shipped default"), "{}", fix(1));
    assert!(
        fix(2).contains("Use /usr/bin/firefox instead; it is installed."),
        "{}",
        fix(2)
    );
    // A resource's message is one sentence: the key, where it is set, and
    // what it runs.
    assert_eq!(
        found[1].message,
        format!(
            "`wm.program.terminal` at {xres}:1 runs `x-terminal-emulator`, Debian's alternative for the default terminal, which Fedora does not have, so the command fails"
        )
    );
    assert_eq!(
        found[2].message,
        format!(
            "`wm.program.browser` at {xres}:2 runs `/snap/bin/firefox`, a Snap application that is not installed, so the command fails"
        )
    );
    // A line's message names the place right after the word.
    assert_eq!(
        found[0].message,
        format!(
            "`{helper}` at {partial}:2 is a Debian path that Fedora does not have, so the command fails"
        )
    );
}

/// Each kind of Debian-only word, with what CFG-016's message calls it.
const DEBIAN_WORDS: &[(&str, &str)] = &[
    (
        "x-terminal-emulator",
        "Debian's alternative for the default terminal, which Fedora does not have",
    ),
    (
        "x-www-browser",
        "Debian's alternative for the default web browser, which Fedora does not have",
    ),
    (
        "sensible-browser",
        "Debian's sensible-utils helper for the web browser, which Fedora does not have",
    ),
    ("fdfind", "Debian's name for fd, which Fedora does not have"),
    (
        "batcat",
        "Debian's name for bat, which Fedora does not have",
    ),
    (
        "apt",
        "Debian's package manager, which Fedora does not have",
    ),
    (
        "apt-get",
        "Debian's package manager, which Fedora does not have",
    ),
    ("dpkg", "Debian's package tool, which Fedora does not have"),
    (
        "/usr/lib/x86_64-linux-gnu/libexec/kdeconnectd",
        "a Debian path that Fedora does not have",
    ),
    (
        "/usr/lib/policykit-1-gnome/polkit-gnome-authentication-agent-1",
        "a Debian path that Fedora does not have",
    ),
    (
        "/snap/bin/ghostty",
        "a Snap application that is not installed",
    ),
];

#[test]
fn debian_command_messages_read_as_sentences_for_lines_and_resources() {
    let t = fedora_tree(vec![]);
    // xrdb's preprocessor turns `linux` into `1`, so a multiarch path never
    // reaches the session from a resource file: lines only.
    let in_resources = |word: &str| !word.contains("-linux-");
    let mut partial = String::new();
    let mut declarations = String::new();
    let mut resources = String::new();
    for (n, (word, _)) in DEBIAN_WORDS.iter().enumerate() {
        partial.push_str(&format!("bindsym $mod+F{} exec {word}\n", n + 1));
        declarations.push_str(&format!(
            "set_from_resource $p{n} wm.program.p{n} xdg-terminal-exec\n"
        ));
        resources.push_str(&format!("wm.program.p{n}: {word} --flag\n"));
    }
    let xres = "/home/user/.config/regolith3/Xresources";
    t.file(&format!("{UI}/50_lines"), &partial)
        .file(&format!("{UI}/60_programs"), &declarations)
        .file(xres, &resources);
    let found = findings(&DebianCommands, &t);
    let messages: Vec<&str> = found.iter().map(|f| f.message.as_str()).collect();
    let mut expected: Vec<String> = Vec::new();
    for (n, (word, what)) in DEBIAN_WORDS.iter().enumerate() {
        expected.push(format!(
            "`{word}` at {UI}/50_lines:{} is {what}, so the command fails",
            n + 1
        ));
    }
    for (n, (word, what)) in DEBIAN_WORDS.iter().enumerate() {
        if !in_resources(word) {
            continue;
        }
        expected.push(format!(
            "`wm.program.p{n}` at {xres}:{} runs `{word}`, {what}, so the command fails",
            n + 1
        ));
    }
    assert_eq!(messages, expected);
    // The verb is never doubled, as in "runs `x` is ...".
    assert!(messages.iter().all(|m| !m.contains("` is ")));
    // The ghostty example from a copied configuration.
    assert!(
        messages.contains(
            &"`wm.program.p10` at /home/user/.config/regolith3/Xresources:11 runs `/snap/bin/ghostty`, a Snap application that is not installed, so the command fails"
        ),
        "{messages:#?}"
    );
}

#[test]
fn parity_advice_never_proposes_a_missing_program() {
    // Fedora: the user's copy of the Debian default.
    let t = fedora_tree(vec![]);
    t.file(
        &format!("{UI}/15_base_launchers"),
        "set_from_resource $term wm.program.terminal /usr/bin/x-terminal-emulator\n",
    );
    let found = findings(&OneSession, &t);
    assert_eq!(found.len(), 1);
    let fix = &found[0].fixes[0].summary;
    assert_eq!(
        fix,
        "Remove the line, so that the shipped default `/usr/bin/xdg-terminal-exec` applies in both sessions."
    );
    assert!(!found[0].message.contains("would serve both sessions"));
    assert!(found[0].message.contains("Debian-only"));
    // Another program that is not installed: the line may go, or the
    // program be installed.
    t.file(
        &format!("{UI}/15_base_launchers"),
        "set_from_resource $term wm.program.terminal kitty\n",
    );
    assert_eq!(
        findings(&OneSession, &t)[0].fixes[0].summary,
        "Remove the line, so that the shipped default `/usr/bin/xdg-terminal-exec` applies in both sessions; to keep kitty, install it first."
    );
    // A program that is not installed, with a shipped default that is not
    // either.
    std::fs::remove_file(t.path("/usr/bin/xdg-terminal-exec")).unwrap();
    t.file(
        &format!("{UI}/15_base_launchers"),
        "set_from_resource $term wm.program.terminal kitty\n",
    );
    let found = findings(&OneSession, &t);
    assert!(
        found[0].fixes[0]
            .summary
            .starts_with("Install kitty, or remove the line"),
        "{}",
        found[0].fixes[0].summary
    );
    // Debian: the alternative exists there, so the Xresources line stays
    // the advice.
    let t = tree(BOTH_INSTALLED);
    program(&t, "/usr/bin/foot");
    t.file(
        &format!("{UI}/15_base_launchers"),
        "set_from_resource $term wm.program.terminal /usr/bin/foot\n",
    );
    let found = findings(&OneSession, &t);
    assert_eq!(
        found[0].fixes[0].summary,
        "Put `wm.program.terminal: /usr/bin/foot` into ~/.config/regolith3/Xresources instead."
    );
}
