use super::*;

fn command(line: u32, text: &str) -> CommandLine {
    CommandLine {
        written: text.to_owned(),
        words: wm::program_words(text),
        path: "/home/user/.xprofile".to_owned(),
        line,
        source: Source::StartFile,
    }
}

fn words(list: &[&str]) -> Vec<String> {
    list.iter().map(|w| (*w).to_owned()).collect()
}

#[test]
fn geometries_need_all_six_fields() {
    assert_eq!(
        Geometry::parse("1720/400x1440/335+1720+0"),
        Some(Geometry {
            width: 1720,
            height: 1440,
            x: 1720,
            y: 0
        })
    );
    let signed = Geometry::parse("-10/1x20/2+-3+4").unwrap();
    assert_eq!((signed.width, signed.x), (-10, -3));
    assert_eq!(signed.rectangle(), None);
    assert_eq!(
        Geometry::parse("1720/400x1440/335+0+0")
            .and_then(Geometry::rectangle)
            .as_deref(),
        Some("1720x1440+0+0")
    );
    for text in [
        "1720x1440+0+0",
        "1720/400x1440/335+0",
        "1720/400x1440/335+0+0+",
        "1720/x1440/335+0+0",
        "auto",
    ] {
        assert_eq!(Geometry::parse(text), None, "{text}");
    }
}

#[test]
fn areas_survive_in_order_with_exact_deletes() {
    let lines = [
        command(
            1,
            "xrandr --setmonitor West auto DP-9 --setmonitor Scratch auto DP-8 --delmonitor Scratch",
        ),
        command(
            2,
            "xrandr --delmonitor west --setmonitor '*West' 1720/400x1440/335+0+0 DP-1",
        ),
        command(3, "xrandr --setmonitor Spare auto none"),
        command(4, "xrandr --setmonitor Wide auto DP-2,HDMI-2"),
        // A malformed operation makes the whole command do nothing.
        command(
            5,
            "xrandr --setmonitor Lost auto DP-3 --setmonitor Broken 12 DP-4",
        ),
        command(6, "xrandr --delmonitor Spare --output DP-1 --auto"),
        command(7, "echo --setmonitor Other auto DP-5"),
        command(8, "xrandr --delmonitor West --setmonitor Missing auto"),
        command(9, "xrandr --delmonitor West --delmonitor"),
    ];
    let areas = x11_areas(&lines);
    let summary: Vec<(&str, u32, Vec<&str>, bool)> = areas
        .iter()
        .map(|a| {
            (
                a.name.as_str(),
                a.line,
                a.outputs.iter().map(String::as_str).collect(),
                a.geometry.is_some(),
            )
        })
        .collect();
    assert_eq!(
        summary,
        [
            ("West", 2, vec!["DP-1"], true),
            ("Wide", 4, vec!["DP-2", "HDMI-2"], false),
        ]
    );
    assert!(touches_monitors(&lines[5].words));
    assert!(!touches_monitors(&lines[6].words));
    assert!(!touches_monitors(&[]));
}

#[test]
fn part_rectangles_are_plain_digits() {
    assert_eq!(
        Rect::parse("100x200+3+4"),
        Some(Rect {
            width: 100,
            height: 200,
            x: 3,
            y: 4
        })
    );
    let largest = format!("{MAX_NUMBER}x1+0+0");
    assert!(Rect::parse(&largest).is_some());
    let past = format!("{}x1+0+0", MAX_NUMBER + 1);
    for text in [
        "100x100+-1+0",
        "+100x100+0+0",
        "100x100+0+0x",
        "100x100+0",
        "100X100+0+0",
        "",
        past.as_str(),
    ] {
        assert_eq!(Rect::parse(text), None, "{text}");
    }
    let left = Rect::parse("100x100+0+0").unwrap();
    assert!(!left.overlaps(Rect::parse("100x100+100+0").unwrap()));
    assert!(left.overlaps(Rect::parse("100x100+99+99").unwrap()));
}

fn kind(output: &str, args: &[&str]) -> Option<&'static str> {
    judge_split(output, &words(args), false, None)
        .err()
        .map(|r| r.kind.word())
}

#[test]
fn each_refusal_and_its_precedence() {
    let cases: [(&str, &[&str], Option<&str>); 18] = [
        ("*", &["bare"], Some("all-outputs")),
        ("*", &["off"], Some("all-outputs")),
        ("DP-1", &["off"], None),
        ("DP-1", &["OFF"], None),
        ("DP-1", &[], Some("rectangle")),
        ("DP-1", &["A", "100x100+0+0", "B"], Some("rectangle")),
        ("DP-1", &["A", "100x100+-1+0"], Some("rectangle")),
        ("DP-1", &["scale", "0x0+0+0"], Some("trailing")),
        ("DP-1", &["First", "bad", "scale", "2"], Some("rectangle")),
        ("DP-1", &["*", "100x0+0+0"], Some("empty")),
        ("DP-1", &["Off", "0x0+0+0"], Some("empty")),
        ("off", &["OFF", "100x100+0+0"], Some("part-name")),
        ("DP-1", &["", "100x100+0+0"], Some("part-name")),
        ("DP-1", &["--", "100x100+0+0"], Some("part-name")),
        ("DP-3", &["dp-3", "100x100+0+0"], Some("self-name")),
        (
            "DP-3",
            &["Tile", "100x100+0+0", "tile", "100x100+40+0"],
            Some("duplicate"),
        ),
        (
            "DP-3",
            &["Tile", "100x100+0+0", "Other", "100x100+99+99"],
            Some("overlap"),
        ),
        (
            "DP-3",
            &["Tile", "100x100+0+0", "Other", "100x100+100+0"],
            None,
        ),
    ];
    for (output, args, expected) in cases {
        assert_eq!(kind(output, args), expected, "{output} {args:?}");
    }
    for word in SUBCOMMANDS {
        assert_eq!(
            kind("DP-1", &["Tile", "100x100+0+0", word, "2"]),
            Some("trailing"),
            "{word}"
        );
    }
    // Mirroring comes after the word count and before the parts.
    let place = Place {
        path: "/x".into(),
        line: 1,
    };
    let mirrored = Some((place, "output DP-3 mirror DP-4".to_owned()));
    let judged = |args: &[&str], inline: bool| {
        judge_split("DP-4", &words(args), inline, mirrored.as_ref())
            .err()
            .map(|r| r.kind.word())
    };
    assert_eq!(judged(&["Tile"], false), Some("rectangle"));
    assert_eq!(judged(&["Tile", "bad"], false), Some("mirror"));
    assert_eq!(judged(&["off"], false), None);
    assert_eq!(
        judge_split("DP-1", &words(&["T", "1x1+0+0"]), true, None)
            .err()
            .map(|r| r.kind.word()),
        Some("mirror")
    );
}

#[test]
fn modes_parse_in_each_written_form() {
    assert_eq!(mode_size(&["1920x1080"]), Some((1920, 1080)));
    assert_eq!(mode_size(&["1920x1080@60"]), Some((1920, 1080)));
    assert_eq!(mode_size(&["1920x1080@59.94Hz"]), Some((1920, 1080)));
    assert_eq!(
        mode_size(&["--custom", "2560x1440@75Hz"]),
        Some((2560, 1440))
    );
    assert_eq!(mode_size(&["1280", "1024"]), Some((1280, 1024)));
    for bad in [
        &["preferred"][..],
        &["1920x"],
        &["1920x1080@"],
        &["x1080"],
        &[],
    ] {
        assert_eq!(mode_size(bad), None, "{bad:?}");
    }
}

mod check {
    use doctor_core::testutil::TempTree;
    use doctor_core::{Check, Context, RootFs};

    use crate::display::{DivisionParity, SplitClients, SplitDormant, SplitRefused};

    const HOME: &str = "/home/user";
    const I3: &str = "/home/user/.config/regolith3/i3/config.d/65_areas";
    const SWAY: &str = "/home/user/.config/regolith3/sway/config.d/65_areas";
    const COMMON: &str = "/home/user/.config/regolith3/common-wm/config.d/65_areas";
    const MARKER: &str = "Cannot split all outputs.\nInvalid mirror source '%s'.\n";
    const KANSHI: &str = "/home/user/.config/regolith3/kanshi/config";

    fn tree() -> TempTree {
        let t = TempTree::new();
        let status: String = ["regolith-session-flashback", "regolith-session-sway"]
            .iter()
            .map(|p| {
                format!(
                    "Package: {p}\nStatus: install ok installed\nArchitecture: all\nVersion: 1\n\n"
                )
            })
            .collect();
        t.file("/var/lib/dpkg/status", status)
            .file(
                "/usr/share/xsessions/regolith-x11.desktop",
                "[Desktop Entry]\nName=Regolith (i3)\n",
            )
            .file(
                "/usr/share/wayland-sessions/regolith-wayland.desktop",
                "[Desktop Entry]\nName=Regolith (sway)\n",
            )
            .file("/usr/bin/sway", MARKER);
        for wm in ["i3", "sway"] {
            t.file(
                &format!("/etc/regolith/{wm}/config"),
                format!(
                    "include /usr/share/regolith/{wm}/config.d/*\n\
                     include ~/.config/regolith3/common-wm/config.d/*\n\
                     include ~/.config/regolith3/{wm}/config.d/*\n"
                ),
            );
        }
        t
    }

    fn with_kanshi(t: &TempTree, version: &str) {
        t.file(
            "/var/lib/dpkg/status",
            format!("Package: kanshi\nStatus: install ok installed\nArchitecture: all\nVersion: {version}\n\n"),
        )
        .file(
            "/usr/lib/systemd/user/regolith-init-kanshi.service",
            "[Service]\nExecStart=/usr/bin/kanshi -c %h/.config/regolith3/kanshi/config\n",
        )
        .file(
            "/usr/share/regolith/sway/config.d/81_gsd_integrations",
            "exec_always kanshictl reload\n",
        );
    }

    /// Session, `path:line kind` of the first evidence, severity, every
    /// later evidence entry as `path:line note`, and the fix.
    type Row = (String, String, String, Vec<String>, String);

    fn found(t: &TempTree, check: &dyn Check) -> Vec<Row> {
        let mut cx = Context::new(RootFs::new(t.root()).unwrap());
        cx.home = Some(HOME.into());
        check
            .run(&cx)
            .unwrap()
            .into_iter()
            .map(|f| {
                let place = |e: &doctor_core::Evidence| {
                    format!(
                        "{}:{} {}",
                        e.path.clone().unwrap_or_default(),
                        e.line.unwrap_or_default(),
                        e.note.clone().unwrap_or_default()
                    )
                };
                (
                    f.sessions[0].to_string(),
                    place(&f.evidence[0]),
                    format!("{:?}", f.severity),
                    f.evidence[1..].iter().map(place).collect(),
                    f.fixes
                        .iter()
                        .map(|x| x.summary.clone())
                        .collect::<Vec<_>>()
                        .join(" "),
                )
            })
            .collect()
    }

    fn firsts(rows: &[Row]) -> Vec<String> {
        rows.iter().map(|r| format!("{} {}", r.0, r.1)).collect()
    }

    fn sorted(rows: &[Row]) -> Vec<String> {
        let mut out = firsts(rows);
        out.sort();
        out
    }

    #[test]
    fn refusals_follow_sways_order_and_mirror_either_way() {
        let t = tree();
        t.file(
            SWAY,
            "output * split Tile 1x1+0+0\n\
             output DP-3 mirror DP-4\n\
             output DP-4 split Tile 100x100+0+0\n\
             output DP-5 split Tile 100x100+0+0\n\
             output DP-6 mirror DP-5\n\
             output dp-7 split Part 100x100+0+0\n\
             output PART scale 2\n\
             output part bg #000000 solid_color\n\
             output DP-8 split off\n",
        );
        let rows = found(&t, &SplitRefused);
        assert_eq!(
            firsts(&rows),
            [
                format!("sway {SWAY}:1 all-outputs"),
                format!("sway {SWAY}:3 mirror"),
                format!("sway {SWAY}:5 mirror"),
                format!("sway {SWAY}:7 part-setting"),
            ]
        );
        for row in &rows {
            assert_eq!(row.2, "Error");
            assert_eq!(
                row.3[0],
                "/usr/bin/sway:0 The capability marker is present in /usr/bin/sway."
            );
        }
        assert!(rows[1].3[1].starts_with(&format!("{SWAY}:2 ")));
        assert!(rows[2].3[1].starts_with(&format!("{SWAY}:4 ")));
        assert!(rows[3].3[1].starts_with(&format!("{SWAY}:6 ")));
        // Without the command, CFG-024 speaks instead.
        t.file("/usr/bin/sway", "sway\n");
        assert!(found(&t, &SplitRefused).is_empty());
    }

    #[test]
    fn each_refused_split_explains_what_to_change() {
        let t = tree();
        t.file(
            SWAY,
            "output DP-1 split Tile bad\n\
             output DP-2 split Tile 100x100+0+0 scale 2\n\
             output DP-3 split Tile 100x0+0+0\n\
             output DP-4 split -- 100x100+0+0\n\
             output DP-5 split dp-5 100x100+0+0\n\
             output DP-6 split Tile 100x100+0+0 tile 100x100+100+0\n\
             output DP-7 split Tile 100x100+0+0 Other 100x100+99+0\n\
             output DP-8 split Tile 100x100+0+0 Other 100x100+100+0\n",
        );
        let rows = found(&t, &SplitRefused);
        let expected = [
            ("rectangle", "digits only"),
            ("trailing", "before the division"),
            ("empty", "above zero"),
            ("part-name", "other than"),
            ("self-name", "differently from the output"),
            ("duplicate", "its own name"),
            ("overlap", "may share an edge"),
        ];
        assert_eq!(rows.len(), expected.len());
        for (index, (row, (kind, fix))) in rows.iter().zip(expected).enumerate() {
            assert_eq!(row.1, format!("{SWAY}:{} {kind}", index + 1));
            assert_eq!(row.2, "Error");
            assert!(row.4.contains(fix), "{row:?}");
        }
    }

    #[test]
    fn mirror_off_leaves_the_output_free_to_split() {
        let t = tree();
        t.file(
            "/usr/share/regolith/sway/config.d/70_mirrors",
            "output DP-1 mirror DP-2\n\
             output DP-3 split Shipped 100x100+0+0\n",
        )
        .file(
            SWAY,
            "output DP-1 mirror off split Ready 100x100+0+0\n\
             output DP-1 mirror off\n\
             output DP-2 mirror off split Ready 100x100+0+0\n\
             output DP-4 mirror DP-2 mirror DP-2\n\
             output DP-2 split off\n\
             output DP-5 mirror DP-2\n\
             output DP-6 split off\n",
        );
        assert_eq!(
            firsts(&found(&t, &SplitRefused)),
            [
                format!("sway {SWAY}:1 mirror"),
                format!("sway {SWAY}:4 mirror"),
            ]
        );
        assert!(found(&t, &SplitDormant).is_empty());
        assert!(found(&t, &SplitClients).is_empty());
    }

    #[test]
    fn a_part_must_fit_the_turned_mode_and_keep_a_free_name() {
        let t = tree();
        t.file(
            SWAY,
            "output DP-3 mode 3840x2160 transform normal\n\
             output dp-3 mode 1920x1080@60Hz\n\
             output dP-3 transform flipped-270\n\
             output DP-3 scale 2\n\
             output DP-3 split First 900x500+200+0 Second 1200x500+0+500\n\
             output DP-9 enable\n\
             output DP-4 mode 200x200\n\
             output DP-4 split dp-9 300x300+0+0\n\
             output DP-5 split Tile 100x100+0+0\n\
             output DP-6 mode 1920x1080 transform 90 clockwise\n\
             output DP-6 split TILE 3000x3000+0+0\n",
        )
        .dir("/sys/class/drm/card0-HDMI-A-1");
        let rows = found(&t, &SplitDormant);
        assert_eq!(
            firsts(&rows),
            [
                format!("sway {SWAY}:5 does-not-fit"),
                format!("sway {SWAY}:8 does-not-fit"),
                format!("sway {SWAY}:8 name-taken"),
                format!("sway {SWAY}:11 name-taken"),
            ]
        );
        assert!(rows[0].3[1].starts_with(&format!("{SWAY}:2 ")));
        assert!(rows[0].3[1].contains("the part First (900x500+200+0)"));
        assert!(rows[0].3[1].contains("1080x1920"));
        assert!(rows[0].3[2].starts_with(&format!("{SWAY}:3 transform flipped-270")));
        assert!(rows[2].3[1].starts_with(&format!("{SWAY}:6 ")));
        assert!(rows[3].3[1].starts_with(&format!("{SWAY}:9 ")));
        t.file(SWAY, "output DP-1 split hdmi-a-1 100x100+0+0\n");
        let rows = found(&t, &SplitDormant);
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0].3[1],
            "/sys/class/drm/card0-HDMI-A-1:0 the connector HDMI-A-1"
        );
        // A part line that sets only its background is the part itself.
        t.file(
            SWAY,
            "output Tile bg #000000 solid_color\noutput DP-1 split Tile 100x100+0+0\n",
        );
        assert!(found(&t, &SplitDormant).is_empty());
    }

    #[test]
    fn the_last_mode_in_an_output_block_sets_the_picture() {
        let t = tree();
        t.file(
            SWAY,
            "output DP-1 mode 400x400\n\
             output DP-1 {\n  resolution 200 100\n  transform 90\n}\n\
             output DP-9 {\n  res 800 600\n}\n\
             output DP-1 split Tile 100x200+0+0\n\
             output DP-2 {\n  res 200 100\n}\n\
             output DP-2 split Control 200x100+0+0\n",
        );
        assert!(found(&t, &SplitDormant).is_empty());
        t.file(
            SWAY,
            "output DP-1 mode 400x400\n\
             output DP-1 {\n  resolution 200 100\n  transform 90\n}\n\
             output DP-1 split Tile 101x200+0+0\n",
        );
        let rows = found(&t, &SplitDormant);
        assert_eq!(firsts(&rows), [format!("sway {SWAY}:6 does-not-fit")]);
        assert!(rows[0].3[1].contains("100x200 picture"));
        assert!(rows[0].3[1].starts_with(&format!("{SWAY}:3 ")));
        assert_eq!(rows[0].3[2], format!("{SWAY}:4 transform 90 of DP-1"));
    }

    #[test]
    fn kanshi_mode_and_transform_can_decide_if_a_part_fits() {
        let t = tree();
        t.file(
            SWAY,
            "output DP-1 mode 400x400 transform 90\n\
             output DP-1 split Tile 101x200+0+0\n",
        );
        for version in ["1.5.0-1", "1.9.0-1"] {
            with_kanshi(&t, version);
            t.file(
                KANSHI,
                "profile desk {\n output DP-1 enable mode 300x300 transform normal mode 200x100 transform 270\n}\n",
            );
            let rows = found(&t, &SplitDormant);
            assert_eq!(
                firsts(&rows),
                [format!("sway {SWAY}:2 does-not-fit")],
                "{version}"
            );
            assert!(rows[0].3[1].starts_with(&format!(
                "{KANSHI}:2 the kanshi profile output DP-1 sets mode 200x100"
            )));
            assert_eq!(rows[0].3[2], format!("{KANSHI}:2 transform 270 of DP-1"));
            t.file(
                KANSHI,
                "profile desk {\n output DP-1 enable mode 200x100\n}\n",
            );
            let rows = found(&t, &SplitDormant);
            assert_eq!(firsts(&rows), [format!("sway {SWAY}:2 does-not-fit")]);
            assert_eq!(rows[0].3[2], format!("{SWAY}:1 transform 90 of DP-1"));
        }
        t.file(
            SWAY,
            "output DP-1 mode 200x100 transform 90\n\
             output DP-1 split Tile 101x200+0+0\n",
        )
        .file(
            KANSHI,
            "profile desk {\n output DP-1 enable mode 200x100\n output DP-2 enable\n}\n\
             profile dock {\n output DP-1 enable mode 400x400\n output DP-3 enable\n}\n",
        );
        assert!(found(&t, &SplitDormant).is_empty());
        t.file(
            KANSHI,
            "profile dock {\n output DP-1 disable mode 400x400\n output DP-3 enable\n}\n",
        );
        let rows = found(&t, &SplitDormant);
        assert_eq!(firsts(&rows), [format!("sway {SWAY}:2 does-not-fit")]);
        assert!(rows[0].3[1].starts_with(&format!("{SWAY}:1 mode")));
    }

    #[test]
    fn parity_kinds_and_their_severities() {
        let t = tree();
        t.file(
            I3,
            "exec xrandr --setmonitor '*West' 1720/400x1440/335+0+0 DP-1\n\
             exec_always xrandr --setmonitor East 1720/400x1440/335+1720+0 DP-1\n\
             exec xrandr --setmonitor Spare auto HDMI-1 --setmonitor Wide auto DP-2,DP-4\n",
        )
        .file(
            SWAY,
            "output DP-3 split Top 100x100+0+0\n\
             bindsym Mod4+F8 exec xrandr --delmonitor Keep\n",
        );
        let rows = found(&t, &DivisionParity);
        let mut kinds = firsts(&rows);
        kinds.sort();
        assert_eq!(
            kinds,
            [
                format!("i3 {SWAY}:1 sway-only"),
                format!("sway {I3}:1 x11-only"),
                format!("sway {I3}:3 x11-only"),
                format!("sway {SWAY}:2 xwayland-only"),
            ]
        );
        let west = rows
            .iter()
            .find(|r| r.1 == format!("{I3}:1 x11-only"))
            .unwrap();
        assert_eq!(west.2, "Warning");
        assert!(west.3[1].starts_with(&format!("{I3}:2 ")));
        assert!(
            west.4
                .contains("`output DP-1 split West 1720x1440+0+0 East 1720x1440+1720+0`")
        );
        let spare = rows
            .iter()
            .find(|r| r.1 == format!("{I3}:3 x11-only"))
            .unwrap();
        assert!(!spare.4.contains(" split Spare"));
        let only = rows.iter().find(|r| r.1.ends_with("sway-only")).unwrap();
        assert_eq!(only.2, "Info");
        // Without the command: x11-only is info and nothing is sway-only.
        t.file("/usr/bin/sway", "sway\n");
        let rows = found(&t, &DivisionParity);
        let x11: Vec<&Row> = rows.iter().filter(|r| r.1.ends_with("x11-only")).collect();
        assert_eq!(x11.len(), 2);
        for row in x11 {
            assert_eq!(row.2, "Info");
            assert_eq!(
                row.3[0],
                "/usr/bin/sway:0 The capability marker is missing from /usr/bin/sway."
            );
        }
        assert!(!rows.iter().any(|r| r.1.ends_with("sway-only")));
    }

    #[test]
    fn each_defeating_setting_line_counts_once_per_kind() {
        let t = tree();
        t.file(
            I3,
            "exec xrandr --setmonitor West auto DP-1\n\
             force_xinerama yes\n\
             force_xinerama no\n\
             disable_randr15 1\n\
             exec i3 --force-xinerama --disable-randr15\n\
             exec --no-startup-id i3 --force_xinerama\n",
        )
        .file(SWAY, "output DP-1 split West 100x100+0+0\n");
        let rows = found(&t, &DivisionParity);
        assert_eq!(
            sorted(&rows),
            [
                format!("i3 {I3}:2 xinerama"),
                format!("i3 {I3}:4 randr15-off"),
                format!("i3 {I3}:5 randr15-off"),
                format!("i3 {I3}:5 xinerama"),
                format!("i3 {I3}:6 xinerama"),
            ]
        );
        // Without a surviving area nothing is defeated (the sway division
        // is now sway-only).
        t.file(
            I3,
            "exec xrandr --setmonitor West auto DP-1 --delmonitor West\nforce_xinerama yes\n",
        );
        assert_eq!(
            sorted(&found(&t, &DivisionParity)),
            [format!("i3 {SWAY}:1 sway-only")]
        );
    }

    #[test]
    fn names_come_from_output_words_and_every_bar_output_line() {
        let t = tree();
        t.file(
            I3,
            "exec xrandr --setmonitor Cedar auto DP-1 --setmonitor Ash auto DP-1 --setmonitor Shared auto DP-1 --setmonitor left auto none\n\
             bindsym Mod4+F6 move workspace to output top\n\
             workspace 9 output cedar\n\
             bar {\n  output Top TOP\n}\n",
        )
        .file(
            SWAY,
            "output DP-1 split Top 100x100+0+0 Shared 100x100+100+0\n\
             workspace 8 output CEDAR Ash shared\n\
             bar {\n    output Cedar\n    output Ash\n    output left primary *\n}\n",
        );
        let rows = found(&t, &DivisionParity);
        assert_eq!(
            firsts(&rows),
            [
                format!("i3 {I3}:2 names"),
                format!("i3 {I3}:5 names"),
                format!("sway {SWAY}:2 names"),
                format!("sway {SWAY}:4 names"),
                format!("sway {SWAY}:5 names"),
            ]
        );
        assert_eq!(
            rows[0].3,
            [format!("{SWAY}:1 the sway session's split parts: Top")]
        );
        assert_eq!(
            rows[2].3,
            [format!("{I3}:1 the i3 session's X11 areas: Cedar, Ash")]
        );
        assert_eq!(rows[1].3, rows[0].3);
    }

    #[test]
    fn parity_reads_monitor_commands_from_both_login_files() {
        let t = tree();
        t.file(
            "/home/user/.xprofile",
            "xrandr --setmonitor West auto DP-1 --setmonitor East auto dp-1\n\
             i3 --force-xinerama\n",
        )
        .file(
            "/home/user/.xsessionrc",
            " xrandr --delmonitor West\nxrandr --setmonitor Desk auto DP-2\n",
        )
        .file(I3, "exec env\nexec i3 --disable-randr15\n")
        .file(SWAY, "output DP-2 split Desk 100x100+0+0\n");
        let rows = found(&t, &DivisionParity);
        assert_eq!(
            firsts(&rows),
            [
                "sway /home/user/.xprofile:1 x11-only".to_owned(),
                format!("i3 {I3}:2 randr15-off"),
            ]
        );
        assert_eq!(rows[0].3.len(), 1, "{rows:?}");
        t.file("/etc/X11/xinit/xinitrc-common", "");
        let xinit = found(&t, &DivisionParity);
        assert_eq!(
            firsts(&xinit),
            [format!("i3 {SWAY}:1 sway-only")],
            "{xinit:?}"
        );
    }

    #[test]
    fn clients_cannot_address_a_part() {
        let t = tree();
        t.file(
            SWAY,
            "output DP-1 split Tile 100x100+0+0 Slice 100x100+100+0\n\
             exec swaymsg output tile scale 2\n\
             exec_always swaymsg -t command output SLICE transform 90\n\
             bindsym Mod4+F8 exec swaymsg \"output slice power off\"\n\
             exec swaymsg -t get_outputs output Tile scale 2\n\
             exec swaymsg output Tile bg #000000 solid_color\n\
             exec wlr-randr --json --output TiLe --off\n",
        )
        .file(COMMON, "exec wlr-randr --output slice --off\n");
        let rows = found(&t, &SplitClients);
        assert_eq!(
            sorted(&rows),
            [
                format!("sway {COMMON}:1 command"),
                format!("sway {SWAY}:2 command"),
                format!("sway {SWAY}:3 command"),
                format!("sway {SWAY}:4 command"),
                format!("sway {SWAY}:7 command"),
            ]
        );
        assert_eq!(
            rows[1].3[1],
            format!("{SWAY}:1 the part Tile of output DP-1")
        );
    }

    #[test]
    fn kanshi_criteria_and_command_lists_name_each_part_once() {
        let t = tree();
        with_kanshi(&t, "1.9.0-1");
        t.file(
            KANSHI,
            "output Tile scale 2\n\
             profile dock {\n output DP-1 enable\n output Slice enable\n}\n",
        )
        .file(
            SWAY,
            "output DP-1 split Tile 100x100+0+0 Slice 100x100+100+0\n\
             exec swaymsg --quiet --socket /run/sway.sock -- \"nop; output Tile scale 2; output TILE transform 90; output Slice power off\"\n\
             exec wlr-randr --output DP-1 --off\n\
             exec true\n\
             exec env\n",
        );
        let rows = found(&t, &SplitClients);
        assert_eq!(
            firsts(&rows),
            [
                format!("sway {KANSHI}:4 kanshi"),
                format!("sway {SWAY}:2 command"),
            ]
        );
        assert!(rows[0].4.contains("physical output (DP-1)"));
        assert_eq!(
            rows[1].3[1],
            format!("{SWAY}:1 the part Tile, Slice of output DP-1")
        );
        assert_eq!(rows[1].3.len(), 2);
        t.file(KANSHI, "profile dock {\n output DP-1 enable\n}\n")
            .file(
                SWAY,
                "output DP-1 split Tile 100x100+0+0\n\
                 exec swaymsg output Tile background #000000 solid_color\n\
                 exec wlr-randr --output DP-1 --off\n",
            );
        assert!(found(&t, &SplitClients).is_empty());
    }
}
