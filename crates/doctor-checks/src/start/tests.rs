use super::*;
use doctor_core::RootFs;
use doctor_core::testutil::{Rpm, TempTree, rpm_database};
use std::os::unix::fs::PermissionsExt;

fn cx(tree: &TempTree) -> Context {
    let mut cx = Context::new(RootFs::new(tree.root()).unwrap());
    cx.home = Some("/home/u".into());
    cx
}

fn debian(packages: &[&str]) -> TempTree {
    let tree = TempTree::new();
    let status: String = packages
        .iter()
        .map(|name| {
            format!(
                "Package: {name}\nStatus: install ok installed\nVersion: 1\nArchitecture: all\n\n"
            )
        })
        .collect();
    tree.dir("/home/u")
        .dir("/etc/X11/Xsession.d")
        .file("/var/lib/dpkg/status", status);
    tree
}

#[test]
fn last_visible_start_unwraps_environment_and_two_word_session() {
    let tree = debian(&[]);
    let inputs = doctor_core::session::Inputs::read(&cx(&tree)).unwrap();
    let text = "exec i3\nf() { exec sway; }\n( exec sway )\nvalue=$(exec sway)\n\
                env A=1 exec env B=2 gnome-session --builtin --session 'regolith-x11'\n\
                gnome-session --session=other\n";
    let start = shell::scan_start(&inputs, "/start", text).unwrap().unwrap();
    assert_eq!(
        start.kind,
        Kind::Direct {
            session: Session::I3,
            builtin: true
        }
    );
    assert_eq!(start.source.unwrap().line, Some(5));
}

#[test]
fn quoted_and_continued_start_ignores_later_nested_commands() {
    let tree = debian(&[]);
    let inputs = doctor_core::session::Inputs::read(&cx(&tree)).unwrap();
    let text = r#"export XDG_CONFIG_DIRS="$HOME/site:$XDG_CONFIG_DIRS"
exec i3
/usr/bin/env NAME=value /bin/env OTHER=two exec -- \
    "/usr/bin/sway" 2>/dev/null # start
function ignored { exec i3; }
( exec i3 )
ignored="$(exec i3)"
echo 'exec i3'
export XDG_CONFIG_DIRS=/later
"#;
    let start = shell::scan_start(&inputs, "/start", text).unwrap().unwrap();
    assert_eq!(start.kind, Kind::Wm(Session::Sway));
    assert_eq!(start.source, Some(Evidence::file("/start").at_line(3)));
    assert_eq!(start.env.dirs(), ["/home/u/site", "/etc/xdg"]);
}

#[test]
fn start_paths_require_a_proven_x11_family() {
    let tree = debian(&["xrdp", "xinit", "tigervnc-standalone-server"]);
    std::fs::remove_dir(tree.path("/etc/X11/Xsession.d")).unwrap();
    tree.file("/etc/xrdp/startwm.sh", "exec sway\n")
        .file("/home/u/.xinitrc", "exec sway\n")
        .file("/home/u/.vnc/xstartup", "exec sway\n");
    let model = Model::read(&cx(&tree)).unwrap();
    assert!(model.inputs.x11_family.is_none());
    assert!(model.starts().all(|route| route.start.is_none()));
}

#[test]
fn a_direct_start_only_reports_settings_that_exist() {
    let tree = debian(&["xinit"]);
    tree.file(
        "/home/u/.xinitrc",
        "exec gnome-session --session=regolith-x11 -- --builtin\n",
    )
    .file("/usr/libexec/gnome-session-binary", "");
    let read = || direct_session(&Model::read(&cx(&tree)).unwrap()).unwrap();
    assert!(read().is_empty());
    let scoped = "/etc/xdg/xdg-regolith-x11";
    tree.dir(scoped);
    let findings = read();
    assert_eq!(findings.len(), 1);
    assert_eq!(
        findings[0].message,
        "The direct gnome-session start omits /etc/xdg/xdg-regolith-x11 from XDG_CONFIG_DIRS. Use exec /usr/bin/regolith-session-x11-launch."
    );
}

#[test]
fn an_unreadable_start_file_surfaces_a_read_error() {
    let tree = debian(&["xinit"]);
    let script = "/home/u/.xinitrc";
    tree.file(script, "exec i3\n");
    std::fs::set_permissions(tree.path(script), std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::File::open(tree.path(script)).is_err() {
        assert!(matches!(
            checks()[0].run(&cx(&tree)),
            Err(CheckError::Fs(_))
        ));
    }
}

#[test]
fn debian_options_and_start_file_precedence() {
    let tree = debian(&["xrdp", "xinit"]);
    tree.file("/etc/xrdp/startwm.sh", ". /etc/X11/Xsession\n")
        .file("/etc/X11/Xsession.options", "no-allow-user-xsession\n")
        .file(
            "/etc/X11/Xsession.options.d/20-disable.conf",
            "no-allow-user-xsession\n",
        )
        .file(
            "/etc/X11/Xsession.options.d/90-enable.conf",
            "allow-user-xsession\n",
        )
        .file("/home/u/.xsession", "exec sway\n")
        .file("/home/u/.Xsession", "exec i3\n")
        .file("/home/u/.xinitrc", "exec i3\n");
    let model = Model::read(&cx(&tree)).unwrap();
    assert_eq!(model.xrdp.outcome(), Some("/home/u/.xsession"));
    assert_eq!(
        model.xrdp.trace[0].path.as_deref(),
        Some("/etc/X11/Xsession.options.d/90-enable.conf")
    );
    assert_eq!(model.startx.outcome(), Some("i3"));
    tree.file("/home/u/startwm.sh", "exec i3\n");
    assert!(Model::read(&cx(&tree)).unwrap().xrdp.start.is_none());
    std::fs::set_permissions(
        tree.path("/home/u/startwm.sh"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    assert_eq!(Model::read(&cx(&tree)).unwrap().xrdp.outcome(), Some("i3"));
}

fn fedora_xrdp_root(stock: &str) -> TempTree {
    let tree = TempTree::new();
    tree.dir("/home/u")
        .file("/etc/os-release", "ID=fedora\n")
        .file("/etc/X11/xinit/xinitrc-common", "")
        .file(
            "/usr/lib/sysimage/rpm/rpmdb.sqlite",
            rpm_database(&[Rpm::new("xrdp")]),
        )
        .file("/usr/libexec/xrdp/startwm-bash.sh", "exec sway\n")
        .file("/usr/libexec/xrdp/startwm.sh", stock)
        .file("/home/u/.xsession", "exec i3\n");
    executable(&tree, "/home/u/.xsession");
    tree
}

fn executable(tree: &TempTree, path: &str) {
    std::fs::set_permissions(tree.path(path), std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn fedora_xrdp_delegates_from_the_stock_line_inside_a_function() {
    let tree = fedora_xrdp_root("wm_start() {\n    . /etc/X11/xinit/Xsession\n}\nexec sway\n");
    let model = Model::read(&cx(&tree)).unwrap();
    assert_eq!(model.xrdp.outcome(), Some("/home/u/.xsession"));
    let source = model.stock_xrdp.unwrap();
    assert_eq!(source.path.as_deref(), Some("/usr/libexec/xrdp/startwm.sh"));
    assert_eq!(source.line, Some(2));
}

#[test]
fn fedora_xrdp_without_the_stock_line_has_no_route() {
    let tree = fedora_xrdp_root("# . /etc/X11/xinit/Xsession\nexec sway\n");
    let model = Model::read(&cx(&tree)).unwrap();
    assert!(model.stock_xrdp.is_none());
    assert!(model.xrdp.outcome().is_none());
}

#[test]
fn fedora_xrdp_executes_the_user_start_instead_of_stock() {
    let tree = fedora_xrdp_root(". /etc/X11/xinit/Xsession\n");
    tree.file("/home/u/startwm.sh", "exec sway\n");
    executable(&tree, "/home/u/startwm.sh");
    let model = Model::read(&cx(&tree)).unwrap();
    assert!(model.stock_xrdp.is_none());
    assert!(model.xrdp.user);
    assert_eq!(model.xrdp.outcome(), Some("sway"));
}

#[test]
fn tigervnc_precedence_and_legacy_directory() {
    let tree = debian(&["tigervnc-standalone-server"]);
    let defaults = "/etc/tigervnc/vncserver-config-defaults";
    let mandatory = "/etc/tigervnc/vncserver-config-mandatory";
    tree.file(defaults, "$session = 'default';\n")
        .file("/home/u/.vnc/config.pl", "$session = \"perl\";\n")
        .file("/home/u/.vnc/config", "session=text\n")
        .file("/usr/bin/perl", "")
        .file("/usr/bin/default", "")
        .file("/usr/bin/current", "")
        .file("/usr/bin/mandatory", "");
    let configured = || {
        Model::read(&cx(&tree))
            .unwrap()
            .configured_vnc
            .unwrap()
            .name
    };
    assert_eq!(configured(), "perl");
    tree.dir("/home/u/.config/tigervnc");
    assert_eq!(configured(), "default");
    tree.file("/home/u/.config/tigervnc/config", "session=current\n");
    assert_eq!(configured(), "current");
    tree.file(mandatory, "$session = 'mandatory';\n");
    assert_eq!(configured(), "mandatory");
    tree.file("/home/u/.config/tigervnc/xstartup", "exec sway\n");
    let model = Model::read(&cx(&tree)).unwrap();
    assert!(model.configured_vnc.is_none());
    assert_eq!(model.vnc.outcome(), Some("sway"));

    let fedora = TempTree::new();
    fedora
        .dir("/home/u")
        .file("/etc/os-release", "ID=fedora\n")
        .file("/etc/X11/xinit/xinitrc-common", "")
        .file(
            "/usr/lib/sysimage/rpm/rpmdb.sqlite",
            rpm_database(&[Rpm::new("tigervnc-server")]),
        )
        .file(defaults, "session=default\n")
        .file("/home/u/.vnc/config", "session=text\n")
        .file("/home/u/.vnc/config.pl", "$session = 'perl';\n")
        .file("/home/u/.vnc/xstartup", "exec sway\n");
    let configured = || {
        Model::read(&cx(&fedora))
            .unwrap()
            .configured_vnc
            .unwrap()
            .name
    };
    assert_eq!(configured(), "text");
    fedora.file(mandatory, "session=mandatory\n");
    assert_eq!(configured(), "mandatory");
}

#[test]
fn named_sessions_and_untagged_starts() {
    let empty = debian(&["xinit"]);
    empty.file("/home/u/.xinitrc", "exec regolith-session\n");
    let model = Model::read(&cx(&empty)).unwrap();
    assert!(model.tags(Kind::Removed(None)).is_empty());
    assert!(unsafe_start(&model).unwrap().is_empty());
    assert_eq!(
        model.tags(Kind::Removed(Some(Session::Sway))),
        [Session::Sway]
    );
    let sway = debian(&["regolith-session-sway"]);
    let model = Model::read(&cx(&sway)).unwrap();
    assert_eq!(model.tags(Kind::Wm(Session::I3)), [Session::Sway]);
    assert_eq!(model.tags(Kind::Removed(Some(Session::I3))), [Session::I3]);
}

#[test]
fn legacy_launchers_are_judged_by_installed_files_and_arguments() {
    let tree = debian(&[
        "xinit",
        "regolith-session-flashback",
        "regolith-session-sway",
    ]);
    let script = "/home/u/.xinitrc";
    for (program, session) in [
        ("regolith-session-init", Session::I3),
        ("regolith-session-trixie-x11", Session::I3),
        ("i3-gnome-flashback", Session::I3),
        ("regolith-session-wayland", Session::Sway),
        ("regolith-session-trixie-wayland", Session::Sway),
    ] {
        tree.file(script, format!("# Old recipe\nexec /usr/bin/{program}\n"));
        let findings = unsafe_start(&Model::read(&cx(&tree)).unwrap()).unwrap();
        let [finding] = findings.as_slice() else {
            panic!("{findings:?}");
        };
        assert_eq!(finding.sessions, [session], "{program}");
        assert_eq!(finding.severity, Severity::Error);
        assert_eq!(finding.evidence, [Evidence::file(script).at_line(2)]);
        assert!(finding.message.contains(spec(session).launcher));
        tree.file(format!("/usr/bin/{program}").as_str(), "");
        assert!(
            unsafe_start(&Model::read(&cx(&tree)).unwrap())
                .unwrap()
                .is_empty()
        );
    }
    for (args, tags, valid) in [
        ("regolith-x11", &[Session::I3][..], true),
        ("regolith-wayland", &[Session::Sway][..], true),
        ("regolith-x11 extra", BOTH, false),
        ("unknown", BOTH, false),
        ("", BOTH, false),
    ] {
        tree.file(script, format!("exec /usr/bin/regolith-session {args}\n"));
        let findings = unsafe_start(&Model::read(&cx(&tree)).unwrap()).unwrap();
        assert_eq!(findings[0].sessions, tags, "{args}");
        tree.file(shell::CLASSIC, "");
        let findings = unsafe_start(&Model::read(&cx(&tree)).unwrap()).unwrap();
        if valid {
            assert!(findings.is_empty(), "{args}");
        } else {
            assert_eq!(findings[0].sessions, tags, "{args}");
        }
        std::fs::remove_file(tree.path(shell::CLASSIC)).unwrap();
    }
}

#[test]
fn plain_window_managers_follow_their_config_search_paths() {
    let tree = debian(&["xinit", "regolith-session-sway"]);
    let script = "/home/u/.xinitrc";
    for (wm, files) in [
        (
            "i3",
            &[
                "/home/u/.config/i3/config",
                "/home/u/.i3/config",
                "/etc/site/i3/config",
                "/etc/xdg/i3/config",
                "/etc/i3/config",
            ][..],
        ),
        (
            "sway",
            &[
                "/home/u/.sway/config",
                "/home/u/.config/sway/config",
                "/home/u/.i3/config",
                "/home/u/.config/i3/config",
                "/etc/sway/config",
                "/etc/i3/config",
            ][..],
        ),
    ] {
        tree.file(
            script,
            format!(
                "Site=/etc/site\nexport XDG_CONFIG_DIRS=\"$Site:$XDG_CONFIG_DIRS\"\nexec {wm}\n"
            ),
        );
        for path in files {
            tree.file(path, "");
        }
        for path in files {
            let findings = unsafe_start(&Model::read(&cx(&tree)).unwrap()).unwrap();
            let finding = &findings[0];
            assert_eq!(finding.severity, Severity::Warning);
            assert_eq!(finding.sessions, [Session::Sway]);
            assert!(finding.message.contains(path), "{}", finding.message);
            assert!(finding.message.contains(spec(Session::Sway).launcher));
            assert_eq!(finding.evidence, [Evidence::file(script).at_line(3)]);
            std::fs::remove_file(tree.path(path)).unwrap();
        }
        let findings = unsafe_start(&Model::read(&cx(&tree)).unwrap()).unwrap();
        assert!(findings[0].message.contains("has no configuration file"));
    }
}

#[test]
fn direct_session_reports_each_conflict_with_the_deciding_line() {
    let tree = debian(&["xinit"]);
    let script = "/home/u/.xinitrc";
    let binary = "/usr/libexec/gnome-session-binary";
    let fallback = "/usr/bin/gnome-session";
    let marker = "Use builtin session management (rather than the systemd based one)";
    let admin = "/etc/xdg/xdg-regolith-x11/regolith3";
    let gtk = "/etc/xdg/xdg-regolith-x11/gtk-3.0/settings.ini";
    tree.file(gtk, "").dir(admin);
    for session in BOTH {
        let spec = spec(*session);
        let mask = join(spec.xdg_dir, "autostart/picom.desktop");
        tree.file(&mask, "")
            .file(binary, "")
            .file(fallback, marker)
            .file(
                script,
                format!(
                    "export XDG_CURRENT_DESKTOP=Other\nexport XDG_CONFIG_DIRS=/etc/xdg\n\
                 exec gnome-session --builtin --session={}\n",
                    spec.name
                ),
            );
        let read = || direct_session(&Model::read(&cx(&tree)).unwrap()).unwrap();
        let findings = read();
        assert_eq!(
            findings.iter().map(|f| f.severity).collect::<Vec<_>>(),
            [Severity::Error, Severity::Warning, Severity::Info]
        );
        for finding in &findings {
            assert_eq!(finding.sessions, [*session]);
            assert_eq!(finding.evidence[0], Evidence::file(script).at_line(3));
            assert!(finding.message.contains(spec.launcher));
        }
        assert_eq!(findings[0].evidence[1], Evidence::file(binary));
        assert!(findings[1].message.contains(&mask));
        if *session == Session::I3 {
            assert!(findings[1].message.contains(gtk));
            assert!(findings[1].message.contains(admin));
        }
        assert!(findings[2].message.contains("Other"));
        tree.file(binary, marker);
        assert_eq!(read().len(), 2);
        std::fs::remove_file(tree.path(binary)).unwrap();
        assert_eq!(read().len(), 2);
        tree.file(fallback, "");
        assert_eq!(read()[0].evidence[1], Evidence::file(fallback));
        std::fs::remove_file(tree.path(fallback)).unwrap();
        assert_eq!(read().len(), 2);
        tree.file(
            script,
            format!(
                "export XDG_CURRENT_DESKTOP='{}'\nexport XDG_CONFIG_DIRS={}:$XDG_CONFIG_DIRS\n\
             gnome-session --session {} --builtin\nexport XDG_CURRENT_DESKTOP=Later\n",
                spec.default_desktops.join(":"),
                spec.xdg_dir,
                spec.name
            ),
        );
        assert!(read().is_empty());
        std::fs::remove_file(tree.path(&mask)).unwrap();
        tree.file(
            script,
            format!("exec gnome-session --session={}\n", spec.name),
        );
        let findings = read();
        assert_eq!(findings.len(), 1);
        assert!(findings[0].message.contains(spec.xdg_dir));
    }
}

#[test]
fn one_run_shares_the_start_model_and_manual_repairs() {
    use doctor_core::fix::Repair;

    let tree = debian(&["xrdp", "regolith-session-sway"]);
    let script = "/etc/xrdp/startwm.sh";
    tree.file(script, "# xrdp\nexec sway\n");
    let cx = cx(&tree);
    let checks = checks();
    let mut run = CheckRun::default();
    let first = checks[0].judge_in(&cx, &mut run).unwrap();
    assert_eq!(first.findings.len(), 1);
    tree.file(script, "exec /usr/bin/regolith-session-x11-launch\n");
    let remote = checks[2].judge_in(&cx, &mut run).unwrap();
    assert_eq!(
        remote.findings[0].evidence,
        [Evidence::file(script).at_line(2)]
    );
    assert_eq!(remote.findings[0].sessions, [Session::Sway]);
    let repairs = checks[2].fixes_in(&cx, &mut run).unwrap();
    assert_eq!(repairs[0].finding, remote.findings[0]);
    assert_eq!(repairs[0].repair, Repair::None);
    assert!(checks[2].run(&cx).unwrap().is_empty());
    assert!(checks[0].fixes(&cx).unwrap().is_empty());
}

#[test]
fn a_failed_model_read_can_be_retried_in_the_same_run() {
    let tree = debian(&["xinit", "regolith-session-flashback"]);
    let script = "/home/u/.xinitrc";
    tree.link(script, ".xinitrc");
    let cx = cx(&tree);
    let checks = checks();
    let mut run = CheckRun::default();
    assert!(matches!(
        checks[0].judge_in(&cx, &mut run),
        Err(CheckError::Fs(_))
    ));
    std::fs::remove_file(tree.path(script)).unwrap();
    tree.file(script, "exec i3\n");
    assert_eq!(checks[0].judge_in(&cx, &mut run).unwrap().findings.len(), 1);
}

#[test]
fn start_check_metadata_matches_the_catalogue() {
    for (check, sessions) in checks().into_iter().zip([
        "i3 (X11) and sway (Wayland)",
        "i3 (X11) and sway (Wayland)",
        "sway (Wayland)",
        "i3 (X11) and sway (Wayland)",
        "i3 (X11)",
        "i3 (X11) and sway (Wayland)",
    ]) {
        let info = check.info();
        let page = crate::docs::doc(info.id).unwrap();
        assert_eq!(crate::docs::title(page), Some(info.title));
        assert_eq!(info.fix_class, FixClass::ReportOnly);
        assert!(page.contains("| Fix class | report-only |"));
        assert!(page.contains(&format!("| Sessions | {sessions} |")));
    }
}

#[test]
fn debian_stock_xrdp_uses_registered_alternatives_in_order() {
    let tree = debian(&["xrdp"]);
    let stock = "/etc/xrdp/startwm.sh";
    let alternate = "/etc/alternatives/x-session-manager";
    let admin = "/var/lib/dpkg/alternatives/x-session-manager";
    let options = "/etc/X11/Xsession.options.d/90-local.conf";
    tree.file(
        stock,
        "test -x /etc/X11/Xsession && exec /etc/X11/Xsession\nexec /bin/sh /etc/X11/Xsession\n",
    )
    .file(
        options,
        "# local policy\nallow-user-xsession\nno-allow-user-xsession\n",
    )
    .file(
        "/etc/X11/Xsession.options.d/99-disabled.txt",
        "allow-user-xsession\n",
    )
    .file(
        "/home/u/.Xsession",
        "exec /usr/bin/regolith-session-x11-launch\n",
    )
    .file("/usr/bin/gnome-session", "")
    .link(alternate, "/usr/bin/gnome-session")
    .file("/usr/bin/x-window-manager", "")
    .file("/usr/bin/x-terminal-emulator", "");
    executable(&tree, "/usr/bin/x-terminal-emulator");
    let read = || xrdp_default(&Model::read(&cx(&tree)).unwrap()).unwrap();
    let findings = read();
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].severity, Severity::Warning);
    assert_eq!(findings[0].sessions, [Session::I3]);
    assert_eq!(
        findings[0].evidence,
        [
            Evidence::file(stock).at_line(2),
            Evidence::file(options).at_line(3),
            Evidence::file(alternate).with_note("/usr/bin/gnome-session"),
        ]
    );
    assert!(
        findings[0]
            .message
            .contains("in an executable ~/startwm.sh")
    );
    tree.file(
        admin,
        "auto\n/usr/bin/x-session-manager\n\n/usr/bin/gnome-session\n50\n",
    );
    assert_eq!(read(), findings);
    tree.file(
        admin,
        "manual\n/usr/bin/x-session-manager\n\n/usr/bin/other\n50\n",
    );
    assert!(
        read()[0]
            .message
            .contains("reaches /usr/bin/x-terminal-emulator")
    );
    executable(&tree, "/usr/bin/x-window-manager");
    assert!(
        read()[0]
            .message
            .contains("reaches /usr/bin/x-window-manager")
    );
    tree.file(options, "allow-user-xsession\n");
    assert!(read().is_empty());
    std::fs::remove_file(tree.path("/home/u/.Xsession")).unwrap();
    assert!(read()[0].message.contains("in ~/.xsession"));
    std::fs::remove_file(tree.path("/usr/bin/x-window-manager")).unwrap();
    std::fs::remove_file(tree.path("/usr/bin/x-terminal-emulator")).unwrap();
    assert!(read().is_empty());
    let launcher = spec(Session::I3).launcher;
    tree.file(launcher, "").file(
        admin,
        format!("auto\n/usr/bin/x-session-manager\n\n{launcher}\n50\n"),
    );
    std::fs::remove_file(tree.path(alternate)).unwrap();
    tree.link(alternate, launcher);
    assert_eq!(
        Model::read(&cx(&tree)).unwrap().xrdp.outcome(),
        Some(launcher)
    );
    assert!(read().is_empty());
}

#[test]
fn fedora_stock_xrdp_uses_the_desktop_preference_then_executable_fallbacks() {
    let tree = fedora_xrdp_root("choose_desktop() {\n  . /etc/X11/xinit/Xsession\n}\n");
    let user = "/home/u/.xsession";
    let clients = "/home/u/.Xclients";
    let system = "/etc/X11/xinit/Xclients";
    let desktop = "/etc/sysconfig/desktop";
    std::fs::set_permissions(tree.path(user), std::fs::Permissions::from_mode(0o644)).unwrap();
    let read = || xrdp_default(&Model::read(&cx(&tree)).unwrap()).unwrap();
    assert!(read().is_empty());
    tree.file(system, "")
        .file(
            desktop,
            "DESKTOP=GNOME\n# local preference\nDESKTOP='KDE'\nDISPLAYMANAGER=GNOME\n",
        )
        .file("/usr/bin/startplasma-x11", "")
        .file("/usr/bin/gnome-session", "")
        .file("/usr/bin/mate-session", "")
        .file(clients, "exec /usr/bin/regolith-session-x11-launch\n");
    executable(&tree, "/usr/bin/startplasma-x11");
    executable(&tree, "/usr/bin/gnome-session");
    executable(&tree, "/usr/bin/mate-session");
    let findings = read();
    assert_eq!(findings.len(), 1);
    assert_eq!(
        findings[0].evidence,
        [
            Evidence::file("/usr/libexec/xrdp/startwm.sh").at_line(2),
            Evidence::file(desktop).at_line(3),
        ]
    );
    assert!(findings[0].message.contains("reaches startplasma-x11"));
    assert!(findings[0].message.contains("executable ~/.xsession"));
    std::fs::remove_file(tree.path("/usr/bin/startplasma-x11")).unwrap();
    assert!(read()[0].message.contains("reaches gnome-session"));
    tree.file(desktop, "DESKTOP=unknown\n");
    std::fs::remove_file(tree.path("/usr/bin/gnome-session")).unwrap();
    assert!(read()[0].message.contains("reaches mate-session"));
    std::fs::remove_file(tree.path("/usr/bin/mate-session")).unwrap();
    assert!(read()[0].message.contains("Xclients failsafe"));
    executable(&tree, clients);
    assert!(read().is_empty());
    executable(&tree, user);
    let model = Model::read(&cx(&tree)).unwrap();
    assert_eq!(model.xrdp.outcome(), Some(user));
    assert!(xrdp_default(&model).unwrap().is_empty());
}

#[test]
fn fedora_startx_prefers_xinitrc_then_xclients_then_the_system_desktop() {
    let tree = TempTree::new();
    let config = "/home/u/.xinitrc";
    let clients = "/home/u/.Xclients";
    tree.dir("/home/u")
        .file("/etc/os-release", "ID=fedora\n")
        .file("/etc/X11/xinit/xinitrc-common", "")
        .file("/etc/X11/xinit/Xclients", "")
        .file(
            "/usr/lib/sysimage/rpm/rpmdb.sqlite",
            rpm_database(&[Rpm::new("xorg-x11-xinit")]),
        )
        .file(config, "exec sway\n")
        .file(clients, "exec i3\n");
    let start = || Model::read(&cx(&tree)).unwrap().startx;
    assert_eq!(start().outcome(), Some("sway"));
    tree.file(config, ". /etc/X11/xinit/Xsession\n");
    executable(&tree, clients);
    assert_eq!(start().outcome(), Some(clients));
    std::fs::remove_file(tree.path(config)).unwrap();
    assert_eq!(start().outcome(), Some("i3"));
    std::fs::remove_file(tree.path(clients)).unwrap();
    assert_eq!(start().outcome(), Some("/etc/X11/xinit/Xclients failsafe"));
}

#[test]
fn console_startx_identifies_the_fedora_system_client() {
    let tree = TempTree::new();
    tree.dir("/home/u")
        .file("/etc/os-release", "ID=fedora\n")
        .file("/etc/X11/xinit/xinitrc-common", "")
        .file("/etc/X11/xinit/Xclients", "")
        .file("/etc/passwd", "u:x:1000:1000::/home/u:/bin/bash\n")
        .file(
            "/usr/lib/sysimage/rpm/rpmdb.sqlite",
            rpm_database(&[
                Rpm::new("xorg-x11-xinit"),
                Rpm::new("regolith-session-flashback"),
            ]),
        )
        .file("/usr/bin/gnome-session", "")
        .file("/home/u/.profile", "[ -t 0 ] && exec startx\n");
    executable(&tree, "/usr/bin/gnome-session");
    let found = console_info_findings(&tree);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0]
            .message
            .contains("/etc/X11/xinit/Xclients, which runs gnome-session")
    );
    assert_eq!(
        found[0].evidence,
        [
            Evidence::file("/home/u/.profile").at_line(1),
            Evidence::file("/etc/X11/xinit/Xclients"),
        ]
    );
}

#[test]
fn vnc_reports_the_effective_setting_and_the_fedora_fallback() {
    let config = "/home/u/.config/tigervnc/config";
    let fedora = TempTree::new();
    fedora
        .dir("/home/u")
        .file("/etc/os-release", "ID=fedora\n")
        .file("/etc/X11/xinit/xinitrc-common", "")
        .file(
            "/usr/lib/sysimage/rpm/rpmdb.sqlite",
            rpm_database(&[Rpm::new("tigervnc-x11-server")]),
        )
        .file(config, "session=gnome\nsession=old\n");
    let path = "/usr/share/xsessions/00-regolith.desktop";
    let read = || remote_session(&Model::read(&cx(&fedora)).unwrap()).unwrap();
    assert_eq!(read()[0].severity, Severity::Error);
    fedora
        .link("/usr/share/xsessions/00-missing.desktop", "missing")
        .file(
            "/usr/share/xsessions/99-gnome.desktop",
            "[Desktop Entry]\nExec=gnome-session\n",
        )
        .file(
            path,
            "[Desktop Entry]\nName=Regolith\nExec=/usr/bin/regolith-session-x11-launch\n",
        );
    let findings = read();
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].severity, Severity::Info);
    assert_eq!(findings[0].evidence, [Evidence::file(config).at_line(2)]);
    assert!(findings[0].message.contains(path));
    assert!(
        findings[0]
            .message
            .contains("/usr/bin/regolith-session-x11-launch")
    );
    fedora.file(config, "session=00-regolith\n");
    assert!(read().is_empty());

    let debian = debian(&["tigervnc-standalone-server"]);
    debian
        .file(config, "session=sway\n")
        .file("/usr/bin/sway", "");
    let read = || remote_session(&Model::read(&cx(&debian)).unwrap()).unwrap();
    assert_eq!(read()[0].evidence, [Evidence::file(config).at_line(1)]);
    assert_eq!(read()[0].severity, Severity::Error);
    debian.file(config, "session=../sway\n");
    assert!(read().is_empty());
    debian.file(config, "session=missing\n");
    let findings = read();
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].severity, Severity::Error);
    assert_eq!(findings[0].evidence[0], Evidence::file(config).at_line(1));
    assert!(findings[0].message.contains("/etc/X11/Xsession"));
    debian.file(config, "session=missing words\n");
    assert!(read().is_empty());
}

#[test]
fn shared_xsession_is_reported_once_for_xrdp_and_vnc() {
    let tree = debian(&[
        "xrdp",
        "tigervnc-standalone-server",
        "xinit",
        "regolith-session-sway",
    ]);
    let script = "/home/u/.xsession";
    tree.file(
        "/etc/xrdp/startwm.sh",
        "exec /usr/bin/sh /etc/X11/Xsession\n",
    )
    .file("/etc/X11/xinit/xinitrc", "source /etc/X11/Xsession\n")
    .file("/etc/X11/Xtigervnc-session", "")
    .file(script, "exec sway\n");
    let model = Model::read(&cx(&tree)).unwrap();
    assert_eq!(model.startx.outcome(), Some(script));
    assert_eq!(model.vnc.outcome(), Some(script));
    let findings = remote_session(&model).unwrap();
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].evidence, [Evidence::file(script).at_line(1)]);
    assert_eq!(unsafe_start(&model).unwrap().len(), 1);
}

#[test]
fn unrelated_scripts_and_argumented_xsession_are_outside_the_routes() {
    let tree = debian(&["xrdp", "xinit", "wayvnc", "regolith-session-sway"]);
    tree.file(
        "/etc/xrdp/sesman.ini",
        "[Globals]\nUserWindowManager=custom.sh\n",
    )
    .file("/home/u/custom.sh", "exec sway\n")
    .file("/home/u/.profile", "XINITRC=$HOME/custom.sh\nexec sway\n")
    .file("/home/u/.bash_profile", "exec sway\n")
    .file("/home/u/.config/wayvnc/config", "session=sway\n")
    .file("/home/u/.xsession", "exec sway\n")
    .file(
        "/etc/xrdp/startwm.sh",
        "exec /bin/sh /etc/X11/Xsession sway\n",
    )
    .file("/etc/X11/xinit/xinitrc", ". /etc/X11/Xsession sway\n");
    let model = Model::read(&cx(&tree)).unwrap();
    assert!(unsafe_start(&model).unwrap().is_empty());
    assert!(direct_session(&model).unwrap().is_empty());
    assert!(remote_session(&model).unwrap().is_empty());
    assert!(xrdp_default(&model).unwrap().is_empty());
    assert!(model.startx.start.is_none());
}

const X11_LAUNCHER: &str = "/usr/bin/regolith-session-x11-launch";
const WAYLAND_LAUNCHER: &str = "/usr/bin/regolith-session-wayland-launch";
const UNIT: &str = "/usr/lib/systemd/user/regolith-x11.service";

/// Both sessions with launchers that inherit the login environment.
fn console_test_tree(extra: &[&str]) -> TempTree {
    let mut packages = vec!["regolith-session-flashback", "regolith-session-sway"];
    packages.extend(extra);
    let tree = debian(&packages);
    tree.dir("/home/u")
        .file("/etc/passwd", "u:x:1000:1000::/home/u:/bin/bash\n")
        .file("/etc/os-release", "ID=ubuntu\nVERSION_CODENAME=questing\n")
        .file(
            X11_LAUNCHER,
            "#!/bin/sh\nexec gnome-session --session=regolith-x11\n",
        )
        .file(
            WAYLAND_LAUNCHER,
            "#!/bin/sh\nexec gnome-session --session=regolith-wayland\n",
        );
    tree
}

fn read_console_start_model(tree: &TempTree) -> Model {
    let mut context = cx(tree);
    context.home = Some("/home/u".into());
    Model::read(&context).unwrap()
}

#[test]
fn console_exec_words_keep_arguments_and_the_assignments_above_the_line() {
    let tree = console_test_tree(&["xinit"]);
    let path = "/home/u/.profile";
    tree.file(
        path,
        "XDG_SESSION_TYPE=wayland\nexport XDG_SESSION_TYPE=x11\n\
         [ -t 0 ] && env MARK=1 exec env FLAG=2 -- '/usr/bin/startx' '/usr/bin/i3' -- :4\n\
         XDG_SESSION_TYPE=tty\n",
    );
    let model = read_console_start_model(&tree);
    let [line] = model.console.lines.as_slice() else {
        panic!("{:?}", model.console.lines);
    };
    assert_eq!(line.words, ["/usr/bin/startx", "/usr/bin/i3", "--", ":4"]);
    assert_eq!(line.source(), Evidence::file(path).at_line(3));
    assert_eq!(
        line.start
            .env
            .assignments("XDG_SESSION_TYPE")
            .collect::<Vec<_>>(),
        [(Some("wayland"), 1), (Some("x11"), 2)]
    );
    assert_eq!(line.start.env.get("XDG_SESSION_TYPE"), Some("x11"));
}

#[test]
fn console_checks_are_quiet_without_a_home_or_a_start_line() {
    let tree = console_test_tree(&[]);
    tree.file(LEADER, "plain");
    assert!(console_info_findings(&tree).is_empty());
    assert!(start_failure_findings(&tree).is_empty());

    tree.file("/home/u/.profile", "[ -t 0 ] && exec sway\n");
    assert_eq!(console_info_findings(&tree).len(), 1);
    std::fs::remove_dir_all(tree.path("/home/u")).unwrap();
    assert!(console_info_findings(&tree).is_empty());
    assert!(start_failure_findings(&tree).is_empty());

    let empty = TempTree::new();
    assert!(console_info_findings(&empty).is_empty());
    assert!(start_failure_findings(&empty).is_empty());
}

#[test]
fn the_x11_condition_evidence_requires_a_unit() {
    let tree = console_test_tree(&["xinit"]);
    tree.file(LEADER, "Launched from the TTY. Launching a Wayland session")
        .file("/home/u/.xinitrc", format!("exec {X11_LAUNCHER}\n"));
    let drop_in = "/etc/systemd/user/regolith-x11.service.d/40-session.conf";
    tree.file(
        drop_in,
        "[Unit]\nConditionEnvironment=XDG_SESSION_TYPE=x11\n",
    );
    let found = start_failure_findings(&tree);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].evidence.last(), Some(&Evidence::file(LEADER)));
    tree.file(UNIT, "[Unit]\nConditionEnvironment=OTHER=value\n");
    let found = start_failure_findings(&tree);
    assert_eq!(found.len(), 1);
    assert_eq!(
        found[0].evidence.last(),
        Some(&Evidence::file(drop_in).at_line(2))
    );
    tree.file(drop_in, "[Unit]\nConditionEnvironment=OTHER=override\n");
    let found = start_failure_findings(&tree);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].evidence.last(), Some(&Evidence::file(LEADER)));
}

#[test]
fn console_details_follow_the_startx_client_or_system_route() {
    let tree = console_test_tree(&["xinit"]);
    let profile = "/home/u/.profile";
    tree.file("/usr/bin/regolith-session", "#!/bin/sh\n");
    for (start, session, detail) in [
        (
            "regolith-session regolith-wayland",
            Session::Sway,
            "is the classic launcher",
        ),
        (
            "gnome-session --builtin --session=regolith-x11",
            Session::I3,
            "is a direct gnome-session call",
        ),
        (
            "/usr/bin/regolith-session wayland",
            Session::Sway,
            "invalid invocation of the legacy launcher",
        ),
        (
            "startx /usr/bin/regolith-session-x11-launch",
            Session::I3,
            "is the supported X11 launcher",
        ),
        (
            "xinit /usr/bin/gnome-session --builtin --session=regolith-x11",
            Session::I3,
            "is a direct gnome-session call",
        ),
        (
            "startx /usr/bin/xterm -- :7",
            Session::I3,
            "in place of the start file",
        ),
        (
            "startx /usr/bin/regolith-session-trixie-x11",
            Session::I3,
            "its replacement is exec /usr/bin/regolith-session-x11-launch",
        ),
        ("startx", Session::I3, "which reaches no start"),
    ] {
        tree.file(profile, format!("[ -t 0 ] && exec {start}\n"));
        let findings = console_info_findings(&tree);
        assert_eq!(findings.len(), 1, "{start}: {findings:?}");
        assert_eq!(findings[0].sessions, [session]);
        assert!(
            findings[0].message.contains(detail),
            "{}",
            findings[0].message
        );
        if start.starts_with("startx ") || start.starts_with("xinit ") {
            assert!(!findings[0].message.contains("starts an X server"));
        }
        assert_eq!(findings[0].evidence, [Evidence::file(profile).at_line(1)]);
    }

    tree.file(profile, "[ -t 0 ] && exec regolith-session custom-mode\n");
    let findings = console_info_findings(&tree);
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].sessions, [Session::I3, Session::Sway]);
}

#[test]
fn repeated_starts_on_one_guarded_line_share_failure_evidence() {
    let tree = console_test_tree(&["xinit"]);
    let profile = "/home/u/.profile";
    tree.file(LEADER, "systemd session leader").file(
        profile,
        format!("if [ -t 0 ]; then\n  exec xinit {X11_LAUNCHER}; exec startx {X11_LAUNCHER}\nfi\n"),
    );
    std::fs::remove_file(tree.path(OS_RELEASE)).unwrap();
    let findings = start_failure_findings(&tree);
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0].sessions, [Session::I3]);
    assert_eq!(
        findings[0].evidence,
        [
            Evidence::file(profile).at_line(2),
            Evidence::file(X11_LAUNCHER),
            Evidence::file(LEADER),
        ]
    );
    assert!(console_info_findings(&tree).is_empty());
}

#[test]
fn a_startx_failure_includes_each_login_line_that_reaches_its_start_file() {
    let tree = console_test_tree(&["xinit"]);
    let profile = "/home/u/.profile";
    let xinitrc = "/home/u/.xinitrc";
    tree.file(profile, "[ -t 0 ] && exec startx\n[ -t 0 ] && exec xinit\n")
        .file(xinitrc, format!("exec {X11_LAUNCHER}\n"))
        .file(LEADER, "gnome-session leader");
    let findings = start_failure_findings(&tree);
    assert_eq!(findings.len(), 1);
    assert_eq!(
        findings[0].evidence[..3],
        [
            Evidence::file(xinitrc).at_line(1),
            Evidence::file(profile).at_line(1),
            Evidence::file(profile).at_line(2)
        ]
    );
    assert!(console_info_findings(&tree).is_empty());
}

fn start_failure_findings(tree: &TempTree) -> Vec<Finding> {
    console_failure(&read_console_start_model(tree)).unwrap()
}

fn console_info_findings(tree: &TempTree) -> Vec<Finding> {
    console_only(&read_console_start_model(tree)).unwrap()
}

#[test]
fn xinitrc_uses_the_detected_gnome_session_leader() {
    let tree = console_test_tree(&["xinit"]);
    tree.file("/home/u/.xinitrc", format!("exec {X11_LAUNCHER}\n"));
    // An absent leader leaves its startup behavior unknown.
    assert!(start_failure_findings(&tree).is_empty());

    // A leader without either marker requests the TTY target and aborts.
    tree.file(LEADER, "plain");
    let found = start_failure_findings(&tree);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].severity, Severity::Error);
    assert_eq!(found[0].sessions, [Session::I3]);
    assert_eq!(
        found[0].evidence,
        [
            Evidence::file("/home/u/.xinitrc").at_line(1),
            Evidence::file(X11_LAUNCHER),
            Evidence::file(OS_RELEASE).at_line(2),
            Evidence::file(LEADER),
        ]
    );
    assert!(
        found[0]
            .message
            .contains("gnome-session-tty@regolith-x11.target")
    );

    // The non-systemd fallback still starts the session.
    tree.file(
        LEADER_BINARY,
        "x Falling back to non-systemd startup procedure x",
    );
    assert!(start_failure_findings(&tree).is_empty());

    // The TTY marker selects Wayland and skips the X11 service.
    tree.file(
        LEADER,
        "x Launched from the TTY. Launching a Wayland session x",
    )
    .file(UNIT, "[Unit]\nConditionEnvironment=XDG_SESSION_TYPE=x11\n");
    let found = start_failure_findings(&tree);
    assert_eq!(found.len(), 1);
    assert_eq!(
        found[0].evidence.last(),
        Some(&Evidence::file(UNIT).at_line(2))
    );
    assert!(found[0].message.contains("GNOME Flashback"));

    // Check the assignment, old release, and fixed launcher in turn.
    tree.file(
        "/home/u/.xinitrc",
        format!("export XDG_SESSION_TYPE=x11\nexec {X11_LAUNCHER}\n"),
    );
    assert!(start_failure_findings(&tree).is_empty());
    tree.file(
        "/home/u/.xinitrc",
        format!("XDG_SESSION_TYPE=wayland\nexec {X11_LAUNCHER}\n"),
    );
    let found = start_failure_findings(&tree);
    assert!(
        found[0]
            .evidence
            .contains(&Evidence::file("/home/u/.xinitrc").at_line(1))
    );
    tree.file("/etc/os-release", "VERSION_CODENAME=jammy\n");
    assert!(start_failure_findings(&tree).is_empty());
    tree.file("/etc/os-release", "VERSION_CODENAME=questing\n")
        .file(
            X11_LAUNCHER,
            "export XDG_SESSION_TYPE=x11\nexec gnome-session\n",
        );
    assert!(start_failure_findings(&tree).is_empty());

    // An xinitrc requires the xinit package to be an effective start file.
    let tree = console_test_tree(&[]);
    tree.file("/home/u/.xinitrc", format!("exec {X11_LAUNCHER}\n"))
        .file(LEADER, "plain");
    assert!(start_failure_findings(&tree).is_empty());
}

#[test]
fn direct_startx_session_reports_the_systemd_call_only() {
    let tree = console_test_tree(&["xinit"]);
    tree.file(LEADER, "plain").file(
        "/home/u/.xinitrc",
        "exec gnome-session --session=regolith-x11\n",
    );
    let found = start_failure_findings(&tree);
    assert_eq!(found.len(), 1);
    assert!(!found[0].evidence.contains(&Evidence::file(X11_LAUNCHER)));
    tree.file(
        "/home/u/.xinitrc",
        "exec gnome-session --builtin --session=regolith-x11\n",
    );
    assert!(start_failure_findings(&tree).is_empty());
}

#[test]
fn a_failing_console_start_supersedes_a_console_info() {
    let tree = console_test_tree(&[]);
    tree.file(
        "/home/u/.profile",
        "[ \"\x24(tty)\" = /dev/tty6 ] && exec sway\n",
    );
    let found = console_info_findings(&tree);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].severity, Severity::Info);
    assert_eq!(found[0].sessions, [Session::Sway]);
    assert_eq!(
        found[0].evidence,
        [Evidence::file("/home/u/.profile").at_line(1)]
    );
    assert!(found[0].message.contains("runs only from a text console"));

    // An absent DISPLAY allows the command in the display manager's sway session.
    tree.file("/home/u/.profile", "[ -z \"\x24DISPLAY\" ] && exec sway\n");
    assert!(console_info_findings(&tree).is_empty());

    // The launcher itself does not start X.
    tree.file(
        "/home/u/.profile",
        format!("[ -t 0 ] && exec {X11_LAUNCHER}\n"),
    );
    let found = console_info_findings(&tree);
    assert_eq!(found[0].sessions, [Session::I3]);
    assert!(found[0].message.contains("starts an X server"));
    tree.file(LEADER, "plain");
    assert!(start_failure_findings(&tree).is_empty());

    // An unavailable startx still points to the guarded command.
    tree.file(
        "/home/u/.profile",
        "if [ \"\x24XDG_VTNR\" = 1 ]; then\n  exec startx\nfi\n",
    );
    let found = console_info_findings(&tree);
    assert_eq!(
        found[0].evidence,
        [
            Evidence::file("/home/u/.profile").at_line(2),
            Evidence::file("/home/u/.profile").at_line(1),
        ]
    );
    assert!(found[0].message.contains("no xinit package"));

    // The missing TTY target replaces the informational finding.
    tree.file(
        "/home/u/.profile",
        format!("[ \"\x24(tty)\" = /dev/tty6 ] && exec {WAYLAND_LAUNCHER}\n"),
    );
    let found = start_failure_findings(&tree);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].sessions, [Session::Sway]);
    assert_eq!(
        found[0].evidence[0],
        Evidence::file("/home/u/.profile").at_line(1)
    );
    assert!(console_info_findings(&tree).is_empty());

    // SDDM can preserve the terminal.
    let tree = console_test_tree(&["sddm"]);
    tree.file(
        "/home/u/.profile",
        "[ \"\x24(tty)\" = /dev/tty6 ] && exec sway\n",
    );
    assert!(console_info_findings(&tree).is_empty());
}

#[test]
fn the_named_x_client_bypasses_the_xinitrc() {
    let tree = console_test_tree(&["xinit"]);
    tree.file(LEADER, "plain")
        .file("/home/u/.xinitrc", "exec i3\n")
        .file(
            "/home/u/.profile",
            format!("[ -t 0 ] && exec startx {X11_LAUNCHER} -- :1\n"),
        );
    let found = start_failure_findings(&tree);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(
        found[0].evidence[0],
        Evidence::file("/home/u/.profile").at_line(1)
    );
    // The selected client's error accounts for the login line.
    assert!(console_info_findings(&tree).is_empty());

    // Removing the client argument restores the xinitrc route.
    tree.file("/home/u/.profile", "[ -t 0 ] && exec startx\n");
    assert!(start_failure_findings(&tree).is_empty());
    let found = console_info_findings(&tree);
    assert_eq!(found.len(), 1);
    assert!(found[0].message.contains("/home/u/.xinitrc"));
    assert!(
        found[0]
            .evidence
            .contains(&Evidence::file("/home/u/.xinitrc").at_line(1))
    );
}
