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
