//! The keyboard checks against a small Regolith 3.5-like tree.

use doctor_core::fix::{Edit, FileEdit, Repair};
use doctor_core::gvariant::{Type, Value};
use doctor_core::testutil::{TempTree, gvdb, variant};
use doctor_core::{Check, Context, Finding, FixClass, RootFs, Session, Severity};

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
fn sway_num_lock_check_leaves_an_unreachable_binding_to_keyboard_check() {
    let tree = system(&[]);
    let partial = "/home/user/.config/regolith3/common-wm/config.d/46_shortcuts";
    tree.file(
        "/var/lib/dpkg/status",
        [
            "dpkg",
            "regolith-session-sway",
            "regolith-session-flashback",
        ]
        .map(stanza)
        .concat(),
    )
    .file("/usr/bin/sway", "sway")
    .file(partial, "bindsym Mod2+F33 nop\nbindcode Mod2+24 nop\n");
    let cx = context(&tree);
    let origins_for = |session| reported_bindings(&cx, session).unwrap();
    let origin = doctor_core::wm::Origin {
        path: partial.into(),
        line: 1,
    };
    assert!(origins_for(Session::Sway).contains(&origin));
    assert!(origins_for(Session::I3).contains(&origin));
    let keyboard = UnreachableBindings.run(&cx).unwrap();
    assert_eq!(
        keyboard
            .iter()
            .filter(|f| {
                f.evidence[0].path.as_deref() == Some(partial) && f.evidence[0].line == Some(1)
            })
            .count(),
        2,
    );
    let all = crate::wm::checks();
    let check = all
        .iter()
        .find(|c| c.info().id == doctor_core::CheckId::new(doctor_core::Area::Cfg, 22))
        .unwrap();
    let warnings = check.run(&cx).unwrap();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_eq!(warnings[0].evidence[1].path.as_deref(), Some(partial));
    assert_eq!(warnings[0].evidence[1].line, Some(2));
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
fn a_bindcode_on_the_key_press_of_a_bindsym_is_an_i3_error() {
    // samip--dotfiles: `bindcode $mod+49 scratchpad show` against the
    // shipped `bindsym $mod+grave`; i3 reports "Duplicate keybinding in
    // config file: keysym = grave, keycode = 49, state_mask = 0x8" when it
    // turns keysyms into keycodes, and shows its error bar.
    let tree = system(&[]);
    let codes = "set $mod Mod4\nbindcode $mod+20 layout tabbed\nbindcode Mod4+Shift+10 kill\n\
        bindcode --release Mod4+20 nop\nbindcode Mod4+Control+20 nop\nbindcode Mod4+47 nop\n\
        bindcode Hyper+20 nop\nbindcode Mod4+x20 nop\nmode \"resize\" {\n  bindcode Mod4+20 nop\n}\n";
    tree.file(
        &format!("{HOME}/.config/regolith3/i3/config.d/50_codes"),
        codes,
    )
    .file(
        &format!("{HOME}/.config/regolith3/sway/config.d/50_codes"),
        "bindcode Mod4+20 layout tabbed\n",
    );
    let found = run(&tree, &UnreachableBindings);
    let errors: Vec<&Finding> = found
        .iter()
        .filter(|f| f.severity == Severity::Error)
        .collect();
    assert_eq!(
        messages(&found),
        [
            "Error bindsym Mod4+minus and bindcode Mod4+20 are the same key press in us, keycode 20 with Mod4, so i3 reports a duplicate binding and shows its error bar",
            "Error bindsym Mod4+Shift+1 and bindcode Mod4+Shift+10 are the same key press in us, keycode 10 with Mod4+Shift, so i3 reports a duplicate binding and shows its error bar",
        ]
    );
    assert!(errors.iter().all(|f| f.sessions == [Session::I3]));
    let user = format!("{HOME}/.config/regolith3/i3/config.d/50_codes");
    assert_eq!(
        errors[0].evidence[0].note.as_deref(),
        Some("bindsym $mod+minus split v")
    );
    assert_eq!(errors[0].evidence[1].path.as_deref(), Some(user.as_str()));
    assert_eq!(errors[0].evidence[1].line, Some(2));
    assert_eq!(
        errors[0].evidence[1].note.as_deref(),
        Some("bindcode $mod+20 layout tabbed")
    );
}

#[test]
fn a_shipped_binding_moves_off_the_key_of_a_user_bindcode() {
    // samip--dotfiles: the shipped `bindsym $mod+$wm.binding.next_free`
    // reads its key from a resource left at its default, and the user's
    // `bindcode $mod+49` is the same key press. The shipped binding moves
    // off it through its resource, as CFG-001 moves one off a user
    // bindsym; the key is checked in both sessions, after CFG-001's own
    // moves, and against the user's bindcodes.
    let tree = system(&[]);
    let status: String = [
        "dpkg",
        "regolith-inputd",
        "sway",
        "i3",
        "regolith-session-flashback",
        "regolith-session-sway",
    ]
    .map(stanza)
    .concat();
    let partial = "set_from_resource $wm.binding.next_free wm.binding.next_free semicolon\n\
        bindsym $mod+$wm.binding.next_free exec next\n\
        set_from_resource $wm.binding.other wm.binding.other a\n\
        bindsym $mod+$wm.binding.other exec other\n";
    let user = format!("{HOME}/.config/regolith3/i3/config.d/50_codes");
    let xres = format!("{HOME}/.config/regolith3/Xresources");
    tree.file("/var/lib/dpkg/status", status)
        .file("/usr/share/regolith/i3/config.d/40_next", partial)
        .file("/usr/share/regolith/sway/config.d/40_next", partial)
        .file(
            &user,
            "bindcode $mod+47 scratchpad show\nbindsym $mod+a exec mine\n",
        );
    let moves = |tree: &TempTree| -> Vec<(FixClass, String, Repair)> {
        UnreachableBindings
            .fixes(&context(tree))
            .unwrap()
            .into_iter()
            .filter(|p| p.finding.severity == Severity::Error)
            .map(|p| {
                let fix = &p.finding.fixes[0];
                (fix.class, fix.summary.clone(), p.repair)
            })
            .collect()
    };
    let moved = |key: &str| {
        vec![(
            FixClass::Guided,
            format!(
                "Move the shipped binding off the key through its resource: add `wm.binding.next_free: {key}` to ~/.config/regolith3/Xresources, so that your bindcode Mod4+47 keeps its key and the shipped one moves to bindsym Mod4+{key} (in every session that reads the resource); put another free key there if you prefer."
            ),
            Repair::Edits(vec![FileEdit {
                path: xres.clone(),
                edit: Edit::Append {
                    line: format!("wm.binding.next_free: {key}\n").into_bytes(),
                },
            }]),
        )]
    };
    // CFG-001 moves the shipped `other` binding off the user's Mod4+a to
    // F1, so this move takes F2.
    assert_eq!(moves(&tree), moved("F2"));
    // A user bindcode on F1's key press: F1 is not free either.
    tree.file(
        "/usr/share/X11/xkb/keycodes/evdev",
        KEYCODES.replace("<ESC> = 9;", "<ESC> = 9; <FK01> = 67;"),
    )
    .file(
        "/usr/share/X11/xkb/symbols/pc",
        "default partial xkb_symbols \"pc105\" { key <ESC> {[ Escape ]}; key <FK01> {[ F1 ]}; };",
    )
    .file(
        &user,
        "bindcode $mod+47 scratchpad show\nbindcode $mod+67 nop\n",
    );
    assert_eq!(moves(&tree), moved("F2"));
    tree.file(&user, "bindcode $mod+47 scratchpad show\n");
    assert_eq!(moves(&tree), moved("F1"));
    // Once moved, nothing is left; a shipped key the user's resource sets
    // does not move.
    tree.file(&xres, "wm.binding.next_free: F1\n");
    assert!(moves(&tree).is_empty());
    tree.file(&xres, "wm.binding.next_free: semicolon\n");
    let left = moves(&tree);
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].0, FixClass::ReportOnly);
    assert_eq!(left[0].2, Repair::None);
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
fn an_undefined_variable_is_not_the_layouts_fault() {
    // A variable nothing defines stays in the combo: CFG-007 names it, and
    // no layout could type it. A real unknown keysym is still reported.
    let tree = system(&[]);
    tree.file(
        &format!("{HOME}/.config/regolith3/common-wm/config.d/50_mine"),
        "bindsym $mod+$ws_high_key+1 workspace 11\nbindsym $mod+odiaeresiss exec x\n",
    );
    let found = run(&tree, &UnreachableBindings);
    let messages = messages(&found);
    assert!(
        messages.iter().all(|m| !m.contains("ws_high_key")),
        "{messages:#?}"
    );
    assert!(
        messages.iter().any(|m| m.contains("odiaeresiss")),
        "{messages:#?}"
    );
}

#[test]
fn the_evidence_shows_a_quoted_value_once() {
    // sway's `set` keeps the quotes of its value, so `"$ws9"` reads
    // `""9""` once replaced: the evidence shows the value once, quoted.
    // Two empty strings side by side stay as written.
    let tree = system(&[]);
    tree.file(
        &format!("{HOME}/.config/regolith3/sway/config.d/50_mine"),
        "set $ws9 \"9\"\nbindsym $mod+odiaeresis workspace number \"$ws9\"\n\
         bindsym $mod+adiaeresis workspace number $ws9\n\
         bindsym $mod+udiaeresis exec notify-send \"\" \"\"\n",
    );
    let found = run(&tree, &UnreachableBindings);
    let notes: Vec<Option<&str>> = found
        .iter()
        .flat_map(|f| f.evidence.iter().map(|e| e.note.as_deref()))
        .collect();
    assert_eq!(
        notes,
        [
            Some("bindsym $mod+odiaeresis workspace number \"9\""),
            Some("bindsym $mod+adiaeresis workspace number \"9\""),
            Some("bindsym $mod+udiaeresis exec notify-send \"\" \"\""),
        ],
        "{:#?}",
        messages(&found)
    );
}

#[test]
fn the_lock_evidence_shows_a_quoted_value_once() {
    // A media key without --locked whose command uses a quoted value
    // inside quotes: the evidence shows the value once, quoted.
    let tree = system(&[]);
    tree.file(
        &format!("{HOME}/.config/regolith3/sway/config.d/70_media"),
        "set $sink \"@DEFAULT_SINK@\"\nbindsym XF86AudioMute exec pactl set-sink-mute \"$sink\" toggle\n",
    );
    let found = run(&tree, &LockSafety);
    let notes: Vec<Option<&str>> = found
        .iter()
        .filter(|f| f.severity == Severity::Warning)
        .flat_map(|f| f.evidence.iter().map(|e| e.note.as_deref()))
        .collect();
    assert_eq!(
        notes,
        [Some(
            "bindsym XF86AudioMute exec pactl set-sink-mute \"@DEFAULT_SINK@\" toggle"
        )],
        "{:#?}",
        messages(&found)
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
    let sway: Vec<&&Finding> = infos
        .iter()
        .filter(|f| f.sessions == [Session::Sway])
        .collect();
    assert!(
        sway.iter()
            .any(|f| f.message.contains("Mod4+q") && f.message.ends_with("fr")),
        "{:#?}",
        messages(&found)
    );
    // i3 keeps Mod4+q on the key that types q in us, which types a in this
    // tree's fr; but no key of that fr types q, so i3 has no info for it.
    // Mod4+minus keeps its key: fr leaves <AE11> empty, so the key falls
    // back to the first layout's minus.
    assert!(
        infos.iter().all(|f| f.sessions == [Session::Sway]),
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
fn an_i3_binding_stays_on_the_keys_of_the_first_layout() {
    // An AZERTY-like fr whose q sits on <AC10>, and a ru-like layout with
    // no Latin letter at all.
    let tree = system(&[(
        SOURCES,
        sources(&[("xkb", "us"), ("xkb", "fr"), ("xkb", "ru")]),
    )]);
    tree.file(
        "/usr/share/X11/xkb/symbols/fr",
        "default xkb_symbols \"basic\" { key <AE01> {[ ampersand, 1 ]}; key <AE06> {[ minus, 6 ]}; \
         key <AD01> {[ a, A ]}; key <AC10> {[ q, Q ]}; key <AB10> {[ exclam, section ]}; };",
    )
    .file(
        "/usr/share/X11/xkb/symbols/ru",
        "default xkb_symbols \"basic\" { key <AE01> {[ 1, exclam ]}; key <AD01> {[ Cyrillic_shorti, Cyrillic_SHORTI ]}; \
         key <AC10> {[ Cyrillic_zhe, Cyrillic_ZHE ]}; };",
    );
    let three_layout_rules =
        format!("{RULES}! model layout[3] = symbols\n * * = +%l[3]%(v[3]):3\n");
    tree.file("/usr/share/X11/xkb/rules/evdev", three_layout_rules);
    let found = run(&tree, &UnreachableBindings);
    let i3: Vec<&Finding> = found
        .iter()
        .filter(|f| f.severity == Severity::Info && f.sessions == [Session::I3])
        .collect();
    // Mod4+q: fr moves q to another key; ru has no q, so it is not named.
    let q: Vec<&&Finding> = i3
        .iter()
        .filter(|f| f.message.contains("Mod4+q "))
        .collect();
    assert_eq!(q.len(), 1, "{:#?}", messages(&found));
    assert_eq!(
        q[0].message,
        "The binding Mod4+q stays on the keys that type q in the first layout us of the i3 session: i3 runs it from those keys in every layout, so in fr its key types a, while another key types q there"
    );
    assert_eq!(q[0].fixes[0].class, FixClass::ReportOnly);
    assert_eq!(q[0].evidence.len(), 1);
    assert_eq!(
        q[0].evidence[0].path.as_deref(),
        Some("/etc/regolith/i3/config")
    );
    assert_eq!(q[0].evidence[0].line, Some(6));
    // Neither fr nor ru defines <AE11>, which falls back to the first
    // layout's minus there: Mod4+minus keeps its key, so no info.
    assert!(
        !i3.iter().any(|f| f.message.contains("Mod4+minus")),
        "{:#?}",
        messages(&found)
    );
    // The workspace keys keep 1 on level 2 in fr and level 1 in ru.
    assert!(!i3.iter().any(|f| f.message.contains("Mod4+1")));
    // sway keeps its own later-layout infos.
    assert!(found.iter().any(|f| f.severity == Severity::Info
        && f.sessions == [Session::Sway]
        && f.message.contains("Mod4+q works in the first layout us")));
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
    assert!(
        matches!(&sway[0].repair, Repair::Command(c)
            if c.command == set("[('xkb', 'de')]") && c.undo == Some(set("[('xkb', 'fr')]"))),
        "{:?}",
        sway[0].repair
    );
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
        let errors: Vec<&Finding> = found
            .iter()
            .filter(|f| f.severity == Severity::Error)
            .collect();
        assert_eq!(errors.len(), 1, "{:#?}", messages(&found));
        errors[0].fixes[0].summary.clone()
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

/// The proposals of KBD-003, each as its message, its fix text and its
/// repair.
fn conflicts(tree: &TempTree) -> Vec<(String, String, Repair)> {
    LayoutConflicts
        .fixes(&context(tree))
        .unwrap()
        .into_iter()
        .map(|p| {
            (
                p.finding.message.clone(),
                p.finding.fixes[0].summary.clone(),
                p.repair,
            )
        })
        .collect()
}

fn gsettings_set(value: &str) -> String {
    format!(
        "gsettings set org.gnome.desktop.input-sources sources {}",
        shell_word(value)
    )
}

#[test]
fn origins_name_their_kind_and_place() {
    let words: Vec<&str> = [
        OriginKind::Gnome,
        OriginKind::Localed,
        OriginKind::SwayType,
        OriginKind::SwayAll,
        OriginKind::Environment,
        OriginKind::Default,
    ]
    .into_iter()
    .map(OriginKind::as_str)
    .collect();
    assert_eq!(
        words,
        [
            "gnome",
            "localed",
            "sway-type",
            "sway-all",
            "environment",
            "default"
        ]
    );
    let origin = |path: Option<&str>, line| Origin {
        kind: OriginKind::Gnome,
        path: path.map(str::to_owned),
        line,
    };
    assert_eq!(origin(Some("/f"), Some(3)).describe(), "gnome (/f:3)");
    // A database has no line.
    assert_eq!(
        origin(Some("/home/user/.config/dconf/user"), None).describe(),
        "gnome (/home/user/.config/dconf/user)"
    );
    assert_eq!(origin(None, None).describe(), "gnome");
}

#[test]
fn source_lists_skip_what_is_no_pair() {
    assert!(source_pairs(&Value::Bool(true)).is_empty());
    let odd = Value::Array(
        Type::parse("av").unwrap(),
        vec![
            Value::Tuple(vec![Value::String("xkb".into())]),
            Value::String("xkb".into()),
            Value::Tuple(vec![
                Value::String("xkb".into()),
                Value::String("de".into()),
            ]),
        ],
    );
    assert_eq!(source_pairs(&odd), [("xkb".to_owned(), "de".to_owned())]);
    // An xkb source with no layout is passed over, as regolith-inputd does.
    let tree = system(&[]);
    let fs = RootFs::new(tree.root()).unwrap();
    let pairs = [
        ("xkb".to_owned(), "+intl".to_owned()),
        ("xkb".to_owned(), "fr".to_owned()),
    ];
    assert_eq!(
        map_sources(&fs, &pairs).unwrap(),
        (vec!["fr".to_owned()], vec![String::new()])
    );
}

#[test]
fn ibus_engines_take_the_first_readable_description() {
    let tree = system(&[]);
    tree.file("/usr/share/ibus/component/notes.txt", "<engines/>")
        .dir("/usr/share/ibus/component/folder.xml")
        .file(
            "/usr/share/ibus/component/broken.xml",
            "<component><engines>",
        )
        .file(
            "/usr/share/ibus/component/x.xml",
            "<component><engines>\
             <engine><layout>de</layout></engine>\
             <engine><name>plain</name></engine>\
             <engine><name>default</name><layout>default</layout></engine>\
             <engine><name>empty</name><layout> </layout></engine>\
             <engine><name>de</name><layout>de</layout></engine>\
             </engines></component>",
        );
    let engines = ibus_engines(&RootFs::new(tree.root()).unwrap()).unwrap();
    let pairs: Vec<(&str, &str)> = engines
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    assert_eq!(
        pairs,
        [
            ("de", "de"),
            ("default", "us"),
            ("empty", "us"),
            ("plain", "us")
        ]
    );
}

#[test]
fn the_gnome_list_is_read_only_from_its_own_schema_with_a_path() {
    // No input-sources schema at all, then one without a path: the GNOME
    // list says nothing and both sessions keep their defaults.
    let tree = system(&[(SOURCES, sources(&[("xkb", "fr")]))]);
    tree.file(
        &format!("{DIR}/org.gnome.gschema.xml"),
        "<schemalist>\n  <schema id=\"org.gnome.gnome-flashback\" path=\"/org/gnome/gnome-flashback/\">\n    <key name=\"input-sources\" type=\"b\"><default>true</default></key>\n  </schema>\n</schemalist>\n",
    );
    let kinds = |tree: &TempTree| -> Vec<OriginKind> {
        session_layouts(&context(tree), &[Session::I3, Session::Sway])
            .unwrap()
            .iter()
            .map(|l| l.origin.kind)
            .collect()
    };
    assert_eq!(kinds(&tree), [OriginKind::Default, OriginKind::Default]);
    tree.file(
        &format!("{DIR}/org.gnome.gschema.xml"),
        SCHEMAS.replace(" path=\"/org/gnome/desktop/input-sources/\"", ""),
    );
    assert_eq!(kinds(&tree), [OriginKind::Default, OriginKind::Default]);
    let cx = context(&tree);
    let mut desktop = Desktop::load(&cx).unwrap();
    assert!(!gnome_in_force(&mut desktop, Session::Gnome).unwrap());
}

#[test]
fn a_rules_file_that_cannot_be_read_is_an_error() {
    let tree = system(&[]);
    std::fs::remove_file(tree.path("/usr/share/X11/xkb/rules/evdev")).unwrap();
    tree.link("/usr/share/X11/xkb/rules/evdev", "evdev");
    let fs = RootFs::new(tree.root()).unwrap();
    assert!(compile(&fs, &Rmlvo::default()).is_err());
}

#[test]
fn sway_keeps_its_own_options_and_model_under_the_gnome_list() {
    let tree = system(&[(SOURCES, sources(&[("xkb", "fr")]))]);
    tree.file(
        "/usr/share/regolith/sway/config.d/40_input",
        "input type:keyboard xkb_options caps:escape\ninput * xkb_model pc104\n",
    );
    let layouts = session_layouts(&context(&tree), &[Session::Sway]).unwrap();
    assert_eq!(layouts[0].origin.kind, OriginKind::Gnome);
    assert_eq!(
        (
            layouts[0].rmlvo.layout.as_str(),
            layouts[0].rmlvo.options.as_str(),
            layouts[0].rmlvo.model.as_str()
        ),
        ("fr", "caps:escape", "pc104")
    );
    // The GNOME options win over sway's.
    let tree = system(&[
        (SOURCES, sources(&[("xkb", "fr")])),
        (
            "/org/gnome/desktop/input-sources/xkb-options",
            Value::Array(
                Type::parse("as").unwrap(),
                vec![Value::String("compose:ralt".into())],
            ),
        ),
    ]);
    tree.file(
        "/usr/share/regolith/sway/config.d/40_input",
        "input type:keyboard xkb_options caps:escape\n",
    );
    let layouts = session_layouts(&context(&tree), &[Session::Sway]).unwrap();
    assert_eq!(layouts[0].rmlvo.options, "compose:ralt");
}

#[test]
fn the_environment_gives_sway_every_field() {
    let tree = system(&[]);
    tree.file(
        &format!("{HOME}/.config/environment.d/10-kb.conf"),
        "XKB_DEFAULT_LAYOUT=fr\nXKB_DEFAULT_VARIANT=azerty\nXKB_DEFAULT_OPTIONS=caps:escape\nXKB_DEFAULT_MODEL=pc104\n",
    );
    let layouts = session_layouts(&context(&tree), &[Session::Sway]).unwrap();
    let rmlvo = &layouts[0].rmlvo;
    assert_eq!(layouts[0].origin.kind, OriginKind::Environment);
    assert_eq!(
        (
            rmlvo.layout.as_str(),
            rmlvo.variant.as_str(),
            rmlvo.options.as_str(),
            rmlvo.model.as_str()
        ),
        ("fr", "azerty", "caps:escape", "pc104")
    );
}

#[test]
fn a_sway_layout_and_variant_against_the_gnome_list() {
    let tree = system(&[(SOURCES, sources(&[("xkb", "fr")]))]);
    tree.file(
        &format!("{HOME}/.config/regolith3/sway/config.d/30_keyboard"),
        "input type:keyboard xkb_layout de\ninput type:keyboard xkb_variant nodeadkeys\n",
    );
    let found = conflicts(&tree);
    let command = gsettings_set("[('xkb', 'de+nodeadkeys')]");
    let undo = gsettings_set("[('xkb', 'fr')]");
    let fix = format!("Run `{command}` in the session; `{undo}` undoes it. Then delete the line.");
    assert_eq!(
        found,
        [
            (
                "input type:keyboard sets xkb_layout de, which regolith-inputd replaces with the GNOME input sources at every start and reload".to_owned(),
                fix.clone(),
                Repair::Command(doctor_core::fix::Command { command: command.clone(), undo: Some(undo.clone()) })
            ),
            (
                "input type:keyboard sets xkb_variant nodeadkeys, which regolith-inputd replaces with the GNOME input sources at every start and reload".to_owned(),
                fix,
                Repair::Command(doctor_core::fix::Command { command, undo: Some(undo) })
            ),
        ]
    );
}

#[test]
fn an_environment_layout_against_the_gnome_list() {
    let tree = system(&[(SOURCES, sources(&[("xkb", "fr")]))]);
    tree.file(
        &format!("{HOME}/.config/environment.d/10-kb.conf"),
        "XKB_DEFAULT_LAYOUT=de\nXKB_DEFAULT_VARIANT=nodeadkeys\n",
    );
    let found = LayoutConflicts.fixes(&context(&tree)).unwrap();
    assert_eq!(found.len(), 1, "{found:#?}");
    let finding = &found[0].finding;
    assert_eq!(
        finding.message,
        "XKB_DEFAULT_LAYOUT=de asks for another layout source, while regolith-inputd applies the GNOME input sources"
    );
    assert_eq!(finding.sessions, [Session::Sway]);
    assert_eq!(finding.severity, Severity::Warning);
    assert_eq!(finding.evidence[0].line, Some(1));
    assert_eq!(
        finding.evidence[0].path.as_deref(),
        Some("/home/user/.config/environment.d/10-kb.conf")
    );
    assert_eq!(
        finding.evidence[1].note.as_deref(),
        Some("org.gnome.desktop.input-sources sources = [('xkb', 'fr')]")
    );
    assert!(matches!(&found[0].repair, Repair::Command(c)
        if c.command == gsettings_set("[('xkb', 'de+nodeadkeys')]")));
}

#[test]
fn an_i3_exec_of_setxkbmap_behind_gnome_flashback() {
    // With no GNOME list, gnome-flashback still manages the layouts; the
    // finding has no GNOME evidence, and the command stores the one
    // layout every conflict wants.
    let tree = system(&[]);
    tree.file(
        &format!("{HOME}/.config/regolith3/i3/config.d/50_kb"),
        "exec --no-startup-id dunst\nexec --no-startup-id setxkbmap de\n",
    );
    let found = LayoutConflicts.fixes(&context(&tree)).unwrap();
    let i3: Vec<_> = found
        .iter()
        .filter(|p| p.finding.sessions == [Session::I3])
        .collect();
    assert_eq!(i3.len(), 1, "{found:#?}");
    assert_eq!(
        i3[0].finding.message,
        "`setxkbmap de` sets the layout behind gnome-flashback, which manages the X11 layouts from the GNOME input sources"
    );
    assert_eq!(i3[0].finding.evidence.len(), 1);
    assert_eq!(
        i3[0].finding.evidence[0].note.as_deref(),
        Some("exec setxkbmap de")
    );
    assert!(
        matches!(&i3[0].repair, Repair::Command(c) if c.command == gsettings_set("[('xkb', 'de')]"))
    );
    tree.file("/home/user/.xprofile", "setxkbmap de\n")
        .file("/home/user/.xsessionrc", "setxkbmap de\n")
        .dir("/etc/X11/Xsession.d");
    let baseline = run(&tree, &LayoutConflicts);
    for path in ["/home/user/.xprofile", "/home/user/.xsessionrc"] {
        assert!(
            baseline
                .iter()
                .any(|f| f.evidence[0].path.as_deref() == Some(path))
        );
    }
    std::fs::remove_dir(tree.path("/etc/X11/Xsession.d")).unwrap();
    tree.file("/etc/X11/xinit/xinitrc-common", "");
    let xinit = run(&tree, &LayoutConflicts);
    assert_eq!(xinit.len(), 1, "{xinit:?}");
    assert_eq!(xinit[0].message, i3[0].finding.message);
    assert_eq!(xinit[0].evidence[0].path, i3[0].finding.evidence[0].path);
}

#[test]
fn unreachable_bindings_use_the_xinit_layout() {
    let tree = system(&[]);
    tree.file("/etc/X11/xinit/xinitrc-common", "")
        .file("/etc/X11/Xkbmap", "\n-layout fr\n")
        .file("/usr/share/X11/xkb/symbols/fr", "default xkb_symbols \"basic\" { key <AD01> {[ a, A ]}; };\n xkb_symbols \"azerty\" { include \"fr(basic)\" };")
        .file("/home/user/.Xkbmap", "-variant azerty\n");
    let cx = context(&tree);
    let mut desktop = Desktop::load(&cx).unwrap();
    let keymap = resolve(&mut desktop, Session::I3).unwrap();
    assert_eq!(keymap.origin.describe(), "xkbmap (/etc/X11/Xkbmap:2)");
    let found = run(&tree, &UnreachableBindings);
    assert!(
        found
            .iter()
            .any(|f| f.sessions == [Session::I3]
                && f.message.contains("no key of fr(azerty) types q")),
        "{found:?}"
    );
    tree.file("/home/user/.Xkbmap", "us\n");
    assert!(
        !run(&tree, &UnreachableBindings)
            .iter()
            .any(|f| f.message.contains("types q"))
    );
}

#[test]
fn conflicts_that_want_different_layouts_or_none_get_no_command() {
    let generic = "Keep the layouts in one place: set them in the GNOME input sources and delete the other settings.";
    let tree = system(&[(SOURCES, sources(&[("xkb", "fr")]))]);
    tree.file(&format!("{HOME}/.xprofile"), "setxkbmap us\n")
        .file(
            &format!("{HOME}/.config/regolith3/i3/config.d/50_kb"),
            "exec setxkbmap de\nexec setxkbmap -option caps:escape\n",
        );
    let found = conflicts(&tree);
    assert_eq!(found.len(), 3, "{found:#?}");
    assert!(
        found
            .iter()
            .all(|(_, fix, repair)| fix == generic && *repair == Repair::None),
        "{found:#?}"
    );
    // One conflict, but the administrator's database comes first: locked.
    let tree = system(&[(SOURCES, sources(&[("xkb", "fr")]))]);
    tree.file(&format!("{HOME}/.xprofile"), "setxkbmap us\n")
        .file("/etc/dconf/profile/user", "system-db:site\nuser-db:user\n");
    let found = conflicts(&tree);
    let i3: Vec<_> = found
        .iter()
        .filter(|(message, _, _)| message.starts_with("`setxkbmap us`"))
        .collect();
    assert_eq!(i3.len(), 1, "{found:#?}");
    assert_eq!(
        i3[0].1,
        "The setting is locked by the administrator; only the administrator's database can change it."
    );
    assert_eq!(i3[0].2, Repair::Refused(doctor_core::fix::Reason::Locked));
}

#[test]
fn differing_sessions_show_variants() {
    let tree = system(&[]);
    tree.file(
        "/etc/default/keyboard",
        "XKBLAYOUT=de\nXKBVARIANT=nodeadkeys\n",
    );
    let found = run(&tree, &LayoutConflicts);
    assert_eq!(
        messages(&found),
        [
            "Warning The i3 session types de(nodeadkeys) from localed (/etc/default/keyboard:1) while the sway session types us from default"
        ]
    );
    assert_eq!(found[0].evidence.len(), 1);
}

/// A tree with only the i3 session.
fn i3_only(user: &[(&str, Value)]) -> TempTree {
    let tree = system(user);
    std::fs::remove_file(tree.path("/usr/share/wayland-sessions/regolith-wayland.desktop"))
        .unwrap();
    tree
}

#[test]
fn bindings_are_judged_only_for_installed_sessions_and_known_layouts() {
    let tree = i3_only(&[(SOURCES, sources(&[("xkb", "fr")]))]);
    let found = run(&tree, &UnreachableBindings);
    assert!(
        found.iter().all(|f| f.sessions == [Session::I3]),
        "{:#?}",
        messages(&found)
    );
    assert!(!found.is_empty());
    // A layout with no symbols file has no keys to judge.
    let tree = system(&[(SOURCES, sources(&[("xkb", "zz")]))]);
    assert_eq!(
        messages(&run(&tree, &UnreachableBindings)),
        Vec::<String>::new()
    );
}

#[test]
fn unreachable_bindings_say_why_and_where() {
    let tree = i3_only(&[(SOURCES, sources(&[("xkb", "fr+basic")]))]);
    tree.file(
        &format!("{HOME}/.config/regolith3/i3/config.d/50_more"),
        "bindsym Mod4+NoSuchKey exec x\nmode \"resize\" {\n  bindsym slash resize grow\n}\n",
    );
    let found = run(&tree, &UnreachableBindings);
    let texts = messages(&found);
    assert!(
        texts.contains(&"Warning The binding Mod4+NoSuchKey cannot be pressed in the i3 session: the combo names a keysym or modifier the window manager does not know".to_owned()),
        "{texts:#?}"
    );
    assert!(
        texts.contains(&"Warning The binding slash in mode \"resize\" cannot be pressed in the i3 session: no key of fr(basic) types slash".to_owned()),
        "{texts:#?}"
    );
    let unknown = found
        .iter()
        .find(|f| f.message.contains("NoSuchKey"))
        .map(|f| f.fixes[0].summary.clone());
    assert_eq!(
        unknown.as_deref(),
        Some("Bind a keysym the layout types, or bind the key with bindcode.")
    );
}

#[test]
fn a_doubled_plus_in_a_combo_is_one_separator() {
    // i3 and sway both pass over an empty part between two `+`, so
    // `Mod4++slash` binds Mod4+slash, which us types.
    let tree = system(&[]);
    for wm in ["i3", "sway"] {
        tree.file(
            &format!("{HOME}/.config/regolith3/{wm}/config.d/50_more"),
            "bindsym $mod++slash exec x\nbindsym Mod4++NoSuchKey exec y\n",
        );
    }
    let texts = messages(&run(&tree, &UnreachableBindings));
    assert!(!texts.iter().any(|t| t.contains("slash")), "{texts:#?}");
    // A keysym the window manager does not know is still reported.
    for wm in ["i3", "sway"] {
        let expected = format!(
            "Warning The binding Mod4++NoSuchKey cannot be pressed in the {wm} session: the combo names a keysym or modifier the window manager does not know"
        );
        assert!(texts.contains(&expected), "{texts:#?}");
    }
}

#[test]
fn the_key_none_switches_a_binding_off_where_the_window_manager_does() {
    // Seen live (elyoni, Regolith 3.5): `wm.binding.display: none`. i3
    // leaves a binding on `none` unbound without an error, and so does
    // sway-regolith (its patch 10-bind-none-disables-binding logs
    // "contains the key none, nothing to do"); upstream sway rejects the
    // line. A key neither knows is still reported.
    let tree = system(&[]);
    for wm in ["i3", "sway"] {
        tree.file(
            &format!("{HOME}/.config/regolith3/{wm}/config.d/50_more"),
            "bindsym $mod+none exec x\nbindsym Mod4+Shift+NONE exec y\nbindsym Mod4+nosuchkey exec z\n",
        );
    }
    let about = |texts: &[String], key: &str| -> Vec<String> {
        texts
            .iter()
            .filter(|t| t.contains(key))
            .map(|t| t.split(" session").next().unwrap_or_default().to_owned())
            .collect()
    };
    let texts = messages(&run(&tree, &UnreachableBindings));
    assert_eq!(
        about(&texts, "none"),
        ["Warning The binding Mod4+none cannot be pressed in the sway"],
        "{texts:#?}"
    );
    assert_eq!(
        about(&texts, "NONE"),
        ["Warning The binding Mod4+Shift+NONE cannot be pressed in the sway"]
    );
    assert_eq!(about(&texts, "nosuchkey").len(), 2, "{texts:#?}");
    tree.file(
        "/usr/bin/sway",
        "\0bindsym - %s contains the key none, nothing to do\0",
    );
    let texts = messages(&run(&tree, &UnreachableBindings));
    assert!(about(&texts, "none").is_empty(), "{texts:#?}");
    assert!(about(&texts, "NONE").is_empty(), "{texts:#?}");
    assert_eq!(about(&texts, "nosuchkey").len(), 2, "{texts:#?}");
}

#[test]
fn a_shipped_media_key_the_layout_lacks_is_not_reported() {
    // Seen on a stock Regolith 3.5 (the corpus run's empty home): sway's
    // 65_media_keybindings binds XF86AudioRepeat, which no key of us
    // types. sway binds it without an error; the user cannot act on it.
    // The user's own binding on such a key, and a shipped binding on an
    // ordinary key the layout lacks, are still reported.
    let tree = system(&[]);
    for wm in ["i3", "sway"] {
        tree.file(
            &format!("/usr/share/regolith/{wm}/config.d/65_media"),
            "bindsym --locked XF86AudioRepeat exec a\nbindsym $mod+eacute exec b\n",
        );
        tree.file(
            &format!("{HOME}/.config/regolith3/{wm}/config.d/50_more"),
            "bindsym XF86AudioRandomPlay exec c\n",
        );
    }
    let texts = messages(&run(&tree, &UnreachableBindings));
    let about = |key: &str| texts.iter().filter(|t| t.contains(key)).count();
    assert_eq!(about("XF86AudioRepeat"), 0, "{texts:#?}");
    assert_eq!(about("Mod4+eacute"), 2, "{texts:#?}");
    assert_eq!(about("XF86AudioRandomPlay"), 2, "{texts:#?}");
}

#[test]
fn an_unreachable_workspace_binding_names_its_resource() {
    let tree = i3_only(&[(SOURCES, sources(&[("xkb", "fr")]))]);
    tree.file(
        "/etc/regolith/i3/config",
        I3_CONFIG.replace(
            "set_from_resource $ws1_key wm.workspace.01.key 1",
            "set_from_resource $ws1_key wm.workspace.01.key slash",
        ),
    );
    let found = run(&tree, &UnreachableBindings);
    let workspace: Vec<&Finding> = found
        .iter()
        .filter(|f| f.message.starts_with("The binding Mod4+slash "))
        .collect();
    assert_eq!(workspace.len(), 1, "{:#?}", messages(&found));
    assert_eq!(
        workspace[0].message,
        "The binding Mod4+slash cannot be pressed in the i3 session: no key of fr types slash; set wm.workspace.01.key in ~/.config/regolith3/Xresources to a key the layout types"
    );
    assert_eq!(
        workspace[0].fixes[0].summary,
        "To keep this workspace binding, set wm.workspace.01.key in ~/.config/regolith3/Xresources to a key the layout types."
    );
}

/// Both sessions with a second workspace on `6`, and the user's resource
/// file.
fn two_workspaces(xresources: &str) -> TempTree {
    let tree = system(&[]);
    let second = "set_from_resource $ws1_key wm.workspace.01.key 1\n\
        set $ws2 2\nset_from_resource $ws2_key wm.workspace.02.key 6\n\
        bindsym $mod+$ws2_key workspace $ws2\nbindsym $mod+Shift+$ws2_key move to workspace $ws2";
    for (path, config) in [
        ("/etc/regolith/i3/config", I3_CONFIG),
        ("/etc/regolith/sway/config", SWAY_CONFIG),
    ] {
        tree.file(
            path,
            config.replace("set_from_resource $ws1_key wm.workspace.01.key 1", second),
        );
    }
    tree.file(&format!("{HOME}/.config/regolith3/Xresources"), xresources);
    tree
}

#[test]
fn workspace_keys_the_user_parks_on_keys_nobody_types_are_left_out() {
    let unreachable = |tree: &TempTree| -> Vec<String> {
        run(tree, &UnreachableBindings)
            .iter()
            .filter(|f| f.message.contains("cannot be pressed"))
            .map(|f| format!("{:?} {}", f.sessions, f.message))
            .collect()
    };
    // Both workspace keys moved to keys no key of us types: off on
    // purpose, in both sessions.
    let tree = two_workspaces("wm.workspace.01.key: F13\nwm.workspace.02.key: F14\n");
    assert_eq!(unreachable(&tree), Vec::<String>::new());
    // One key alone is a mistake to report.
    let tree = two_workspaces("wm.workspace.01.key: F13\n");
    let one = unreachable(&tree);
    assert_eq!(one.len(), 4, "{one:#?}");
    assert!(
        one[0].contains("The binding Mod4+F13 cannot be pressed in the i3 session: no key of us types F13; set wm.workspace.01.key"),
        "{one:#?}"
    );
    // So is a set of keys of which one can be typed.
    let tree = two_workspaces("wm.workspace.01.key: F13\nwm.workspace.02.key: slash\n");
    let mixed = unreachable(&tree);
    assert_eq!(mixed.len(), 4, "{mixed:#?}");
    assert!(mixed.iter().all(|m| m.contains("F13")), "{mixed:#?}");
    // And a key the window manager does not know.
    let tree = two_workspaces("wm.workspace.01.key: F13\nwm.workspace.02.key: NoSuchKey\n");
    assert_eq!(unreachable(&tree).len(), 8);
}

#[test]
fn sway_bindings_lose_presses_to_earlier_kinds_of_match() {
    // In fr, AE01 types ampersand and 1: Mod4+Shift+ampersand is a raw
    // match of keycode 10 with Mod4+Shift, Mod4+1 a translated one of the
    // same press. Written first, the raw binding takes the press.
    let tree = system(&[(SOURCES, sources(&[("xkb", "fr")]))]);
    tree.file(
        "/etc/regolith/sway/config",
        "bindsym Mod4+Shift+ampersand layout tabbed\nbindsym Mod4+1 workspace 1\n\
         bindsym Mod4+Shift+minus layout stacking\nbindsym Mod4+6 workspace 6\n",
    );
    let found = run(&tree, &UnreachableBindings);
    let sway: Vec<String> = found
        .iter()
        .filter(|f| f.sessions == [Session::Sway])
        .map(|f| format!("{} | {}", f.message, f.fixes[0].summary))
        .collect();
    assert_eq!(
        sway,
        [
            "The binding Mod4+1 cannot be pressed in the sway session: its key press, keycode 10 with Mod4+Shift in fr, runs Mod4+Shift+ampersand, which sway matches first | Change one of the two bindings so that each key press fires one of them.",
            "The binding Mod4+6 cannot be pressed in the sway session: its key press, keycode 15 with Mod4+Shift in fr, runs Mod4+Shift+minus, which sway matches first | Change one of the two bindings so that each key press fires one of them.",
        ]
    );
}

#[test]
fn a_binding_losing_several_presses_counts_them() {
    // Two keys type exclam on level 2 and the earlier binding takes both
    // presses by a raw match on their level 1.
    let tree = system(&[(SOURCES, sources(&[("xkb", "fr")]))]);
    tree.file(
        "/usr/share/X11/xkb/symbols/fr",
        "default xkb_symbols \"basic\" { key <AE01> {[ ampersand, exclam ]}; key <AE06> {[ ampersand, exclam ]}; \
         key <AD01> {[ a, A ]}; };",
    )
    .file(
        "/etc/regolith/sway/config",
        "bindsym Mod4+Shift+ampersand layout tabbed\nbindsym Mod4+exclam layout stacking\n",
    );
    let found = run(&tree, &UnreachableBindings);
    let sway: Vec<&str> = found
        .iter()
        .filter(|f| {
            f.sessions == [Session::Sway] && f.message.starts_with("The binding Mod4+exclam")
        })
        .map(|f| f.message.as_str())
        .collect();
    assert_eq!(
        sway,
        [
            "The binding Mod4+exclam cannot be pressed in the sway session: each of its 2 key presses runs another binding, such as keycode 10 with Mod4+Shift in fr running Mod4+Shift+ampersand, which sway matches first"
        ]
    );
}

#[test]
fn a_collision_with_a_workspace_binding_names_its_resource() {
    // In i3 both levels count: Mod4+1 and Mod4+ampersand are one press of
    // AE01 in fr.
    let tree = i3_only(&[(SOURCES, sources(&[("xkb", "fr")]))]);
    tree.file(
        &format!("{HOME}/.config/regolith3/i3/config.d/50_more"),
        "bindsym Mod4+ampersand exec x\n",
    );
    let found = run(&tree, &UnreachableBindings);
    let collisions: Vec<&str> = found
        .iter()
        .filter(|f| f.message.contains("same key press"))
        .map(|f| f.message.as_str())
        .collect();
    assert!(
        collisions.contains(&"The bindings Mod4+1 and Mod4+ampersand fire on the same key press in the i3 session: keycode 10 with Mod4 in fr; set wm.workspace.01.key in ~/.config/regolith3/Xresources to a key the layout types"),
        "{collisions:#?}"
    );
}

#[test]
fn a_keypad_digit_is_explained_by_its_numlock_level() {
    // `wm.binding.sleep: KP_5` and the like: the keypad key types KP_5 on
    // its second level only. i3 binds `Mod4+KP_5` on the level Mod4
    // selects (KP_Begin) and takes `Mod4+Mod2+KP_5`; sway matches
    // `Mod4+KP_5` with Shift consumed, never `Mod4+Shift+KP_5`.
    let tree = system(&[]);
    tree.file(
        "/usr/share/X11/xkb/keycodes/evdev",
        KEYCODES.replace("<ESC> = 9;", "<ESC> = 9; <KP5> = 84;"),
    )
    .file(
        "/usr/share/X11/xkb/symbols/us",
        "default xkb_symbols \"basic\" { key <AE01> {[ 1, exclam ]}; key <AD01> {[ q, Q ]}; \
         key <AE11> {[ minus, underscore ]}; key <KP5> {[ KP_Begin, KP_5 ]}; };",
    )
    .file(
        &format!("{HOME}/.config/regolith3/common-wm/config.d/50_mine"),
        "bindsym Mod4+KP_5 exec a\nbindsym Mod4+Mod2+KP_5 exec b\nbindsym Mod4+Shift+KP_5 exec c\n",
    );
    let found = run(&tree, &UnreachableBindings);
    let keypad: Vec<(Vec<Session>, &str, &str)> = found
        .iter()
        .filter(|f| f.message.contains("KP_5"))
        .map(|f| {
            (
                f.sessions.clone(),
                f.message.as_str(),
                f.fixes[0].summary.as_str(),
            )
        })
        .collect();
    assert_eq!(keypad.len(), 2, "{keypad:#?}");
    let i3 = keypad
        .iter()
        .find(|(s, m, _)| s == &[Session::I3] && m.starts_with("The binding Mod4+KP_5 "))
        .unwrap();
    assert!(
        i3.1.ends_with("KP_5 is the second level of a keypad key (NumLock or Shift), and with these modifiers the i3 session matches the key's first level, KP_Begin"),
        "{}",
        i3.1
    );
    assert_eq!(
        i3.2,
        "Add Mod2 (NumLock) to the combo, or bind KP_Begin instead."
    );
    // sway: the Shift binding only, and Mod2 is no advice there.
    let sway: Vec<_> = keypad
        .iter()
        .filter(|(s, _, _)| s == &[Session::Sway])
        .collect();
    assert_eq!(sway.len(), 1, "{sway:#?}");
    assert!(
        sway.iter()
            .any(|(_, m, fix)| m.starts_with("The binding Mod4+Shift+KP_5 ")
                && fix == &"Bind KP_Begin instead, or bind the key with bindcode.")
    );
}
