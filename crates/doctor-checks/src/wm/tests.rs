//! The window manager configuration checks against a small 3.5-like tree.

use doctor_core::fix::{Edit, FileEdit, Repair};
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
    assert!(
        matches!(&proposals[0].repair, Repair::Edits(edits) if edits[0].edit == Edit::Splice {
            range: 9..9,
            expect: Vec::new(),
            with: b" --no-warn".to_vec()
        }),
        "{:?}",
        proposals[0].repair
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

/// Shipped launcher bindings that read binding resources, and a user
/// binding on the default key of one of them.
fn launcher_tree(xresources: &str) -> TempTree {
    let t = tree(BOTH_INSTALLED);
    t.file(
        "/usr/share/regolith/common/config.d/20_launch",
        "set_from_resource $wm.binding.launcher.app wm.binding.launcher.app space\n\
         set_from_resource $wm.binding.launcher.cmd wm.binding.launcher.cmd Shift+space\n\
         set_from_resource $wm.binding.bluetooth wm.binding.bluetooth b\n\
         bindsym $mod+$wm.binding.launcher.app exec app\n\
         bindsym $mod+$wm.binding.launcher.cmd exec cmd\n\
         bindsym $mod+$wm.binding.bluetooth exec bluetooth\n",
    )
    .file("/home/user/.config/regolith3/Xresources", xresources)
    .file(&format!("{UI}/50_keys"), "bindsym $mod+b bar mode toggle\n");
    t
}

#[test]
fn shipped_bindings_the_users_resources_put_on_one_key() {
    let launch = "/usr/share/regolith/common/config.d/20_launch";
    let xres = "/home/user/.config/regolith3/Xresources";
    // At the defaults the shipped bluetooth binding takes the user's
    // Mod4+b; the session's resources move it away, onto the key they
    // give both launchers.
    let t = launcher_tree(
        "wm.binding.launcher.app: Shift+F12\n\
         wm.binding.launcher.cmd: Shift+F12\n\
         wm.binding.bluetooth: Shift+F12\n",
    );
    let found = findings(&DuplicateBinding, &t);
    assert_eq!(
        summary(&found),
        [
            (
                Severity::Error,
                vec![Session::I3],
                launch.to_owned(),
                Some(5)
            ),
            (
                Severity::Error,
                vec![Session::I3],
                launch.to_owned(),
                Some(6)
            ),
            (
                Severity::Warning,
                vec![Session::Sway],
                launch.to_owned(),
                Some(5)
            ),
            (
                Severity::Warning,
                vec![Session::Sway],
                launch.to_owned(),
                Some(6)
            ),
        ]
    );
    assert_eq!(
        found[0].message,
        format!(
            "bindsym Mod4+Shift+F12 at the shipped {launch}:5 is bound again by the shipped {launch}:4 because the user's resources (wm.binding.launcher.cmd and wm.binding.launcher.app) put both bindings on the same key: i3 reports a configuration error (Duplicate keybinding) and shows its nagbar at every login, and the binding read first ({launch}:4) keeps the key"
        )
    );
    // sway's second overwrite is of the binding just before it.
    assert_eq!(found[3].evidence[1].line, Some(5));
    let places: Vec<_> = found[1]
        .evidence
        .iter()
        .map(|e| (e.path.clone().unwrap_or_default(), e.line, e.note.clone()))
        .collect();
    assert_eq!(
        places,
        [
            (launch.to_owned(), Some(6), None),
            (launch.to_owned(), Some(4), None),
            (
                xres.to_owned(),
                Some(3),
                Some("wm.binding.bluetooth: Shift+F12".to_owned())
            ),
            (
                xres.to_owned(),
                Some(1),
                Some("wm.binding.launcher.app: Shift+F12".to_owned())
            ),
        ]
    );
    assert_eq!(found[0].evidence[0].package, None);
    // Every launcher's key is a resource the user set, so no binding can
    // move through a resource at its default: the fix gives each later
    // launcher's resource a free key of its own, the command launcher F1,
    // bluetooth F2 (F1 is taken by then); both sessions write the same
    // values.
    let proposals = DuplicateBinding.fixes(&context(&t)).unwrap();
    assert!(
        proposals
            .iter()
            .all(|p| p.finding.fixes[0].class == FixClass::Guided)
    );
    assert_eq!(
        proposals[0].finding.fixes[0].summary,
        "The other binding's key is not a resource left at its default, so give your wm.binding.launcher.cmd the key F1: change `wm.binding.launcher.cmd: Shift+F12` to `wm.binding.launcher.cmd: F1` in ~/.config/regolith3/Xresources, so that the shipped bindsym Mod4+Shift+F12 moves to bindsym Mod4+F1; put another free key there if you prefer."
    );
    let cmd = FileEdit {
        path: xres.to_owned(),
        edit: Edit::Splice {
            range: 60..69,
            expect: b"Shift+F12".to_vec(),
            with: b"F1".to_vec(),
        },
    };
    let bluetooth = FileEdit {
        path: xres.to_owned(),
        edit: Edit::Splice {
            range: 92..101,
            expect: b"Shift+F12".to_vec(),
            with: b"F2".to_vec(),
        },
    };
    assert_eq!(
        edits(&proposals),
        [
            vec![cmd.clone()],
            vec![bluetooth.clone()],
            vec![cmd],
            vec![bluetooth]
        ]
    );
    t.file(
        xres,
        "wm.binding.launcher.app: Shift+F12\n\
         wm.binding.launcher.cmd: F1\n\
         wm.binding.bluetooth: F2\n",
    );
    assert!(findings(&DuplicateBinding, &t).is_empty());

    // Keys of their own: nothing, and the user's Mod4+b is free.
    let t = launcher_tree(
        "wm.binding.launcher.app: Shift+F10\n\
         wm.binding.launcher.cmd: Shift+F11\n\
         wm.binding.bluetooth: Shift+F12\n",
    );
    assert!(findings(&DuplicateBinding, &t).is_empty());
    // Without resources the user's Mod4+b doubles the shipped binding,
    // which is the user binding's finding alone.
    let t = launcher_tree("");
    assert_eq!(
        summary(&findings(&DuplicateBinding, &t)),
        [(
            Severity::Error,
            vec![Session::I3],
            format!("{UI}/50_keys"),
            Some(1)
        ),]
    );
}

#[test]
fn resources_that_name_no_key_are_rekeyed_only_where_i3_counts_them_as_one() {
    // Seen live (elyoni): the user set `wm.binding.display: none` and
    // `wm.binding.browser: none`, which switches both bindings off. Checked
    // in i3 4.24 and sway 1.10: i3 leaves one binding on `none` unbound
    // with no error, but counts two as one key (Duplicate keybinding, the
    // nagbar); sway rejects each line (`Unknown key or button 'none'`, the
    // swaynag) and overwrites nothing, so a key for one resource would not
    // end it.
    let launch = "/usr/share/regolith/common/config.d/20_launch";
    let xres = "/home/user/.config/regolith3/Xresources";
    let t = launcher_tree("wm.binding.launcher.cmd: none\nwm.binding.bluetooth: none\n");
    let proposals = DuplicateBinding.fixes(&context(&t)).unwrap();
    let shown: Vec<_> = proposals
        .iter()
        .map(|p| {
            (
                p.finding.severity,
                p.finding.sessions.clone(),
                p.finding.fixes[0].class,
                p.finding.fixes[0].summary.clone(),
            )
        })
        .collect();
    assert_eq!(
        shown,
        [
            (
                Severity::Error,
                vec![Session::I3],
                FixClass::Guided,
                "`wm.binding.bluetooth: none` names no key, which switches the binding off, but i3 counts the two bindings on `none` as one key, and the other binding's key is not a resource left at its default, so give your wm.binding.bluetooth the key F1: change `wm.binding.bluetooth: none` to `wm.binding.bluetooth: F1` in ~/.config/regolith3/Xresources, so that the shipped bindsym Mod4+none moves to bindsym Mod4+F1; put another free key there if you prefer, or, to keep the binding off, a key name that no key of your keyboard types and no other binding uses, such as F35 (i3 and sway accept such a name, and no key press runs it).".to_owned()
            ),
            (
                Severity::Error,
                vec![Session::Sway],
                FixClass::ReportOnly,
                "`none` names no key, which switches a binding off in i3 while no other binding has it, but sway rejects the line: to switch these bindings off in both sessions, give each of these resources a key name that no key of your keyboard types and no other binding uses, a different one for each, such as F35 and F34 (i3 and sway accept such a name, and no key press runs it); or remove a resource's line to bring its binding back.".to_owned()
            ),
        ]
    );
    assert_eq!(
        proposals[1].finding.message,
        format!(
            "bindsym Mod4+none at the shipped {launch}:6 and the shipped {launch}:5 get the key none from the user's resources (wm.binding.bluetooth and wm.binding.launcher.cmd), a key sway does not know: sway rejects both lines (Unknown key or button) and shows its swaynag at every login"
        )
    );
    // Only i3's finding changes the file.
    assert_eq!(
        edits(&proposals),
        [
            vec![FileEdit {
                path: xres.to_owned(),
                edit: Edit::Splice {
                    range: 52..56,
                    expect: b"none".to_vec(),
                    with: b"F1".to_vec(),
                },
            }],
            vec![],
        ]
    );
    // One binding switched off: i3 leaves it unbound, nothing collides,
    // nothing is rekeyed. Nor are two that name different unknown keys.
    t.file(xres, "wm.binding.bluetooth: none\n");
    assert!(findings(&DuplicateBinding, &t).is_empty());
    t.file(
        xres,
        "wm.binding.launcher.cmd: none\nwm.binding.bluetooth: off\n",
    );
    assert!(findings(&DuplicateBinding, &t).is_empty());

    // Seen live (elyoni, Regolith 3.5): sway-regolith binds nothing on the
    // key `none` (its patch 10-bind-none-disables-binding logs "contains
    // the key none, nothing to do"), so sway has no finding; i3's
    // duplicate stays. A key sway-regolith does not know either is still
    // rejected.
    t.file(
        xres,
        "wm.binding.launcher.cmd: none\nwm.binding.bluetooth: none\n",
    )
    .file(
        "/usr/bin/sway",
        "\0bindsym - %s contains the key none, nothing to do\0",
    );
    let sessions = |t: &TempTree| -> Vec<Vec<Session>> {
        findings(&DuplicateBinding, t)
            .into_iter()
            .map(|f| f.sessions)
            .collect()
    };
    assert_eq!(sessions(&t), [vec![Session::I3]]);
    t.file(
        xres,
        "wm.binding.launcher.cmd: nosuchkey\nwm.binding.bluetooth: nosuchkey\n",
    );
    assert_eq!(sessions(&t), [vec![Session::I3], vec![Session::Sway]]);
}

#[test]
fn the_other_shipped_binding_moves_so_that_the_users_key_stays() {
    let xres = "/home/user/.config/regolith3/Xresources";
    let fixes = |t: &TempTree| -> Vec<(FixClass, String, Vec<FileEdit>)> {
        let proposals = DuplicateBinding.fixes(&context(t)).unwrap();
        let edits = edits(&proposals);
        proposals
            .into_iter()
            .zip(edits)
            .map(|(p, e)| {
                (
                    p.finding.fixes[0].class,
                    p.finding.fixes[0].summary.clone(),
                    e,
                )
            })
            .collect()
    };
    let append = |line: &str| FileEdit {
        path: xres.to_owned(),
        edit: Edit::Append {
            line: line.as_bytes().to_vec(),
        },
    };
    let splice = |range: std::ops::Range<usize>, expect: &str, with: &str| FileEdit {
        path: xres.to_owned(),
        edit: Edit::Splice {
            range,
            expect: expect.as_bytes().to_vec(),
            with: with.as_bytes().to_vec(),
        },
    };
    // The user put wifi on the screenshot's key: the screenshot binding,
    // whose resource is at its default, moves through it; the user's line
    // stays as it is. Both sessions write the same line.
    let t = settings_tree(&format!("{UI}/60_keys"), "");
    t.file(xres, "! keys\nwm.binding.wifi:  Shift+Print\n");
    let moved = (
        FixClass::Guided,
        "Move the shipped bindsym Mod4+Shift+Print to bindsym Mod4+F1 through its resource: add `wm.binding.screenshot: F1` to ~/.config/regolith3/Xresources, so that your wm.binding.wifi: Shift+Print keeps its key; put another free key there if you prefer.".to_owned(),
        vec![append("wm.binding.screenshot: F1\n")],
    );
    assert_eq!(fixes(&t), [moved.clone(), moved]);
    t.file(
        xres,
        "! keys\nwm.binding.wifi:  Shift+Print\nwm.binding.screenshot: F1\n",
    );
    assert!(findings(&DuplicateBinding, &t).is_empty());
    // A copy of the shipped partial reads the resource too, but CFG-002
    // moves it aside in the same run (ethho), so it does not count.
    t.file(xres, "! keys\nwm.binding.wifi:  Shift+Print\n")
        .file(
            &format!("{UC}/60_settings"),
            "set_from_resource $wm.binding.wifi wm.binding.wifi w\n\
         set_from_resource $wm.binding.screenshot wm.binding.screenshot Shift+Print\n\
         bindsym $mod+$wm.binding.wifi exec wifi\n\
         bindsym $mod+$wm.binding.screenshot exec shot\n",
        );
    let edits_of =
        |t: &TempTree| -> Vec<Vec<FileEdit>> { fixes(t).into_iter().map(|(_, _, e)| e).collect() };
    let screenshot = vec![append("wm.binding.screenshot: F1\n")];
    assert_eq!(edits_of(&t), [screenshot.clone(), screenshot]);

    // The other binding's key is literal: the user's resource takes the
    // free key on its line.
    let t = settings_tree(&format!("{UI}/60_keys"), "");
    t.file(
        "/usr/share/regolith/common/config.d/70_literal",
        "bindsym $mod+x exec literal\n",
    )
    .file(xres, "wm.binding.wifi: x\n");
    let rekeyed = (
        FixClass::Guided,
        "The other binding's key is not a resource left at its default, so give your wm.binding.wifi the key F1: change `wm.binding.wifi: x` to `wm.binding.wifi: F1` in ~/.config/regolith3/Xresources, so that the shipped bindsym Mod4+x moves to bindsym Mod4+F1; put another free key there if you prefer.".to_owned(),
        vec![splice(17..18, "x", "F1")],
    );
    assert_eq!(fixes(&t), [rekeyed.clone(), rekeyed]);
    t.file(xres, "wm.binding.wifi: F1\n");
    assert!(findings(&DuplicateBinding, &t).is_empty());

    // A user binding reads the other binding's resource, so moving it
    // would move the user's binding: the user's resource takes the key.
    let t = settings_tree(
        &format!("{UI}/60_keys"),
        "bindsym $mod+Control+$wm.binding.screenshot exec mine\n",
    );
    t.file(xres, "wm.binding.wifi: Shift+Print\n");
    let fallback = (
        FixClass::Guided,
        "No free key works for the other binding, so give your wm.binding.wifi the key F1: change `wm.binding.wifi: Shift+Print` to `wm.binding.wifi: F1` in ~/.config/regolith3/Xresources, so that the shipped bindsym Mod4+Shift+Print moves to bindsym Mod4+F1; put another free key there if you prefer.".to_owned(),
        vec![splice(17..28, "Shift+Print", "F1")],
    );
    assert_eq!(fixes(&t), [fallback.clone(), fallback]);
    // With the value continued on the next line, it is not rewritten
    // either: the finding is left to the user.
    t.file(xres, "wm.binding.wifi: Shift+\\\nPrint\n");
    let left = fixes(&t);
    assert!(!left.is_empty());
    assert!(
        left.iter()
            .all(|(class, _, e)| *class == FixClass::ReportOnly && e.is_empty()),
        "{left:#?}"
    );

    // Seen live (ethho): the user left `wm.binding.up` and
    // `wm.binding.down` empty and put `left` on j. i3 takes the next word of
    // each line for the key, so the two focus bindings meet on `focus`; the
    // fix gives the user's empty line a key and says it was left empty.
    // sway uses the default j for `down`, on the user's `left`: `down`
    // moves through its resource, and the fix says that too.
    let t = tree(BOTH_INSTALLED);
    t.file(
        "/usr/share/regolith/common/config.d/30_navigation",
        "set_from_resource $wm.binding.left wm.binding.left h\n\
         set_from_resource $wm.binding.up wm.binding.up k\n\
         set_from_resource $wm.binding.down wm.binding.down j\n\
         bindsym $mod+$wm.binding.left focus left\n\
         bindsym $mod+$wm.binding.down focus down\n\
         bindsym $mod+$wm.binding.up focus up\n",
    )
    .file(
        xres,
        "wm.binding.up:\nwm.binding.down:\nwm.binding.left: j\n",
    );
    let empty = "an empty value unbinds nothing (i3 takes the next word of each line that reads it for the key, sway uses the default key)";
    assert_eq!(
        fixes(&t),
        [
            (
                FixClass::Guided,
                format!(
                    "You left wm.binding.up empty, but {empty}, and the other binding's key is not a resource left at its default, so give your wm.binding.up the key F1: change `wm.binding.up:` to `wm.binding.up: F1` in ~/.config/regolith3/Xresources, so that the shipped bindsym Mod4+focus moves to bindsym Mod4+F1; put another free key there if you prefer."
                ),
                vec![splice(14..14, "", "F1")],
            ),
            (
                FixClass::Guided,
                format!(
                    "Move the shipped bindsym Mod4+j to bindsym Mod4+F2 through its resource: you left wm.binding.down empty, but {empty}, so add `wm.binding.down: F2` to ~/.config/regolith3/Xresources, so that your wm.binding.left: j keeps its key; put another free key there if you prefer."
                ),
                vec![append("wm.binding.down: F2\n")],
            ),
        ]
    );

    // Every key the fix could pick is taken: left to the user.
    let mut taken = String::new();
    for mods in ["", "Shift+", "Control+", "Control+Shift+"] {
        for n in 1..=12 {
            taken.push_str(&format!("bindsym $mod+{mods}F{n} nop\n"));
        }
    }
    let t = settings_tree(&format!("{UI}/60_keys"), "");
    t.file(xres, "wm.binding.screenshot: w\n")
        .file("/usr/share/regolith/common/config.d/10_taken", &taken);
    let left = fixes(&t);
    assert!(!left.is_empty());
    assert!(
        left.iter()
            .all(|(class, _, e)| *class == FixClass::ReportOnly && e.is_empty())
    );
}

#[test]
fn a_later_shipped_sway_binding_with_no_warn_draws_no_overwrite() {
    // The shipped grimshot partial: with `wm.mod: Mod1`, `$mod+Print` is
    // Alt+Print, which the later `--no-warn` line replaces silently.
    let grimshot = "/usr/share/regolith/sway/config.d/80_grimshot";
    let shots = |flag: &str| {
        let t = tree(BOTH_INSTALLED);
        t.file(
            grimshot,
            format!(
                "set_from_resource $wm.binding.screenshot.window wm.binding.screenshot.window Print\n\
                 bindsym $mod+$wm.binding.screenshot.window exec grimshot copy active\n\
                 set_from_resource $wm.binding.screenshot.save_window wm.binding.screenshot.save_window Alt+Print\n\
                 bindsym{flag} $wm.binding.screenshot.save_window exec grimshot --notify save active\n"
            ),
        )
        .file("/home/user/.config/regolith3/Xresources", "wm.mod: Mod1\n");
        t
    };
    assert!(findings(&DuplicateBinding, &shots(" --no-warn")).is_empty());
    // Without the flag sway warns about the overwrite.
    let found = findings(&DuplicateBinding, &shots(""));
    assert_eq!(
        summary(&found),
        [(
            Severity::Warning,
            vec![Session::Sway],
            grimshot.to_owned(),
            Some(4)
        )]
    );
    assert_eq!(
        found[0].message,
        format!(
            "bindsym Mod1+Print at the shipped {grimshot}:4 overwrites the shipped binding at {grimshot}:2 because the user's resources (wm.mod) put both bindings on the same key, and sway shows a swaynag warning about it at every login"
        )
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
fn a_same_named_user_file_moves_aside_only_when_it_copies_the_shipped_one() {
    // Seen in real configurations: a user file that only bears the shipped
    // partial's name (one autostart line, or the user's own bindings) was
    // moved aside like a copy, and its lines stopped loading.
    let t = tree(BOTH_INSTALLED);
    let path = format!("{UC}/15_base");
    let moved = Repair::Edits(vec![FileEdit {
        path: path.clone(),
        edit: Edit::Move {
            to: "/home/user/.config/regolith3/common-wm/disabled/15_base".into(),
        },
    }]);
    let own = "Rename the user file: its lines are its own, not a copy of the shipped partial, and Regolith 3.5 loads it on top of the shipped one either way.";
    t.file(&path, "exec google-chrome\n");
    let proposals = SameName.fixes(&context(&t)).unwrap();
    assert_eq!(proposals.len(), 2, "{proposals:?}");
    for p in &proposals {
        assert_eq!(p.finding.severity, Severity::Warning);
        assert_eq!(p.repair, Repair::None);
        assert_eq!(p.finding.fixes[0].class, FixClass::ReportOnly);
        assert_eq!(p.finding.fixes[0].summary, own);
    }
    // A copy of an older release, blanks aside and with the Regolith 2
    // resource names, is a copy when at least a quarter of its lines are
    // the shipped partial's.
    t.file(
        &path,
        "# my copy\n\
         set_from_resource $term i3-wm.program.terminal /usr/bin/x-terminal-emulator\n\
         bindsym   $mod+Return exec $term\n\
         exec mine\n",
    );
    let proposals = SameName.fixes(&context(&t)).unwrap();
    assert_eq!(proposals.len(), 2);
    assert!(proposals.iter().all(|p| p.repair == moved));
    t.file(
        &path,
        "bindsym $mod+q kill\nexec mine\nexec other\nexec third\n",
    );
    let proposals = SameName.fixes(&context(&t)).unwrap();
    assert!(proposals.iter().all(|p| p.repair == moved));
    // Less than a quarter is the user's own file.
    t.file(
        &path,
        "bindsym $mod+q kill\nexec mine\nexec other\nexec third\nexec fourth\n",
    );
    let proposals = SameName.fixes(&context(&t)).unwrap();
    assert!(proposals.iter().all(|p| p.repair == Repair::None));
    // A file of comments only loads nothing: moving it loses nothing.
    t.file(&path, "# bindsym $mod+q exec mine\n");
    let proposals = SameName.fixes(&context(&t)).unwrap();
    assert!(proposals.iter().all(|p| p.repair == moved));
    // The user's own file stays where it is, so its duplicate binding is
    // reported, while one in a copy is left to the move.
    std::fs::remove_file(t.path(&path)).unwrap();
    let mine = format!("{UI}/15_base");
    t.file(&mine, "bindsym $mod+q exec mine\nexec a\n");
    let found = findings(&DuplicateBinding, &t);
    assert_eq!(
        summary(&found),
        [(Severity::Error, vec![Session::I3], mine.clone(), Some(1))]
    );
    t.file(
        &mine,
        "bindsym $mod+q exec mine\nbindsym $mod+Return exec $term\n",
    );
    assert!(findings(&DuplicateBinding, &t).is_empty());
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
    let never = findings(&NeverRead, &t);
    // The directory sits in sway's folder: i3 never meets it.
    assert!(
        never[1].message.contains("sway logs an error for it") && !never[1].message.contains("i3"),
        "{}",
        never[1].message
    );
    assert_eq!(
        summary(&never),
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
fn classic_partial_folders_are_never_read() {
    // Partials in the classic folders: nothing includes them. A hidden
    // file alone is not a partial, and a folder a user root configuration
    // includes is read.
    let t = tree(BOTH_INSTALLED);
    t.file(
        "/home/user/.config/i3/config.d/10_keys",
        "bindsym Mod4+F1 nop\n",
    )
    .file("/home/user/.config/i3/config.d/20_gaps", "gaps inner 4\n")
    .file("/home/user/.config/sway/config.d/.keep", "");
    assert_eq!(
        summary(&findings(&NeverRead, &t)),
        [(
            Severity::Warning,
            vec![Session::I3],
            "/home/user/.config/i3/config.d".into(),
            None
        )]
    );
    assert!(
        findings(&NeverRead, &t)[0]
            .message
            .starts_with("the 2 file(s) in")
    );
    t.file(
        "/home/user/.config/sway/config.d/10_out",
        "output * bg #000000 solid_color\n",
    )
    .file(
        "/home/user/.config/regolith3/sway/config",
        format!(
            "{}include ~/.config/sway/config.d/*\n",
            ROOT_I3.replace("/i3/", "/sway/")
        ),
    );
    let paths: Vec<String> = findings(&NeverRead, &t)
        .iter()
        .map(|f| f.evidence[0].path.clone().unwrap_or_default())
        .collect();
    assert_eq!(paths, ["/home/user/.config/i3/config.d"]);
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
    )
    // The home configures sway too, so the sessions are compared.
    .file(&format!("{US}/50_border"), "default_border pixel 2\n");
    let execs = DoubleExec.fixes(&context(&t)).unwrap();
    assert_eq!(execs.len(), 2);
    assert!(
        matches!(&execs[0].repair, Repair::Edits(edits) if matches!(
            &edits[0].edit,
            Edit::Splice { with, .. } if with == b"# exec --no-startup-id rofication-daemon \\\n#   --x"
        )),
        "{:?}",
        execs[0].repair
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
fn a_user_root_that_defines_less_leaves_shipped_variables_undefined() {
    // A root configuration copied from an older release includes the
    // shipped partials but does not set the variables they use.
    let t = tree(BOTH_INSTALLED);
    let lines = |t: &TempTree| -> Vec<(Vec<Session>, String)> {
        UndefinedVariable
            .fixes(&context(t))
            .unwrap()
            .into_iter()
            .map(|p| (p.finding.sessions, p.finding.message))
            .collect()
    };
    // The shipped root configuration defines everything.
    assert!(lines(&t).is_empty());
    t.file(
        "/home/user/.config/regolith3/i3/config",
        "include /usr/share/regolith/common/config.d/*\n",
    );
    let found = lines(&t);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(found[0].0, [Session::I3]);
    assert!(
        found[0].1.starts_with(
            "nothing defines $mod, which 2 lines of the shipped partials use (the first /usr/share/regolith/common/config.d/15_base:2)"
        ),
        "{}",
        found[0].1
    );
    assert!(found[0].1.ends_with("the user root configuration /home/user/.config/regolith3/i3/config does not set it as the shipped root configuration does"));
}

#[test]
fn a_home_that_configures_one_session_is_not_compared() {
    // An i3 user's partial: their own bindings and a terminal default, the
    // kind of file most homes with Regolith configuration hold. Nothing in
    // the sway folder, so nothing is "for one session only".
    let t = tree(BOTH_INSTALLED);
    t.file(
        &format!("{UI}/90_mine"),
        "set_from_resource $term wm.program.terminal /usr/bin/foot\n\
         bindsym Mod4+F2 exec firefox\nbindsym Mod4+F3 exec thunar\n",
    );
    assert!(findings(&OneSession, &t).is_empty());
    // A common-wm line i3 misreads is still reported: both sessions read it.
    t.file(&format!("{UC}/20_input"), "input * xkb_layout us\n");
    assert_eq!(
        summary(&findings(&OneSession, &t)),
        [
            (
                Severity::Warning,
                vec![Session::I3],
                format!("{UC}/20_input"),
                Some(1)
            ),
            (
                Severity::Warning,
                vec![Session::Sway],
                format!("{UC}/20_input"),
                Some(1)
            )
        ]
    );
    // With a sway partial of its own, the i3 bindings are compared again.
    t.file(&format!("{US}/90_mine"), "bindsym Mod4+F2 exec firefox\n");
    let lines: Vec<Option<u32>> = findings(&OneSession, &t)
        .iter()
        .filter(|f| f.evidence[0].path.as_deref() == Some(&format!("{UI}/90_mine")))
        .map(|f| f.evidence[0].line)
        .collect();
    assert_eq!(lines, [Some(1), Some(3)]);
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
    // Only $mod moves to Alt: $mod and $alt are both Mod1, so a Super
    // spelled out lands on a key no binding written with them uses.
    t.file("/home/user/.config/regolith3/Xresources", "wm.mod: Mod1\n")
        .file(
            &format!("{UI}/50_keys"),
            "bindsym Mod4+F3 nop\nbindsym $mod+F4 nop\nbindsym Mod1+F5 nop\n",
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
    assert_eq!(found[0].evidence.len(), 2);
    assert_eq!(
        found[0].evidence[1].path.as_deref(),
        Some("/home/user/.config/regolith3/Xresources")
    );
    // Both swapped: Super is $alt now, and Super+L to lock the screen is
    // the same key as $alt+l, a choice rather than a mistake; Alt is $mod.
    t.file(
        "/home/user/.config/regolith3/Xresources",
        "wm.mod: Mod1\nwm.alt: Mod4\n",
    );
    assert!(findings(&LiteralModifiers, &t).is_empty());
    t.file(
        &format!("{US}/90_swaylock"),
        "bindsym Mod4+L exec swaylock\n",
    );
    assert!(findings(&LiteralModifiers, &t).is_empty());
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
        "dpkg-query",
        "Debian's package query tool, which Fedora does not have",
    ),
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
            &"`wm.program.p11` at /home/user/.config/regolith3/Xresources:12 runs `/snap/bin/ghostty`, a Snap application that is not installed, so the command fails"
        ),
        "{messages:#?}"
    );
}

#[test]
fn parity_advice_never_proposes_a_missing_program() {
    // Fedora: the user's copy of the Debian default.
    // The home configures both sessions, so they are compared.
    let t = fedora_tree(vec![]);
    t.file(
        &format!("{UI}/15_base_launchers"),
        "set_from_resource $term wm.program.terminal /usr/bin/x-terminal-emulator\n",
    )
    .file(&format!("{US}/90_mine"), "# sway only\n");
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
    )
    .file(&format!("{US}/90_mine"), "# sway only\n");
    let found = findings(&OneSession, &t);
    assert_eq!(
        found[0].fixes[0].summary,
        "Put `wm.program.terminal: /usr/bin/foot` into ~/.config/regolith3/Xresources instead."
    );
}

fn shown(check: &dyn Check, t: &TempTree) -> Vec<String> {
    crate::shown::proposals(&check.fixes(&context(t)).unwrap())
}

const KEEP_ONE: &str = "fix ReportOnly: Keep one bar block: remove or turn off the partials holding the others.\n  repair None";

#[test]
fn bars_without_a_user_partial_to_move() {
    // Two shipped bars in sway; in i3 a bar in the packaged root next to
    // the shipped one: nothing the doctor may move.
    let t = tree(BOTH_INSTALLED);
    t.file(
        "/usr/share/regolith/sway/config.d/71_bar2",
        "bar {\n  id second\n}\n",
    )
    .file("/etc/regolith/i3/config", format!("{ROOT_I3}bar {{\n}}\n"));
    assert_eq!(
        shown(&SecondBar, &t),
        [
            format!(
                "Warning the i3 session draws 2 bars: the shipped bar-0 (/usr/share/regolith/i3/config.d/70_bar:2) and the other bar-1 (/etc/regolith/i3/config:7)\n  at /usr/share/regolith/i3/config.d/70_bar:2\n  at /etc/regolith/i3/config:7\n  {KEEP_ONE}"
            ),
            format!(
                "Warning the sway session draws 2 bars: the shipped bar-0 (/usr/share/regolith/sway/config.d/70_bar:1), second (/usr/share/regolith/sway/config.d/71_bar2:1)\n  at /usr/share/regolith/sway/config.d/70_bar:1\n  at /usr/share/regolith/sway/config.d/71_bar2:1\n  {KEEP_ONE}"
            ),
        ]
    );
}

#[test]
fn a_user_root_configuration_with_its_own_bars_hides_the_shipped_partials() {
    let t = tree(BOTH_INSTALLED);
    t.file(
        "/home/user/.config/regolith3/i3/config",
        "include ~/.config/regolith3/i3/config.d/*\n",
    )
    .file(&format!("{UI}/10_a"), "bar {\n}\n")
    .file(&format!("{UI}/20_b"), "bar {\n}\n");
    assert_eq!(
        shown(&SecondBar, &t),
        [format!(
            "Warning the i3 session draws 2 bars: the user's bar-0 ({UI}/10_a:1), bar-1 ({UI}/20_b:1)\n  at {UI}/10_a:1\n  at {UI}/20_b:1\n  {KEEP_ONE}"
        )]
    );
    // Nothing defines $mod or $alt: no modifier is judged.
    assert!(shown(&LiteralModifiers, &t).is_empty());
    assert_eq!(
        shown(&NeverRead, &t),
        [
            "Warning the i3 session reads the user root configuration /home/user/.config/regolith3/i3/config, which leaves out 3 shipped partial(s) that /etc/regolith/i3/config would load\n  at /home/user/.config/regolith3/i3/config\n  at /usr/share/regolith/common/config.d/15_base\n  at /usr/share/regolith/common/config.d/82_daemon\n  at /usr/share/regolith/i3/config.d/70_bar\n  fix ReportOnly: Remove the user root configuration and put your changes into partials under ~/.config/regolith3, or include the shipped folders from it.\n  repair None"
        ]
    );
}

#[test]
fn partials_of_a_session_that_is_not_installed() {
    // Only i3: the sway folder and the classic sway file are nobody's.
    let t = tree(&["regolith-session-flashback", "regolith-wm-config"]);
    t.file(&format!("{US}/50_x"), "bindsym Mod4+x nop\n")
        .file(&format!("{US}/.hidden"), "")
        .file("/home/user/.config/sway/config", "");
    assert_eq!(
        shown(&NeverRead, &t),
        [format!(
            "Info {US} holds partials, but the sway session is not installed, so nothing reads them\n  at {US}\n  fix ReportOnly: Move partials meant for both sessions to ~/.config/regolith3/common-wm/config.d.\n  repair None"
        )]
    );
    // A folder with hidden files only holds no partial.
    std::fs::remove_file(t.path(&format!("{US}/50_x"))).unwrap();
    assert!(shown(&NeverRead, &t).is_empty());
}

#[test]
fn with_the_partial_helper_a_user_partial_replaces_or_switches_off() {
    let t = tree(BOTH_INSTALLED);
    t.file(
        "/etc/regolith/i3/config",
        "include $(/usr/bin/regolith-wm-partials i3)\n",
    )
    .file(&format!("{UI}/70_bar"), "bar {\n}\n")
    .file(&format!("{UC}/15_base"), "");
    let both = format!(
        "at {UC}/15_base\n  at /usr/share/regolith/common/config.d/15_base [regolith-wm-config]"
    );
    assert_eq!(
        shown(&SameName, &t),
        [
            format!(
                "Info {UI}/70_bar takes the place of the shipped partial /usr/share/regolith/i3/config.d/70_bar in the i3 session; the shipped partial defines $bar_font, which the user file does not\n  at {UI}/70_bar\n  at /usr/share/regolith/i3/config.d/70_bar\n  fix ReportOnly: Nothing to do: with the partial helper a user partial replaces the shipped one of its name.\n  repair None"
            ),
            format!(
                "Info {UC}/15_base switches the shipped partial /usr/share/regolith/common/config.d/15_base off in the i3 session; the shipped partial defines $term, which the user file does not\n  {both}\n  fix ReportOnly: Nothing to do: an empty user file or a link to /dev/null turns the shipped partial of its name off.\n  repair None"
            ),
            // sway still loads both.
            format!(
                "Warning {UC}/15_base bears the name of the shipped partial /usr/share/regolith/common/config.d/15_base, but without the partial helper both are read: the user file is loaded on top of the shipped one instead of replacing it; the shipped partial defines $term, which the user file does not\n  {both}\n  fix Guided: Move {UC}/15_base to /home/user/.config/regolith3/common-wm/disabled/15_base, which nothing loads, and keep only the lines that differ from the shipped partial under another name.\n  repair Edits([FileEdit {{ path: \"{UC}/15_base\", edit: Move {{ to: \"/home/user/.config/regolith3/common-wm/disabled/15_base\" }} }}])"
            ),
        ]
    );
    // The directory and leftover rules are the additive model's.
    t.dir(&format!("{UI}/snippets"))
        .file(&format!("{UI}/30_nav~"), "bindsym Mod4+F1 nop\n");
    assert!(shown(&NeverRead, &t).is_empty());
    assert!(shown(&Leftovers, &t).is_empty());
}

#[test]
fn a_shipped_leftover_is_reported_but_not_moved() {
    let t = tree(BOTH_INSTALLED);
    t.file(
        "/usr/share/regolith/common/config.d/15_base~",
        "bindsym Mod4+F1 nop\n",
    );
    let one = "Warning /usr/share/regolith/common/config.d/15_base~ is a leftover by its name, yet the include loads it like any other partial, doubling what it holds\n  at /usr/share/regolith/common/config.d/15_base~\n  fix ReportOnly: Remove the leftover, or move it out of the partial folder.\n  repair None";
    assert_eq!(shown(&Leftovers, &t), [one, one]);
}

#[test]
fn mode_bindings_and_common_lines_only_sway_reads() {
    let t = tree(BOTH_INSTALLED);
    t.file(
        "/usr/share/regolith/common/config.d/20_mode",
        "mode \"resize\" {\n  bindsym Escape mode default\n}\n",
    )
    .file(
        &format!("{UC}/50_mode"),
        "mode \"resize\" {\n  bindsym Escape mode default\n}\ninput * xkb_layout us\nbindswitch lid:on nop\nbindsym --locked Mod4+F7 nop\n",
    )
    .file(
        &format!("{UI}/50_only"),
        "bindsym Mod4+F8 nop\nset $v $nothing\n",
    )
    // The home configures both sessions, so they are compared.
    .file(&format!("{US}/90_mine"), "# sway only\n");
    assert_eq!(
        shown(&DuplicateBinding, &t),
        [format!(
            "Warning bindsym Escape in mode \"resize\" at {UC}/50_mode:2 overwrites the shipped binding at /usr/share/regolith/common/config.d/20_mode:2, and sway shows a swaynag warning about it at every login\n  at {UC}/50_mode:2\n  at /usr/share/regolith/common/config.d/20_mode:2\n  fix ReportOnly: In i3, which reads this file too, the earlier binding keeps the key: remove the user binding or bind it to another key.\n  repair None"
        )]
    );
    let sway_line = |line: u32, why: &str| {
        format!(
            "Warning {UC}/50_mode:{line} is read by both sessions, but {why}\n  at {UC}/50_mode:{line}\n  fix ReportOnly: Move the line to ~/.config/regolith3/sway/config.d.\n  repair None"
        )
    };
    let input = sway_line(
        4,
        "`input` is a sway directive, and i3 reports a configuration error for it",
    );
    let switch = sway_line(
        5,
        "i3 reads `bindswitch` as a `bind` line whose key it cannot parse, so the binding never takes effect",
    );
    let locked = sway_line(
        6,
        "--locked only sway understands; i3 merges unknown words into the keysym, so the binding never fires there",
    );
    assert_eq!(
        shown(&OneSession, &t),
        [
            format!(
                "Warning bindsym Mod4+F8 at {UI}/50_only:1 sits in the i3 folder, and nothing binds that key in the sway session\n  at {UI}/50_only:1\n  fix ReportOnly: Move the binding to ~/.config/regolith3/common-wm/config.d if it is meant for both sessions.\n  repair None"
            ),
            input.clone(),
            input,
            switch.clone(),
            switch,
            locked.clone(),
            locked,
        ]
    );
    // A variable used in a `set` line is left to the line that uses it.
    assert!(shown(&UndefinedVariable, &t).is_empty());
}

#[test]
fn sway_words_in_an_i3_binding_are_named_as_such() {
    // A binding copied from a sway configuration into the i3 folder, as
    // seen live: i3 takes the flag for the key and the binding never
    // fires. That, not a key sway lacks, is what the finding says.
    let t = tree(BOTH_INSTALLED);
    let custom = format!("{UI}/99_custom");
    t.file(
        &custom,
        "bindsym --no-warn $mod+Shift+Return exec firefox\nbindsym --to-code Super+F9 nop\nbindsym Mod4+F8 nop\n",
    )
    .file(&format!("{US}/90_mine"), "# sway only\n");
    let fix_tail = "; if the binding is meant for sway, move it to ~/.config/regolith3/sway/config.d.\n  repair None";
    assert_eq!(
        shown(&OneSession, &t),
        [
            format!(
                "Warning bindsym Mod4+F8 at {custom}:3 sits in the i3 folder, and nothing binds that key in the sway session\n  at {custom}:3\n  fix ReportOnly: Move the binding to ~/.config/regolith3/common-wm/config.d if it is meant for both sessions.\n  repair None"
            ),
            format!(
                "Warning {custom}:1 is an i3 binding with --no-warn, which only sway understands: i3 takes it for part of the key, reports that it cannot translate the key, and the binding never fires\n  at {custom}:1\n  fix ReportOnly: Take --no-warn out of the line (i3 has no such flag){fix_tail}"
            ),
            format!(
                "Warning {custom}:2 is an i3 binding with --to-code, Super, which only sway understands: i3 takes them for part of the key, reports that it cannot translate the key, and the binding never fires\n  at {custom}:2\n  fix ReportOnly: Take --to-code out of the line (i3 has no such flag) and write Super as i3 names the modifiers (Mod4 for Super, Mod1 for Alt){fix_tail}"
            ),
        ]
    );
    // The user's own i3 root configuration too, on a system with i3 alone.
    let t = tree(&["regolith-session-flashback", "regolith-wm-config"]);
    t.file(
        "/home/user/.config/regolith3/i3/config",
        format!("{ROOT_I3}bindsym --locked Mod4+F10 nop\n"),
    );
    let found = shown(&OneSession, &t);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert!(
        found[0].starts_with(
            "Warning /home/user/.config/regolith3/i3/config:7 is an i3 binding with --locked,"
        ),
        "{}",
        found[0]
    );
}

#[test]
fn a_literal_modifier_against_the_default_of_a_resource() {
    let t = tree(BOTH_INSTALLED);
    t.file(
        "/usr/share/regolith/common/config.d/15_base",
        "set_from_resource $mod wm.mod Mod1\nset_from_resource $alt wm.alt Mod1\nbindsym $mod+Return exec x\n",
    )
    .file(&format!("{UI}/50_keys"), "bindsym Mod4+Mod1+F3 nop\n");
    assert_eq!(
        shown(&LiteralModifiers, &t),
        [format!(
            "Warning bindsym Mod1+Mod4+F3 at {UI}/50_keys:1 spells out Mod4 while wm.mod is Mod1, so it lands on another key than the bindings written with $mod and $alt\n  at {UI}/50_keys:1\n  at - wm.mod is Mod1, the default of /usr/share/regolith/common/config.d/15_base:1\n  fix ReportOnly: Write $mod or $alt instead of the literal modifier.\n  repair None"
        )]
    );
}

#[test]
fn a_user_partial_the_doctor_cannot_move_is_only_reported() {
    // A same-name partial whose include entry lies outside the home (a
    // state the model does not produce) is reported without a move.
    let t = tree(BOTH_INSTALLED);
    t.file(&format!("{UI}/70_bar"), "bar {\n}\n");
    let cx = context(&t);
    let mut facts = Facts::gather(&cx);
    let file = facts.configs[0]
        .files
        .iter_mut()
        .find(|f| f.path == format!("{UI}/70_bar"))
        .unwrap();
    file.entry = "/srv/70_bar".into();
    let found = files::same_name(&cx, &facts);
    assert_eq!(found.len(), 1);
    assert_eq!(
        crate::shown::proposal(&found[0]).lines().last(),
        Some("  repair None")
    );
    assert!(
        crate::shown::proposal(&found[0]).contains(
            "fix ReportOnly: Rename the user file, keeping only the lines that differ from the shipped partial."
        )
    );
}

#[test]
fn sway_variables_are_compared_by_case() {
    let t = tree(BOTH_INSTALLED);
    t.file(
        "/usr/share/regolith/sway/config.d/70_bar",
        "set $font mono\nset $Font Mono\nbar {\n}\n",
    )
    .file(&format!("{US}/70_bar"), "set $font sans\nbar {\n}\n");
    let found = shown(&SameName, &t);
    assert_eq!(found.len(), 1);
    assert!(
        found[0].contains("; the shipped partial defines $Font, which the user file does not"),
        "{}",
        found[0]
    );
}

#[test]
fn a_user_root_that_includes_every_shipped_folder_and_no_home() {
    let t = tree(BOTH_INSTALLED);
    t.file("/home/user/.config/regolith3/i3/config", ROOT_I3)
        .file(
            "/etc/regolith/i3/config",
            format!("{ROOT_I3}include /nowhere/*\n"),
        );
    assert!(shown(&NeverRead, &t).is_empty());
    // Without a home there is no user folder to look into.
    let t = tree(&["regolith-session-flashback", "regolith-wm-config"]);
    let cx = Context::new(RootFs::new(t.root()).unwrap());
    assert!(NeverRead.fixes(&cx).unwrap().is_empty());
}

#[test]
fn duplicates_the_doctor_cannot_add_no_warn_to() {
    // A binding in a user root configuration (no partial folder) is
    // reported without an edit.
    let t = tree(BOTH_INSTALLED);
    t.file(
        "/home/user/.config/regolith3/sway/config",
        format!(
            "{}bindsym Mod4+q exec mine\n",
            ROOT_I3.replace("/i3/", "/sway/")
        ),
    )
    .file(
        &format!("{US}/97_lid"),
        "bindswitch --locked --reload lid:on exec swaylock\n",
    );
    let found = shown(&DuplicateBinding, &t);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].starts_with("Warning bindsym Mod4+q at /home/user/.config/regolith3/sway/config:7 overwrites the shipped binding at /usr/share/regolith/common/config.d/15_base:3"),
        "{}",
        found[0]
    );
    assert!(found[0].ends_with("repair None"), "{}", found[0]);
    // `--no-warn` goes only after a `bindsym` or `bindcode` keyword.
    let facts = Facts::gather(&context(&t));
    let sway = facts.config(Session::Sway).unwrap();
    let binding = sway.bindings.iter().find(|b| b.key == "lid:on").unwrap();
    assert_eq!(keys::no_warn(sway, binding), None);
    let binding = sway.bindings.iter().find(|b| b.key == "q").unwrap();
    assert!(keys::no_warn(sway, binding).is_some());
    // The lid binding replaces the clamshell partial's, naming no panel.
    let lid = shown(&LidSwitch, &t);
    assert_eq!(lid.len(), 1);
    assert!(
        lid[0].contains("and Regolith's clamshell handling of the lid stops\n"),
        "{}",
        lid[0]
    );
}

#[test]
fn keys_both_sessions_bind_and_lines_only_i3_reads() {
    // i3 alone: a sway directive in common-wm is read by i3 only.
    let t = tree(&["regolith-session-flashback", "regolith-wm-config"]);
    t.file(&format!("{UC}/50_x"), "output * bg #000000 solid_color\n");
    let found = shown(&OneSession, &t);
    assert_eq!(found.len(), 1);
    assert!(
        found[0].contains("`output` is a sway directive"),
        "{}",
        found[0]
    );
    // A key in the i3 folder that sway binds too is no parity problem; an
    // exec without a program is no daemon.
    // A missing include and a directory outside a partial folder are no
    // directory finding.
    let t = tree(BOTH_INSTALLED);
    t.file(
        &format!("{UI}/50_q"),
        "bindsym Mod4+q exec mine\nexec\nexec --no-startup-id /usr/bin/mine-daemon\n",
    )
    .file(
        "/etc/regolith/i3/config",
        format!("{ROOT_I3}include /nowhere/x\ninclude /etc/regolith/i3/*\n"),
    )
    .dir("/etc/regolith/i3/snippets");
    assert!(shown(&OneSession, &t).is_empty());
    assert!(shown(&DoubleExec, &t).is_empty());
    assert!(shown(&NeverRead, &t).is_empty());
}

#[test]
fn a_sway_duplicate_in_the_sway_folder_gets_no_warn() {
    let t = tree(BOTH_INSTALLED);
    t.file(&format!("{US}/50_q"), "bindsym Mod4+q exec mine\n");
    let found = shown(&DuplicateBinding, &t);
    assert_eq!(found.len(), 1);
    assert!(
        found[0].ends_with(&format!(
            "fix Guided: Add --no-warn to the user binding: it wins under sway anyway, and the flag silences the swaynag warning.\n  repair Edits([FileEdit {{ path: \"{US}/50_q\", edit: Splice {{ range: 7..7, expect: [], with: [32, 45, 45, 110, 111, 45, 119, 97, 114, 110] }} }}])"
        )),
        "{}",
        found[0]
    );
}

#[test]
fn an_i3_duplicate_that_repeats_the_shipped_line_is_removed() {
    // A renamed copy of a shipped partial, as seen live: a line that repeats
    // the shipped binding (blanks aside) is removed, one with another
    // command is left to the user.
    let t = tree(BOTH_INSTALLED);
    let path = format!("{UI}/15_my-base");
    let copy = "bindsym $mod+Return exec mine\nbindsym  $mod+q   kill\n";
    t.file(&path, copy);
    let proposals = DuplicateBinding.fixes(&context(&t)).unwrap();
    assert_eq!(proposals.len(), 2, "{proposals:?}");
    assert_eq!(proposals[0].finding.evidence[0].line, Some(1));
    assert_eq!(proposals[0].repair, Repair::None);
    assert_eq!(
        proposals[0].finding.fixes[0].summary,
        "In i3 the earlier binding keeps the key: remove the user binding or bind it to another key."
    );
    assert_eq!(proposals[1].finding.evidence[0].line, Some(2));
    assert_eq!(
        proposals[1].finding.fixes[0].summary,
        "Remove the user binding: once variables are expanded it is the shipped binding again, so i3 keeps the same binding and stops reporting the duplicate."
    );
    let removal = |range: std::ops::Range<usize>, expect: &[u8]| {
        Repair::Edits(vec![FileEdit {
            path: path.clone(),
            edit: Edit::Splice {
                range,
                expect: expect.to_vec(),
                with: Vec::new(),
            },
        }])
    };
    let start = copy.find("bindsym  ").unwrap();
    assert_eq!(
        proposals[1].repair,
        removal(start..copy.len(), b"bindsym  $mod+q   kill\n")
    );
    // The last line of a file without a final newline goes with the
    // newline before it.
    t.file(&path, "# copy\nbindsym $mod+q kill");
    let proposals = DuplicateBinding.fixes(&context(&t)).unwrap();
    assert_eq!(
        proposals[0].repair,
        removal(6..26, b"\nbindsym $mod+q kill")
    );
    // The same binding with the modifier spelled out gives the same
    // binding once expanded: removed too.
    t.file(&path, "bindsym Mod4+q kill\n");
    let proposals = DuplicateBinding.fixes(&context(&t)).unwrap();
    assert_eq!(proposals.len(), 1);
    assert_eq!(
        proposals[0].repair,
        removal(0..20, b"bindsym Mod4+q kill\n")
    );
    // A repeat in a file sway reads too goes only when it repeats the
    // shipped binding there as well (see the test below).
    std::fs::remove_file(t.path(&path)).unwrap();
    t.file(&format!("{UC}/15_my-base"), "bindsym $mod+q kill\n");
    let proposals = DuplicateBinding.fixes(&context(&t)).unwrap();
    assert_eq!(proposals.len(), 2, "{proposals:?}");
    assert!(proposals.iter().all(|p| p.repair != Repair::None));
}

#[test]
fn a_common_repeat_of_the_shipped_binding_in_both_sessions_is_removed() {
    // Seen live (mfisher87): renamed copies of shipped partials in
    // common-wm, which both installed sessions read, repeat the shipped
    // bindings line for line. Each session's finding removes the line, the
    // same edit once; a line that gives the shipped binding again in one
    // session only, or that sway binds on a free key, is left to the user.
    let t = tree(BOTH_INSTALLED);
    t.file(
        "/usr/share/regolith/i3/config.d/40_next",
        "bindsym $mod+t exec i3-next\nbindsym $mod+y exec i3-only\n",
    )
    .file(
        "/usr/share/regolith/sway/config.d/40_next",
        "bindsym $mod+t exec childe\n",
    );
    let path = format!("{UC}/11-copy");
    let copy = "bindsym $mod+q kill\nbindsym $mod+t exec i3-next\nbindsym $mod+y exec i3-only\n";
    t.file(&path, copy);
    let proposals = DuplicateBinding.fixes(&context(&t)).unwrap();
    let removal = Repair::Edits(vec![FileEdit {
        path: path.clone(),
        edit: Edit::Splice {
            range: 0..20,
            expect: b"bindsym $mod+q kill\n".to_vec(),
            with: Vec::new(),
        },
    }]);
    let found: Vec<(Session, Option<u32>, &str, bool)> = proposals
        .iter()
        .map(|p| {
            (
                p.finding.sessions[0],
                p.finding.evidence[0].line,
                p.finding.fixes[0].summary.as_str(),
                p.repair == removal,
            )
        })
        .collect();
    let both = "Remove the user binding: once variables are expanded it is the shipped binding again in both i3 and sway, which read this file, so each keeps the same binding, i3 stops reporting the duplicate and sway stops warning.";
    let i3_keeps = "In i3 the earlier binding keeps the key: remove the user binding or bind it to another key.";
    let sway_wins = "In i3, which reads this file too, the earlier binding keeps the key: remove the user binding or bind it to another key.";
    assert_eq!(
        found,
        [
            (Session::I3, Some(1), both, true),
            (Session::I3, Some(2), i3_keeps, false),
            (Session::I3, Some(3), i3_keeps, false),
            (Session::Sway, Some(1), both, true),
            (Session::Sway, Some(2), sway_wins, false),
        ]
    );
    for p in &proposals[1..3] {
        assert_eq!(p.repair, Repair::None);
    }
    assert_eq!(proposals[4].repair, Repair::None);
}

#[test]
fn an_i3_duplicate_that_repeats_the_shipped_binding_once_expanded_is_removed() {
    // A Regolith 2 copy of a shipped partial, as seen live: the user line
    // reads the key through a variable of the old name that defaults to the
    // shipped key, so the line differs from the shipped one as written but
    // i3 expands both to the same binding and reports the duplicate. The
    // line is removed; a binding that expands to another command is left
    // to the user.
    let t = tree(BOTH_INSTALLED);
    let path = format!("{UI}/15_old-base");
    let copy = "set_from_resource $i3-wm.binding.kill i3-wm.binding.kill q\n\
                set_from_resource $i3-wm.binding.term i3-wm.binding.term Return\n\
                bindsym $mod+$i3-wm.binding.kill kill\n\
                bindsym $mod+$i3-wm.binding.term exec other-terminal\n";
    t.file(&path, copy);
    let proposals = DuplicateBinding.fixes(&context(&t)).unwrap();
    assert_eq!(proposals.len(), 2, "{proposals:?}");
    let kill = &proposals[0];
    assert_eq!(kill.finding.evidence[0].line, Some(3));
    assert_eq!(
        kill.finding.fixes[0].summary,
        "Remove the user binding: once variables are expanded it is the shipped binding again, so i3 keeps the same binding and stops reporting the duplicate."
    );
    let line = "bindsym $mod+$i3-wm.binding.kill kill\n";
    let start = copy.find(line).unwrap();
    assert_eq!(
        kill.repair,
        Repair::Edits(vec![FileEdit {
            path: path.clone(),
            edit: Edit::Splice {
                range: start..start + line.len(),
                expect: line.as_bytes().to_vec(),
                with: Vec::new(),
            },
        }])
    );
    let term = &proposals[1];
    assert_eq!(term.finding.evidence[0].line, Some(4));
    assert_eq!(term.repair, Repair::None);
    assert_eq!(
        term.finding.fixes[0].summary,
        "In i3 the earlier binding keeps the key: remove the user binding or bind it to another key."
    );
}

#[test]
fn one_fix_run_renames_a_regolith_2_copy_and_removes_its_duplicate() {
    // Seen live: a Regolith 2 copy of a shipped partial reads its key
    // through an `i3-wm.` variable. The rename fix rewrites the names on
    // every line, the duplicate fix removes the binding line, and both
    // touch that line: one `fix` run makes both changes, the line goes and
    // the definition is renamed.
    let t = tree(BOTH_INSTALLED);
    let path = format!("{UI}/15_old-base");
    t.file(
        &path,
        "set_from_resource $i3-wm.binding.kill i3-wm.binding.kill q\n\
         bindsym $mod+$i3-wm.binding.kill kill\n",
    );
    let mut registry = doctor_core::Registry::new();
    registry.register(Box::new(DuplicateBinding));
    registry.register(Box::new(UndefinedVariable));
    let plan = doctor_core::fix::Plan::build(&context(&t), &registry, &[]).unwrap();
    assert!(plan.warnings().is_empty(), "{:?}", plan.warnings());
    assert!(
        plan.items().iter().all(|item| item.has_edits()),
        "{:?}",
        plan.items()
    );
    let changes = plan.changes(&plan.all()).unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(
        changes[0].after.as_deref(),
        Some(&b"set_from_resource $wm.binding.kill wm.binding.kill q\n"[..])
    );
}

#[test]
fn parity_advice_for_settings_and_for_a_debian_default_with_nothing_installed() {
    // A setting that is no program: the Xresources line serves both
    // sessions.
    let t = tree(BOTH_INSTALLED);
    t.file(
        "/usr/share/regolith/common/config.d/40_gaps",
        "set_from_resource $gaps wm.gaps.inner.size 5\n",
    )
    .file(
        &format!("{UI}/40_gaps"),
        "set_from_resource $gaps wm.gaps.inner.size 10\n",
    )
    // The home configures both sessions, so they are compared.
    .file(&format!("{US}/90_mine"), "# sway only\n");
    let found = findings(&OneSession, &t);
    assert_eq!(found.len(), 1);
    assert_eq!(
        found[0].fixes[0].summary,
        "Put `wm.gaps.inner.size: 10` into ~/.config/regolith3/Xresources instead."
    );
    assert!(
        found[0].message.contains(
            "whereas the Xresources line `wm.gaps.inner.size: 10` would serve both sessions"
        ),
        "{}",
        found[0].message
    );
    // Fedora: the user's copy of the Debian terminal, and the shipped
    // default is not installed either.
    let t = fedora_tree(vec![]);
    std::fs::remove_file(t.path("/usr/bin/xdg-terminal-exec")).unwrap();
    t.file(
        &format!("{UI}/15_base_launchers"),
        "set_from_resource $term wm.program.terminal /usr/bin/x-terminal-emulator\n",
    )
    .file(&format!("{US}/90_mine"), "# sway only\n");
    let found = findings(&OneSession, &t);
    assert_eq!(found.len(), 1);
    assert_eq!(
        found[0].fixes[0].summary,
        "Remove the line, and install a program for `wm.program.terminal`: neither /usr/bin/x-terminal-emulator nor the shipped default `/usr/bin/xdg-terminal-exec` is installed."
    );
}

/// The shipped root configurations with Regolith's workspace variables,
/// and the default look, whose workspace names carry pango markup with a
/// quoted colour, as in Regolith 3.5.
fn workspace_tree() -> TempTree {
    let t = tree(BOTH_INSTALLED);
    let names = "set_from_resource $ws1  wm.workspace.01.name \"1\"\n\
                 set_from_resource $ws2  wm.workspace.02.name \"2\"\n";
    t.file("/etc/regolith/i3/config", format!("{names}{ROOT_I3}"))
        .file(
            "/etc/regolith/sway/config",
            format!(
                "{names}set $ws1  \"$ws1\"\nset $ws2  \"$ws2\"\n{}",
                ROOT_I3.replace("/i3/", "/sway/")
            ),
        )
        .file(
            "/usr/share/regolith-look/default/root",
            "#define color_blue     #3584E4\n#include \"/usr/share/regolith-look/default/wm\"\n",
        )
        .file(
            "/usr/share/regolith-look/default/wm",
            "#define Q(x) #x\n#define QUOTE(x) Q(x)\n\
             #define WORKSPACE_NAME(INDEX, COLOR) INDEX:<span> </span>INDEX <span foreground=COLOR>*</span>\n\
             wm.workspace.01.name: WORKSPACE_NAME(1, QUOTE(color_blue))\n",
        );
    t
}

#[test]
fn a_quoted_variable_whose_value_holds_the_quote_breaks_an_exec_line() {
    let t = workspace_tree();
    // The live case: the workspace name's single quotes end the single
    // quotes around it before the shell runs i3-msg.
    t.file(
        &format!("{UI}/config"),
        "assign [class=\"firefox\"] $ws1\n\
         exec --no-startup-id firefox\n\
         # Set to Workspace 1 on start\n\
         exec --no-startup-id i3-msg 'workspace $ws1'\n",
    );
    assert_eq!(
        shown(&UndefinedVariable, &t),
        [format!(
            "Warning {UI}/config:4: $ws1 is used inside single-quoted shell text, and its value holds that quote: the i3 session puts variable values into the line before the shell reads it, so the quote in the value ends the quoting and the command runs with other text than written (a workspace name: its markup reaches i3 broken, and the bar cannot show it)\n  \
             at {UI}/config:4\n  \
             fix ReportOnly: Refer to the workspace by its number instead, as in `workspace number 1`, or put the part with the variable in double quotes, which the value does not break.\n  \
             repair None"
        )]
    );

    // Lines that keep their quoting: double quotes around a value with
    // single quotes, a workspace whose name is the plain default `"2"`
    // (its quotes pair up), the number, and a variable outside quotes.
    t.file(
        &format!("{UI}/config"),
        "exec --no-startup-id i3-msg \"workspace $ws1\"\n\
         exec_always i3-msg 'workspace $ws2'\n\
         exec i3-msg \"workspace $ws2\"\n\
         exec i3-msg 'workspace number 1'\n\
         exec notify-send \\'$ws2\n",
    );
    assert!(
        shown(&UndefinedVariable, &t).is_empty(),
        "{:#?}",
        shown(&UndefinedVariable, &t)
    );

    // A common partial: each session reads it. sway's root sets the
    // names again inside double quotes, so they break double quotes too.
    t.file(&format!("{UI}/config"), "").file(
        &format!("{UC}/90_start"),
        "exec_always --no-startup-id i3-msg \"workspace $ws1\"\n",
    );
    let found = UndefinedVariable.fixes(&context(&t)).unwrap();
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(found[0].finding.sessions, [Session::Sway]);
    assert!(
        found[0].finding.message.starts_with(&format!(
            "{UC}/90_start:1: $ws1 is used inside double-quoted shell text"
        )),
        "{}",
        found[0].finding.message
    );
    // The value holds both quotes: only the number is offered.
    assert_eq!(
        found[0].finding.fixes[0].summary,
        "Refer to the workspace by its number instead, as in `workspace number 1`."
    );
    t.file(
        &format!("{UC}/90_start"),
        "exec_always --no-startup-id i3-msg 'workspace $ws1'\n",
    );
    let sessions: Vec<Vec<Session>> = UndefinedVariable
        .fixes(&context(&t))
        .unwrap()
        .into_iter()
        .map(|p| p.finding.sessions)
        .collect();
    assert_eq!(sessions, [vec![Session::I3], vec![Session::Sway]]);
}

/// Shipped settings bindings whose keys come from resources, as in
/// `60_config_keybindings`, and a shipped one with a literal key.
fn settings_tree(user_file: &str, user: &str) -> TempTree {
    let t = tree(BOTH_INSTALLED);
    t.file(
        "/usr/share/regolith/common/config.d/60_settings",
        "set_from_resource $wm.binding.wifi wm.binding.wifi w\n\
         set_from_resource $wm.binding.screenshot wm.binding.screenshot Shift+Print\n\
         bindsym $mod+$wm.binding.wifi exec wifi\n\
         bindsym $mod+$wm.binding.screenshot exec shot\n",
    )
    .file(user_file, user);
    t
}

/// The edits of each proposal.
fn edits(proposals: &[Proposal]) -> Vec<Vec<FileEdit>> {
    proposals
        .iter()
        .map(|p| match &p.repair {
            Repair::Edits(edits) => edits.clone(),
            _ => Vec::new(),
        })
        .collect()
}

#[test]
fn a_shipped_binding_moves_off_the_users_key_through_its_resource() {
    let xres = "/home/user/.config/regolith3/Xresources";
    // A common user file: i3 keeps the shipped binding read first, sway
    // the user's, with a swaynag; both clear when the shipped binding
    // moves, and both sessions' fixes write the same line.
    let t = settings_tree(&format!("{UC}/60_keys"), "bindsym $mod+w layout tabbed\n");
    let proposals = DuplicateBinding.fixes(&context(&t)).unwrap();
    assert_eq!(proposals.len(), 2);
    let append = FileEdit {
        path: xres.to_owned(),
        edit: Edit::Append {
            line: b"wm.binding.wifi: F1\n".to_vec(),
        },
    };
    assert_eq!(edits(&proposals), [vec![append.clone()], vec![append]]);
    assert_eq!(proposals[0].finding.fixes[0].class, FixClass::Guided);
    assert_eq!(
        proposals[0].finding.fixes[0].summary,
        "Move the shipped binding off the key through its resource: add `wm.binding.wifi: F1` to ~/.config/regolith3/Xresources, so that the user binding keeps bindsym Mod4+w and the shipped one moves to bindsym Mod4+F1 (in every session that reads the resource); put another free key there if you prefer."
    );
    // With the line written, neither session reports the key.
    t.file(xres, "wm.binding.wifi: F1\n");
    assert!(findings(&DuplicateBinding, &t).is_empty());

    // Two clashes of an i3 file: two resources, two keys.
    let t = settings_tree(
        &format!("{UI}/60_keys"),
        "bindsym $mod+w layout tabbed\nbindsym $mod+Shift+Print exec mine\n",
    );
    let lines: Vec<Vec<u8>> = edits(&DuplicateBinding.fixes(&context(&t)).unwrap())
        .into_iter()
        .flatten()
        .map(|e| match e.edit {
            Edit::Append { line } => line,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(
        lines,
        [
            b"wm.binding.wifi: F1\n".to_vec(),
            b"wm.binding.screenshot: F2\n".to_vec()
        ]
    );
    t.file(xres, "wm.binding.wifi: F1\nwm.binding.screenshot: F2\n");
    assert!(findings(&DuplicateBinding, &t).is_empty());
}

#[test]
fn a_shipped_binding_moves_although_a_copy_that_moves_aside_reads_its_resource() {
    // ethho, mustardamus: a user copy of the shipped partial reads the
    // same resource. CFG-002 moves the copy aside in the same `fix` run,
    // so its bindings do not count against the move; before, the move was
    // offered only by the check after that run.
    let xres = "/home/user/.config/regolith3/Xresources";
    let shipped = "set_from_resource $wm.binding.wifi wm.binding.wifi w\n\
         set_from_resource $wm.binding.screenshot wm.binding.screenshot Shift+Print\n\
         bindsym $mod+$wm.binding.wifi exec wifi\n\
         bindsym $mod+$wm.binding.screenshot exec shot\n";
    let t = settings_tree(&format!("{UC}/60_keys"), "bindsym $mod+w layout tabbed\n");
    t.file(&format!("{UC}/60_settings"), shipped);
    let proposals = DuplicateBinding.fixes(&context(&t)).unwrap();
    assert_eq!(proposals.len(), 2, "{proposals:#?}");
    let append = FileEdit {
        path: xres.to_owned(),
        edit: Edit::Append {
            line: b"wm.binding.wifi: F1\n".to_vec(),
        },
    };
    assert_eq!(edits(&proposals), [vec![append.clone()], vec![append]]);
    assert!(
        proposals
            .iter()
            .all(|p| p.finding.fixes[0].class == FixClass::Guided)
    );
    // The copy is the one CFG-002 moves aside.
    let copy = format!("{UC}/60_settings");
    let moves = SameName.fixes(&context(&t)).unwrap();
    let moved = |p: &Proposal| {
        p.finding.evidence[0].path.as_deref() == Some(copy.as_str()) && p.repair != Repair::None
    };
    assert!(moves.iter().any(moved), "{moves:#?}");
    // With the line written, no session reports the key, copy or not.
    t.file(xres, "wm.binding.wifi: F1\n");
    assert!(findings(&DuplicateBinding, &t).is_empty());
    // A user file of its own that reads the resource still keeps the
    // shipped binding where it is.
    let t = settings_tree(&format!("{UC}/60_keys"), "bindsym $mod+w layout tabbed\n");
    t.file(
        &format!("{UC}/60_settings"),
        "bindsym $mod+Shift+$wm.binding.wifi exec mine\n",
    );
    let proposals = DuplicateBinding.fixes(&context(&t)).unwrap();
    assert!(!proposals.is_empty());
    assert!(proposals.iter().all(|p| p.repair == Repair::None));
}

#[test]
fn a_shipped_binding_stays_when_moving_it_is_not_the_users_choice_or_cannot_help() {
    let xres = "/home/user/.config/regolith3/Xresources";
    let report_only = |t: &TempTree| {
        let proposals = DuplicateBinding.fixes(&context(t)).unwrap();
        assert!(!proposals.is_empty());
        assert!(proposals.iter().all(|p| p.repair == Repair::None));
    };
    // The user set the resource to that key: their choice stays.
    let t = settings_tree(&format!("{UI}/60_keys"), "bindsym $mod+w layout tabbed\n");
    t.file(xres, "wm.binding.wifi: w\n");
    report_only(&t);
    // A user binding reads the resource too, so it would move as well.
    let t = settings_tree(
        &format!("{UI}/60_keys"),
        "bindsym $mod+w layout tabbed\nbindsym $mod+Shift+$wm.binding.wifi exec mine\n",
    );
    report_only(&t);
    // Every key the fix could pick is taken.
    let mut taken = String::new();
    for mods in ["", "Shift+", "Control+", "Control+Shift+"] {
        for n in 1..=12 {
            taken.push_str(&format!("bindsym $mod+{mods}F{n} nop\n"));
        }
    }
    let t = settings_tree(&format!("{UI}/60_keys"), "bindsym $mod+w layout tabbed\n");
    t.file("/usr/share/regolith/common/config.d/10_taken", &taken);
    report_only(&t);
}

/// The file's bytes after the splices of these proposals, each distinct
/// splice applied once.
fn spliced(t: &TempTree, path: &str, proposals: &[&Proposal]) -> Vec<u8> {
    let mut bytes = std::fs::read(t.path(path)).unwrap();
    let mut splices: Vec<(std::ops::Range<usize>, Vec<u8>, Vec<u8>)> = Vec::new();
    for proposal in proposals {
        let Repair::Edits(edits) = &proposal.repair else {
            panic!("{:?}", proposal.repair);
        };
        for edit in edits {
            assert_eq!(edit.path, path);
            let Edit::Splice {
                range,
                expect,
                with,
            } = &edit.edit
            else {
                panic!("{:?}", edit.edit);
            };
            let splice = (range.clone(), expect.clone(), with.clone());
            if !splices.contains(&splice) {
                splices.push(splice);
            }
        }
    }
    splices.sort_by_key(|(range, _, _)| std::cmp::Reverse(range.start));
    for (range, expect, with) in splices {
        assert_eq!(bytes[range.clone()], expect[..]);
        bytes.splice(range, with);
    }
    bytes
}

#[test]
fn binding_commands_are_judged_per_session() {
    let t = tree(BOTH_INSTALLED);
    t.file(
        &format!("{UC}/50_keys"),
        "bindsym $mod+s exec \"/opt/Simplenote/simplenote\" %U\n\
         bindsym $mod+r restart\n\
         bindsym $mod+o opacity 0.8\n\
         bindsym $mod+t exec sh -c 'notify-send %U'\n\
         bindsym $mod+l focus leftt; kill\n\
         bindsym $mod+m nop one, include x\n",
    );
    let found = findings(&BindingCommands, &t);
    let file = format!("{UC}/50_keys");
    assert_eq!(
        summary(&found),
        [
            (Severity::Error, vec![Session::I3], file.clone(), Some(1)),
            (Severity::Error, vec![Session::I3], file.clone(), Some(3)),
            (Severity::Error, vec![Session::I3], file.clone(), Some(5)),
            (Severity::Error, vec![Session::I3], file.clone(), Some(6)),
            (
                Severity::Warning,
                vec![Session::Sway],
                file.clone(),
                Some(1)
            ),
            (Severity::Error, vec![Session::Sway], file.clone(), Some(2)),
            (Severity::Error, vec![Session::Sway], file.clone(), Some(5)),
            (Severity::Error, vec![Session::Sway], file.clone(), Some(6)),
        ]
    );
    let messages: Vec<&str> = found.iter().map(|f| f.message.as_str()).collect();
    assert!(messages[0].contains("refused") && messages[0].contains("\"%U\""));
    assert!(messages[0].contains("i3-nagbar"));
    assert!(messages[1].contains("\"opacity\""), "{}", messages[1]);
    assert!(messages[2].contains("\"t\""), "{}", messages[2]);
    // i3 has no `include` command either.
    assert!(messages[3].contains("\"include\""), "{}", messages[3]);
    assert!(messages[4].contains("field-code") && messages[4].contains("%U"));
    assert!(messages[5].contains("\"restart\""), "{}", messages[5]);
    assert!(messages[6].contains("\"focus leftt\""), "{}", messages[6]);
    assert!(messages[6].contains("sway shows nothing"));
    // Configuration words are unknown commands at run time.
    assert!(messages[7].contains("\"include x\""), "{}", messages[7]);
    // Every finding names the binding line alone: no variable from the home.
    assert!(found.iter().all(|f| f.evidence.len() == 1));
}

#[test]
fn a_literal_code_is_removed_once_for_both_sessions() {
    let t = tree(BOTH_INSTALLED);
    let path = format!("{UC}/50_keys");
    t.file(
        &path,
        "bindsym $mod+s exec \"/opt/Simplenote/simplenote\"  %U %F\n\
         bindsym $mod+e exec /usr/bin/editor %f\n",
    );
    let proposals = BindingCommands.fixes(&context(&t)).unwrap();
    assert_eq!(proposals.len(), 4);
    assert!(
        proposals
            .iter()
            .all(|p| p.finding.fixes[0].class == FixClass::Guided)
    );
    // The i3 refusal and the sway field-code of the first line take the
    // same edits, one per code.
    let Repair::Edits(edits) = &proposals[0].repair else {
        panic!("{:?}", proposals[0].repair);
    };
    assert_eq!(edits.len(), 2);
    assert_eq!(proposals[0].repair, proposals[2].repair);
    let all: Vec<&Proposal> = proposals.iter().collect();
    let fixed = spliced(&t, &path, &all);
    assert_eq!(
        String::from_utf8(fixed.clone()).unwrap(),
        "bindsym $mod+s exec \"/opt/Simplenote/simplenote\"\n\
         bindsym $mod+e exec /usr/bin/editor\n"
    );
    t.file(&path, fixed);
    assert!(findings(&BindingCommands, &t).is_empty());
}

#[test]
fn codes_from_variables_or_after_a_separator_are_left_to_the_user() {
    let t = tree(BOTH_INSTALLED);
    t.file(
        "/home/user/.config/regolith3/Xresources",
        "wm.program.terminal: /usr/bin/foot %u\n",
    )
    .file(
        &format!("{UC}/50_keys"),
        "set $launch /opt/app/run %F\n\
         bindsym $mod+a exec $launch\n\
         bindsym $mod+b nop; exec /opt/b %f\n",
    );
    let proposals = BindingCommands.fixes(&context(&t)).unwrap();
    let lines: Vec<(Severity, Vec<Session>, Option<u32>, usize)> = proposals
        .iter()
        .map(|p| {
            (
                p.finding.severity,
                p.finding.sessions.clone(),
                p.finding.evidence[0].line,
                p.finding.evidence.len(),
            )
        })
        .collect();
    assert_eq!(
        lines,
        [
            (Severity::Warning, vec![Session::I3], Some(2), 2),
            (Severity::Warning, vec![Session::I3], Some(2), 2),
            (Severity::Warning, vec![Session::I3], Some(3), 1),
            (Severity::Warning, vec![Session::Sway], Some(2), 2),
            (Severity::Warning, vec![Session::Sway], Some(2), 2),
            (Severity::Warning, vec![Session::Sway], Some(3), 1),
        ]
    );
    assert!(proposals.iter().all(|p| p.repair == Repair::None));
    assert!(
        proposals
            .iter()
            .all(|p| p.finding.fixes[0].class == FixClass::ReportOnly)
    );
    // The shipped terminal binding takes the resource value: the evidence
    // names where the resolver read it.
    let terminal = &proposals[0].finding;
    assert_eq!(
        terminal.evidence[0].path.as_deref(),
        Some("/usr/share/regolith/common/config.d/15_base")
    );
    assert_eq!(
        terminal.evidence[1].path.as_deref(),
        Some("/home/user/.config/regolith3/Xresources")
    );
    assert_eq!(terminal.evidence[1].line, Some(1));
    let launch = &proposals[1].finding;
    assert_eq!(
        (launch.evidence[1].path.as_deref(), launch.evidence[1].line),
        (Some(format!("{UC}/50_keys").as_str()), Some(1))
    );
}

#[test]
fn binding_commands_leave_undefined_names_to_cfg_007() {
    let t = tree(BOTH_INSTALLED);
    t.file(
        &format!("{UC}/50_keys"),
        "bindsym $mod+n exec $nothing %U\nbindsym $mod+g exec \"/opt/g\" %U\n",
    );
    let found = findings(&BindingCommands, &t);
    assert!(
        found.iter().all(|f| f.evidence[0].line == Some(2)),
        "{found:?}"
    );
    assert_eq!(found.len(), 2);
}

#[test]
fn sway_modes_count_with_or_without_bindings() {
    let t = tree(BOTH_INSTALLED);
    t.file(
        &format!("{US}/50_modes"),
        "mode \"Resize Mode\" {\n}\nmode --pango_markup \"<b>m</b>\" {\n  bindsym Escape mode default\n}\n\
         bindsym Mod4+r mode \"Resize Mode\"\nbindsym Mod4+m mode \"<b>m</b>\"\nbindsym Mod4+x mode gone\n",
    );
    assert_eq!(
        summary(&findings(&BindingCommands, &t)),
        [(
            Severity::Error,
            vec![Session::Sway],
            format!("{US}/50_modes"),
            Some(8)
        )]
    );
}
