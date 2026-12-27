//! The GSettings checks against a small Regolith 3.5-like tree.

use doctor_core::fix::{Command, Reason, Repair};
use doctor_core::gvariant::{Type, Value};
use doctor_core::testutil::{TempTree, gvdb, variant};
use doctor_core::{Check, Context, RootFs, Session, Severity};

use super::*;

const DIR: &str = "/usr/share/glib-2.0/schemas";
const HOME: &str = "/home/user";
const USER_DB: &str = "/home/user/.config/dconf/user";
const REGOLITH_OVERRIDE: &str =
    "/usr/share/glib-2.0/schemas/10_regolith-default-settings.gschema.override";

const SCHEMAS: &str = r#"<schemalist>
  <enum id="org.gnome.desktop.interface.ColorScheme">
    <value nick="default" value="0"/><value nick="prefer-dark" value="1"/><value nick="prefer-light" value="2"/>
  </enum>
  <schema id="org.gnome.desktop.interface" path="/org/gnome/desktop/interface/">
    <key name="gtk-theme" type="s"><default>'Adwaita'</default></key>
    <key name="icon-theme" type="s"><default>'Adwaita'</default></key>
    <key name="cursor-theme" type="s"><default>'Adwaita'</default></key>
    <key name="cursor-size" type="i"><default>24</default></key>
    <key name="color-scheme" enum="org.gnome.desktop.interface.ColorScheme"><default>'default'</default></key>
    <key name="text-scaling-factor" type="d"><range min="0.5" max="3.0"/><default>1.0</default></key>
    <key name="scaling-factor" type="u"><default>0</default></key>
    <key name="gtk-key-theme" type="s"><default>'Default'</default></key>
  </schema>
  <schema id="org.gnome.gnome-flashback" path="/org/gnome/gnome-flashback/">
    <key name="desktop" type="b"><default>true</default></key>
    <key name="notifications" type="b"><default>true</default></key>
  </schema>
  <schema id="org.gnome.desktop.wm.preferences" path="/org/gnome/desktop/wm/preferences/">
    <key name="button-layout" type="s"><default>'appmenu:close'</default></key>
  </schema>
  <schema id="org.gnome.settings-daemon.plugins.media-keys" path="/org/gnome/settings-daemon/plugins/media-keys/">
    <key name="screensaver" type="as"><default>['&lt;Super&gt;l']</default></key>
    <key name="custom-keybindings" type="as"><default>[]</default></key>
  </schema>
  <schema id="org.gnome.settings-daemon.plugins.media-keys.custom-keybinding">
    <key name="binding" type="s"><default>''</default></key>
  </schema>
  <schema id="org.gnome.desktop.wm.keybindings" path="/org/gnome/desktop/wm/keybindings/">
    <key name="switch-input-source" type="as"><default>['&lt;Super&gt;space', 'XF86Keyboard']</default></key>
    <key name="switch-input-source-backward" type="as"><default>['&lt;Shift&gt;&lt;Super&gt;space', '&lt;Shift&gt;XF86Keyboard']</default></key>
    <key name="activate-window-menu" type="as"><default>['&lt;Alt&gt;space']</default></key>
  </schema>
  <schema id="org.gnome.desktop.input-sources" path="/org/gnome/desktop/input-sources/">
    <key name="xkb-options" type="as"><default>[]</default></key>
  </schema>
  <schema id="org.gnome.desktop.session" path="/org/gnome/desktop/session/">
    <key name="idle-delay" type="u"><default>300</default></key>
  </schema>
  <schema id="org.gnome.desktop.screensaver" path="/org/gnome/desktop/screensaver/">
    <key name="lock-enabled" type="b"><default>true</default></key>
    <key name="lock-delay" type="u"><default>0</default></key>
  </schema>
</schemalist>
"#;

const OVERRIDE: &str = "[org.gnome.gnome-flashback:Regolith]
desktop=false
notifications=false

[org.gnome.desktop.wm.keybindings:Regolith]
switch-input-source=['<Alt><Super>BackSpace']
switch-input-source-backward=['<Shift><Alt><Super>BackSpace']

[org.gnome.settings-daemon.plugins.media-keys:Regolith]
screensaver=['']

[org.gnome.desktop.wm.preferences:Regolith]
button-layout=\":\"

[org.gnome.desktop.interface:Regolith]
gtk-theme=\"Ayu-Mirage-Dark\"

[org.gnome.desktop.wm.keybindings:Regolith-Wayland]
switch-input-source=['<Alt><Super>BackSpace']
switch-input-source-backward=['<Shift><Alt><Super>BackSpace']

[org.gnome.settings-daemon.plugins.media-keys:Regolith-Wayland]
screensaver=['']

[org.gnome.desktop.wm.preferences:Regolith-Wayland]
button-layout=\":\"

[org.gnome.desktop.interface:Regolith-Wayland]
gtk-theme=\"Ayu-Mirage-Dark\"
";

fn stanza(name: &str) -> String {
    format!(
        "Package: {name}\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.0-1regolith-resolute\n\n"
    )
}

/// A Regolith 3.5 system after its first login, with `powerd` installed
/// or not, and the user values given.
fn system(powerd: bool, user: &[(&str, Value)]) -> TempTree {
    let tree = TempTree::new();
    let mut status = String::from(
        "Package: dpkg\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.23\n\n",
    );
    for name in ["regolith-default-settings", "regolith-inputd"] {
        status.push_str(&stanza(name));
    }
    if powerd {
        status.push_str(&stanza("regolith-powerd"));
    }
    tree.file(&format!("{DIR}/gschemas.compiled"), "")
        .file(&format!("{DIR}/org.gnome.gschema.xml"), SCHEMAS)
        .file(REGOLITH_OVERRIDE, OVERRIDE)
        .file("/var/lib/dpkg/status", status)
        .file(
            "/var/lib/dpkg/info/regolith-default-settings.list",
            format!("/.\n/usr\n/usr/share\n/usr/share/glib-2.0\n{DIR}\n{REGOLITH_OVERRIDE}\n"),
        )
        .file(
            "/usr/share/xsessions/regolith-x11.desktop",
            "[Desktop Entry]\nName=Regolith / X11\nDesktopNames=Regolith;GNOME-Flashback;GNOME\n",
        )
        .file(
            "/usr/share/wayland-sessions/regolith-wayland.desktop",
            "[Desktop Entry]\nName=Regolith / Wayland\nDesktopNames=Regolith-Wayland;GNOME;sway\n",
        )
        .file(
            "/usr/share/gnome-session/sessions/regolith-x11.session",
            "[GNOME Session]\nRequiredComponents=org.gnome.SettingsDaemon.Keyboard;org.gnome.SettingsDaemon.MediaKeys;org.gnome.SettingsDaemon.Power;org.gnome.SettingsDaemon.XSettings;gnome-flashback;regolith-x11;\n",
        )
        .file(
            "/usr/share/gnome-session/sessions/regolith-wayland.session",
            "[GNOME Session]\nRequiredComponents=org.gnome.SettingsDaemon.Keyboard;regolith-wayland;\n",
        )
        .file("/usr/share/themes/Adwaita-dark/gtk-3.0/gtk.css", "")
        .file("/usr/share/themes/Ayu-Mirage-Dark/gtk-3.0/gtk.css", "")
        .file("/usr/share/icons/Adwaita/index.theme", "[Icon Theme]\n")
        .dir("/usr/share/icons/Adwaita/cursors")
        .file("/usr/share/icons/hicolor/index.theme", "[Icon Theme]\n")
        .file("/usr/share/icons/default/index.theme", "[Icon Theme]\nInherits=Adwaita\n");
    let mut values = vec![
        (
            "/org/gnome/desktop/interface/gtk-theme".to_owned(),
            Value::String("Adwaita-dark".into()),
        ),
        (
            "/org/gnome/desktop/interface/icon-theme".to_owned(),
            Value::String("hicolor".into()),
        ),
        (
            "/org/gnome/desktop/interface/color-scheme".to_owned(),
            Value::String("prefer-dark".into()),
        ),
    ];
    for (path, value) in user {
        values.retain(|(p, _)| p != path);
        values.push(((*path).to_owned(), value.clone()));
    }
    let bytes: Vec<(&str, Vec<u8>)> = values
        .iter()
        .map(|(p, v)| (p.as_str(), variant(v)))
        .collect();
    tree.file(USER_DB, gvdb(&bytes, &[]));
    tree
}

fn context(tree: &TempTree, home: bool) -> Context {
    let mut cx = Context::new(RootFs::new(tree.root()).unwrap());
    if home {
        cx.home = Some(HOME.into());
    }
    cx
}

fn proposals(tree: &TempTree, check: &dyn Check) -> Vec<doctor_core::fix::Proposal> {
    check.fixes(&context(tree, true)).unwrap()
}

fn strs(items: &[&str]) -> Value {
    Value::Array(
        Type::parse("as").unwrap(),
        items.iter().map(|s| Value::String((*s).into())).collect(),
    )
}

fn command(repair: &Repair) -> (&str, &str) {
    match repair {
        Repair::Command(c) => (&c.command, c.undo.as_deref().expect("an undo command")),
        other => panic!("no command: {other:?}"),
    }
}

#[test]
fn a_healthy_system_has_nothing_to_report() {
    for powerd in [true, false] {
        let tree = system(powerd, &[]);
        for check in checks() {
            let found = check.run(&context(&tree, true)).unwrap();
            // Not even an informational finding.
            assert!(found.is_empty(), "{}: {found:#?}", check.info().id);
        }
    }
}

const CURSOR_THEME_KEY: &str = "/org/gnome/desktop/interface/cursor-theme";
const CURSOR_SIZE_KEY: &str = "/org/gnome/desktop/interface/cursor-size";
const CURSOR_INPUTD: &str = "/usr/bin/regolith-inputd";
const CURSOR_SEAT: &str = "/home/user/.config/regolith3/sway/config";

fn cursor_system(user: &[(&str, Value)]) -> TempTree {
    let tree = system(false, user);
    let path = "/var/lib/dpkg/status";
    let mut status = std::fs::read_to_string(tree.path(path)).unwrap();
    status.push_str(&stanza("regolith-session-flashback"));
    status.push_str(&stanza("regolith-session-sway"));
    tree.file(path, status)
        .file("/etc/passwd", "user:x:1000:1000:U:/home/user:/bin/bash\n");
    tree
}

fn cursor_mirror(tree: &TempTree, program: &str) {
    use std::os::unix::fs::PermissionsExt;

    let unit = "/usr/lib/systemd/user/regolith-init-inputd.service";
    tree.file(unit, format!("[Service]\nExecStart={CURSOR_INPUTD}\n"))
        .link(
            "/usr/lib/systemd/user/regolith-wayland.target.wants/regolith-init-inputd.service",
            unit,
        )
        .file(CURSOR_INPUTD, program);
    std::fs::set_permissions(
        tree.path(CURSOR_INPUTD),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
}

fn cursor_toc(size: u32) -> Vec<u8> {
    let mut bytes = b"Xcur".to_vec();
    for word in [16u32, 1, 1, 0xfffd0002, size, 28] {
        bytes.extend(word.to_le_bytes());
    }
    bytes
}

#[test]
fn look_009_offers_two_key_fix_and_restores_the_previous_values() {
    let tree = cursor_system(&[
        (CURSOR_THEME_KEY, Value::String("Breeze".into())),
        (CURSOR_SIZE_KEY, Value::Int32(28)),
    ]);
    tree.file(
        CURSOR_SEAT,
        "# Personal pointer\nseat * xcursor_theme Adwaita 32\n",
    );
    assert!(proposals(&tree, &SeatCursor).is_empty());
    cursor_mirror(&tree, "seat * xcursor_theme");
    assert!(proposals(&tree, &SeatCursor).is_empty());
    tree.file(CURSOR_INPUTD, "seat * xcursor_theme ");
    let found = proposals(&tree, &SeatCursor);
    let [proposal] = found.as_slice() else {
        panic!("expected one cursor finding: {found:#?}");
    };
    let evidence = &proposal.finding.evidence;
    assert_eq!(proposal.finding.sessions, [Session::Sway]);
    assert_eq!(proposal.finding.severity, Severity::Warning);
    assert_eq!(evidence[0].note.as_deref(), Some("overridden"));
    assert_eq!(evidence[0].path.as_deref(), Some(CURSOR_SEAT));
    assert_eq!(evidence[0].line, Some(2));
    assert_eq!(evidence[2].layer.as_deref(), Some("user database"));
    assert_eq!(
        command(&proposal.repair),
        (
            "gsettings set org.gnome.desktop.interface cursor-theme ''\\''Adwaita'\\''' && gsettings set org.gnome.desktop.interface cursor-size 32",
            "gsettings set org.gnome.desktop.interface cursor-theme ''\\''Breeze'\\''' && gsettings set org.gnome.desktop.interface cursor-size 28"
        )
    );
    tree.file(CURSOR_SEAT, "seat * xcursor_theme Breeze 28\n");
    assert!(proposals(&tree, &SeatCursor).is_empty());
}

#[test]
fn look_009_resets_an_unset_key_on_undo_and_refuses_locked_keys() {
    let tree = cursor_system(&[]);
    cursor_mirror(&tree, "seat * xcursor_theme ");
    tree.file(CURSOR_SEAT, "seat seat0 {\n xcursor_theme Breeze\n}\n");
    let found = proposals(&tree, &SeatCursor);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(
        command(&found[0].repair).1,
        "gsettings reset org.gnome.desktop.interface cursor-theme"
    );
    assert_eq!(
        found[0].finding.evidence[2].layer.as_deref(),
        Some("schema default")
    );

    tree.file(CURSOR_SEAT, "seat * xcursor_theme Breeze 48\n")
        .file("/etc/dconf/profile/user", "user-db:user\nsystem-db:site\n");
    for (key, value) in [
        (CURSOR_SIZE_KEY, Value::Int32(32)),
        (CURSOR_THEME_KEY, Value::String("DMZ-White".into())),
    ] {
        tree.file(
            "/etc/dconf/db/site",
            gvdb(&[(key, variant(&value))], &[key]),
        );
        let found = proposals(&tree, &SeatCursor);
        assert_eq!(found.len(), 1, "{found:#?}");
        assert_eq!(found[0].repair, Repair::Refused(Reason::Locked));
        assert!(
            found[0]
                .finding
                .evidence
                .iter()
                .any(|evidence| { evidence.layer.as_deref() == Some("profile database") })
        );
    }
}

#[test]
fn look_010_reports_the_winning_resources_at_the_session_scale() {
    use std::os::unix::fs::PermissionsExt;

    let tree = cursor_system(&[]);
    let defaults = "/home/user/.Xdefaults";
    let resources = "/home/user/.Xresources";
    tree.file(defaults, "Xcursor.theme: Obsolete\nXcursor.size: 96\n")
        .file(resources, "Xcursor.theme: Adwaita\nXcursor.size: 48\n");
    let found = proposals(&tree, &CursorResources);
    let [size] = found.as_slice() else {
        panic!("expected only the sway size finding: {found:#?}");
    };
    assert_eq!(size.finding.sessions, [Session::Sway]);
    assert_eq!(size.finding.evidence[0].note.as_deref(), Some("x11-only"));
    assert_eq!(size.finding.evidence[1].path.as_deref(), Some(resources));
    assert_eq!(size.finding.evidence[1].line, Some(2));
    assert!(size.finding.message.contains("loader is inactive"));

    tree.file("/usr/bin/regolith-session-x11", "wait_for_xsettings")
        .file("/usr/lib/regolith/regolith-load-xwayland-resources", "")
        .file(resources, "Xcursor.size: 31\n");
    for path in ["/usr/bin/xrdb", "/usr/bin/xrescat"] {
        tree.file(path, "");
        std::fs::set_permissions(tree.path(path), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let found = proposals(&tree, &CursorResources);
    assert_eq!(found.len(), 3, "{found:#?}");
    let missing = found
        .iter()
        .find(|proposal| proposal.finding.evidence[0].note.as_deref() == Some("not-installed"))
        .unwrap();
    assert_eq!(missing.finding.sessions, [Session::I3, Session::Sway]);
    assert_eq!(missing.finding.evidence[1].path.as_deref(), Some(defaults));
    assert!(found.iter().all(|proposal| proposal.repair == Repair::None));
    let sway_size = found
        .iter()
        .find(|proposal| proposal.finding.sessions == [Session::Sway])
        .unwrap();
    assert!(
        sway_size
            .finding
            .message
            .contains("loader passes this value")
    );

    tree.file(
        resources,
        "Xcursor.theme: Adwaita\nXcursor.size: malformed\n",
    );
    assert!(proposals(&tree, &CursorResources).is_empty());
}

#[test]
fn look_011_distinguishes_session_values_from_sway_replacements() {
    let tree = cursor_system(&[]);
    let session = "/etc/environment";
    let i3_env = "/home/user/.config/regolith3/i3/env";
    let sway_env = "/home/user/.config/regolith3/sway/env";
    tree.file(session, "XCURSOR_THEME=SessionTheme\n")
        .file(i3_env, "XCURSOR_SIZE=48\n")
        .file(
            sway_env,
            "XCURSOR_THEME=WindowTheme\nXCURSOR_SIZE=invalid\n",
        )
        .file(CURSOR_SEAT, "seat * xcursor_theme Adwaita 24\n");
    let found = proposals(&tree, &CursorEnvironment);
    assert_eq!(found.len(), 3, "{found:#?}");
    let [session_value, wm_theme, wm_size] = found.as_slice() else {
        unreachable!();
    };
    assert_eq!(session_value.finding.sessions, [Session::I3, Session::Sway]);
    assert_eq!(
        session_value.finding.evidence[0].note.as_deref(),
        Some("disagrees")
    );
    assert_eq!(
        session_value.finding.evidence[1].path.as_deref(),
        Some(session)
    );
    for (proposal, line) in [(wm_theme, 1), (wm_size, 2)] {
        assert_eq!(proposal.finding.sessions, [Session::Sway]);
        assert_eq!(
            proposal.finding.evidence[0].note.as_deref(),
            Some("replaced")
        );
        assert_eq!(proposal.finding.evidence[1].path.as_deref(), Some(sway_env));
        assert_eq!(proposal.finding.evidence[1].line, Some(line));
        assert_eq!(proposal.repair, Repair::None);
    }
}

#[test]
fn look_012_uses_the_cursor_toc_and_sway_and_kanshi_scales() {
    let tree = cursor_system(&[]);
    let arrow = "/usr/share/icons/Adwaita/cursors/left_ptr";
    let alias = "/home/user/.local/share/icons/default/index.theme";
    cursor_mirror(&tree, "seat * xcursor_theme ");
    tree.file(arrow, cursor_toc(24))
        .file(alias, "[Icon Theme]\nInherits=Absent,Adwaita\n")
        .file(
            CURSOR_SEAT,
            "output DP-1 scale 1.5\noutput DP-2 {\n scale 2\n}\n",
        )
        .file(
            "/usr/lib/systemd/user/regolith-init-kanshi.service",
            "[Service]\nExecStart=/usr/bin/kanshi -c %h/profiles\n",
        )
        .file(
            "/home/user/profiles",
            "profile docked {\n output DP-1 scale 1.5\n output DP-2 scale 2.5\n}\n",
        );
    let found = proposals(&tree, &CursorCoverage);
    let by_kind = |kind| {
        found
            .iter()
            .filter(move |proposal| proposal.finding.evidence[0].note.as_deref() == Some(kind))
    };
    let aliases: Vec<_> = by_kind("default-differs").collect();
    assert_eq!(aliases.len(), 1, "{found:#?}");
    assert_eq!(aliases[0].finding.sessions, [Session::I3]);
    assert_eq!(aliases[0].finding.evidence[1].path.as_deref(), Some(alias));
    assert!(aliases[0].finding.message.contains("uninstalled theme"));
    let missing: Vec<_> = by_kind("missing-names").collect();
    assert_eq!(missing.len(), 2, "{found:#?}");
    assert!(
        missing
            .iter()
            .all(|proposal| proposal.finding.message.contains("resize"))
    );
    let sizes: Vec<_> = by_kind("size-unavailable").collect();
    assert_eq!(sizes.len(), 3, "{found:#?}");
    for (proposal, requested) in sizes.into_iter().zip([36, 48, 60]) {
        assert_eq!(proposal.finding.sessions, [Session::Sway]);
        assert_eq!(proposal.finding.evidence[1].path.as_deref(), Some(arrow));
        assert!(proposal.finding.message.contains(&format!(
            "Requested size {requested}, closest nominal size 24"
        )));
    }
    assert!(found.iter().all(|proposal| proposal.repair == Repair::None));
    tree.file(alias, "Inherits=Adwaita,Absent\n");
    assert!(proposals(&tree, &CursorCoverage).iter().all(|proposal| {
        proposal.finding.evidence[0].note.as_deref() != Some("default-differs")
    }));
}

#[test]
fn look_012_uses_x11_resources_and_searches_the_session_path() {
    let tree = cursor_system(&[(
        "/org/gnome/desktop/interface/scaling-factor",
        Value::Uint32(2),
    )]);
    let defaults = "/home/user/.Xdefaults";
    let alias = "/home/user/.icons/default/index.theme";
    let custom_arrow = "/home/user/cursors/DMZ-White/cursors/default";
    tree.file("/usr/bin/regolith-session-x11", "wait_for_xsettings")
        .file(defaults, "Xcursor.theme: DMZ-White\nXcursor.size: 0\n")
        .file(alias, "Inherits=DMZ-White\n")
        .dir("/usr/share/icons/DMZ-White/cursors")
        .file("/etc/environment", "XCURSOR_PATH=~/cursors\n")
        .file(custom_arrow, cursor_toc(24));
    let found = proposals(&tree, &CursorCoverage);
    let [alias, missing, size] = found.as_slice() else {
        panic!("expected the alias, names and size reports: {found:#?}");
    };
    assert!(alias.finding.message.contains("points away from GNOME"));
    assert_eq!(
        missing.finding.evidence[1].path.as_deref(),
        Some(custom_arrow)
    );
    assert_eq!(missing.finding.evidence[1].line, None);
    assert!(size.finding.message.contains("Requested size 48"));
    assert!(
        found
            .iter()
            .all(|proposal| proposal.finding.sessions == [Session::I3])
    );

    tree.file(defaults, "Xcursor.theme: DMZ-White\nXcursor.size: 24\n");
    for name in [
        "hand2",
        "xterm",
        "watch",
        "left_ptr_watch",
        "cross",
        "question_arrow",
        "crossed_circle",
        "fleur",
        "sb_h_double_arrow",
        "sb_v_double_arrow",
    ] {
        tree.file(
            &format!("/home/user/cursors/DMZ-White/cursors/{name}"),
            "Xcur",
        );
    }
    let found = proposals(&tree, &CursorCoverage);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(
        found[0].finding.evidence[0].note.as_deref(),
        Some("default-differs")
    );

    // Without the mirror, sway uses the user's last seat theme.
    tree.file(
        CURSOR_SEAT,
        "seat * xcursor_theme Adwaita 24\nseat * xcursor_theme DMZ-White 24\n",
    )
    .file(custom_arrow, "Xcur");
    let found = proposals(&tree, &CursorCoverage);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(found[0].finding.sessions, [Session::I3]);
}

#[test]
fn look_010_reads_the_look_root_and_keeps_both_gnome_origins() {
    let tree = cursor_system(&[]);
    let root = "/usr/share/regolith-look/default/root";
    tree.file(root, "Xcursor.theme: Missing\nXcursor.size: 72\n")
        .file(
            REGOLITH_OVERRIDE,
            "[org.gnome.desktop.interface]\ncursor-theme='DMZ-White'\ncursor-size=36\n\
             [org.gnome.desktop.interface:Regolith-Wayland]\ncursor-theme='Breeze'\n",
        );
    let found = proposals(&tree, &CursorResources);
    let missing = found
        .iter()
        .find(|proposal| proposal.finding.evidence[0].note.as_deref() == Some("not-installed"))
        .unwrap();
    assert_eq!(missing.finding.sessions, [Session::I3, Session::Sway]);
    assert_eq!(missing.finding.evidence[1].path.as_deref(), Some(root));
    assert_eq!(
        missing.finding.evidence[2].layer.as_deref(),
        Some("schema override")
    );
    assert_eq!(
        missing.finding.evidence[3].layer.as_deref(),
        Some("Regolith-Wayland override")
    );
    assert_eq!(found.len(), 2, "{found:#?}");
}

#[test]
fn look_012_follows_kanshi_config_selection_and_ignores_duplicate_sizes() {
    let tree = cursor_system(&[]);
    cursor_mirror(&tree, "seat * xcursor_theme ");
    tree.file("/usr/share/icons/Adwaita/cursors/left_ptr", cursor_toc(24))
        .file(
            CURSOR_SEAT,
            "output DP-0 scale\noutput DP-1 scale 0\noutput DP-2 scale invalid\n",
        )
        .file(
            "/home/user/.config/kanshi/config",
            "profile docked {\n output DP-1 scale 2\n output DP-2 scale 2\n}\n",
        )
        .file(
            "/home/user/docked",
            "profile docked {\n output DP-1 scale 3\n}\n",
        );
    for (args, requested) in [("-c~/docked", 72), ("-- -c /unused", 48)] {
        tree.file(
            "/usr/lib/systemd/user/regolith-init-kanshi.service",
            format!("[Service]\nExecStart=/usr/bin/kanshi {args}\n"),
        );
        let found = proposals(&tree, &CursorCoverage);
        let sizes: Vec<_> = found
            .iter()
            .filter(|proposal| {
                proposal.finding.evidence[0].note.as_deref() == Some("size-unavailable")
            })
            .collect();
        let [size] = sizes.as_slice() else {
            panic!("expected one size finding for {args}: {found:#?}");
        };
        assert_eq!(size.finding.sessions, [Session::Sway]);
        assert!(
            size.finding
                .message
                .contains(&format!("Requested size {requested},"))
        );
    }
}

#[test]
fn look_012_skips_an_unknown_search_path_and_ignores_malformed_home_aliases() {
    let tree = cursor_system(&[]);
    cursor_mirror(&tree, "seat * xcursor_theme ");
    let arrow = "/usr/share/icons/Adwaita/cursors/left_ptr";
    let alias = "/home/user/.local/share/icons/default/index.theme";
    tree.file(arrow, cursor_toc(24))
        .file(alias, "Inherits=Gone\n");
    assert_eq!(proposals(&tree, &CursorCoverage).len(), 3);
    tree.file(
        "/home/user/.profile",
        "export XCURSOR_PATH=$(find-cursors)\n",
    );
    let found = proposals(&tree, &CursorCoverage);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(
        found[0].finding.evidence[0].note.as_deref(),
        Some("default-differs")
    );
    for index in [b"\xff".as_slice(), b"[Icon Theme]\n", b"Inherits=\n"] {
        tree.file(alias, index);
        assert!(proposals(&tree, &CursorCoverage).is_empty());
    }
}

#[test]
fn cursor_checks_keep_theme_findings_when_the_size_setting_is_unavailable() {
    let tree = cursor_system(&[]);
    cursor_mirror(&tree, "seat * xcursor_theme ");
    tree.file(CURSOR_SEAT, "seat * xcursor_theme Other 32\n")
        .file(
            "/home/user/.Xresources",
            "Xcursor.theme: Other\nXcursor.size: 32\n",
        )
        .file("/etc/environment", "XCURSOR_SIZE=32\n")
        .file("/usr/share/icons/Adwaita/cursors/left_ptr", cursor_toc(24));
    let schema = format!("{DIR}/org.gnome.gschema.xml");
    let size = "    <key name=\"cursor-size\" type=\"i\"><default>24</default></key>\n";
    for replacement in [
        "",
        "    <key name=\"cursor-size\" type=\"s\"><default>'24'</default></key>\n",
    ] {
        tree.file(&schema, SCHEMAS.replace(size, replacement));
        assert!(proposals(&tree, &SeatCursor).is_empty());
        assert!(proposals(&tree, &CursorEnvironment).is_empty());
        let resource = proposals(&tree, &CursorResources);
        assert_eq!(resource.len(), 1, "{resource:#?}");
        assert_eq!(
            resource[0].finding.evidence[0].note.as_deref(),
            Some("not-installed")
        );
        let assets = proposals(&tree, &CursorCoverage);
        assert_eq!(assets.len(), 2, "{assets:#?}");
        assert!(assets.iter().all(|proposal| {
            proposal.finding.evidence[0].note.as_deref() == Some("missing-names")
        }));
    }
}

#[test]
fn cursor_checks_leave_an_uninstalled_or_unsearchable_theme_alone() {
    let tree = cursor_system(&[(CURSOR_THEME_KEY, Value::String("Other".into()))]);
    tree.file("/usr/share/icons/Adwaita/cursors/left_ptr", cursor_toc(24));
    assert!(proposals(&tree, &CursorCoverage).is_empty());
    tree.dir("/usr/local/share/icons/Other/cursors");
    assert!(proposals(&tree, &CursorCoverage).is_empty());
    tree.file("/etc/environment", "XCURSOR_PATH=/missing\n");
    assert!(proposals(&tree, &CursorCoverage).is_empty());
    tree.file("/etc/environment", "");
    tree.file(
        &format!("{DIR}/org.gnome.gschema.xml"),
        SCHEMAS.replace(
            "    <key name=\"cursor-theme\" type=\"s\"><default>'Adwaita'</default></key>\n",
            "",
        ),
    );
    assert!(proposals(&tree, &CursorCoverage).is_empty());
}

#[test]
fn x11_cursor_checks_use_automatic_scale_without_a_scaling_key() {
    let tree = cursor_system(&[]);
    tree.file(
        &format!("{DIR}/org.gnome.gschema.xml"),
        SCHEMAS.replace(
            "    <key name=\"scaling-factor\" type=\"u\"><default>0</default></key>\n",
            "",
        ),
    )
    .file("/home/user/.Xresources", "Xcursor.size: 72\n")
    .file("/home/user/.config/regolith3/i3/env", "XCURSOR_SIZE=72\n");
    assert!(proposals(&tree, &CursorEnvironment).is_empty());
    let found = proposals(&tree, &CursorResources);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(found[0].finding.sessions, [Session::Sway]);
}

#[test]
fn cursor_checks_need_an_installed_session() {
    let tree = TempTree::new();
    tree.file("/etc/environment", "XCURSOR_THEME=Other\n")
        .file("/usr/share/icons/Adwaita/cursors/left_ptr", cursor_toc(24));
    assert!(proposals(&tree, &CursorEnvironment).is_empty());
    assert!(proposals(&tree, &CursorCoverage).is_empty());
}

#[test]
fn cursor_checks_ignore_a_non_string_theme_setting() {
    let tree = cursor_system(&[]);
    let schema = SCHEMAS.replace(
        "<key name=\"cursor-theme\" type=\"s\"><default>'Adwaita'</default></key>",
        "<key name=\"cursor-theme\" type=\"i\"><default>1</default></key>",
    );
    tree.file(&format!("{DIR}/org.gnome.gschema.xml"), schema)
        .file(
            "/home/user/.Xresources",
            "Xcursor.theme: Other\nXcursor.size: 48\n",
        )
        .file("/etc/environment", "XCURSOR_THEME=Other\n")
        .file("/usr/share/icons/Adwaita/cursors/left_ptr", cursor_toc(24));
    assert!(proposals(&tree, &SeatCursor).is_empty());
    assert!(proposals(&tree, &CursorCoverage).is_empty());
    assert!(proposals(&tree, &CursorEnvironment).is_empty());
    let found = proposals(&tree, &CursorResources);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(found[0].finding.sessions, [Session::Sway]);
    assert_eq!(
        found[0].finding.evidence[1].note.as_deref(),
        Some("Xcursor.size: 48")
    );
}

#[test]
fn ses_007_reports_a_lost_regolith_default_per_session() {
    let tree = system(
        true,
        &[("/org/gnome/gnome-flashback/desktop", Value::Bool(true))],
    );
    let found = proposals(&tree, &LostDefaults);
    assert_eq!(found.len(), 1, "{found:#?}");
    let f = &found[0].finding;
    assert_eq!(f.sessions, [Session::I3]);
    assert_eq!(f.evidence[0].path.as_deref(), Some(USER_DB));
    assert_eq!(f.evidence[0].line, None);
    assert_eq!(f.evidence[1].path.as_deref(), Some(REGOLITH_OVERRIDE));
    assert_eq!(f.evidence[1].line, Some(2));
    assert_eq!(
        command(&found[0].repair),
        (
            "gsettings reset org.gnome.gnome-flashback desktop",
            "gsettings set org.gnome.gnome-flashback desktop true"
        )
    );
    // The same value as Regolith's is not a loss; a key nobody reads in a
    // session is not either; and without a home there is no user layer.
    let same = system(
        true,
        &[("/org/gnome/gnome-flashback/desktop", Value::Bool(false))],
    );
    assert!(proposals(&same, &LostDefaults).is_empty());
    let layout = system(
        true,
        &[(
            "/org/gnome/desktop/wm/preferences/button-layout",
            Value::String("x".into()),
        )],
    );
    let found = proposals(&layout, &LostDefaults);
    assert_eq!(found.len(), 2);
    assert!(LostDefaults.run(&context(&tree, false)).unwrap().is_empty());
}

#[test]
fn kbd_001_reports_each_session_key_and_accelerator() {
    let tree = system(
        true,
        &[
            (
                "/org/gnome/settings-daemon/plugins/media-keys/screensaver",
                strs(&["<Super>L", "<Control>q"]),
            ),
            (
                "/org/gnome/desktop/input-sources/xkb-options",
                strs(&["caps:none", "grp:win_space_toggle"]),
            ),
            (
                "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings",
                strs(&[
                    "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/custom0/",
                ]),
            ),
            (
                "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/custom0/binding",
                Value::String("<Mod4>space".into()),
            ),
        ],
    );
    let found = proposals(&tree, &Shortcuts);
    let summary: Vec<(Vec<Session>, String)> = found
        .iter()
        .map(|p| (p.finding.sessions.clone(), p.finding.message.clone()))
        .collect();
    assert_eq!(found.len(), 6, "{summary:#?}");
    assert!(found.iter().all(|p| p.finding.sessions.len() == 1));
    let screensaver = found
        .iter()
        .find(|p| {
            p.finding
                .message
                .starts_with("org.gnome.settings-daemon.plugins.media-keys screensaver")
        })
        .unwrap();
    assert!(screensaver.finding.message.contains("<Super>l"));
    assert!(
        screensaver
            .finding
            .message
            .contains("has the same collision")
    );
    assert_eq!(
        command(&screensaver.repair),
        (
            "gsettings set org.gnome.settings-daemon.plugins.media-keys screensaver '['\\''<Control>q'\\'']'",
            "gsettings set org.gnome.settings-daemon.plugins.media-keys screensaver '['\\''<Super>L'\\'', '\\''<Control>q'\\'']'"
        )
    );
    let xkb = found
        .iter()
        .find(|p| p.finding.message.contains("xkb-options"))
        .unwrap();
    assert_eq!(
        command(&xkb.repair).0,
        "gsettings set org.gnome.desktop.input-sources xkb-options '['\\''caps:none'\\'']'"
    );
    let custom = found
        .iter()
        .find(|p| p.finding.message.contains("custom0"))
        .unwrap();
    assert_eq!(
        command(&custom.repair).0,
        "gsettings set org.gnome.settings-daemon.plugins.media-keys.custom-keybinding:/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/custom0/ binding ''\\'''\\'''"
    );
    // Without Regolith's sections for sway (Regolith 3.4), GNOME's own
    // default takes <Super>l there.
    let old = system(true, &[]);
    let text = OVERRIDE
        .split("[org.gnome.desktop.wm.keybindings:Regolith-Wayland]")
        .next()
        .unwrap();
    old.file(REGOLITH_OVERRIDE, text);
    let found = proposals(&old, &Shortcuts);
    assert!(!found.is_empty());
    assert!(
        found.iter().all(|p| p.finding.sessions == [Session::Sway]),
        "{found:#?}"
    );
    let (cmd, undo) = command(
        &found
            .iter()
            .find(|p| p.finding.message.contains("screensaver"))
            .unwrap()
            .repair,
    );
    assert_eq!(
        cmd,
        "gsettings set org.gnome.settings-daemon.plugins.media-keys screensaver '@as []'"
    );
    assert_eq!(
        undo,
        "gsettings reset org.gnome.settings-daemon.plugins.media-keys screensaver"
    );
}

#[test]
fn look_001_finds_missing_themes_and_offers_a_reset_when_it_helps() {
    let tree = system(
        true,
        &[
            (
                "/org/gnome/desktop/interface/gtk-theme",
                Value::String("Gone".into()),
            ),
            (
                "/org/gnome/desktop/interface/cursor-theme",
                Value::String("default".into()),
            ),
        ],
    );
    let found = proposals(&tree, &MissingTheme);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(found[0].finding.sessions, [Session::I3, Session::Sway]);
    assert_eq!(
        command(&found[0].repair),
        (
            "gsettings reset org.gnome.desktop.interface gtk-theme",
            "gsettings set org.gnome.desktop.interface gtk-theme ''\\''Gone'\\'''"
        )
    );
    tree.file("/usr/share/themes/Ayu-Mirage-Dark/gtk-3.0/gtk.css", "x");
    std::fs::remove_dir_all(tree.path("/usr/share/themes/Ayu-Mirage-Dark")).unwrap();
    let found = proposals(&tree, &MissingTheme);
    assert_eq!(found[0].repair, Repair::None);
    assert!(matches!(found[0].finding.fixes[0].class, FixClass::Guided));
}

#[test]
fn look_003_wants_prefer_dark_with_a_dark_user_theme() {
    let tree = system(
        true,
        &[(
            "/org/gnome/desktop/interface/color-scheme",
            Value::String("default".into()),
        )],
    );
    let found = proposals(&tree, &DarkMode);
    assert_eq!(found.len(), 1);
    assert_eq!(
        command(&found[0].repair),
        (
            "gsettings set org.gnome.desktop.interface color-scheme ''\\''prefer-dark'\\'''",
            "gsettings set org.gnome.desktop.interface color-scheme ''\\''default'\\'''"
        )
    );
    // Before the first login the theme comes from Regolith's override.
    let fresh = system(true, &[]);
    fresh.file(USER_DB, gvdb(&[], &[]));
    assert!(proposals(&fresh, &DarkMode).is_empty());
}

#[test]
fn locked_keys_have_no_command() {
    let tree = system(
        true,
        &[(
            "/org/gnome/desktop/interface/color-scheme",
            Value::String("default".into()),
        )],
    );
    tree.file("/etc/dconf/profile/user", "user-db:user\nsystem-db:site\n")
        .file(
            "/etc/dconf/db/site",
            gvdb(
                &[(
                    "/org/gnome/desktop/interface/color-scheme",
                    variant(&Value::String("default".into())),
                )],
                &["/org/gnome/desktop/interface/color-scheme"],
            ),
        );
    let found = proposals(&tree, &DarkMode);
    assert_eq!(found[0].repair, Repair::Refused(Reason::Locked));
}

#[test]
fn pwr_002_reports_ignored_power_settings() {
    let tree = system(
        false,
        &[
            ("/org/gnome/desktop/session/idle-delay", Value::Uint32(0)),
            (
                "/org/gnome/desktop/screensaver/lock-delay",
                Value::Int32(30),
            ),
        ],
    );
    let found = proposals(&tree, &IgnoredPower);
    let tuples: Vec<(Severity, Vec<Session>)> = found
        .iter()
        .map(|p| (p.finding.severity, p.finding.sessions.clone()))
        .collect();
    assert!(
        tuples.contains(&(Severity::Info, vec![Session::I3])),
        "{found:#?}"
    );
    assert!(
        tuples.contains(&(Severity::Warning, vec![Session::I3])),
        "{found:#?}"
    );
    assert_eq!(
        tuples
            .iter()
            .filter(|t| **t == (Severity::Info, vec![Session::Sway]))
            .count(),
        2,
        "{found:#?}"
    );
}

#[test]
fn disp_002_compares_with_the_recorded_scaling() {
    let tree = system(
        true,
        &[
            (
                "/org/gnome/desktop/interface/text-scaling-factor",
                Value::Double(1.5),
            ),
            (
                "/org/gnome/desktop/interface/scaling-factor",
                Value::Uint32(2),
            ),
        ],
    );
    tree.file(
        "/home/user/.local/state/regolith/xft-dpi-text-scaling-factor",
        "1.25\n",
    );
    let found = proposals(&tree, &Scaling);
    let tuples: Vec<(Severity, Vec<Session>)> = found
        .iter()
        .map(|p| (p.finding.severity, p.finding.sessions.clone()))
        .collect();
    assert_eq!(
        tuples,
        [
            (Severity::Warning, vec![Session::I3, Session::Sway]),
            (Severity::Info, vec![Session::Sway]),
        ]
    );
    assert_eq!(
        found[0].finding.evidence[1].path.as_deref(),
        Some("/home/user/.local/state/regolith/xft-dpi-text-scaling-factor")
    );
    tree.file(
        "/home/user/.local/state/regolith/xft-dpi-text-scaling-factor",
        "1.5",
    );
    assert_eq!(proposals(&tree, &Scaling).len(), 1);
}

#[test]
fn disp_002_mutter_fractional_scaling_is_read_by_no_regolith_session() {
    let tree = system(
        true,
        &[(
            "/org/gnome/mutter/experimental-features",
            strs(&["x11-randr-fractional-scaling", "autoclose-xwayland"]),
        )],
    );
    let found = proposals(&tree, &Scaling);
    let infos: Vec<(Severity, Vec<Session>, String)> = found
        .iter()
        .map(|p| {
            (
                p.finding.severity,
                p.finding.sessions.clone(),
                p.finding.message.clone(),
            )
        })
        .collect();
    assert_eq!(infos.len(), 2, "{infos:#?}");
    assert!(infos.iter().all(|i| i.0 == Severity::Info), "{infos:#?}");
    assert_eq!(infos[0].1, [Session::I3]);
    assert!(
        infos[0].2.contains("x11-randr-fractional-scaling"),
        "{infos:#?}"
    );
    assert!(infos[0].2.contains("Xft.dpi"), "{infos:#?}");
    assert_eq!(infos[1].1, [Session::Sway]);
    assert!(infos[1].2.contains("scale"), "{infos:#?}");
    // Other experimental features are none of Regolith's business.
    let tree = system(
        true,
        &[(
            "/org/gnome/mutter/experimental-features",
            strs(&["autoclose-xwayland"]),
        )],
    );
    assert!(proposals(&tree, &Scaling).is_empty());
    // Nor is a value that is not a list of features.
    let tree = system(
        true,
        &[(
            "/org/gnome/mutter/experimental-features",
            Value::String("x11-randr-fractional-scaling".into()),
        )],
    );
    assert!(proposals(&tree, &Scaling).is_empty());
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
        let class = format!("| Fix class | {} |", info.fix_class);
        assert!(doc.contains(&class), "{}: {class}", info.id);
        assert_eq!(
            check.has_commands(),
            info.fix_class == FixClass::Guided,
            "{}",
            info.id
        );
    }
}

#[test]
fn shell_words_are_quoted_only_when_needed() {
    assert_eq!(
        shell_word("org.gnome.desktop.interface"),
        "org.gnome.desktop.interface"
    );
    assert_eq!(shell_word("a b"), "'a b'");
    assert_eq!(shell_word("it's"), "'it'\\''s'");
    assert_eq!(shell_word(""), "''");
    assert_eq!(shell_word("@as []"), "'@as []'");
}

#[test]
fn findings_name_only_installed_sessions() {
    let tree = system(
        true,
        &[(
            "/org/gnome/desktop/interface/gtk-theme",
            Value::String("Gone".into()),
        )],
    );
    std::fs::remove_file(tree.path("/usr/share/wayland-sessions/regolith-wayland.desktop"))
        .unwrap();
    for check in checks() {
        for f in check.run(&context(&tree, true)).unwrap() {
            assert_eq!(f.sessions, [Session::I3], "{f:#?}");
        }
    }
}

/// The test schemas with `from` replaced by `to`.
fn schemas_with(tree: &TempTree, from: &str, to: &str) {
    assert!(SCHEMAS.contains(from), "{from}");
    tree.file(
        &format!("{DIR}/org.gnome.gschema.xml"),
        SCHEMAS.replace(from, to),
    );
}

const INPUT_SOURCES_SCHEMA: &str = r#"  <schema id="org.gnome.desktop.input-sources" path="/org/gnome/desktop/input-sources/">
    <key name="xkb-options" type="as"><default>[]</default></key>
  </schema>
"#;

const POWER_SCHEMA: &str = r#"  <schema id="org.gnome.settings-daemon.plugins.power" path="/org/gnome/settings-daemon/plugins/power/">
    <key name="sleep-inactive-ac-type" type="s"><default>'suspend'</default></key>
  </schema>
</schemalist>"#;

/// The dpkg status of `system` without `regolith-inputd`.
fn without_inputd(tree: &TempTree) {
    let status = std::fs::read_to_string(tree.path("/var/lib/dpkg/status")).unwrap();
    tree.file(
        "/var/lib/dpkg/status",
        status.replace(&stanza("regolith-inputd"), ""),
    );
}

#[test]
#[should_panic(expected = "no command")]
fn the_command_helper_takes_only_commands() {
    command(&Repair::None);
}

#[test]
fn setting_kinds_their_readers_and_the_texts() {
    use doctor_core::gsettings::SessionInfo;
    assert!(matches!(
        Setting::of(POWER, "sleep-inactive-ac-type"),
        Setting::Power
    ));
    assert!(matches!(Setting::of(SESSION, "idle-delay"), Setting::Power));
    assert!(matches!(
        Setting::of(INTERFACE, "scaling-factor"),
        Setting::ScalingFactor
    ));
    let session = |session, components: &[&str]| SessionInfo {
        session,
        desktop_file: "",
        installed: true,
        desktops: Vec::new(),
        session_file: "",
        components: components.iter().map(|c| (*c).to_owned()).collect(),
    };
    let packages = Packages::default();
    let xsettings = session(Session::I3, &["org.gnome.SettingsDaemon.XSettings"]);
    assert!(Setting::ScalingFactor.consumed(&xsettings, &packages));
    assert!(!Setting::ScalingFactor.consumed(&session(Session::I3, &[]), &packages));
    assert!(!Setting::ScalingFactor.consumed(&session(Session::Sway, &[]), &packages));
    assert!(!Setting::Flashback.consumed(&session(Session::Sway, &[]), &packages));
    let without_undo = Repair::Command(Command {
        command: "gsettings reset a b".into(),
        undo: None,
    });
    assert_eq!(
        fix_summary(&without_undo, "otherwise"),
        "Run `gsettings reset a b` in the session."
    );
    assert_eq!(session_name(Session::Gnome), "GNOME");
    // The installed set is read once.
    let tree = system(true, &[]);
    let cx = context(&tree, true);
    let mut world = World::load(&cx).unwrap();
    assert!(world.packages().unwrap().inputd);
    assert!(world.packages().unwrap().powerd);
}

#[test]
fn look_001_icon_and_cursor_themes_and_names_that_name_no_folder() {
    let tree = system(
        true,
        &[
            (
                "/org/gnome/desktop/interface/gtk-theme",
                Value::String("a/b".into()),
            ),
            (
                "/org/gnome/desktop/interface/icon-theme",
                Value::String("Gone".into()),
            ),
            (
                "/org/gnome/desktop/interface/cursor-theme",
                Value::String("Loop".into()),
            ),
        ],
    );
    // The cursor theme inherits a theme that inherits it back, after a
    // copy of it without an Inherits line, a blank name and a path.
    tree.file(
        "/home/user/.icons/Loop/index.theme",
        "[Icon Theme]\nName=Loop\n",
    )
    .file(
        "/usr/share/icons/Loop/index.theme",
        "[Icon Theme]\nInherits=Back, ,../x\n",
    )
    .file(
        "/usr/share/icons/Back/index.theme",
        "[Icon Theme]\nInherits=Loop\n",
    );
    let found = proposals(&tree, &MissingTheme);
    let messages: Vec<&str> = found.iter().map(|p| p.finding.message.as_str()).collect();
    assert_eq!(
        messages,
        [
            "the GTK theme 'a/b' (org.gnome.desktop.interface gtk-theme) is not installed",
            "the icon theme 'Gone' (org.gnome.desktop.interface icon-theme) is not installed",
            "the cursor theme 'Loop' (org.gnome.desktop.interface cursor-theme) is not installed",
        ]
    );
    // GTK's own themes need no folder.
    let tree = system(
        true,
        &[(
            "/org/gnome/desktop/interface/gtk-theme",
            Value::String("HighContrast".into()),
        )],
    );
    assert!(proposals(&tree, &MissingTheme).is_empty());
}

#[test]
fn look_001_a_locked_missing_theme_and_a_theme_key_that_is_no_string() {
    let tree = system(true, &[]);
    tree.file("/etc/dconf/profile/user", "user-db:user\nsystem-db:site\n")
        .file(
            "/etc/dconf/db/site",
            gvdb(
                &[(
                    "/org/gnome/desktop/interface/gtk-theme",
                    variant(&Value::String("Gone".into())),
                )],
                &["/org/gnome/desktop/interface/gtk-theme"],
            ),
        );
    let found = proposals(&tree, &MissingTheme);
    assert_eq!(found[0].repair, Repair::Refused(Reason::Locked));
    // A theme key of another type names no theme.
    let tree = system(true, &[]);
    schemas_with(
        &tree,
        r#"<key name="icon-theme" type="s"><default>'Adwaita'</default></key>"#,
        r#"<key name="icon-theme" type="i"><default>0</default></key>"#,
    );
    assert!(proposals(&tree, &MissingTheme).is_empty());
}

#[test]
fn kbd_001_without_xkb_options_regolith_keys_inputd_or_custom_bindings() {
    let user = [(
        "/org/gnome/settings-daemon/plugins/media-keys/screensaver",
        strs(&["<Super>L"]),
    )];
    // Without the input-sources schema there is no XKB option to judge.
    let tree = system(true, &user);
    schemas_with(&tree, INPUT_SOURCES_SCHEMA, "");
    let found = proposals(&tree, &Shortcuts);
    assert!(!found.is_empty());
    assert!(
        found
            .iter()
            .all(|p| !p.finding.message.contains("xkb-options"))
    );
    // An xkb-options key of another type is no shortcut.
    let tree = system(true, &user);
    schemas_with(
        &tree,
        r#"<key name="xkb-options" type="as"><default>[]</default></key>"#,
        r#"<key name="xkb-options" type="s"><default>''</default></key>"#,
    );
    let found = proposals(&tree, &Shortcuts);
    assert!(!found.is_empty());
    assert!(
        found
            .iter()
            .all(|p| !p.finding.message.contains("xkb-options"))
    );
    // Without Regolith's shortcuts nothing collides.
    let tree = system(true, &user);
    std::fs::remove_file(tree.path(REGOLITH_OVERRIDE)).unwrap();
    assert!(proposals(&tree, &Shortcuts).is_empty());
    // Without regolith-inputd sway reads no shortcut; with sway gone, the
    // i3 finding says so.
    let tree = system(true, &user);
    without_inputd(&tree);
    let found = proposals(&tree, &Shortcuts);
    assert!(!found.is_empty());
    assert!(found.iter().all(|p| p.finding.sessions == [Session::I3]));
    assert!(
        found
            .iter()
            .all(|p| p.finding.message.ends_with("the sway session does not")),
        "{found:#?}"
    );
    std::fs::remove_file(tree.path("/usr/share/wayland-sessions/regolith-wayland.desktop"))
        .unwrap();
    let found = proposals(&tree, &Shortcuts);
    assert!(
        found.iter().all(|p| p
            .finding
            .message
            .ends_with("the sway session is not installed")),
        "{found:#?}"
    );
    // A custom keybinding schema that is missing, or whose binding is no
    // string, gives no custom collision.
    let custom = [
        (
            "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings",
            strs(&["/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/custom0/"]),
        ),
        (
            "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/custom0/binding",
            Value::String("<Mod4>space".into()),
        ),
    ];
    let schema = r#"  <schema id="org.gnome.settings-daemon.plugins.media-keys.custom-keybinding">
    <key name="binding" type="s"><default>''</default></key>
  </schema>
"#;
    for replacement in [
        String::new(),
        schema.replace(r#"type="s"><default>''"#, r#"type="i"><default>0"#),
    ] {
        let tree = system(true, &custom);
        schemas_with(&tree, schema, &replacement);
        assert!(proposals(&tree, &Shortcuts).is_empty());
    }
}

#[test]
fn pwr_002_power_plugin_keys_readers_and_no_home() {
    let user = [(
        "/org/gnome/settings-daemon/plugins/power/sleep-inactive-ac-type",
        Value::String("nothing".into()),
    )];
    let tree = system(false, &user);
    schemas_with(&tree, "</schemalist>", POWER_SCHEMA);
    tree.file(
        "/usr/share/gnome-session/sessions/regolith-x11.session",
        "[GNOME Session]\nRequiredComponents=org.gnome.SettingsDaemon.Keyboard;gnome-flashback;regolith-x11;\n",
    );
    let found = proposals(&tree, &IgnoredPower);
    let messages: Vec<&str> = found.iter().map(|p| p.finding.message.as_str()).collect();
    assert!(
        messages.contains(&"the user's settings set org.gnome.settings-daemon.plugins.power sleep-inactive-ac-type, which nothing reads in the i3 session: gnome-settings-daemon's power plugin is not part of the session"),
        "{messages:#?}"
    );
    // Without a home there is no user setting to judge.
    assert!(
        IgnoredPower
            .fixes(&context(&tree, false))
            .unwrap()
            .is_empty()
    );
    // With powerd, the power plugin's keys and no idle or lock keys.
    let tree = system(true, &user);
    let schemas = SCHEMAS
        .replace(
            r#"  <schema id="org.gnome.desktop.session" path="/org/gnome/desktop/session/">
    <key name="idle-delay" type="u"><default>300</default></key>
  </schema>
"#,
            "",
        )
        .replace("</schemalist>", POWER_SCHEMA);
    tree.file(&format!("{DIR}/org.gnome.gschema.xml"), schemas);
    assert!(proposals(&tree, &IgnoredPower).is_empty());
}

#[test]
fn disp_002_an_invalid_user_value_is_ignored() {
    let tree = system(
        true,
        &[(
            "/org/gnome/desktop/interface/text-scaling-factor",
            Value::Double(5.0),
        )],
    );
    let found = proposals(&tree, &Scaling);
    assert!(
        found.iter().any(|p| p.finding.message.starts_with(
            "the user's value 5.0 for org.gnome.desktop.interface text-scaling-factor is ignored: it is not a valid value for the key ("
        )),
        "{found:#?}"
    );
}

#[test]
fn ses_007_passes_over_a_regolith_default_the_session_does_not_read() {
    let tree = system(
        true,
        &[("/org/gnome/gnome-flashback/desktop", Value::Bool(true))],
    );
    tree.file(
        REGOLITH_OVERRIDE,
        format!("{OVERRIDE}\n[org.gnome.gnome-flashback:Regolith-Wayland]\ndesktop=false\n"),
    );
    let found = proposals(&tree, &LostDefaults);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(found[0].finding.sessions, [Session::I3]);
}

const I3_ROOT: &str = "/etc/regolith/i3/config";
const SWAY_ROOT: &str = "/etc/regolith/sway/config";
const VOLUME_UP: &str = "/org/gnome/settings-daemon/plugins/media-keys/volume-up";
// Split the slash-home suffix to avoid a packaging-check false positive.
const HOME_KEY: &str = concat!("/org/gnome/settings-daemon/plugins/media-keys/", "ho", "me");
const CUSTOM_LIST: &str = "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings";
const CUSTOM0: &str = "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/custom0/";
const CUSTOM0_BINDING: &str =
    "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/custom0/binding";
const CUSTOM0_COMMAND: &str =
    "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/custom0/command";

/// `system` with more media keys, full custom keybindings,
/// gnome-flashback's `input-sources` (off), and the given window manager
/// configurations, each including the user's partials.
fn grabs_system(i3: &str, sway: &str, user: &[(&str, Value)]) -> TempTree {
    let tree = system(true, user);
    let schemas = SCHEMAS
        .replace(
            "    <key name=\"custom-keybindings\" type=\"as\"><default>[]</default></key>\n",
            "    <key name=\"custom-keybindings\" type=\"as\"><default>[]</default></key>\n\
             \x20   <key name=\"volume-up\" type=\"as\"><default>['']</default></key>\n\
             \x20   <key name=\"home\" type=\"as\"><default>['']</default></key>\n\
             \x20   <key name=\"www\" type=\"as\"><default>['XF86WWW']</default></key>\n\
             \x20   <key name=\"magnifier-zoom-in\" type=\"as\"><default>['']</default></key>\n",
        )
        .replace(
            "    <key name=\"binding\" type=\"s\"><default>''</default></key>\n",
            "    <key name=\"binding\" type=\"s\"><default>''</default></key>\n\
             \x20   <key name=\"command\" type=\"s\"><default>''</default></key>\n\
             \x20   <key name=\"name\" type=\"s\"><default>''</default></key>\n",
        )
        .replace(
            "    <key name=\"desktop\" type=\"b\"><default>true</default></key>\n",
            "    <key name=\"desktop\" type=\"b\"><default>true</default></key>\n\
             \x20   <key name=\"input-sources\" type=\"b\"><default>false</default></key>\n",
        );
    tree.file(&format!("{DIR}/org.gnome.gschema.xml"), schemas)
        .file(
            I3_ROOT,
            format!("{i3}include ~/.config/regolith3/i3/config.d/*\n"),
        )
        .file(
            SWAY_ROOT,
            format!("{sway}include ~/.config/regolith3/sway/config.d/*\n"),
        )
        .dir(&format!("{HOME}/.config/regolith3/i3/config.d"))
        .dir(&format!("{HOME}/.config/regolith3/sway/config.d"));
    tree
}

/// The given status version of `regolith-inputd`.
fn inputd_at(tree: &TempTree, version: &str) {
    let status = std::fs::read_to_string(tree.path("/var/lib/dpkg/status")).unwrap();
    tree.file(
        "/var/lib/dpkg/status",
        status.replace(
            &stanza("regolith-inputd"),
            &stanza("regolith-inputd").replace("1.0-1regolith-resolute", version),
        ),
    );
}

/// Each proposal as its sessions and message.
fn shown(found: &[doctor_core::fix::Proposal]) -> Vec<(Vec<Session>, String)> {
    found
        .iter()
        .map(|p| (p.finding.sessions.clone(), p.finding.message.clone()))
        .collect()
}

#[test]
fn kbd_001_a_user_shortcut_on_a_window_manager_binding() {
    let tree = grabs_system(
        "set $mod Mod4\nbindsym XF86AudioRaiseVolume exec vol up\nbindsym $mod+Return exec term\n",
        "set $mod Mod4\nbindsym --locked XF86AudioRaiseVolume exec vol up\nbindsym XF86HomePage exec files\n",
        &[
            (VOLUME_UP, strs(&["XF86AudioRaiseVolume", "<Super>F1"])),
            (HOME_KEY, strs(&["XF86Back"])),
        ],
    );
    let found = proposals(&tree, &Shortcuts);
    let summary = shown(&found);
    assert_eq!(found.len(), 2, "{summary:#?}");
    let i3 = &found[0];
    assert_eq!(i3.finding.sessions, [Session::I3]);
    assert_eq!(
        i3.finding.message,
        "org.gnome.settings-daemon.plugins.media-keys volume-up takes XF86AudioRaiseVolume in the i3 session, the combination of the binding XF86AudioRaiseVolume: in X11 only the first program to grab a combination receives it, and which one grabs it first can change from one login to the next"
    );
    assert_eq!(i3.finding.severity, Severity::Warning);
    assert_eq!(i3.finding.evidence[0].path.as_deref(), Some(USER_DB));
    assert_eq!(i3.finding.evidence[1].path.as_deref(), Some(I3_ROOT));
    assert_eq!(i3.finding.evidence[1].line, Some(2));
    assert_eq!(
        command(&i3.repair),
        (
            "gsettings set org.gnome.settings-daemon.plugins.media-keys volume-up '['\\''<Super>F1'\\'']'",
            "gsettings set org.gnome.settings-daemon.plugins.media-keys volume-up '['\\''XF86AudioRaiseVolume'\\'', '\\''<Super>F1'\\'']'"
        )
    );
    // The --locked line is the locked mirror of volume-up itself.
    let sway = &found[1];
    assert_eq!(sway.finding.sessions, [Session::Sway]);
    assert!(
        sway.finding.message.starts_with(
            "org.gnome.settings-daemon.plugins.media-keys volume-up takes XF86AudioRaiseVolume, which regolith-inputd mirrors into the sway session over the binding XF86AudioRaiseVolume: sway keeps the newer"
        ),
        "{summary:#?}"
    );
    assert!(sway.finding.message.contains("swaymsg reload"));
    assert!(sway.finding.fixes[0].summary.contains("swaymsg reload"));
    assert_eq!(sway.finding.evidence[1].path.as_deref(), Some(SWAY_ROOT));
    assert_eq!(sway.finding.evidence[1].line, Some(2));
}

#[test]
fn kbd_001_sway_needs_the_flags_of_the_mirrored_binding() {
    let sway = "bindsym XF86AudioRaiseVolume exec a\nbindsym --release XF86HomePage exec b\n\
                bindsym --no-warn Mod4+F2 exec c\nbindsym --inhibited Mod4+F3 exec d\n";
    let mut user = vec![
        (VOLUME_UP, strs(&["XF86AudioRaiseVolume"])),
        (HOME_KEY, strs(&["<Release>XF86HomePage"])),
        (
            "/org/gnome/settings-daemon/plugins/media-keys/magnifier-zoom-in",
            strs(&["<Super>F2"]),
        ),
        (CUSTOM_LIST, strs(&[CUSTOM0])),
        (CUSTOM0_BINDING, Value::String("<Mod4>F2".into())),
        (CUSTOM0_COMMAND, Value::String("x".into())),
    ];
    let found = proposals(&grabs_system("", sway, &user), &Shortcuts);
    let summary = shown(&found);
    // volume-up is mirrored --locked: the plain binding is another one.
    // home's <Release> matches --release. magnifier-zoom-in is not
    // mirrored. <Mod4> is no tag regolith-inputd knows.
    assert_eq!(found.len(), 1, "{summary:#?}");
    assert!(
        found[0].finding.message.starts_with(
            "org.gnome.settings-daemon.plugins.media-keys home takes <Release>XF86HomePage, which"
        ),
        "{summary:#?}"
    );
    assert_eq!(
        command(&found[0].repair).0,
        "gsettings set org.gnome.settings-daemon.plugins.media-keys home '@as []'"
    );
    // Tags it knows, in any case: --no-warn is no conflict flag.
    user[4] = (CUSTOM0_BINDING, Value::String("<super>F2".into()));
    let found = proposals(&grabs_system("", sway, &user), &Shortcuts);
    let summary = shown(&found);
    assert_eq!(found.len(), 2, "{summary:#?}");
    assert!(found[1].finding.message.contains("custom0"), "{summary:#?}");
    // --inhibited is one.
    user[4] = (CUSTOM0_BINDING, Value::String("<Super>F3".into()));
    let found = proposals(&grabs_system("", sway, &user), &Shortcuts);
    assert_eq!(found.len(), 1, "{:#?}", shown(&found));
    // Without a command regolith-inputd mirrors nothing.
    user[4] = (CUSTOM0_BINDING, Value::String("<Super>F2".into()));
    user[5] = (CUSTOM0_COMMAND, Value::String(String::new()));
    let found = proposals(&grabs_system("", sway, &user), &Shortcuts);
    assert_eq!(found.len(), 1, "{:#?}", shown(&found));
}

#[test]
fn kbd_001_regolith_inputd_mirrors_from_0_6_0() {
    let sway = "bindsym XF86HomePage exec files\n";
    let user = [(HOME_KEY, strs(&["XF86HomePage"]))];
    for (version, expected) in [
        ("0.5.0-1regolith-resolute", 0),
        ("0.6.0~rc1", 0),
        ("0.6.0-1regolith-resolute", 1),
        ("0.6.1-1regolith-resolute", 1),
    ] {
        let tree = grabs_system("", sway, &user);
        inputd_at(&tree, version);
        let found = proposals(&tree, &Shortcuts);
        assert_eq!(found.len(), expected, "{version}: {:#?}", shown(&found));
    }
    let tree = grabs_system("", sway, &user);
    without_inputd(&tree);
    assert!(proposals(&tree, &Shortcuts).is_empty());
}

#[test]
fn kbd_001_shipped_values_and_shipped_bindings_are_left_alone() {
    // www defaults to XF86WWW in the schema: a shipped binding on it is
    // nobody's choice.
    let i3 = "set_from_resource $www_key wm.key.www XF86WWW\nbindsym $www_key exec web\n";
    let tree = grabs_system(i3, "", &[]);
    assert!(proposals(&tree, &Shortcuts).is_empty());
    // A user resource behind the key makes the binding the user's; the
    // resource line follows the binding in the evidence.
    let resource = format!("{HOME}/.config/regolith3/Xresources");
    tree.file(&resource, "! keys\nwm.key.www: XF86WWW\n");
    let found = proposals(&tree, &Shortcuts);
    assert_eq!(found.len(), 1, "{:#?}", shown(&found));
    let evidence = &found[0].finding.evidence;
    assert!(evidence[0].path.as_deref().unwrap().starts_with(DIR));
    assert_eq!(evidence[1].path.as_deref(), Some(I3_ROOT));
    assert_eq!(evidence[1].line, Some(2));
    assert_eq!(evidence[2].path.as_deref(), Some(resource.as_str()));
    assert_eq!(evidence[2].line, Some(2));
    assert_eq!(evidence[2].note.as_deref(), Some("wm.key.www: XF86WWW"));
    // A binding in a user partial is the user's too.
    let tree = grabs_system("", "", &[]);
    tree.file(
        &format!("{HOME}/.config/regolith3/i3/config.d/50-web"),
        "bindsym XF86WWW exec web\n",
    );
    let found = proposals(&tree, &Shortcuts);
    assert_eq!(found.len(), 1, "{:#?}", shown(&found));
    assert_eq!(found[0].finding.sessions, [Session::I3]);
}

const SHIPPED_MOD: &str = "/etc/regolith/sway/kig-mod";
const SHIPPED_BINDING: &str = "/etc/regolith/sway/kig-binding";

fn sway_redefinition(first: &str, last: &str) -> TempTree {
    let root = format!("include {first}\ninclude {SHIPPED_BINDING}\ninclude {last}\n");
    let tree = grabs_system("", &root, &[]);
    let schemas_path = format!("{DIR}/org.gnome.gschema.xml");
    let schemas = std::fs::read_to_string(tree.path(&schemas_path)).unwrap();
    tree.file(
        &schemas_path,
        schemas.replace(
            "    <key name=\"custom-keybindings\"",
            "    <key name=\"terminal\" type=\"as\"><default>['&lt;Super&gt;F10']</default></key>\n    <key name=\"custom-keybindings\"",
        ),
    )
    .file(first, "set $kig_mod Mod4\n")
    .file(SHIPPED_BINDING, "set $alias $kig_mod\nbindsym $alias+F10 nop\n")
    .file(last, "set $kig_mod Mod4\n");
    tree
}

#[test]
fn kbd_001_sway_ignores_a_user_redefinition_after_the_binding() {
    let tree = sway_redefinition(SHIPPED_MOD, &format!("{HOME}/kig-mod"));
    let found = proposals(&tree, &Shortcuts);
    assert!(found.is_empty(), "{:#?}", shown(&found));
}

#[test]
fn kbd_001_sway_keeps_the_user_definition_that_reached_the_binding() {
    let tree = sway_redefinition(&format!("{HOME}/kig-mod"), SHIPPED_MOD);
    let found = proposals(&tree, &Shortcuts);
    assert_eq!(found.len(), 1, "{:#?}", shown(&found));
    let finding = &found[0].finding;
    assert_eq!(finding.sessions, [Session::Sway]);
    assert_eq!(finding.fixes[0].class, FixClass::Guided);
    assert_eq!(finding.evidence.len(), 2);
    assert!(
        finding.evidence[0]
            .path
            .as_deref()
            .unwrap()
            .starts_with(DIR)
    );
    assert_eq!(finding.evidence[1].path.as_deref(), Some(SHIPPED_BINDING));
    assert_eq!(finding.evidence[1].line, Some(2));
    assert_eq!(
        command(&found[0].repair).0,
        "gsettings set org.gnome.settings-daemon.plugins.media-keys terminal '@as []'"
    );
}

#[test]
fn kbd_001_distinct_custom_paths_can_share_an_accelerator() {
    const CUSTOM1: &str =
        "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/custom1/";
    let binding1 = format!("{CUSTOM1}binding");
    let command1 = format!("{CUSTOM1}command");
    let user = [
        (CUSTOM_LIST, strs(&[CUSTOM1, CUSTOM0, CUSTOM1])),
        (CUSTOM0_BINDING, Value::String("<Super>F10".into())),
        (CUSTOM0_COMMAND, Value::String("true".into())),
        (binding1.as_str(), Value::String("<Super>F10".into())),
        (command1.as_str(), Value::String("true".into())),
    ];
    let sway = "bindsym Mod4+F10 nop\n";
    let found = proposals(&grabs_system("", sway, &user), &Shortcuts);
    assert_eq!(found.len(), 2, "{:#?}", shown(&found));
    for (proposal, path) in found.iter().zip([CUSTOM1, CUSTOM0]) {
        assert_eq!(proposal.finding.sessions, [Session::Sway]);
        assert!(proposal.finding.message.contains(path));
        assert!(command(&proposal.repair).0.contains(path));
    }
}

#[test]
fn kbd_001_custom_keybindings_and_the_flashback_switch_keys_in_i3() {
    let i3 = "bindsym Mod4+F7 exec a\nbindsym Control+Mod1+t exec b\n";
    let user = vec![
        (CUSTOM_LIST, strs(&[CUSTOM0])),
        (CUSTOM0_BINDING, Value::String("<Primary><Alt>T".into())),
        (
            "/org/gnome/desktop/wm/keybindings/switch-input-source",
            strs(&["<Super>F7"]),
        ),
    ];
    let found = proposals(&grabs_system(i3, "", &user), &Shortcuts);
    let summary = shown(&found);
    // gnome-flashback leaves the layouts alone; i3 needs no command.
    assert_eq!(found.len(), 1, "{summary:#?}");
    assert!(found[0].finding.message.contains("custom0"), "{summary:#?}");
    assert_eq!(
        command(&found[0].repair).0,
        "gsettings set org.gnome.settings-daemon.plugins.media-keys.custom-keybinding:/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/custom0/ binding ''\\'''\\'''"
    );
    let mut with_flashback = user.clone();
    with_flashback.push((
        "/org/gnome/gnome-flashback/input-sources",
        Value::Bool(true),
    ));
    let tree = grabs_system(i3, "", &with_flashback);
    let found = proposals(&tree, &Shortcuts);
    let summary = shown(&found);
    assert_eq!(found.len(), 2, "{summary:#?}");
    assert!(
        found
            .iter()
            .any(|p| p.finding.message.starts_with(
                "org.gnome.desktop.wm.keybindings switch-input-source takes <Super>F7"
            )),
        "{summary:#?}"
    );
    // Without the media-keys plugin in the session, only gnome-flashback.
    tree.file(
        "/usr/share/gnome-session/sessions/regolith-x11.session",
        "[GNOME Session]\nRequiredComponents=gnome-flashback;regolith-x11;\n",
    );
    let found = proposals(&tree, &Shortcuts);
    assert_eq!(found.len(), 1, "{:#?}", shown(&found));
}

#[test]
fn kbd_001_layout_switch_options_and_their_sources() {
    let i3 = "bindsym Mod1+space exec a\n";
    let sway = "bindsym Mod1+space exec a\ninput * xkb_options caps:none\n\
                input type:keyboard xkb_options grp:alt_space_toggle\n";
    // No GNOME options: sway takes its own line, i3 localed's.
    let tree = grabs_system(i3, sway, &[]);
    tree.file(
        "/etc/default/keyboard",
        "XKBLAYOUT=\"us\"\nXKBOPTIONS=\"grp:alt_space_toggle\"\n",
    );
    let found = proposals(&tree, &Shortcuts);
    let summary = shown(&found);
    assert_eq!(found.len(), 2, "{summary:#?}");
    for p in &found {
        assert_eq!(
            p.finding.fixes[0].class,
            FixClass::ReportOnly,
            "{summary:#?}"
        );
        assert!(matches!(p.repair, Repair::None));
        assert!(
            p.finding
                .message
                .starts_with("The XKB option grp:alt_space_toggle ("),
            "{summary:#?}"
        );
    }
    let by = |session: Session| {
        found
            .iter()
            .find(|p| p.finding.sessions == [session])
            .unwrap()
    };
    let i3_evidence = &by(Session::I3).finding.evidence[0];
    assert_eq!(i3_evidence.path.as_deref(), Some("/etc/default/keyboard"));
    assert_eq!(i3_evidence.line, Some(2));
    let sway_evidence = &by(Session::Sway).finding.evidence[0];
    assert_eq!(sway_evidence.path.as_deref(), Some(SWAY_ROOT));
    assert_eq!(sway_evidence.line, Some(3));
    // GNOME options a user set win in sway, where regolith-inputd applies
    // them, and are guided; i3 keeps localed's while no GNOME list is in
    // force.
    let tree = grabs_system(
        i3,
        sway,
        &[(
            "/org/gnome/desktop/input-sources/xkb-options",
            strs(&["grp:alt_space_toggle"]),
        )],
    );
    let found = proposals(&tree, &Shortcuts);
    let summary = shown(&found);
    assert_eq!(found.len(), 1, "{summary:#?}");
    assert_eq!(found[0].finding.sessions, [Session::Sway]);
    assert_eq!(found[0].finding.fixes[0].class, FixClass::Guided);
    assert_eq!(
        command(&found[0].repair).0,
        "gsettings set org.gnome.desktop.input-sources xkb-options '@as []'"
    );
}

#[test]
fn kbd_001_reports_sways_environment_layout_grab_at_the_assignment() {
    let binding = "bindsym Control+space exec menu\n";
    let tree = grabs_system(binding, binding, &[]);
    assert!(proposals(&tree, &Shortcuts).is_empty());

    let env = format!("{HOME}/.config/regolith3/sway/env");
    let assignment = "XKB_DEFAULT_OPTIONS=caps:escape,grp:ctrl_space_toggle,grp:alt_space_toggle";
    tree.file(
        &env,
        format!("# Layout options for this session\n\n{assignment}\n"),
    );
    let found = proposals(&tree, &Shortcuts);
    assert_eq!(found.len(), 1, "{:#?}", shown(&found));
    let finding = &found[0].finding;
    assert_eq!(finding.sessions, [Session::Sway]);
    assert_eq!(finding.severity, Severity::Warning);
    assert_eq!(finding.fixes[0].class, FixClass::ReportOnly);
    assert!(matches!(found[0].repair, Repair::None));
    assert!(finding.message.contains("grp:ctrl_space_toggle"));
    let [source, binding] = finding.evidence.as_slice() else {
        panic!(
            "expected the option and binding evidence: {:?}",
            finding.evidence
        );
    };
    assert_eq!(
        (source.path.as_deref(), source.line, source.note.as_deref()),
        (Some(env.as_str()), Some(3), Some(assignment))
    );
    assert_eq!(
        (binding.path.as_deref(), binding.line),
        (Some(SWAY_ROOT), Some(1))
    );
}

#[test]
fn kbd_001_lists_three_keysym_spellings_in_config_order() {
    let i3 = "bindsym Mod1+Page_Up exec browser\n\
              bindsym Mod1+0xff55 exec terminal\n\
              bindsym Mod1+Prior exec files\n";
    let user = [(VOLUME_UP, strs(&["<Alt>Prior"]))];
    let found = proposals(&grabs_system(i3, "", &user), &Shortcuts);
    assert_eq!(found.len(), 1, "{:#?}", shown(&found));
    let finding = &found[0].finding;
    assert_eq!(finding.sessions, [Session::I3]);
    assert!(
        finding
            .message
            .contains("the bindings Mod1+Page_Up, Mod1+0xff55 and Mod1+Prior:"),
        "{}",
        finding.message
    );
    assert_eq!(finding.evidence.len(), 4);
    for (evidence, line) in finding.evidence[1..].iter().zip(1..=3) {
        assert_eq!(
            (evidence.path.as_deref(), evidence.line),
            (Some(I3_ROOT), Some(line))
        );
    }
}
