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
