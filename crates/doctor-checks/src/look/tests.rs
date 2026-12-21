//! The look checks against a small Regolith 3.5-like tree with both
//! sessions and the default look.

use doctor_core::fix::{Edit, Proposal, Repair};
use doctor_core::gvariant::Value;
use doctor_core::look::DEFAULT_LOADER;
use doctor_core::testutil::{TempTree, gvdb, variant};
use doctor_core::{Check, Context, RootFs, Session, Severity};

use super::*;

const DIR: &str = "/usr/share/glib-2.0/schemas";
const HOME: &str = "/home/user";
const USER_DB: &str = "/home/user/.config/dconf/user";
const OVERRIDE: &str = "/usr/share/glib-2.0/schemas/10_regolith-default-settings.gschema.override";
const LOOK: &str = "/usr/share/regolith-look/default/root";
const SET_ADWAITA_DARK: &str =
    "gsettings set org.gnome.desktop.interface gtk-theme ''\\''Adwaita-dark'\\'''";

const SCHEMAS: &str = r#"<schemalist>
  <enum id="scheme"><value nick="default" value="0"/><value nick="prefer-dark" value="1"/><value nick="prefer-light" value="2"/></enum>
  <enum id="style"><value nick="none" value="0"/><value nick="wallpaper" value="1"/><value nick="centered" value="2"/><value nick="scaled" value="3"/><value nick="stretched" value="4"/><value nick="zoom" value="5"/><value nick="spanned" value="6"/></enum>
  <enum id="shading"><value nick="solid" value="0"/><value nick="vertical" value="1"/><value nick="horizontal" value="2"/></enum>
  <schema id="org.gnome.desktop.interface" path="/org/gnome/desktop/interface/">
    <key name="gtk-theme" type="s"><default>'Adwaita'</default></key>
    <key name="icon-theme" type="s"><default>'Adwaita'</default></key>
    <key name="font-name" type="s"><default>'Adwaita Sans 11'</default></key>
    <key name="document-font-name" type="s"><default>'Adwaita Sans 11'</default></key>
    <key name="monospace-font-name" type="s"><default>'Adwaita Mono 11'</default></key>
    <key name="color-scheme" enum="scheme"><default>'default'</default></key>
  </schema>
  <schema id="org.gnome.desktop.background" path="/org/gnome/desktop/background/">
    <key name="picture-uri" type="s"><default>'file:///usr/share/backgrounds/gnome/adwaita-l.jxl'</default></key>
    <key name="picture-uri-dark" type="s"><default>'file:///usr/share/backgrounds/gnome/adwaita-d.jxl'</default></key>
    <key name="picture-options" enum="style"><default>'zoom'</default></key>
    <key name="primary-color" type="s"><default>'#023c88'</default></key>
    <key name="secondary-color" type="s"><default>'#5789ca'</default></key>
    <key name="color-shading-type" enum="shading"><default>'solid'</default></key>
  </schema>
  <schema id="org.gnome.gnome-flashback" path="/org/gnome/gnome-flashback/">
    <key name="root-background" type="b"><default>false</default></key>
  </schema>
</schemalist>
"#;

const REGOLITH_OVERRIDE: &str = "[org.gnome.gnome-flashback:Regolith]
root-background=true

[org.gnome.desktop.interface:Regolith]
gtk-theme=\"Ayu-Mirage-Dark\"
icon-theme=\"Adwaita\"

[org.gnome.desktop.background:Regolith]
picture-options=\"none\"
primary-color=\"#323A4C\"
color-shading-type=\"solid\"

[org.gnome.desktop.interface:Regolith-Wayland]
gtk-theme=\"Ayu-Mirage-Dark\"
icon-theme=\"Adwaita\"
";

const DEFAULT_LOOK: &str = "regolith.look: default
gtk.theme_name: Adwaita-dark
gtk.icon_theme_name: hicolor
gtk.color_scheme: prefer-dark
gtk.font_name: Bitstream Vera Sans 11
gtk.document_font_name: Sans 11
gtk.monospace_font_name: BitstromWera Nerd Font 12
regolith.wallpaper.file:
regolith.wallpaper.options:
regolith.wallpaper.color.primary: #9A9996
regolith.wallpaper.color.secondary: #B8B8B8
regolith.wallpaper.color.shading.type: vertical
regolith.look.loader: /usr/share/regolith-look/default_loader.sh
";

/// What the default look writes, as user database values.
fn applied() -> Vec<(&'static str, &'static str)> {
    vec![
        ("/org/gnome/desktop/interface/gtk-theme", "Adwaita-dark"),
        ("/org/gnome/desktop/interface/icon-theme", "hicolor"),
        (
            "/org/gnome/desktop/interface/font-name",
            "Bitstream Vera Sans 11",
        ),
        ("/org/gnome/desktop/interface/document-font-name", "Sans 11"),
        (
            "/org/gnome/desktop/interface/monospace-font-name",
            "BitstromWera Nerd Font 12",
        ),
        ("/org/gnome/desktop/interface/color-scheme", "prefer-dark"),
        ("/org/gnome/desktop/background/picture-options", "none"),
        ("/org/gnome/desktop/background/picture-uri", "none"),
        ("/org/gnome/desktop/background/primary-color", "#9A9996"),
        ("/org/gnome/desktop/background/secondary-color", "#B8B8B8"),
        (
            "/org/gnome/desktop/background/color-shading-type",
            "vertical",
        ),
    ]
}

fn stanza(name: &str) -> String {
    format!(
        "Package: {name}\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.0-1regolith-resolute\n\n"
    )
}

/// Both sessions with the default look; `flags` makes the flags
/// directory; `user` is the user database.
fn system(flags: bool, user: &[(&str, &str)]) -> TempTree {
    let tree = TempTree::new();
    let mut status = String::new();
    for name in [
        "regolith-session-common",
        "regolith-session-flashback",
        "regolith-session-sway",
        "regolith-look-default",
    ] {
        status.push_str(&stanza(name));
    }
    tree.file(&format!("{DIR}/gschemas.compiled"), "")
        .file(&format!("{DIR}/org.gnome.gschema.xml"), SCHEMAS)
        .file(OVERRIDE, REGOLITH_OVERRIDE)
        .file("/var/lib/dpkg/status", status)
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
            "[GNOME Session]\nRequiredComponents=gnome-flashback;regolith-x11;\n",
        )
        .file(
            "/usr/share/gnome-session/sessions/regolith-wayland.session",
            "[GNOME Session]\nRequiredComponents=regolith-wayland;\n",
        )
        .file(LOOK, DEFAULT_LOOK)
        .file(DEFAULT_LOADER, "load_look() { :; }\n")
        .file("/usr/share/themes/Adwaita-dark/gtk-3.0/gtk.css", "")
        .file("/usr/share/icons/hicolor/index.theme", "[Icon Theme]\n")
        .file(
            "/etc/regolith/i3/config",
            "include ~/.config/regolith3/i3/config.d/*\n",
        )
        .file(
            "/etc/regolith/sway/config",
            "include ~/.config/regolith3/sway/config.d/*\nexec_always --no-startup-id /usr/bin/regolith-set-swaybg\n",
        )
        .dir(&format!("{HOME}/.config/regolith3"));
    if flags {
        tree.dir(&format!("{HOME}/.config/regolith3/flags"));
    }
    let values: Vec<(&str, Vec<u8>)> = user
        .iter()
        .map(|(p, v)| (*p, variant(&Value::String((*v).into()))))
        .collect();
    tree.file(USER_DB, gvdb(&values, &[]));
    tree
}

/// The applied values with some replaced or added.
fn with(changes: &[(&'static str, &'static str)]) -> Vec<(&'static str, &'static str)> {
    let mut values = applied();
    for (path, value) in changes {
        values.retain(|(p, _)| p != path);
        values.push((path, value));
    }
    values
}

fn context(tree: &TempTree) -> Context {
    let mut cx = Context::new(RootFs::new(tree.root()).unwrap());
    cx.home = Some(HOME.into());
    cx
}

fn proposals(tree: &TempTree, check: &dyn Check) -> Vec<Proposal> {
    check.fixes(&context(tree)).unwrap()
}

/// (severity, sessions, first words of the first evidence note) of each
/// finding.
fn summary(found: &[Proposal]) -> Vec<(Severity, Vec<Session>, String)> {
    found
        .iter()
        .map(|p| {
            (
                p.finding.severity,
                p.finding.sessions.clone(),
                p.finding.evidence[0].note.clone().unwrap_or_default(),
            )
        })
        .collect()
}

#[test]
fn a_healthy_system_reports_nothing() {
    for (flags, user) in [(true, applied()), (false, Vec::new())] {
        let tree = system(flags, &user);
        for check in checks() {
            assert_eq!(
                check.run(&context(&tree)).unwrap(),
                [],
                "{:?}",
                check.info().id
            );
        }
    }
}

#[test]
fn nothing_without_a_home() {
    let tree = system(true, &[]);
    let cx = Context::new(RootFs::new(tree.root()).unwrap());
    for check in checks() {
        assert_eq!(check.run(&cx).unwrap(), []);
    }
}

#[test]
fn a_look_that_never_reached_gnome() {
    let tree = system(true, &[]);
    let found = proposals(&tree, &NotApplied);
    let keys: Vec<(Severity, Vec<Session>, String)> = summary(&found);
    assert_eq!(
        keys,
        [
            (
                Severity::Warning,
                vec![Session::I3],
                "org.gnome.desktop.interface gtk-theme = 'Ayu-Mirage-Dark'".to_owned()
            ),
            (
                Severity::Warning,
                vec![Session::I3],
                "org.gnome.desktop.interface icon-theme = 'Adwaita'".into()
            ),
            (
                Severity::Warning,
                vec![Session::I3, Session::Sway],
                "org.gnome.desktop.interface font-name = 'Adwaita Sans 11'".into()
            ),
            (
                Severity::Warning,
                vec![Session::I3, Session::Sway],
                "org.gnome.desktop.interface document-font-name = 'Adwaita Sans 11'".into()
            ),
            (
                Severity::Warning,
                vec![Session::I3, Session::Sway],
                "org.gnome.desktop.interface monospace-font-name = 'Adwaita Mono 11'".into()
            ),
            (
                Severity::Warning,
                vec![Session::I3, Session::Sway],
                "org.gnome.desktop.interface color-scheme = 'default'".into()
            ),
            (
                Severity::Warning,
                vec![Session::Sway],
                "org.gnome.desktop.interface gtk-theme = 'Ayu-Mirage-Dark'".into()
            ),
            (
                Severity::Warning,
                vec![Session::Sway],
                "org.gnome.desktop.interface icon-theme = 'Adwaita'".into()
            ),
        ]
    );
    let first = &found[0].finding;
    assert_eq!(first.evidence[0].path.as_deref(), Some(OVERRIDE));
    assert_eq!(first.evidence[0].line, Some(5));
    assert_eq!(first.evidence[1].path.as_deref(), Some(LOOK));
    assert_eq!(first.evidence[1].line, Some(2));
    assert_eq!(
        first.evidence[1].note.as_deref(),
        Some("gtk.theme_name: Adwaita-dark")
    );
    match &found[0].repair {
        Repair::Command(c) => {
            assert_eq!(c.command, SET_ADWAITA_DARK);
            assert_eq!(
                c.undo.as_deref(),
                Some("gsettings reset org.gnome.desktop.interface gtk-theme")
            );
        }
        other => panic!("{other:?}"),
    }
    // No flags (or flags that lead nowhere): the next login applies it.
    let tree = system(false, &[]);
    assert_eq!(proposals(&tree, &NotApplied), []);
    tree.link(&format!("{HOME}/.config/regolith3/flags"), "/nowhere");
    assert_eq!(proposals(&tree, &NotApplied), []);
    std::fs::remove_file(tree.path(&format!("{HOME}/.config/regolith3/flags"))).unwrap();
    tree.file(&format!("{HOME}/.config/regolith3/flags"), "");
    assert_eq!(proposals(&tree, &NotApplied).len(), 8);
}

#[test]
fn a_value_someone_chose_is_info() {
    let tree = system(
        true,
        &with(&[("/org/gnome/desktop/interface/gtk-theme", "Sweet-Dark")]),
    );
    tree.file(&format!("{HOME}/.themes/Sweet-Dark/gtk-3.0/gtk.css"), "");
    let found = proposals(&tree, &NotApplied);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].finding.severity, Severity::Info);
    assert_eq!(found[0].finding.sessions, [Session::I3, Session::Sway]);
    assert_eq!(found[0].finding.evidence[0].path.as_deref(), Some(USER_DB));
    match &found[0].repair {
        Repair::Command(c) => {
            assert_eq!(c.command, SET_ADWAITA_DARK);
            assert_eq!(
                c.undo.as_deref(),
                Some("gsettings set org.gnome.desktop.interface gtk-theme ''\\''Sweet-Dark'\\'''")
            );
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn dark_mode_is_left_to_look_003() {
    let tree = system(
        true,
        &with(&[("/org/gnome/desktop/interface/color-scheme", "default")]),
    );
    assert_eq!(proposals(&tree, &NotApplied), []);
}

#[test]
fn sessions_whose_looks_disagree_get_no_command() {
    // Only i3 decodes Xlib's escapes: i3 expects 'Other', sway the text
    // as stored.
    let tree = system(true, &applied());
    tree.file(
        &format!("{HOME}/.config/regolith3/Xresources"),
        "gtk.theme_name: Oth\\145r\n",
    );
    tree.file("/usr/share/themes/Other/gtk-3.0/gtk.css", "");
    let found = proposals(&tree, &NotApplied);
    assert_eq!(found.len(), 2, "{found:#?}");
    assert_eq!(found[0].finding.sessions, [Session::I3]);
    assert_eq!(found[1].finding.sessions, [Session::Sway]);
    assert!(found.iter().all(|p| p.repair == Repair::None));
    assert!(
        found[0]
            .finding
            .message
            .contains("sway look sets 'Oth\\\\145r'"),
        "{}",
        found[0].finding.message
    );
    assert!(
        found[1].finding.message.contains("i3 look sets 'Other'"),
        "{}",
        found[1].finding.message
    );
}

#[test]
fn a_theme_that_is_not_installed_gets_no_command() {
    let tree = system(true, &applied());
    std::fs::remove_dir_all(tree.path("/usr/share/themes/Adwaita-dark")).unwrap();
    tree.file(
        &format!("{HOME}/.config/regolith3/Xresources"),
        "gtk.theme_name: Gone\n",
    );
    let found = proposals(&tree, &NotApplied);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].repair, Repair::None);
}

#[test]
fn a_wallpaper_chosen_in_gnome() {
    let tree = system(
        true,
        &with(&[
            (
                "/org/gnome/desktop/background/picture-uri",
                "file:///home/user/Pictures/mine.jpg",
            ),
            (
                "/org/gnome/desktop/background/picture-uri-dark",
                "file:///home/user/Pictures/mine.jpg",
            ),
            ("/org/gnome/desktop/background/picture-options", "zoom"),
        ]),
    );
    tree.file(&format!("{HOME}/Pictures/mine.jpg"), "jpg");
    let found = proposals(&tree, &Wallpaper);
    assert_eq!(found.len(), 1, "{found:#?}");
    let finding = &found[0].finding;
    assert_eq!(finding.sessions, [Session::I3, Session::Sway]);
    assert!(finding.message.contains("next runs"), "{}", finding.message);
    let Repair::Edits(edits) = &found[0].repair else {
        panic!("{:?}", found[0].repair);
    };
    let lines: Vec<&Edit> = edits.iter().map(|e| &e.edit).collect();
    assert_eq!(
        lines,
        [
            &Edit::Append {
                line: b"regolith.wallpaper.file: /home/user/Pictures/mine.jpg\n".to_vec()
            },
            &Edit::Append {
                line: b"regolith.wallpaper.options: zoom\n".to_vec()
            },
        ]
    );
    // Without flags, i3 replaces it at the next login.
    std::fs::remove_dir(tree.path(&format!("{HOME}/.config/regolith3/flags"))).unwrap();
    let found = proposals(&tree, &Wallpaper);
    assert!(found[0].finding.message.contains("next login"));
    // An existing line is changed in place; a preprocessor line leaves the
    // change to the user.
    tree.file(
        &format!("{HOME}/.config/regolith3/Xresources"),
        "regolith.wallpaper.file: /old.jpg\nregolith.wallpaper.options: zoom\n",
    );
    let found = proposals(&tree, &Wallpaper);
    let Repair::Edits(edits) = &found[0].repair else {
        panic!("{:?}", found[0].repair);
    };
    assert!(matches!(&edits[0].edit, Edit::Splice { range, .. } if *range == (0..33)));
    tree.file(
        &format!("{HOME}/.config/regolith3/Xresources"),
        "#include \"x\"\n",
    );
    assert_eq!(proposals(&tree, &Wallpaper)[0].repair, Repair::None);
}

#[test]
fn a_shared_wallpaper_fix_edits_each_sessions_user_resources() {
    const PICTURE_URI: &str = concat!(
        "file://",
        "/home/user",
        "/.local/share/backgrounds/mine.jpg"
    );
    let home = "/home/user";
    let i3_home = format!("{home}/.config-i3");
    let sway_home = format!("{home}/.config-sway");
    let mine = PICTURE_URI.strip_prefix("file://").unwrap();
    let old = format!("{home}/.local/share/backgrounds/old.jpg");
    let tree = system(
        false,
        &with(&[
            ("/org/gnome/desktop/background/picture-uri", PICTURE_URI),
            (
                "/org/gnome/desktop/background/picture-uri-dark",
                PICTURE_URI,
            ),
            ("/org/gnome/desktop/background/picture-options", "zoom"),
        ]),
    );
    let i3 = format!("{i3_home}/regolith3/Xresources");
    let sway = format!("{sway_home}/regolith3/Xresources");
    tree.file(mine, "jpg")
        .file(&old, "jpg")
        .file(
            "/home/user/.profile",
            format!("export XDG_CONFIG_HOME={sway_home}\n"),
        )
        .file(
            "/home/user/.xsessionrc",
            format!("export XDG_CONFIG_HOME={i3_home}\n"),
        )
        .file(&i3, format!("regolith.wallpaper.file: {old}\n"))
        .dir("/etc/X11/Xsession.d");
    let found = proposals(&tree, &Wallpaper);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert_eq!(found[0].finding.sessions, [Session::I3, Session::Sway]);
    let Repair::Edits(edits) = &found[0].repair else {
        panic!("{:?}", found[0].repair);
    };
    assert_eq!(
        edits.iter().map(|e| e.path.as_str()).collect::<Vec<_>>(),
        [i3.as_str(), i3.as_str(), sway.as_str(), sway.as_str()]
    );
    let resource = format!("regolith.wallpaper.file: {mine}");
    let resource_line = format!("{resource}\n");
    assert!(matches!(&edits[0].edit, Edit::Splice { with, .. }
        if with == resource.as_bytes()));
    assert!(matches!(&edits[2].edit, Edit::Append { line }
        if line == resource_line.as_bytes()));
    let summary = &found[0].finding.fixes[0].summary;
    assert!(summary.contains("~/.config-i3/regolith3/Xresources"));
    assert!(summary.contains("~/.config-sway/regolith3/Xresources"));
}

#[test]
fn the_same_picture_spelled_another_way_is_shown() {
    let tree = system(
        true,
        &with(&[
            (
                "/org/gnome/desktop/background/picture-uri",
                "file:///home/user/Pictures/it's%20(1).jpg",
            ),
            (
                "/org/gnome/desktop/background/picture-uri-dark",
                "file:///home/user/Pictures/it%27s%20%281%29.jpg",
            ),
            ("/org/gnome/desktop/background/picture-options", "wallpaper"),
        ]),
    );
    tree.file(&format!("{HOME}/Pictures/it's (1).jpg"), "jpg");
    tree.file(
        &format!("{HOME}/.config/regolith3/Xresources"),
        "regolith.wallpaper.file: ~/Pictures/it's (1).jpg\n",
    );
    assert_eq!(proposals(&tree, &Wallpaper), []);
}

#[test]
fn wallpaper_programs_drawn_over() {
    let tree = system(true, &applied());
    tree.file(
        &format!("{HOME}/.config/regolith3/sway/config.d/50_bg"),
        "output * bg ~/x.png fill\n",
    );
    tree.file(
        &format!("{HOME}/.config/regolith3/i3/config.d/50_bg"),
        "exec --no-startup-id nitrogen --restore\n",
    );
    let found = proposals(&tree, &Wallpaper);
    let tuples: Vec<(Vec<Session>, Option<String>, Option<u32>)> = found
        .iter()
        .map(|p| {
            (
                p.finding.sessions.clone(),
                p.finding.evidence[0].path.clone(),
                p.finding.evidence[0].line,
            )
        })
        .collect();
    assert_eq!(
        tuples,
        [
            (
                vec![Session::I3],
                Some(format!("{HOME}/.config/regolith3/i3/config.d/50_bg")),
                Some(1)
            ),
            (
                vec![Session::Sway],
                Some(format!("{HOME}/.config/regolith3/sway/config.d/50_bg")),
                Some(1)
            ),
        ]
    );
    assert_eq!(
        found[1].finding.evidence[1].path.as_deref(),
        Some("/etc/regolith/sway/config")
    );
    // Neither a file nor a colour in the resources: sway leaves the
    // background alone.
    tree.file(
        &format!("{HOME}/.config/regolith3/Xresources"),
        "regolith.wallpaper.color.primary:\n",
    );
    let found = proposals(&tree, &Wallpaper);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].finding.sessions, [Session::I3]);
}

#[test]
fn a_picture_saved_over_a_package_file() {
    let picture = "/usr/share/backgrounds/regolith/pic.png";
    let tree = system(true, &applied());
    tree.file(picture, "edited");
    tree.file(
        "/var/lib/dpkg/info/regolith-look-default.list",
        format!("/usr/share/backgrounds/regolith\n{picture}\n"),
    );
    tree.file(
        "/var/lib/dpkg/info/regolith-look-default.md5sums",
        "0123456789abcdef0123456789abcdef  usr/share/backgrounds/regolith/pic.png\n",
    );
    tree.file(
        &format!("{HOME}/.config/regolith3/Xresources"),
        format!("regolith.wallpaper.file: {picture}\n"),
    );
    let found = proposals(&tree, &Wallpaper);
    let packaged: Vec<&Proposal> = found
        .iter()
        .filter(|p| p.finding.evidence[0].package.is_some())
        .collect();
    assert_eq!(packaged.len(), 1, "{found:#?}");
    assert_eq!(packaged[0].finding.sessions, [Session::Sway]);
    assert_eq!(
        packaged[0].finding.evidence[0].package.as_deref(),
        Some("regolith-look-default")
    );
}

#[test]
fn a_plain_gnome_session_keeps_the_look() {
    let tree = system(true, &applied());
    tree.file(
        "/usr/share/wayland-sessions/ubuntu.desktop",
        "[Desktop Entry]\nName=Ubuntu\nDesktopNames=ubuntu;GNOME\n",
    );
    tree.file(
        "/usr/share/xsessions/pop.desktop",
        "[Desktop Entry]\nName=Pop\nDesktopNames=pop:GNOME\n",
    );
    tree.file(
        &format!("{DIR}/10_ubuntu-settings.gschema.override"),
        "[org.gnome.desktop.interface:ubuntu]\ngtk-theme=\"Yaru\"\n\n[org.gnome.desktop.interface:pop]\ngtk-theme=\"Pop\"\n",
    );
    let found = proposals(&tree, &GnomeKeepsLook);
    let messages: Vec<&str> = found.iter().map(|p| p.finding.message.as_str()).collect();
    // Pop's own theme, Ubuntu's own theme, then the keys both sessions take
    // from the schema defaults.
    assert_eq!(found.len(), 2 + 10, "{messages:#?}");
    assert!(messages[0].contains("Pop") && messages[0].contains("'Pop'"));
    assert!(messages[1].contains("Ubuntu") && messages[1].contains("'Yaru'"));
    assert!(messages[2].contains("Pop and Ubuntu"));
    assert!(found.iter().all(|p| p.finding.sessions == [Session::Gnome]
        && p.finding.severity == Severity::Info
        && p.repair == Repair::None));
    let first = &found[0].finding;
    assert_eq!(first.evidence[0].path.as_deref(), Some(USER_DB));
    assert_eq!(first.evidence[1].path.as_deref(), Some(LOOK));
    assert_eq!(
        first.evidence[2].path.as_deref(),
        Some("/usr/share/glib-2.0/schemas/10_ubuntu-settings.gschema.override")
    );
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
