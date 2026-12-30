use super::*;
use doctor_core::testutil::{TempTree, gvdb, variant};
use doctor_core::{Check, Context, Finding, RootFs};

const HOME: &str = "/home/user";
const SWAY_CONFIG: &str = "/home/user/.config/regolith3/sway/config.d/65_outputs";
const USER_DB: &str = "/home/user/.config/dconf/user";
const RECORD: &str = "/home/user/.local/state/regolith/xft-dpi-text-scaling-factor";
const XRES: &str = "/home/user/.Xresources";
const REGOLITH_XRES: &str = "/home/user/.config/regolith3/Xresources";
const LOADER: &str = "/usr/lib/regolith/regolith-load-xwayland-resources";
const ENV: &str = "/home/user/.config/environment.d/80-scale.conf";
const KANSHI: &str = "/home/user/.config/regolith3/kanshi/config";
const USER_MONITORS: &str = "/home/user/.config/monitors.xml";
const ADMIN_MONITORS: &str = "/etc/xdg/monitors.xml";
const I3_PACKAGE: &str = "Package: regolith-session-flashback\nStatus: install ok installed\nArchitecture: all\nVersion: 1\n\n";
const SWAY_PACKAGE: &str = "Package: regolith-session-sway\nStatus: install ok installed\nArchitecture: all\nVersion: 1\n\n";
const INTERFACE_SCHEMA: &str =
    "/usr/share/glib-2.0/schemas/org.gnome.desktop.interface.gschema.xml";
const SCHEMA_XML: &str = r#"<schemalist>
  <schema id="org.gnome.desktop.interface" path="/org/gnome/desktop/interface/">
    <key name="text-scaling-factor" type="d"><default>1.0</default></key>
    <key name="scaling-factor" type="u"><default>0</default></key>
  </schema>
</schemalist>"#;

fn tree() -> TempTree {
    let t = TempTree::new();
    t.dir(HOME)
        .file(
            "/var/lib/dpkg/status",
            format!("{I3_PACKAGE}{SWAY_PACKAGE}"),
        )
        .file("/etc/environment", "PATH=/usr/bin:/bin\n")
        .link(
            "/usr/lib/environment.d/99-environment.conf",
            "/etc/environment",
        )
        .file(
            "/usr/share/xsessions/regolith-x11.desktop",
            "[Desktop Entry]\nName=Regolith (i3)\n",
        )
        .file(
            "/usr/share/wayland-sessions/regolith-wayland.desktop",
            "[Desktop Entry]\nName=Regolith (sway)\n",
        )
        .file(
            "/etc/regolith/sway/config",
            "include /usr/share/regolith/sway/config.d/*\n\
             include ~/.config/regolith3/sway/config.d/*\n",
        )
        .file("/usr/share/glib-2.0/schemas/gschemas.compiled", "")
        .file(INTERFACE_SCHEMA, SCHEMA_XML);
    t
}

fn found(t: &TempTree, check: &dyn Check) -> Vec<Finding> {
    check.run(&context(t)).unwrap()
}

fn context(t: &TempTree) -> Context {
    let mut cx = Context::new(RootFs::new(t.root()).unwrap());
    cx.home = Some(HOME.into());
    cx
}

fn one(t: &TempTree, check: &dyn Check) -> Finding {
    let mut findings = found(t, check);
    assert_eq!(findings.len(), 1, "{findings:#?}");
    findings.pop().unwrap()
}

fn evidence(f: &Finding) -> Vec<(&str, Option<u32>, &str)> {
    f.evidence
        .iter()
        .map(|e| {
            (
                e.path.as_deref().unwrap(),
                e.line,
                e.note.as_deref().unwrap(),
            )
        })
        .collect()
}

fn user_factor(t: &TempTree, key: &str, value: Value) {
    let path = format!("/org/gnome/desktop/interface/{key}");
    t.file(USER_DB, gvdb(&[(&path, variant(&value))], &[]));
}

fn programs(t: &TempTree, paths: &[&str]) {
    for path in paths {
        t.script(path, "exit 0");
    }
}

#[test]
fn plain_numbers_have_digits_and_at_most_one_dot() {
    assert_eq!(plain_number("192"), Some(192.0));
    assert_eq!(plain_number("96."), Some(96.0));
    assert_eq!(plain_number("144.5"), Some(144.5));
    for text in [".99", "123x", "1.2.3", "", "PERSONAL_DPI", "-96", "+96"] {
        assert_eq!(plain_number(text), None, "{text}");
    }
}

#[test]
fn scales_are_positive_finite_numbers() {
    assert_eq!(scale_value("1.5"), Some(1.5));
    for text in ["0", "-2", "inf", "NaN", "not-a-scale"] {
        assert_eq!(scale_value(text), None, "{text}");
    }
}

#[test]
fn java_options_read_the_last_ui_scale() {
    assert_eq!(java_scale("-Dsun.java2d.uiScale=2"), Some(2.0));
    assert_eq!(java_scale("-Xmx1g -Dsun.java2d.uiScale=1.5x"), Some(1.5));
    assert_eq!(java_scale("-Dsun.java2d.uiScale=200%"), Some(2.0));
    assert_eq!(java_scale("-Dsun.java2d.uiScale=192dpi"), Some(2.0));
    assert_eq!(
        java_scale("-Dsun.java2d.uiScale=3 -Xmx1g -Dsun.java2d.uiScale=1.5x"),
        Some(1.5)
    );
    assert_eq!(java_scale("-Xmx1g"), None);
}

#[test]
fn screen_factor_lists_split_on_semicolons_and_name_schemes() {
    assert_eq!(screen_factors("2"), Some(false));
    assert_eq!(screen_factors("1"), None);
    assert_eq!(screen_factors("eDP-1=2"), Some(false));
    assert_eq!(screen_factors("eDP-1=1;HDMI-A-1=2"), Some(true));
    assert_eq!(screen_factors("eDP-1=1;HDMI-1=2"), Some(true));
    assert_eq!(screen_factors("eDP-1=2;HDMI-A-1=2"), Some(true));
    assert_eq!(screen_factors("eDP-1=1;HDMI-A-1=0.9"), None);
    assert_eq!(screen_factors("eDP-1=2,HDMI-A-1=2"), None);
    assert_eq!(screen_factors("unused ; eDP-1=2"), Some(false));
}

#[test]
fn toolkit_thresholds() {
    assert!(toolkit_effect("GDK_SCALE", "2").is_some());
    assert!(toolkit_effect("GDK_SCALE", "1").is_none());
    assert!(toolkit_effect("GDK_DPI_SCALE", "0.8").is_none());
    assert!(toolkit_effect("QT_FONT_DPI", "96").is_none());
    assert!(toolkit_effect("QT_FONT_DPI", "97").is_some());
    assert!(toolkit_effect("QT_AUTO_SCREEN_SCALE_FACTOR", "0").is_none());
    assert!(toolkit_effect("QT_ENABLE_HIGHDPI_SCALING", "0").is_none());
    assert!(toolkit_effect("_JAVA_OPTIONS", "-Dsun.java2d.uiScale=1").is_none());
}

#[test]
fn recorded_text_factor_needs_an_agreeing_user_value_and_pin() {
    let t = tree();
    user_factor(&t, "text-scaling-factor", Value::Double(1.5));
    assert!(found(&t, &ScalingTextFactor).is_empty());
    t.file(RECORD, "1.5\n");
    assert!(found(&t, &ScalingTextFactor).is_empty());
    t.file(XRES, "Xft.dpi: 144\n").file(RECORD, "1.25\n");
    assert!(found(&t, &ScalingTextFactor).is_empty());
    t.file(RECORD, "invalid\n");
    assert!(found(&t, &ScalingTextFactor).is_empty());
    t.file(RECORD, "1.5\n");

    let f = one(&t, &ScalingTextFactor);
    assert_eq!(f.severity, Severity::Warning);
    assert_eq!(f.sessions, SWAY);
    assert!(f.message.contains("native applications multiply it"));
    assert!(!f.message.contains("window titles"));
    assert_eq!(
        evidence(&f),
        [
            (USER_DB, None, "i3-dpi"),
            (XRES, Some(1), "Xft.dpi: 144"),
            (RECORD, None, "1.5"),
        ]
    );
    for marker in [
        "/usr/share/regolith/sway/config.d/41_text_scale",
        "/usr/bin/regolith-inputd",
    ] {
        t.file(marker, "regolith-inputd/text-scaling.json");
        let followed = one(&t, &ScalingTextFactor);
        assert!(followed.message.contains("window titles and bar"));
        assert_eq!(followed.evidence, f.evidence);
        std::fs::remove_file(t.path(marker)).unwrap();
    }
    user_factor(&t, "text-scaling-factor", Value::Double(1.0));
    t.file(RECORD, "1\n");
    assert!(found(&t, &ScalingTextFactor).is_empty());
}

#[test]
fn doubled_scale_needs_the_loader_force_both_programs_and_an_upscale() {
    let t = tree();
    programs(&t, &["/usr/bin/xrdb", "/usr/bin/xrescat"]);
    t.file(XRES, "Xft.dpi: 192\n")
        .file(SWAY_CONFIG, "output DP-1 scale 2\n");
    assert!(found(&t, &ScalingDoubled).is_empty());
    t.file(LOADER, "");
    let f = one(&t, &ScalingDoubled);
    assert_eq!(f.severity, Severity::Warning);
    assert_eq!(f.sessions, SWAY);
    assert_eq!(
        evidence(&f),
        [
            (XRES, Some(1), "doubled"),
            (SWAY_CONFIG, Some(1), "output DP-1 scale 2"),
        ]
    );
    t.file(REGOLITH_XRES, "wm.xwayland.mode: enable\n");
    assert!(found(&t, &ScalingDoubled).is_empty());
    t.file(REGOLITH_XRES, "wm.xwayland.mode: force\n");
    for program in ["/usr/bin/xrdb", "/usr/bin/xrescat"] {
        std::fs::remove_file(t.path(program)).unwrap();
        assert!(found(&t, &ScalingDoubled).is_empty(), "{program}");
        programs(&t, &[program]);
    }
    assert_eq!(evidence(&one(&t, &ScalingDoubled)), evidence(&f));
    t.file(XRES, "Xft.dpi: 96\n");
    assert!(found(&t, &ScalingDoubled).is_empty());
    t.file(XRES, "Xft.dpi: 192\n")
        .file(SWAY_CONFIG, "output DP-1 scale 1\n");
    assert!(found(&t, &ScalingDoubled).is_empty());
}

#[test]
fn doubled_scales_follow_resource_and_output_reading_order() {
    let t = tree();
    programs(&t, &["/usr/bin/xrdb", "/usr/bin/xrescat"]);
    let include = "/home/user/.config/regolith3/kanshi/extra";
    let saved = "/home/user/.config/regolith3/kanshi/profiles/desk";
    let pin = "/home/user/dpi";
    t.file(LOADER, "")
        .file("/home/user/.Xdefaults", "Xft.dpi: 120\n")
        .file(XRES, "#include \"dpi\"\nXft.dpi: DPI\n")
        .file(pin, "XTerm*background: black\nXft.dpi: 192\n")
        .file("/usr/bin/sway", "Cannot split all outputs.\nInvalid mirror source '%s'.\n")
        .file(
            "/usr/share/regolith/sway/config.d/45_outputs",
            "output Shipped scale 2\nexec_always kanshictl reload\n",
        )
        .file(
            SWAY_CONFIG,
            "output DP-2 scale 3\n\
             output DP-1 scale 2\n\
             output * scale 3\n\
             output DP-4 split Tile 100x100+0+0\n\
             output Tile scale 3\n\
             output DP-4 scale NaN\n\
             exec swaymsg output Loose scale 2\n",
        )
        .file(
            "/var/lib/dpkg/status",
            format!("{I3_PACKAGE}{SWAY_PACKAGE}Package: kanshi\nStatus: install ok installed\nArchitecture: all\nVersion: 1.9.0\n"),
        )
        .file(
            "/usr/lib/systemd/user/regolith-init-kanshi.service",
            "[Service]\nExecStart=/usr/bin/kanshi -c %h/.config/regolith3/kanshi/config\n",
        )
        .file(KANSHI, format!("include {include}\n"))
        .file(
            include,
            "profile dock {\n  output DP-2 enable scale 1\n  output HDMI-A-1 enable scale 3 scale 1.5\n  output DP-3 scale 2\n  output * enable scale 4\n  output DP-5 enable scale 0\n}\n",
        )
        .file(saved, "profile desk {\n  output \"Acme Panel A\" enable scale 2\n}\n");
    let findings = found(&t, &ScalingDoubled);
    let rows: Vec<_> = findings.iter().map(evidence).collect();
    assert_eq!(
        rows,
        [
            [
                (pin, Some(2), "doubled"),
                (SWAY_CONFIG, Some(2), "output DP-1 scale 2")
            ],
            [
                (pin, Some(2), "doubled"),
                (include, Some(3), "output HDMI-A-1 scale 1.5")
            ],
            [
                (pin, Some(2), "doubled"),
                (saved, Some(2), "output Acme Panel A scale 2")
            ],
        ]
    );
    let admin = "/etc/xdg/regolith3/Xresources";
    t.file(admin, "Xft.dpi: 168\n")
        .file(REGOLITH_XRES, "Xft.dpi: 172\nXft.dpi: 180\nXft.dpi: .5\n");
    let findings = found(&t, &ScalingDoubled);
    assert_eq!(findings.len(), 3);
    for f in &findings {
        assert!(f.message.contains("Xft.dpi of 180"));
        assert_eq!(evidence(f)[0], (REGOLITH_XRES, Some(2), "doubled"));
    }
    t.file(REGOLITH_XRES, "Xft.dpi: CUSTOM\n");
    assert_eq!(
        evidence(&found(&t, &ScalingDoubled)[0])[0],
        (admin, Some(1), "doubled")
    );
    t.file(
        "/var/lib/dpkg/status",
        format!("{I3_PACKAGE}{SWAY_PACKAGE}Package: kanshi\nStatus: install ok installed\nArchitecture: all\nVersion: 1.5.0\n"),
    );
    let legacy = found(&t, &ScalingDoubled);
    assert_eq!(legacy.len(), 3);
    assert_eq!(
        evidence(&legacy[1])[1],
        (include, Some(3), "output HDMI-A-1 scale 1.5")
    );
    assert_eq!(
        evidence(&legacy[2])[1],
        (saved, Some(2), "output Acme Panel A scale 2")
    );
    t.dir("/home/user/.config/regolith3/kanshi/profiles/subdir");
    t.file(
        "/home/user/.config/regolith3/kanshi/profiles/invalid",
        "unknown-directive\n",
    );
    t.file(KANSHI, format!("include {saved}\ninclude {saved}\n"));
    let included = found(&t, &ScalingDoubled);
    assert_eq!(included.len(), 3);
    assert_eq!(
        evidence(&included[2])[1],
        (saved, Some(2), "output Acme Panel A scale 2")
    );
    t.file(KANSHI, "unknown-directive\n");
    let refused = found(&t, &ScalingDoubled);
    assert_eq!(refused.len(), 3);
    assert_eq!(evidence(&included[2]), evidence(&refused[2]));
    assert!(
        refused[2]
            .message
            .contains("saved regolith-displayd profile")
    );
}

#[test]
fn shared_toolkit_variables_report_only_enlarging_values() {
    let t = tree();
    for (name, above, neutral) in [
        ("GDK_SCALE", "2", "1"),
        ("GDK_DPI_SCALE", "1.25", "0.8"),
        ("QT_SCALE_FACTOR", "1.5", "1"),
        ("QT_SCREEN_SCALE_FACTORS", "eDP-1=2", "eDP-1=1"),
        ("QT_FONT_DPI", "97", "96"),
        ("ELM_SCALE", "1.1", "1"),
        (
            "_JAVA_OPTIONS",
            "-Dsun.java2d.uiScale=200%",
            "-Dsun.java2d.uiScale=100%",
        ),
        (
            "JDK_JAVA_OPTIONS",
            "-Dsun.java2d.uiScale=192dpi",
            "-Dsun.java2d.uiScale=96dpi",
        ),
    ] {
        t.file(ENV, format!("{name}={above}\n"));
        let f = one(&t, &ScalingToolkit);
        assert_eq!(f.severity, Severity::Warning);
        assert_eq!(f.sessions, BOTH);
        assert!(f.message.contains(&format!("{name}={above}")));
        assert_eq!(evidence(&f), [(ENV, Some(1), "both-sessions")]);
        t.file(ENV, format!("{name}={neutral}\n"));
        assert!(found(&t, &ScalingToolkit).is_empty(), "{name}");
    }
    t.file(
        ENV,
        "QT_AUTO_SCREEN_SCALE_FACTOR=0\nQT_ENABLE_HIGHDPI_SCALING=0\n",
    )
    .file("/home/user/.config/regolith3/i3/env", "GDK_SCALE=2\n");
    assert!(found(&t, &ScalingToolkit).is_empty());
    t.file(ENV, "GDK_SCALE=2\n");
    t.file("/home/user/.xprofile", "GDK_SCALE=2\n");
    assert!(found(&t, &ScalingToolkit).is_empty());
    t.file("/home/user/.xprofile", "export GDK_SCALE=$(choose-scale)\n");
    assert!(found(&t, &ScalingToolkit).is_empty());
}

#[test]
fn toolkit_screen_factors_report_the_name_mismatch_once() {
    let t = tree();
    for value in ["HDMI-A-1=2", "HDMI-1=2", "eDP-1=2;HDMI-A-1=2"] {
        t.file(ENV, format!("QT_SCREEN_SCALE_FACTORS={value}\n"));
        let f = one(&t, &ScalingToolkit);
        assert!(f.message.contains(value));
        assert_eq!(evidence(&f), [(ENV, Some(1), "output-names")]);
    }
    for value in ["HDMI-A-1=1", "HDMI-1=1", "eDP-1=2,HDMI-A-1=2"] {
        t.file(ENV, format!("QT_SCREEN_SCALE_FACTORS={value}\n"));
        assert!(found(&t, &ScalingToolkit).is_empty(), "{value}");
    }
}

fn monitor(connector: &str, scale: u32) -> String {
    format!(
        r#"<monitors version="2">
<configuration><layoutmode>physical</layoutmode>
<logicalmonitor><x>0</x><y>0</y><scale>{scale}</scale><primary>yes</primary><monitor><monitorspec><connector>{connector}</connector><vendor>ACM</vendor><product>Panel</product><serial>123</serial></monitorspec><mode><width>1920</width><height>1080</height><rate>60</rate></mode></monitor></logicalmonitor>
</configuration>
</monitors>
"#
    )
}

#[test]
fn a_sway_scale_is_shared_when_x11_has_a_global_monitor_or_dpi_scale() {
    let t = tree();
    t.file(SWAY_CONFIG, "output DP-1 scale 2\n")
        .file(USER_MONITORS, monitor("DP-1", 1))
        .file(ADMIN_MONITORS, monitor("DP-1", 1));
    for factor in [0, 1] {
        user_factor(&t, "scaling-factor", Value::Uint32(factor));
        let f = one(&t, &ScalingOneSession);
        assert_eq!(f.severity, Severity::Warning);
        assert_eq!(f.sessions, BOTH);
        assert!(f.message.contains(&format!("scaling-factor is {factor}")));
        let entries = evidence(&f);
        assert_eq!(entries[0], (SWAY_CONFIG, Some(1), "one-session"));
        assert_eq!(entries[1].0, USER_DB);
        assert_eq!(entries[2].0, USER_MONITORS);
        assert_eq!(entries[3].0, ADMIN_MONITORS);
        assert_eq!(entries.len(), 4);
    }
    user_factor(&t, "scaling-factor", Value::Uint32(2));
    assert!(found(&t, &ScalingOneSession).is_empty());
    user_factor(&t, "scaling-factor", Value::Uint32(0));
    for store in [USER_MONITORS, ADMIN_MONITORS] {
        t.file(store, monitor("DP-1", 2));
        assert!(found(&t, &ScalingOneSession).is_empty(), "{store}");
        t.file(store, monitor("DP-1", 1));
    }
    t.file(XRES, "Xft.dpi: 96\n");
    assert_eq!(found(&t, &ScalingOneSession).len(), 1);
    t.file(XRES, "Xft.dpi: 97\n");
    assert!(found(&t, &ScalingOneSession).is_empty());
}

#[test]
fn x11_scales_require_a_matching_sway_scale_but_a_pin_alone_is_quiet() {
    let t = tree();
    t.file(XRES, "Xft.dpi: 192\n");
    assert!(found(&t, &ScalingOneSession).is_empty());
    user_factor(&t, "scaling-factor", Value::Uint32(2));
    let f = one(&t, &ScalingOneSession);
    assert!(f.message.contains("scaling-factor is 2"));
    assert_eq!(evidence(&f), [(USER_DB, None, "one-session")]);
    user_factor(&t, "scaling-factor", Value::Uint32(1));
    for store in [USER_MONITORS, ADMIN_MONITORS] {
        t.file(store, monitor("DP-1", 2))
            .file(SWAY_CONFIG, "output DP-1 scale 1\noutput DP-2 scale 2\n");
        let f = one(&t, &ScalingOneSession);
        assert!(f.message.contains("connector DP-1 a scale of 2"));
        assert_eq!(evidence(&f), [(store, Some(3), "one-session")]);
        t.file(SWAY_CONFIG, "output DP-1 scale 2\n");
        assert!(found(&t, &ScalingOneSession).is_empty(), "{store}");
        t.file(store, monitor("DP-1", 1));
    }
}

#[test]
fn monitor_stores_keep_one_copy_of_the_user_file_and_ignore_malformed_scales() {
    let t = tree();
    t.file(
        "/var/lib/dpkg/status",
        format!("{I3_PACKAGE}{SWAY_PACKAGE}Package: gnome-flashback\nStatus: install ok installed\nArchitecture: all\nVersion: 3.58.0\n"),
    )
    .file(
        "/home/user/.xprofile",
        "export XDG_CONFIG_DIRS=/home/user/.config:/etc/xdg\n",
    )
    .file(USER_MONITORS, monitor("DP-1", 2))
    .file(ADMIN_MONITORS, "<monitors version=\"2\">");
    let f = one(&t, &ScalingOneSession);
    assert_eq!(evidence(&f), [(USER_MONITORS, Some(3), "one-session")]);
    t.file(SWAY_CONFIG, "output DP-1 scale 2\noutput DP-2 scale 2\n");
    let f = one(&t, &ScalingOneSession);
    assert_eq!(
        evidence(&f),
        [
            (SWAY_CONFIG, Some(2), "one-session"),
            (
                USER_MONITORS,
                None,
                "the X11 session's saved monitor configuration"
            ),
            (
                ADMIN_MONITORS,
                None,
                "the X11 session's saved monitor configuration"
            ),
        ]
    );
    let xml = monitor("DP-1", 2).replace('\n', "");
    let (header, configs) = xml.split_once("<configuration>").unwrap();
    let config = configs.strip_suffix("</monitors>").unwrap();
    t.file(
        USER_MONITORS,
        format!("{header}<configuration>{config}<configuration>{config}</monitors>"),
    )
    .file(SWAY_CONFIG, "");
    assert_eq!(
        evidence(&one(&t, &ScalingOneSession)),
        [(USER_MONITORS, Some(1), "one-session")]
    );
    t.file(
        "/var/lib/dpkg/status",
        format!("{I3_PACKAGE}{SWAY_PACKAGE}"),
    );
    assert!(found(&t, &super::super::MonitorsRefused).is_empty());
}

#[test]
fn fractional_and_differing_scales_name_started_x11_programs() {
    let t = tree();
    std::fs::remove_file(t.path("/usr/share/xsessions/regolith-x11.desktop")).unwrap();
    t.file("/var/lib/dpkg/status", SWAY_PACKAGE)
        .file(SWAY_CONFIG, "output DP-1 scale 1.5\nexec xclip\n");
    assert!(found(&t, &ScalingOneSession).is_empty());
    programs(&t, &["/usr/bin/xclip", "/usr/bin/stalonetray"]);
    let f = one(&t, &ScalingOneSession);
    assert_eq!(f.severity, Severity::Info);
    assert_eq!(f.sessions, SWAY);
    assert!(f.message.contains("a fractional scale"));
    assert_eq!(
        evidence(&f),
        [
            (SWAY_CONFIG, Some(1), "x11-blurry"),
            (SWAY_CONFIG, Some(2), "starts xclip")
        ]
    );
    t.file(
        "/usr/share/regolith/sway/config.d/85_polkit",
        "exec env GDK_BACKEND=x11 mate-polkit\n",
    )
    .file(
        SWAY_CONFIG,
        "output DP-1 scale 1.5\noutput DP-1 scale 2\nexec xclip\nexec swaybg\n",
    )
    .file(
        "/etc/xdg/autostart/clipboard.desktop",
        "[Desktop Entry]\nType=Application\nName=Clipboard\nExec=xclip\n",
    );
    programs(&t, &["/usr/bin/mate-polkit", "/usr/bin/swaybg"]);
    let f = one(&t, &ScalingOneSession);
    assert!(f.message.contains("sway starts xclip ("));
    assert!(f.message.contains("scale 1.5"));
    assert_eq!(
        evidence(&f),
        [
            (SWAY_CONFIG, Some(1), "x11-blurry"),
            (SWAY_CONFIG, Some(3), "starts xclip"),
            ("/etc/xdg/autostart/clipboard.desktop", None, "starts xclip"),
        ]
    );
    std::fs::remove_file(t.path("/etc/xdg/autostart/clipboard.desktop")).unwrap();
    let autostart = "/etc/xdg/autostart/tray.desktop";
    t.file(
        autostart,
        "[Desktop Entry]\nType=Application\nName=Tray\nExec=stalonetray\n",
    )
    .file(SWAY_CONFIG, "output DP-1 scale 2\noutput DP-2 scale 2\n");
    assert!(found(&t, &ScalingOneSession).is_empty());
    t.file(SWAY_CONFIG, "output DP-1 scale 2\noutput DP-2 scale 1\n");
    let f = one(&t, &ScalingOneSession);
    assert!(f.message.contains("a scale other outputs do not share"));
    assert_eq!(
        evidence(&f),
        [
            (SWAY_CONFIG, Some(1), "x11-blurry"),
            (autostart, None, "starts stalonetray")
        ]
    );
    t.file(
        autostart,
        "[Desktop Entry]\nType=Application\nName=Tray\nExec=stalonetray\nHidden=true\n",
    );
    assert!(found(&t, &ScalingOneSession).is_empty());
}

#[test]
fn scaling_readers_handle_missing_sessions_and_home() {
    let empty = TempTree::new();
    let cx = Context::new(RootFs::new(empty.root()).unwrap());
    let desktop = Desktop::load(&cx).unwrap();
    assert!(scale_sources(&desktop).unwrap().is_empty());
    assert!(!loader_runs(&desktop).unwrap());
    let monitors = saved_scales(&desktop).unwrap();
    assert!(monitors.files.is_empty() && monitors.scales.is_empty());

    let t = tree();
    t.file("/var/lib/dpkg/status", "")
        .file(SWAY_CONFIG, "output DP-1 scale 1.5\nexec xclip\n")
        .file(USER_MONITORS, monitor("DP-1", 2))
        .file(XRES, "Xft.dpi: 144\n");
    programs(&t, &["/usr/bin/xclip"]);
    let cx = context(&t);
    let desktop = Desktop::load(&cx).unwrap();
    let monitors = saved_scales(&desktop).unwrap();
    assert_eq!(monitors.files, [USER_MONITORS]);
    assert_eq!(monitors.scales[0].connector, "DP-1");
    assert!(found(&t, &ScalingOneSession).is_empty());
    assert!(found(&t, &ScalingToolkit).is_empty());
}

#[test]
fn text_factor_ignores_a_profile_without_a_user_database() {
    let t = tree();
    t.file("/etc/dconf/profile/user", "system-db:site\n")
        .file(XRES, "Xft.dpi: 144\n")
        .file(RECORD, "1.5\n");
    user_factor(&t, "text-scaling-factor", Value::Double(1.5));
    assert!(found(&t, &ScalingTextFactor).is_empty());
}

#[test]
fn settings_readers_require_numeric_scales() {
    let t = tree();
    t.file(
        INTERFACE_SCHEMA,
        SCHEMA_XML
            .replace("type=\"d\"><default>1.0", "type=\"s\"><default>'1.0'")
            .replace("type=\"u\"", "type=\"i\""),
    )
    .file(XRES, "Xft.dpi: 144\n")
    .file(RECORD, "1.5\n");
    user_factor(&t, "text-scaling-factor", Value::String("1.5".into()));
    assert!(found(&t, &ScalingTextFactor).is_empty());

    user_factor(&t, "scaling-factor", Value::Int32(2));
    let f = one(&t, &ScalingOneSession);
    assert_eq!(evidence(&f), [(USER_DB, None, "one-session")]);
    assert!(f.message.contains("scaling-factor is 2"));

    std::fs::remove_file(t.path(USER_DB)).unwrap();
    t.file(
        INTERFACE_SCHEMA,
        SCHEMA_XML.replace("type=\"u\"><default>0", "type=\"u\"><default>2"),
    );
    assert!(found(&t, &ScalingOneSession).is_empty());
}

#[test]
fn pinned_dpi_ignores_the_system_file_and_reads_a_duplicated_layer_once() {
    let t = tree();
    t.file("/etc/X11/Xresources/90-system", "Xft.dpi: 192\n")
        .file(
            "/home/user/.profile",
            "export XDG_CONFIG_DIRS=/home/user/.config:/etc/xdg\n",
        );
    let cx = context(&t);
    assert!(
        Layers::for_context(&cx, Session::Sway)
            .administrators
            .iter()
            .any(|dir| dir == "/home/user/.config/regolith3")
    );
    let desktop = Desktop::load(&cx).unwrap();
    assert_eq!(pinned_dpi(&desktop).unwrap(), None);
    t.file(REGOLITH_XRES, "Xft.dpi: 144\n");
    let desktop = Desktop::load(&cx).unwrap();
    assert_eq!(
        pinned_dpi(&desktop).unwrap(),
        Some(Pin {
            path: REGOLITH_XRES.into(),
            line: 1,
            text: "144".into(),
            value: 144.0,
        })
    );
}
