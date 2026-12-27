use super::*;
use crate::testutil::TempTree;

const HOME: &str = "/home/u";
const STATUS: &str = "\
Package: regolith-session-flashback
Status: install ok installed
Architecture: all
Version: 1

Package: regolith-wm-config
Status: install ok installed
Architecture: all
Version: 1
";

fn tree() -> TempTree {
    let t = TempTree::new();
    t.file("/var/lib/dpkg/status", STATUS).file(
        "/var/lib/dpkg/info/regolith-wm-config.list",
        "/.\n/usr\n/usr/share\n/usr/share/regolith\n/usr/share/regolith/common\n\
         /usr/share/regolith/common/config.d\n/usr/share/regolith/common/config.d/10_a\n",
    );
    t
}

fn config(t: &TempTree, session: Session) -> Config {
    let fs = RootFs::new(t.root()).unwrap();
    World::read(&fs, Some(HOME)).config(&fs, session)
}

fn paths(c: &Config) -> Vec<&str> {
    c.files.iter().map(|f| f.path.as_str()).collect()
}

fn skipped(c: &Config) -> Vec<(&str, SkipReason)> {
    c.skipped
        .iter()
        .map(|s| (s.path.as_str(), s.reason))
        .collect()
}

const ROOT: &str = "\
include /usr/share/regolith/common/config.d/*
include /usr/share/regolith/i3/config.d/*
include $HOME/.config/regolith3/common-wm/config.d/*
include ~/.config/regolith3/i3/config.d/*
";

#[test]
fn includes_expand_like_the_window_managers() {
    let t = tree();
    t.file("/etc/regolith/i3/config", ROOT)
        .file(
            "/usr/share/regolith/common/config.d/10_a",
            "include ../../i3/extra\n",
        )
        .file("/usr/share/regolith/common/config.d/.hidden", "x\n")
        .file(
            "/usr/share/regolith/i3/extra",
            "include /etc/regolith/i3/config\n",
        )
        .file("/usr/share/regolith/i3/config.d/20_b", "")
        .dir("/usr/share/regolith/i3/config.d/30_dir")
        .link("/usr/share/regolith/i3/config.d/40_link", "20_b")
        .file(
            "/home/u/.config/regolith3/common-wm/config.d/50_c",
            "bar {\n  include /usr/share/regolith/i3/never\n}\n",
        )
        .file("/usr/share/regolith/i3/never", "");
    let c = config(&t, Session::I3);
    assert_eq!(c.model, Some(Model::Additive));
    assert_eq!(
        paths(&c),
        [
            "/etc/regolith/i3/config",
            "/usr/share/regolith/common/config.d/10_a",
            "/usr/share/regolith/i3/extra",
            "/usr/share/regolith/i3/config.d/20_b",
            "/home/u/.config/regolith3/common-wm/config.d/50_c",
        ]
    );
    assert_eq!(
        skipped(&c),
        [
            ("/etc/regolith/i3/config", SkipReason::AlreadyRead),
            (
                "/usr/share/regolith/i3/config.d/30_dir",
                SkipReason::Directory
            ),
            (
                "/usr/share/regolith/i3/config.d/20_b",
                SkipReason::AlreadyRead
            ),
        ]
    );
    let kinds: Vec<Role> = c.files.iter().map(|f| f.kind).collect();
    assert_eq!(
        kinds,
        [
            Role::Root,
            Role::Shipped,
            Role::Shipped,
            Role::Shipped,
            Role::User
        ]
    );
    assert_eq!(c.files[1].package.as_deref(), Some("regolith-wm-config"));
    assert_eq!(c.files[0].package, None);
    assert_eq!(
        c.files[2].included_from,
        Some(Origin {
            path: "/usr/share/regolith/common/config.d/10_a".into(),
            line: 1
        })
    );
    assert!(c.installed);
    assert!(!config(&t, Session::Sway).installed);
}

#[test]
fn a_session_without_a_root_has_no_configuration() {
    let t = tree();
    let c = config(&t, Session::Sway);
    assert_eq!((c.root.clone(), c.model, c.files.len()), (None, None, 0));
    // The user's root wins for i3 when it exists.
    t.file("/home/u/.config/regolith3/i3/config", "set $a b\n")
        .file("/etc/regolith/i3/config", ROOT);
    let c = config(&t, Session::I3);
    assert_eq!(
        c.root,
        Some(RootConfig {
            path: "/home/u/.config/regolith3/i3/config".into(),
            user: true
        })
    );
}

#[test]
fn i3_variables_are_gathered_per_file() {
    let t = tree();
    t.file(
        "/etc/regolith/i3/config",
        "bindsym $Mod+a exec early $late\nset $mod Mod4\ninclude /etc/regolith/i3/p\nbindsym $mod+b exec root $late\n",
    )
    .file(
        "/etc/regolith/i3/p",
        "bindsym $mod+c exec p $late\nset $late two   words  \nset $b $late\n",
    );
    let c = config(&t, Session::I3);
    let commands: Vec<(&str, &[String], &str)> = c
        .bindings
        .iter()
        .map(|b| (b.key.as_str(), b.modifiers.as_slice(), b.command.as_str()))
        .collect();
    assert_eq!(
        commands[0],
        ("a", &["Mod4".to_owned()][..], "exec early $late")
    );
    // The included file's lines come before the root's later ones.
    assert_eq!(commands[1].2, "exec p two   words");
    assert_eq!(commands[2].2, "exec root $late");
    let values: Vec<(&str, &str)> = c
        .variables
        .iter()
        .map(|v| (v.name.as_str(), v.value.as_str()))
        .collect();
    assert_eq!(
        values,
        [("mod", "Mod4"), ("late", "two   words  "), ("b", "$late")]
    );
}

#[test]
fn sway_variables_are_read_line_by_line() {
    let t = tree();
    t.file(
        "/etc/regolith/sway/config",
        "bindsym $mod+a exec early\nset $mod Mod4\nset $b  $mod  x\ninclude p\nbindsym $mod+b exec $late\n",
    )
    .file("/etc/regolith/sway/p", "set $late two   words\nset $Mod nope\n");
    let c = config(&t, Session::Sway);
    let values: Vec<(&str, &str)> = c
        .variables
        .iter()
        .map(|v| (v.name.as_str(), v.value.as_str()))
        .collect();
    assert_eq!(
        values,
        [
            ("mod", "Mod4"),
            ("b", "Mod4 x"),
            ("late", "two words"),
            ("Mod", "nope")
        ]
    );
    assert_eq!(c.bindings.len(), 2);
    assert_eq!(c.bindings[0].key, "$mod+a");
    assert_eq!(c.bindings[1].command, "exec two words");
}

#[test]
fn bars_execs_and_same_keys() {
    let t = tree();
    t.file(
        "/etc/regolith/sway/config",
        "bar {\n  id mine\n}\nbar\n{\n  status_command  i3status   -c x\n  bindsym button4 nop\n}\n\
         exec --no-startup-id env A=1 B=2 systemd-run --user --scope /usr/bin/foo --x\n\
         exec_always \"/usr/bin/bar\"\nbindsym Mod4+x nop 1\nmode \"resize\" {\n  bindsym Mod4+x nop 2\n}\n\
         bindsym --no-warn mod4+X nop 3\nbindsym --to-code Mod4+x nop 4\nbindsym --to-code Mod4+x nop 5\n\
         exec systemctl --user import-environment A\nexec /usr/bin/systemctl --user  import-environment A\n\
         exec systemctl --user start b.service\nexec_always /opt/foo --y\nbar {\n  id bar-1\n}\n",
    );
    let c = config(&t, Session::Sway);
    let bars: Vec<(&str, Option<&str>, u32)> = c
        .bars
        .iter()
        .map(|b| (b.id.as_str(), b.status_command.as_deref(), b.origin.line))
        .collect();
    assert_eq!(
        bars,
        [
            ("mine", None, 1),
            ("bar-1", Some("i3status -c x"), 4),
            ("bar-2", None, 22)
        ]
    );
    let programs: Vec<&str> = c.execs.iter().map(|e| e.program.as_str()).collect();
    assert_eq!(
        programs,
        ["foo", "bar", "systemctl", "systemctl", "systemctl", "foo"]
    );
    assert_eq!(c.execs[1].kind, ExecKind::ExecAlways);
    // A generic launcher starts the same program only with the same rest
    // of the command; any other program by its name alone.
    assert!(c.execs[2].same_program(&c.execs[3]));
    assert!(!c.execs[2].same_program(&c.execs[4]));
    assert!(c.execs[0].same_program(&c.execs[5]));
    assert_eq!(c.bindings.len(), 5);
    assert_eq!(c.bindings[1].mode, "resize");
    assert_eq!(c.bindings[1].same_as, None);
    assert_eq!(c.bindings[2].same_as.as_ref().map(|o| o.line), Some(11));
    // A `--to-code` binding is a different key from the plain one, but the
    // later of two `--to-code` bindings of one key overwrites the earlier.
    assert_eq!(c.bindings[3].same_as, None);
    assert_eq!(c.bindings[4].same_as.as_ref().map(|o| o.line), Some(16));
}

#[test]
fn a_shell_condition_is_not_the_program_it_guards() {
    // Two lines that start with a test: the shipped one imports DISPLAY,
    // a user root configuration (copied from an older release) notifies
    // systemd. Neither runs `[` as a daemon.
    let t = tree();
    t.file(
        "/etc/regolith/sway/config",
        "exec [ \"$x\" = force ] && [ -n \"${DISPLAY-}\" ] && systemctl --user import-environment DISPLAY\n\
         exec --no-startup-id [ -z \"${NOTIFY_SOCKET-}\" ] \\\n  && systemctl --user start x.target \\\n  || systemd-notify --ready\n\
         exec test -n \"$A\" && a\nexec test -n \"$A\" && a\n\
         exec [ -z \"${NOTIFY_SOCKET-}\" ] && systemctl --user start x.target || systemd-notify --ready\n",
    );
    let c = config(&t, Session::Sway);
    let programs: Vec<&str> = c.execs.iter().map(|e| e.program.as_str()).collect();
    assert_eq!(programs, ["[", "[", "test", "test", "["]);
    assert!(!c.execs[0].same_program(&c.execs[1]));
    // The same condition guarding the same command is the same line.
    assert!(c.execs[2].same_program(&c.execs[3]));
    assert!(c.execs[1].same_program(&c.execs[4]));
}

#[test]
fn sway_unbinds_and_i3_does_not() {
    // A user who takes a shipped key back with unbindsym and binds it
    // anew: sway forgets the earlier binding, so the new one overwrites
    // nothing. i3 has no unbind command.
    let text = "bindsym Mod4+1 workspace 1\nbindsym Mod4+2 workspace 2\n\
                unbindsym Mod4+1\nbindsym Mod4+1 workspace 11\nbindsym Mod4+2 workspace 12\n\
                mode \"m\" {\n  bindsym x nop a\n  unbindsym x\n  bindsym x nop b\n}\n\
                unbindsym --to-code Mod4+2\n";
    let t = tree();
    t.file("/etc/regolith/sway/config", text)
        .file("/etc/regolith/i3/config", text);
    let lines = |c: &Config| -> Vec<(u32, Option<u32>)> {
        c.bindings
            .iter()
            .map(|b| (b.origin.line, b.same_as.as_ref().map(|o| o.line)))
            .collect()
    };
    // sway: the first Mod4+1 and the first x are gone; the second Mod4+2
    // still overwrites the first, and the `--to-code` unbind is of another
    // key.
    assert_eq!(
        lines(&config(&t, Session::Sway)),
        [(2, None), (4, None), (5, Some(2)), (9, None)]
    );
    assert_eq!(
        lines(&config(&t, Session::I3)),
        [
            (1, None),
            (2, None),
            (4, Some(1)),
            (5, Some(2)),
            (7, None),
            (9, None)
        ]
    );
}

#[test]
fn a_colliding_bar_id_is_shared_in_i3_and_refused_in_sway() {
    let t = tree();
    let text = "bar {\n  id mine\n}\nbar {\n}\nbar {\n  id bar-1\n}\nbar {\n  id mine\n}\n";
    t.file("/etc/regolith/i3/config", text)
        .file("/etc/regolith/sway/config", text);
    let ids =
        |session| -> Vec<String> { config(&t, session).bars.into_iter().map(|b| b.id).collect() };
    assert_eq!(ids(Session::I3), ["mine", "bar-1", "bar-1", "mine"]);
    assert_eq!(ids(Session::Sway), ["mine", "bar-1", "bar-2", "bar-3"]);
}

#[test]
fn the_replacement_model_follows_the_helper() {
    let t = tree();
    t.file(
        "/etc/regolith/i3/config",
        "include $(/usr/bin/regolith-wm-partials i3)\ninclude $XDG_RUNTIME_DIR/regolith3/wm-partials/i3\n",
    )
    .file("/usr/share/regolith/common/config.d/10_a", "bindsym x exec $late\n")
    .file("/usr/share/regolith/i3/config.d/20_b", "set $b B\n")
    .file("/usr/share/regolith/i3/config.d/30_c~", "")
    .file("/home/u/.config/regolith3/i3/config.d/20_b", "set $late L\n")
    .file("/home/u/.config/regolith3/i3/config.d/90_z", "");
    let c = config(&t, Session::I3);
    assert_eq!(c.model, Some(Model::Replacement));
    assert_eq!(
        paths(&c),
        [
            "/etc/regolith/i3/config",
            "/usr/share/regolith/common/config.d/10_a",
            "/home/u/.config/regolith3/i3/config.d/20_b",
        ]
    );
    assert_eq!(
        c.files[2].replaces,
        ["/usr/share/regolith/i3/config.d/20_b"]
    );
    // i3 reads the partials as one file: the later definition reaches.
    assert_eq!(c.bindings[0].command, "exec L");
    assert_eq!(
        skipped(&c),
        [
            ("/usr/share/regolith/i3/config.d/20_b", SkipReason::Replaced),
            (
                "/usr/share/regolith/i3/config.d/30_c~",
                SkipReason::IgnoredName
            ),
        ]
    );
    assert!(c.skipped.iter().all(|s| s.included_from.line == 1));
}

#[test]
fn programs_are_normalised() {
    assert_eq!(
        program("--no-startup-id /usr/bin/rofication-daemon"),
        "rofication-daemon"
    );
    assert_eq!(program("env FOO=1 \"/opt/x y/z\" a"), "z");
    assert_eq!(program("systemd-run --user --scope -- foo"), "--");
    assert_eq!(program(""), "");
}

#[test]
fn blocks_bars_modes_and_bindings_of_every_spelling() {
    let t = tree();
    t.file(
        "/etc/regolith/i3/config",
        "bar {\n  status_command i3status -c \"x y\"\n}\n\
         mode --pango_markup \"<b>resize</b>\" {\n  bindsym x nop\n  nested {\n    bindsym y nop\n  }\n}\n\
         bindcode 36 nop a\nbind 37 nop b\n\
         set_from_resource nodollar key value\nexec --no-startup-id\nexec /usr/bin/foo\n",
    )
    .file(
        "/etc/regolith/sway/config",
        "bar {\n  id\n}\ninput * {\n  xkb_layout us\n}\n",
    );
    let c = config(&t, Session::I3);
    let headers: Vec<_> = c
        .statements
        .iter()
        .map(|entry| entry.block_header)
        .collect();
    assert_eq!(
        headers,
        [
            None,
            Some(0),
            None,
            Some(2),
            Some(2),
            Some(4),
            None,
            None,
            None,
            None,
            None
        ]
    );
    assert_eq!(
        c.bars[0].status_command.as_deref(),
        Some("i3status -c \"x y\"")
    );
    let bindings: Vec<(&str, &str, &str)> = c
        .bindings
        .iter()
        .map(|b| (b.mode.as_str(), b.key.as_str(), b.command.as_str()))
        .collect();
    // The nested block's binding is no binding of the mode.
    assert_eq!(
        bindings,
        [
            ("<b>resize</b>", "x", "nop"),
            ("default", "36", "nop a"),
            ("default", "37", "nop b")
        ]
    );
    // A `set_from_resource` whose name has no `$` defines nothing.
    assert!(c.variables.is_empty());
    // An exec without a program starts the same program as no other.
    assert_eq!(c.execs[0].program, "");
    assert!(!c.execs[0].same_program(&c.execs[0]));
    assert!(c.execs[1].same_program(&c.execs[1]));
    // A sway bar's id line without an id keeps the assigned one.
    assert_eq!(config(&t, Session::Sway).bars[0].id, "bar-0");
}

#[test]
fn includes_of_other_kinds_of_file_and_home_paths() {
    use std::os::unix::fs::PermissionsExt;
    let t = tree();
    t.file(
        "/etc/regolith/i3/config",
        "include /run/sock\ninclude ~nobody/x\ninclude ~/.config/a\ninclude /usr/share/regolith/locked\n",
    )
    .socket("/run/sock")
    .file("/home/u/.config/a", "set $a A\n")
    .file("/usr/share/regolith/locked", "set $b B\n");
    std::fs::set_permissions(
        t.path("/usr/share/regolith/locked"),
        std::fs::Permissions::from_mode(0o000),
    )
    .unwrap();
    let c = config(&t, Session::I3);
    // A socket is neither read nor skipped; `~nobody` is no home path.
    assert_eq!(paths(&c), ["/etc/regolith/i3/config", "/home/u/.config/a"]);
    assert!(c.skipped.is_empty());
    let unreadable: Vec<&str> = c.unreadable.iter().map(|u| u.path.as_str()).collect();
    assert_eq!(unreadable, ["/usr/share/regolith/locked"]);
    // Without a home, a home path is not followed.
    let fs = RootFs::new(t.root()).unwrap();
    let c = World::read(&fs, None).config(&fs, Session::I3);
    assert_eq!(paths(&c), ["/etc/regolith/i3/config"]);
    std::fs::set_permissions(
        t.path("/usr/share/regolith/locked"),
        std::fs::Permissions::from_mode(0o644),
    )
    .unwrap();
}

#[test]
fn partials_switched_off_or_passed_over() {
    use std::os::unix::fs::PermissionsExt;
    let t = tree();
    t.file(
        "/etc/regolith/i3/config",
        "include $(/usr/bin/regolith-wm-partials i3)\n",
    )
    .file("/usr/share/regolith/i3/config.d/40_d", "set $d D\n")
    .file("/home/u/.config/regolith3/i3/config.d/40_d", "")
    .dir("/home/u/.config/regolith3/i3/config.d/50_dir")
    .file(
        "/home/u/.config/regolith3/i3/config.d/60_locked",
        "set $l L\n",
    );
    std::fs::set_permissions(
        t.path("/home/u/.config/regolith3/i3/config.d/60_locked"),
        std::fs::Permissions::from_mode(0o000),
    )
    .unwrap();
    let c = config(&t, Session::I3);
    std::fs::set_permissions(
        t.path("/home/u/.config/regolith3/i3/config.d/60_locked"),
        std::fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    assert_eq!(
        skipped(&c),
        [
            (
                "/usr/share/regolith/i3/config.d/40_d",
                SkipReason::SwitchedOff
            ),
            (
                "/home/u/.config/regolith3/i3/config.d/50_dir",
                SkipReason::PassedOver
            ),
            (
                "/home/u/.config/regolith3/i3/config.d/60_locked",
                SkipReason::PassedOver
            ),
        ]
    );
    assert_eq!(paths(&c), ["/etc/regolith/i3/config"]);
}

#[test]
fn package_files_dpkg_leaves_out_or_cannot_list() {
    use std::os::unix::fs::PermissionsExt;
    let t = tree();
    t.file(
        "/etc/regolith/i3/config",
        "include /usr/share/regolith/common/config.d/10_a\n",
    )
    .file("/usr/share/regolith/common/config.d/10_a", "set $a A\n")
    .file(
        "/etc/dpkg/dpkg.cfg.d/excludes",
        "path-exclude=/usr/share/regolith/common/*\n",
    );
    assert_eq!(config(&t, Session::I3).files[1].package, None);
    std::fs::remove_file(t.path("/etc/dpkg/dpkg.cfg.d/excludes")).unwrap();
    assert_eq!(
        config(&t, Session::I3).files[1].package.as_deref(),
        Some("regolith-wm-config")
    );
    let list = t.path("/var/lib/dpkg/info/regolith-wm-config.list");
    std::fs::set_permissions(&list, std::fs::Permissions::from_mode(0o000)).unwrap();
    let package = config(&t, Session::I3).files[1].package.clone();
    std::fs::set_permissions(&list, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(package, None);
}

#[test]
fn globs_from_the_root_and_names_that_do_not_match() {
    let t = TempTree::new();
    t.file("/a1", "").file("/b1", "").dir("/a2");
    let fs = RootFs::new(t.root()).unwrap();
    assert_eq!(glob(&fs, "/a*"), ["/a1", "/a2"]);
}
