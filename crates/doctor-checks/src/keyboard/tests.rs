//! The keyboard checks against a small Regolith 3.5-like tree.

use doctor_core::fix::Repair;
use doctor_core::gvariant::{Type, Value};
use doctor_core::testutil::{TempTree, gvdb, variant};
use doctor_core::{Check, Context, Finding, RootFs, Session, Severity};

use super::*;
use crate::settings::shell_word;

const HOME: &str = "/home/user";
const DIR: &str = "/usr/share/glib-2.0/schemas";

const SCHEMAS: &str = r#"<schemalist>
  <schema id="org.gnome.desktop.input-sources" path="/org/gnome/desktop/input-sources/">
    <key name="sources" type="a(ss)"><default>[]</default></key>
    <key name="xkb-options" type="as"><default>[]</default></key>
  </schema>
  <schema id="org.gnome.gnome-flashback" path="/org/gnome/gnome-flashback/">
    <key name="input-sources" type="b"><default>true</default></key>
  </schema>
</schemalist>
"#;

const RULES: &str = "! model = keycodes\n * = evdev\n\
    ! model layout = symbols\n * * = pc+%l%(v)\n\
    ! model layout[1] = symbols\n * * = pc+%l[1]%(v[1])\n\
    ! model layout[2] = symbols\n * * = +%l[2]%(v[2]):2\n\
    ! model = symbols\n * = +inet(evdev)\n\
    ! model = types\n * = complete\n\
    ! model layout = compat\n * * = complete\n\
    ! model layout[1] = compat\n * * = complete\n";

const KEYCODES: &str = "default xkb_keycodes \"evdev\" { <ESC> = 9; <AE01> = 10; <AE06> = 15; <AE11> = 20; <AD01> = 24; \
    <AC10> = 47; <AB10> = 61; <I232> = 232; <I233> = 233; };";

const I3_CONFIG: &str = "set $mod Mod4\nset $ws1 1\nset_from_resource $ws1_key wm.workspace.01.key 1\n\
    bindsym $mod+$ws1_key workspace $ws1\nbindsym $mod+Shift+$ws1_key move to workspace $ws1\n\
    bindsym $mod+q kill\nbindsym $mod+minus split v\n\
    set_from_resource $wm.program.lock_i3 wm.program.lock_i3 i3lock\nbindsym $mod+Escape exec $wm.program.lock_i3\n\
    include /usr/share/regolith/common/config.d/*\ninclude /usr/share/regolith/i3/config.d/*\n\
    include ~/.config/regolith3/common-wm/config.d/*\ninclude ~/.config/regolith3/i3/config.d/*\n";

const SWAY_CONFIG: &str = "set $mod Mod4\nset $ws1 1\nset_from_resource $ws1_key wm.workspace.01.key 1\n\
    bindsym $mod+$ws1_key workspace $ws1\nbindsym $mod+Shift+$ws1_key move to workspace $ws1\n\
    bindsym $mod+q kill\nbindsym $mod+minus split v\n\
    bindsym --locked XF86MonBrightnessUp exec lightctl +\nbindsym --locked XF86MonBrightnessDown exec lightctl -\n\
    set_from_resource $wm.program.lock_sway wm.program.lock_sway gtklock\nbindsym $mod+Escape exec $wm.program.lock_sway\n\
    include /usr/share/regolith/common/config.d/*\ninclude /usr/share/regolith/sway/config.d/*\n\
    include ~/.config/regolith3/common-wm/config.d/*\ninclude ~/.config/regolith3/sway/config.d/*\n";

fn stanza(name: &str) -> String {
    format!("Package: {name}\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.0\n\n")
}

/// Both sessions with `us` everywhere, the given user values and
/// `regolith-inputd`.
fn system(user: &[(&str, Value)]) -> TempTree {
    let tree = TempTree::new();
    let status: String = ["dpkg", "regolith-inputd", "sway", "i3"]
        .map(stanza)
        .concat();
    tree.file(&format!("{DIR}/gschemas.compiled"), "")
        .file(&format!("{DIR}/org.gnome.gschema.xml"), SCHEMAS)
        .file("/var/lib/dpkg/status", status)
        .file(
            "/usr/share/xsessions/regolith-x11.desktop",
            "[Desktop Entry]\nDesktopNames=Regolith;GNOME-Flashback;GNOME\n",
        )
        .file(
            "/usr/share/wayland-sessions/regolith-wayland.desktop",
            "[Desktop Entry]\nDesktopNames=Regolith-Wayland;GNOME;sway\n",
        )
        .file("/usr/share/X11/xkb/rules/evdev", RULES)
        .file("/usr/share/X11/xkb/keycodes/evdev", KEYCODES)
        .file("/usr/share/X11/xkb/symbols/pc", "default partial xkb_symbols \"pc105\" { key <ESC> {[ Escape ]}; };")
        .file(
            "/usr/share/X11/xkb/symbols/inet",
            "xkb_symbols \"evdev\" { key <I232> {[ XF86MonBrightnessDown ]}; key <I233> {[ XF86MonBrightnessUp ]}; };",
        )
        .file(
            "/usr/share/X11/xkb/symbols/us",
            "default xkb_symbols \"basic\" { key <AE01> {[ 1, exclam ]}; key <AE06> {[ 6, asciicircum ]}; \
             key <AD01> {[ q, Q ]}; key <AC10> {[ semicolon, colon ]}; key <AB10> {[ slash, question ]}; \
             key <AE11> {[ minus, underscore ]}; };",
        )
        .file(
            "/usr/share/X11/xkb/symbols/fr",
            "default xkb_symbols \"basic\" { key <AE01> {[ ampersand, 1 ]}; key <AE06> {[ minus, 6 ]}; \
             key <AD01> {[ a, A ]}; key <AC10> {[ m, M ]}; key <AB10> {[ exclam, section ]}; };",
        )
        .file("/etc/regolith/i3/config", I3_CONFIG)
        .file("/etc/regolith/sway/config", SWAY_CONFIG)
        .file("/usr/bin/i3lock", "")
        .file("/usr/bin/gtklock", "")
        .file("/usr/bin/lightctl", "");
    for program in ["/usr/bin/i3lock", "/usr/bin/gtklock", "/usr/bin/lightctl"] {
        let executable = std::os::unix::fs::PermissionsExt::from_mode(0o755);
        std::fs::set_permissions(tree.path(program), executable).unwrap();
    }
    tree.dir(&format!("{HOME}/.config"));
    if !user.is_empty() {
        let bytes: Vec<(&str, Vec<u8>)> = user.iter().map(|(p, v)| (*p, variant(v))).collect();
        tree.file(&format!("{HOME}/.config/dconf/user"), gvdb(&bytes, &[]));
    }
    tree
}

fn sources(list: &[(&str, &str)]) -> Value {
    Value::Array(
        Type::parse("a(ss)").unwrap(),
        list.iter()
            .map(|(k, v)| {
                Value::Tuple(vec![Value::String((*k).into()), Value::String((*v).into())])
            })
            .collect(),
    )
}

const SOURCES: &str = "/org/gnome/desktop/input-sources/sources";

fn context(tree: &TempTree) -> Context {
    let mut cx = Context::new(RootFs::new(tree.root()).unwrap());
    cx.home = Some(HOME.into());
    cx
}

fn run(tree: &TempTree, check: &dyn Check) -> Vec<Finding> {
    check.run(&context(tree)).unwrap()
}

fn messages(found: &[Finding]) -> Vec<String> {
    found
        .iter()
        .map(|f| format!("{:?} {}", f.severity, f.message))
        .collect()
}

#[test]
fn a_us_system_reports_nothing() {
    let tree = system(&[]);
    for check in checks() {
        assert_eq!(messages(&run(&tree, check.as_ref())), Vec::<String>::new());
    }
    let layouts = session_layouts(&context(&tree), &[Session::I3, Session::Sway]).unwrap();
    assert_eq!(layouts[0].origin.kind, OriginKind::Default);
    assert_eq!(layouts[1].origin.kind, OriginKind::Default);
    assert_eq!(layouts[0].first(), ("us".into(), String::new()));
}

#[test]
fn layouts_follow_each_session_order() {
    let tree = system(&[]);
    tree.file(
        "/etc/default/keyboard",
        "XKBMODEL=\"pc105\"\nXKBLAYOUT=\"de\"\nXKBVARIANT=\"nodeadkeys\"\n",
    );
    tree.file(
        &format!("{HOME}/.config/environment.d/10-kb.conf"),
        "XKB_DEFAULT_LAYOUT=fr\n",
    );
    let cx = context(&tree);
    let layouts = session_layouts(&cx, &[Session::I3, Session::Sway]).unwrap();
    assert_eq!(layouts[0].origin.kind, OriginKind::Localed);
    assert_eq!(layouts[0].origin.line, Some(2));
    assert_eq!(
        (
            layouts[0].rmlvo.layout.as_str(),
            layouts[0].rmlvo.variant.as_str()
        ),
        ("de", "nodeadkeys")
    );
    assert_eq!(layouts[1].origin.kind, OriginKind::Environment);
    assert_eq!(layouts[1].rmlvo.layout, "fr");

    tree.file(
        "/usr/share/regolith/sway/config.d/40_input",
        "input * xkb_layout ch\ninput type:keyboard xkb_options caps:escape\n",
    );
    let layouts = session_layouts(&cx, &[Session::Sway]).unwrap();
    assert_eq!(layouts[0].origin.kind, OriginKind::SwayAll);
    assert_eq!(layouts[0].rmlvo.options, "caps:escape");
    tree.file(
        &format!("{HOME}/.config/regolith3/sway/config.d/30_kb"),
        "input type:keyboard {\n  xkb_layout cz\n}\n",
    );
    let layouts = session_layouts(&cx, &[Session::Sway]).unwrap();
    assert_eq!(layouts[0].origin.kind, OriginKind::SwayType);
    assert_eq!(layouts[0].origin.line, Some(2));
    assert_eq!(layouts[0].rmlvo.layout, "cz");
}

#[test]
fn the_gnome_list_maps_sources() {
    let tree = system(&[(
        SOURCES,
        sources(&[
            ("xkb", "fr"),
            ("xkb", "us+intl"),
            ("ibus", "mozc-jp"),
            ("ibus", "anthy"),
            ("other", "x"),
        ]),
    )]);
    tree.file(
        "/usr/share/ibus/component/mozc.xml",
        "<component><name>m</name><!-- <engines><engine><name>mozc-jp</name><layout>xx</layout></engine></engines> -->\
         <engines><engine><name>mozc-jp</name><layout>jp</layout></engine></engines></component>",
    );
    let layouts = session_layouts(&context(&tree), &[Session::I3, Session::Sway]).unwrap();
    for layout in &layouts {
        assert_eq!(layout.origin.kind, OriginKind::Gnome);
        assert_eq!(layout.rmlvo.layout, "fr,us,jp,us");
        assert_eq!(layout.rmlvo.variant, ",intl,,");
    }
    let tree = system(&[(SOURCES, sources(&[("other", "x")]))]);
    let layouts = session_layouts(&context(&tree), &[Session::I3]).unwrap();
    assert_eq!(layouts[0].rmlvo.layout, "us");
    assert_eq!(layouts[0].origin.kind, OriginKind::Gnome);
}

#[test]
fn french_bindings_are_unreachable_or_collide() {
    let tree = system(&[(SOURCES, sources(&[("xkb", "fr")]))]);
    let found = run(&tree, &UnreachableBindings);
    let texts = messages(&found);
    // sway: Mod4+Shift+1 is unreachable (1 is on level 2); Mod4+q has no
    // q; Mod4+minus and Mod4+1 meet on nothing. i3: q only.
    assert!(
        texts
            .iter()
            .any(|t| t.contains("Mod4+Shift+1") && t.contains("wm.workspace.01.key")),
        "{texts:#?}"
    );
    assert_eq!(
        found
            .iter()
            .filter(|f| f.message.contains("Mod4+q"))
            .count(),
        2,
        "{texts:#?}"
    );
    assert!(
        found
            .iter()
            .filter(|f| f.message.contains("Mod4+Shift+1"))
            .all(|f| f.sessions == [Session::Sway])
    );
    assert!(found.iter().all(|f| f.severity == Severity::Warning));
}

#[test]
fn collisions_name_both_bindings_in_reading_order() {
    let tree = system(&[(SOURCES, sources(&[("xkb", "fr")]))]);
    tree.file(
        &format!("{HOME}/.config/regolith3/i3/config.d/50_more"),
        "bindsym Mod4+6 layout tabbed\n",
    );
    let found = run(&tree, &UnreachableBindings);
    let collision: Vec<&Finding> = found
        .iter()
        .filter(|f| f.sessions == [Session::I3] && f.message.contains("same key press"))
        .collect();
    assert_eq!(collision.len(), 1, "{:#?}", messages(&found));
    assert!(collision[0].message.contains("Mod4+minus and Mod4+6"));
    assert_eq!(
        collision[0].evidence[0].path.as_deref(),
        Some("/etc/regolith/i3/config")
    );
}

#[test]
fn sway_runs_the_raw_match_of_a_shared_press() {
    // Escape on both levels, as pc has BackSpace: Mod4+Shift+Escape matches
    // the press raw, Mod4+Escape translated, so sway runs the first and
    // Mod4+Escape keeps its own press.
    let tree = system(&[]);
    tree.file(
        "/usr/share/X11/xkb/symbols/pc",
        "default partial xkb_symbols \"pc105\" { key <ESC> {[ Escape, Escape ]}; };",
    )
    .file(
        &format!("{HOME}/.config/regolith3/sway/config.d/50_more"),
        "bindsym Mod4+Shift+Escape exec gtklock\n",
    );
    let found = run(&tree, &UnreachableBindings);
    assert_eq!(messages(&found), Vec::<String>::new());
}

#[test]
fn a_key_above_255_is_pressed_in_sway_only() {
    // xkeyboard-config names KEY_SHUFFLE <I418>; X11 stops at 255.
    let tree = system(&[]);
    tree.file(
        "/usr/share/X11/xkb/keycodes/evdev",
        KEYCODES.replace("};", "<I418> = 418; };"),
    )
    .file(
        "/usr/share/X11/xkb/symbols/inet",
        "xkb_symbols \"evdev\" { key <I232> {[ XF86MonBrightnessDown ]}; \
         key <I233> {[ XF86MonBrightnessUp ]}; key <I418> {[ XF86AudioRandomPlay ]}; };",
    )
    .file(
        &format!("{HOME}/.config/regolith3/common-wm/config.d/50_media"),
        "bindsym XF86AudioRandomPlay exec lightctl shuffle\n",
    );
    let found = run(&tree, &UnreachableBindings);
    assert_eq!(found.len(), 1, "{:#?}", messages(&found));
    assert_eq!(found[0].sessions, [Session::I3]);
    assert!(
        found[0]
            .message
            .contains("XF86AudioRandomPlay cannot be pressed in the i3 session"),
        "{}",
        found[0].message
    );
}

#[test]
fn a_binding_whose_press_sway_matches_raw_for_another_is_reported() {
    let tree = system(&[(SOURCES, sources(&[("xkb", "fr")]))]);
    tree.file(
        &format!("{HOME}/.config/regolith3/sway/config.d/50_more"),
        "bindsym Mod4+Shift+ampersand layout tabbed\n",
    );
    let found = run(&tree, &UnreachableBindings);
    let sway: Vec<&Finding> = found
        .iter()
        .filter(|f| f.sessions == [Session::Sway] && f.message.contains("ampersand"))
        .collect();
    assert_eq!(sway.len(), 1, "{:#?}", messages(&found));
    assert_eq!(
        sway[0].message,
        "The binding Mod4+1 cannot be pressed in the sway session: its key press, keycode 10 \
         with Mod4+Shift in fr, runs Mod4+Shift+ampersand, which sway matches first; set \
         wm.workspace.01.key in ~/.config/regolith3/Xresources to a key the layout types"
    );
    assert_eq!(sway[0].severity, Severity::Warning);
    assert_eq!(sway[0].evidence.len(), 2);
    assert!(
        !found.iter().any(|f| f.message.contains("same key press")),
        "{:#?}",
        messages(&found)
    );
}

#[test]
fn a_later_layout_is_an_info_on_sway() {
    let tree = system(&[(SOURCES, sources(&[("xkb", "us"), ("xkb", "fr")]))]);
    let found = run(&tree, &UnreachableBindings);
    let infos: Vec<&Finding> = found
        .iter()
        .filter(|f| f.severity == Severity::Info)
        .collect();
    assert!(infos.iter().all(|f| f.sessions == [Session::Sway]));
    assert!(
        infos
            .iter()
            .any(|f| f.message.contains("Mod4+q") && f.message.ends_with("fr")),
        "{:#?}",
        messages(&found)
    );
    assert!(
        found.iter().all(|f| f.severity < Severity::Warning),
        "{:#?}",
        messages(&found)
    );
}

#[test]
fn layouts_set_against_the_gnome_list_are_reported_with_a_command() {
    let tree = system(&[(SOURCES, sources(&[("xkb", "fr")]))]);
    tree.file(
        &format!("{HOME}/.config/regolith3/sway/config.d/30_keyboard"),
        "input type:keyboard xkb_layout de\n",
    );
    tree.file(
        &format!("{HOME}/.xprofile"),
        "setxkbmap us\n  setxkbmap fr\n",
    );
    tree.file(
        "/usr/share/regolith/sway/config.d/90_device",
        "input \"1:1:AT_Keyboard\" xkb_layout us\n",
    );
    let found = LayoutConflicts.fixes(&context(&tree)).unwrap();
    let texts: Vec<String> = found.iter().map(|p| p.finding.message.clone()).collect();
    let sway: Vec<_> = found
        .iter()
        .filter(|p| p.finding.message.starts_with("input type:keyboard"))
        .collect();
    assert_eq!(sway.len(), 1, "{texts:#?}");
    let set = |value: &str| {
        format!(
            "gsettings set org.gnome.desktop.input-sources sources {}",
            shell_word(value)
        )
    };
    match &sway[0].repair {
        Repair::Command(c) => {
            assert_eq!(c.command, set("[('xkb', 'de')]"));
            assert_eq!(c.undo, Some(set("[('xkb', 'fr')]")));
        }
        other => panic!("{other:?}"),
    }
    let i3: Vec<_> = found
        .iter()
        .filter(|p| p.finding.sessions == [Session::I3])
        .collect();
    assert_eq!(i3.len(), 1, "{texts:#?}");
    assert_eq!(i3[0].finding.evidence[0].line, Some(1));
    assert!(matches!(&i3[0].repair, Repair::Command(c) if c.command == set("[('xkb', 'us')]")));
    assert!(
        found
            .iter()
            .any(|p| p.finding.severity == Severity::Info
                && p.finding.message.contains("AT_Keyboard"))
    );
    // Both sessions take fr from the GNOME list, so they agree.
    assert!(
        !texts.iter().any(|t| t.starts_with("The i3 session types")),
        "{texts:#?}"
    );
}

#[test]
fn sessions_on_different_layouts_are_reported() {
    let tree = system(&[]);
    tree.file("/etc/default/keyboard", "XKBLAYOUT=de\n");
    let found = run(&tree, &LayoutConflicts);
    assert_eq!(found.len(), 1, "{:#?}", messages(&found));
    assert_eq!(found[0].sessions, [Session::I3, Session::Sway]);
    assert!(
        found[0]
            .message
            .contains("localed (/etc/default/keyboard:1)")
    );
    assert!(found[0].message.contains("default"));
}

#[test]
fn lock_and_media_keys() {
    let tree = system(&[]);
    tree.file(
        &format!("{HOME}/.config/regolith3/Xresources"),
        "wm.program.lock_i3: xsecurelock --now\n",
    );
    tree.file(
        &format!("{HOME}/.config/regolith3/sway/config.d/70_media"),
        "bindsym XF86MonBrightnessUp exec lightctl +\nbindsym XF86AudioMute exec mute\nbindsym Mod4+l exec swaylock\n",
    );
    let found = run(&tree, &LockSafety);
    let texts = messages(&found);
    assert_eq!(found.len(), 2, "{texts:#?}");
    assert!(texts[0].contains("XF86AudioMute") || texts[1].contains("XF86AudioMute"));
    let lock = found
        .iter()
        .find(|f| f.severity == Severity::Error)
        .unwrap();
    assert_eq!(lock.sessions, [Session::I3]);
    assert_eq!(lock.evidence[0].line, Some(1));
    tree.file(
        "/etc/regolith/sway/config",
        SWAY_CONFIG.replace("bindsym $mod+Escape exec $wm.program.lock_sway\n", ""),
    );
    let found = run(&tree, &LockSafety);
    assert!(
        found
            .iter()
            .any(|f| f.severity == Severity::Info && f.message.contains("gtklock")),
        "{:#?}",
        messages(&found)
    );
}

#[test]
fn lock_program_advice_names_its_package() {
    let tree = system(&[]);
    let resources = format!("{HOME}/.config/regolith3/Xresources");
    let lock_fix = |tree: &TempTree| -> String {
        let found = run(tree, &LockSafety);
        let lock = found
            .iter()
            .find(|f| f.severity == Severity::Error)
            .unwrap_or_else(|| panic!("{:#?}", messages(&found)));
        lock.fixes[0].summary.clone()
    };
    tree.file(&resources, "wm.program.lock_i3: xsecurelock --now\n");
    assert_eq!(
        lock_fix(&tree),
        "Install xsecurelock, or set wm.program.lock_i3 to a lock program that is installed."
    );
    // The i3 session locks through dbus-send, which no package of its own
    // name ships.
    tree.file(
        &resources,
        "wm.program.lock_i3: dbus-send --type=method_call --dest=org.gnome.ScreenSaver /org/gnome/ScreenSaver org.gnome.ScreenSaver.Lock\n",
    );
    assert_eq!(
        lock_fix(&tree),
        "Install dbus-bin (`sudo apt install dbus-bin`), or set wm.program.lock_i3 to a lock program that is installed."
    );
    tree.file("/etc/os-release", "ID=fedora\nVERSION_ID=44\n");
    assert_eq!(
        lock_fix(&tree),
        "Install dbus-tools (`sudo dnf install dbus-tools`), or set wm.program.lock_i3 to a lock program that is installed."
    );
    tree.file(
        &resources,
        "wm.program.lock_i3: gdbus call --session --dest org.gnome.ScreenSaver --object-path /org/gnome/ScreenSaver --method org.gnome.ScreenSaver.Lock\n",
    );
    assert_eq!(
        lock_fix(&tree),
        "Install glib2 (`sudo dnf install glib2`), or set wm.program.lock_i3 to a lock program that is installed."
    );
    tree.file("/etc/os-release", "ID=ubuntu\nID_LIKE=debian\n");
    assert!(
        lock_fix(&tree).starts_with("Install libglib2.0-bin (`sudo apt install libglib2.0-bin`)")
    );
}
