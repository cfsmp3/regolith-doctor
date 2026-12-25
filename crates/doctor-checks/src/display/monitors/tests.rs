use super::*;

use doctor_core::testutil::TempTree;
use doctor_core::{Check, Context, RootFs};

const HOME: &str = "/srv/u";

#[test]
fn user_monitors_reads_logical_and_disabled_panels_from_the_session_home() {
    let tree = TempTree::new();
    let fs = RootFs::new(tree.root()).unwrap();
    let mut cx = Context::new(fs);
    let inspect = |cx: &Context| {
        let inputs = Inputs::read(cx).unwrap();
        let model = SessionModel::build(
            &inputs,
            doctor_core::session::Spec::of(Session::I3).unwrap(),
        )
        .unwrap();
        user_monitors(&inputs, &model).unwrap()
    };
    let path = "/home/u/.config/monitors.xml";
    let logical = lm(0, 0, "", true, FHD).replace("<connector>C0x0", "<connector>eDP-41");
    let second = lm(1920, 0, "", false, FHD);
    let disabled = "<disabled><monitorspec><connector>DSI-42</connector><vendor>V</vendor><product>P</product><serial>S</serial></monitorspec></disabled>";
    let valid = doc("physical", &[logical, second])
        .replace("</configuration>", &format!("{disabled}\n</configuration>"));
    tree.file(path, &valid);
    let no_home = inspect(&cx);
    assert!(no_home.panels.is_empty() && no_home.primary.is_none());
    cx.home = Some("/home/u".into());
    let saved = inspect(&cx);
    assert_eq!(saved.primary, Some(Evidence::file(path).at_line(3)));
    assert_eq!(
        saved.panels,
        [at(path, Some(3), "eDP-41"), at(path, Some(4), "DSI-42")]
    );
    let duplicate = valid.replace("DSI-42", "eDP-41");
    tree.file(path, &duplicate);
    let saved = inspect(&cx);
    assert!(saved.primary.is_none());
    assert_eq!(saved.panels.len(), 2);
    assert_eq!(refusal(&duplicate, Rules::V358), None);
    let different_serial = duplicate.replace(
        "<disabled><monitorspec><connector>eDP-41</connector><vendor>V</vendor><product>P</product><serial>S",
        "<disabled><monitorspec><connector>eDP-41</connector><vendor>V</vendor><product>P</product><serial>Other",
    );
    tree.file(path, different_serial);
    assert_eq!(inspect(&cx).primary, Some(Evidence::file(path).at_line(3)));
}

#[test]
fn monitors_file_reader_ignores_link_loops_and_invalid_utf8() {
    let tree = TempTree::new();
    tree.link("/loop.xml", "/loop.xml")
        .file("/invalid.xml", b"\xff");
    let fs = RootFs::new(tree.root()).unwrap();
    assert!(matches!(
        fs.kind("/loop.xml"),
        Err(FsError::TooManyLinks(_))
    ));
    assert_eq!(file_text(&fs, "/loop.xml").unwrap(), None);
    assert_eq!(file_text(&fs, "/invalid.xml").unwrap(), None);
    assert_eq!(file_text(&fs, "/absent.xml").unwrap(), None);
}

#[test]
fn monitors_file_reader_skips_a_file_it_cannot_open() {
    use std::os::unix::fs::PermissionsExt;

    let tree = TempTree::new();
    tree.file("/protected.xml", "<monitors version=\"2\"/>");
    std::fs::set_permissions(
        tree.path("/protected.xml"),
        std::fs::Permissions::from_mode(0o0),
    )
    .unwrap();
    let fs = RootFs::new(tree.root()).unwrap();
    assert_eq!(fs.kind("/protected.xml").unwrap(), FileKind::File);
    match fs.read("/protected.xml") {
        Err(FsError::Io { .. }) => assert_eq!(file_text(&fs, "/protected.xml").unwrap(), None),
        // A privileged test runner can still open the file.
        Ok(Some(_)) => assert!(file_text(&fs, "/protected.xml").unwrap().is_some()),
        other => panic!("{other:?}"),
    }
}

fn lm(x: i32, y: i32, scale: &str, primary: bool, size: (i32, i32)) -> String {
    let primary = if primary {
        "<primary>yes</primary>"
    } else {
        ""
    };
    let scale = if scale.is_empty() {
        String::new()
    } else {
        format!("<scale>{scale}</scale>")
    };
    format!(
        "<logicalmonitor><x>{x}</x><y>{y}</y>{scale}{primary}<monitor><monitorspec><connector>C{x}x{y}</connector><vendor>V</vendor><product>P</product><serial>S</serial></monitorspec><mode><width>{}</width><height>{}</height><rate>60</rate></mode></monitor></logicalmonitor>",
        size.0, size.1
    )
}

/// A document of one configuration on line 2, its logical monitors on
/// line 3.
fn doc(mode: &str, logical: &[String]) -> String {
    let mode = if mode.is_empty() {
        String::new()
    } else {
        format!("<layoutmode>{mode}</layoutmode>")
    };
    format!(
        "<monitors version=\"2\">\n<configuration>{mode}\n{}\n</configuration>\n</monitors>\n",
        logical.concat()
    )
}

fn refusal(text: &str, rules: Rules) -> Option<String> {
    judge(text, rules).map(|(line, reason)| format!("{line}: {reason}"))
}

const FHD: (i32, i32) = (1920, 1080);

#[test]
fn healthy_layouts_pass_both_rule_sets() {
    let two = doc("", &[lm(0, 0, "", true, FHD), lm(1920, 0, "", false, FHD)]);
    assert_eq!(refusal(&two, Rules::V358), None);
    assert_eq!(refusal(&two, Rules::V352), None);
    let logical = doc(
        "logical",
        &[
            lm(0, 0, "2", true, (3840, 2160)),
            lm(1920, 0, "2", false, (3840, 2160)),
        ],
    );
    assert_eq!(refusal(&logical, Rules::V358), None);
    let physical = doc("physical", &[lm(0, 0, "1", true, FHD)]);
    assert_eq!(refusal(&physical, Rules::V358), None);
    // Under 3.52 `<layoutmode>` is skipped.
    assert_eq!(
        refusal(&doc("bogus", &[lm(0, 0, "", true, FHD)]), Rules::V352),
        None
    );
    // Policy, stores and unknown elements are skipped.
    let extra = "<monitors version=\"2\"><policy><stores><store>system</store></stores></policy><other/></monitors>";
    assert_eq!(refusal(extra, Rules::V358), None);
}

#[test]
fn empty_fields_and_unknown_elements_preserve_existing_layout_values() {
    let first = lm(0, 0, "", true, FHD)
        .replace(
            "<primary>yes</primary>",
            "<primary>yes</primary><primary/><scale/><transform><rotation>left</rotation><rotation/></transform><future/>",
        )
        .replace("</monitor>", "<future/></monitor>");
    let second = lm(1080, 0, "1", false, FHD);
    for rules in [Rules::V352, Rules::V358] {
        let healthy = doc("physical", &[first.clone(), second.clone()]);
        assert_eq!(refusal(&healthy, rules), None);
        let gap = healthy.replace("<x>1080</x>", "<x>1081</x>");
        assert_eq!(
            refusal(&gap, rules).as_deref(),
            Some("2: Logical monitors not adjacent")
        );
    }
}

#[test]
fn the_document_and_version_are_checked_first() {
    assert_eq!(
        refusal("<screens version=\"2\"/>", Rules::V358).as_deref(),
        Some("1: Invalid document element 'screens'")
    );
    assert_eq!(
        refusal("<monitors version=\"3\"/>", Rules::V358).as_deref(),
        Some("1: Invalid or unsupported version '3'")
    );
    assert_eq!(
        refusal("<monitors version=\"1\"/>", Rules::V358).as_deref(),
        Some("1: Invalid or unsupported version '1'")
    );
    // Version 1 under 3.52, other attributes, text and markup errors are
    // outside the model.
    assert_eq!(refusal("<monitors version=\"1\"/>", Rules::V352), None);
    assert_eq!(refusal("<monitors/>", Rules::V358), None);
    assert_eq!(refusal("<monitors foo=\"2\"/>", Rules::V358), None);
    assert_eq!(
        refusal("<monitors version=\"2\">text</monitors>", Rules::V358),
        None
    );
    assert_eq!(refusal("<monitors", Rules::V358), None);
}

#[test]
fn verifier_reasons_follow_the_release() {
    let cases: [(Vec<String>, &str, &str); 6] = [
        (
            vec![],
            "Monitors config incomplete",
            "Monitors config incomplete",
        ),
        (
            // The third overlaps the first, while all three stay
            // connected over shared edges.
            vec![
                lm(0, 0, "", true, FHD),
                lm(0, 1080, "", false, FHD),
                lm(960, 0, "", false, FHD),
            ],
            "Logical monitors overlap",
            "Logical monitors overlap",
        ),
        (
            vec![lm(0, 0, "", true, FHD), lm(1920, 0, "", true, FHD)],
            "Config contains multiple primary logical monitors",
            "Config contains multiple primary logical monitors",
        ),
        (
            vec![lm(0, 0, "", true, FHD), lm(2000, 0, "", false, FHD)],
            "Logical monitors not adjacent",
            "Logical monitors not adjacent",
        ),
        (
            vec![lm(10, 0, "", true, FHD)],
            "Logical monitors positions are offset",
            "Logical monitors positions are offset",
        ),
        (
            vec![lm(0, 0, "", false, FHD)],
            "Config is missing primary logical",
            "Config is missing primary logical",
        ),
    ];
    for (logical, v358, v352) in cases {
        let text = doc("physical", &logical);
        assert_eq!(
            refusal(&text, Rules::V358),
            Some(format!("2: {v358}")),
            "{text}"
        );
        assert_eq!(
            refusal(&text, Rules::V352),
            Some(format!("2: {v352}")),
            "{text}"
        );
    }
    // Mixed scales.
    let mixed = doc(
        "logical",
        &[lm(0, 0, "1", true, FHD), lm(1920, 0, "2", false, FHD)],
    );
    assert_eq!(
        refusal(&mixed, Rules::V358).as_deref(),
        Some("2: Logical monitor scales must be identical")
    );
    assert_eq!(
        refusal(&mixed, Rules::V352).as_deref(),
        Some("2: Logical monitor scales must be identical")
    );
}

#[test]
fn adjacency_is_a_connected_group_from_358() {
    // Two pairs, each adjacent within itself, the pairs apart.
    let pairs = doc(
        "physical",
        &[
            lm(0, 0, "", true, FHD),
            lm(1920, 0, "", false, FHD),
            lm(0, 5000, "", false, FHD),
            lm(1920, 5000, "", false, FHD),
        ],
    );
    assert_eq!(
        refusal(&pairs, Rules::V358).as_deref(),
        Some("2: Logical monitors not adjacent")
    );
    // Before 3.58, one neighbour each is enough.
    assert_eq!(refusal(&pairs, Rules::V352), None);
    // Stacked vertically: adjacent along a horizontal edge.
    let stacked = doc("", &[lm(0, 0, "", true, FHD), lm(0, 1080, "", false, FHD)]);
    assert_eq!(refusal(&stacked, Rules::V358), None);
}

#[test]
fn fractional_scales_and_the_detect_path() {
    let fractional_logical = doc("logical", &[lm(0, 0, "1.5", true, (1366, 768))]);
    assert_eq!(
        refusal(&fractional_logical, Rules::V358).as_deref(),
        Some("3: Scaled logical monitor size is fractional")
    );
    let fractional_physical = doc("physical", &[lm(0, 0, "1.5", true, FHD)]);
    assert_eq!(
        refusal(&fractional_physical, Rules::V358).as_deref(),
        Some("3: A fractional scale with physical layout mode not allowed")
    );
    // Within 0.01 of a whole number: outside the model.
    let near = doc("physical", &[lm(0, 0, "1.005", true, FHD)]);
    assert_eq!(refusal(&near, Rules::V358), None);
    // Without `<layoutmode>`, both modes are tried.
    let neither = doc("", &[lm(0, 0, "1.5", true, (1366, 768))]);
    assert_eq!(
        refusal(&neither, Rules::V358).as_deref(),
        Some(
            "2: Detected neither physical (A fractional scale with physical layout mode not allowed) nor logical (Scaled logical monitor size is fractional) layout mode"
        )
    );
    let logical_only = doc("", &[lm(0, 0, "2", true, (3840, 2160))]);
    assert_eq!(refusal(&logical_only, Rules::V358), None);
    assert_eq!(
        refusal(&doc("sideways", &[]), Rules::V358).as_deref(),
        Some("2: Invalid layout mode sideways")
    );
}

#[test]
fn an_empty_layout_mode_pair_is_refused_and_an_empty_element_tag_is_not() {
    let fits = doc("", &[lm(0, 0, "2", true, (3840, 2160))]);
    let tagged = fits.replace("<configuration>", "<configuration><layoutmode/>");
    let paired = fits.replace(
        "<configuration>",
        "<configuration><layoutmode></layoutmode>",
    );
    // `<layoutmode/>` is as if the element were absent: the mode is detected.
    assert_eq!(refusal(&tagged, Rules::V358), None);
    let neither = doc("", &[lm(0, 0, "1.5", true, (1366, 768))])
        .replace("<configuration>", "<configuration><layoutmode/>");
    assert!(
        refusal(&neither, Rules::V358)
            .unwrap()
            .starts_with("2: Detected neither physical")
    );
    // `<layoutmode></layoutmode>` gives GNOME Flashback an empty mode.
    assert_eq!(
        refusal(&paired, Rules::V358).as_deref(),
        Some("2: Invalid layout mode ")
    );
    // Before 3.58 the element is skipped either way.
    assert_eq!(refusal(&paired, Rules::V352), None);
    assert_eq!(refusal(&tagged, Rules::V352), None);
}

#[test]
fn coordinates_are_read_as_the_store_reads_them() {
    assert_eq!(read_int("42"), Ok(42));
    assert_eq!(read_int(" +7"), Ok(7));
    assert_eq!(read_int("-1"), Err("Expected a number, got -1".into()));
    assert_eq!(
        read_int("32768"),
        Err("Expected a number, got 32768".into())
    );
    assert_eq!(read_int("4x"), Err("Expected a number, got 4x".into()));
    assert_eq!(read_int("-"), Err("Expected a number, got -".into()));
    assert!(read_int(&"9".repeat(70)).is_err());
    assert!(read_int(&format!("{}é", "1".repeat(62))).is_err());
    let negative = doc("", &[lm(-5, 0, "", true, FHD)]);
    assert_eq!(
        refusal(&negative, Rules::V358).as_deref(),
        Some("3: Expected a number, got -5")
    );
    // Other text the store refuses is outside the model.
    let odd = negative.replace("<x>-5</x>", "<x>1e3</x>");
    assert_eq!(refusal(&odd, Rules::V358), None);
    let empty = negative.replace("<x>-5</x>", "<x></x>");
    assert_eq!(refusal(&empty, Rules::V358), None);
}

#[test]
fn shapes_outside_the_model_stop_silently() {
    let base = doc("", &[lm(0, 0, "", true, FHD)]);
    for (from, to) in [
        ("<primary>yes</primary>", "<primary>maybe</primary>"),
        (
            "<primary>yes</primary>",
            "<primary>yes</primary><presentation>x</presentation>",
        ),
        (
            "<primary>yes</primary>",
            "<primary>yes</primary><transform><rotation>odd</rotation></transform>",
        ),
        (
            "<primary>yes</primary>",
            "<primary>yes</primary><transform><other/></transform>",
        ),
        (
            "<primary>yes</primary>",
            "<primary>yes</primary><scale>nan</scale>",
        ),
        (
            "<primary>yes</primary>",
            "<primary>yes</primary><scale>-1</scale>",
        ),
        (
            "<primary>yes</primary>",
            "<primary>yes</primary><scale>x</scale>",
        ),
        ("<vendor>V</vendor>", "<vendor>V</vendor><model/>"),
        ("<vendor>V</vendor>", "<vendor><b/></vendor>"),
        ("<width>1920</width>", "<width>0</width>"),
        ("<width>1920</width>", "<width>w</width>"),
        ("<height>1080</height>", "<height>h</height>"),
        ("<mode>", "<mode>stray"),
        ("<monitorspec>", "<monitorspec>stray"),
    ] {
        let text = base.replace(from, to);
        assert_ne!(text, base);
        assert_eq!(refusal(&text, Rules::V358), None, "{text}");
    }
    // No monitor, or no mode.
    let bare = "<monitors version=\"2\"><configuration><logicalmonitor><primary>yes</primary></logicalmonitor></configuration></monitors>";
    assert_eq!(refusal(bare, Rules::V358), None);
    let modeless = base.replace(
        "<mode><width>1920</width><height>1080</height><rate>60</rate></mode>",
        "",
    );
    assert_eq!(refusal(&modeless, Rules::V358), None);
    // A disabled monitor also enabled; a disabled entry that is not a
    // monitorspec.
    let spec = "<monitorspec><connector>C0x0</connector><vendor>V</vendor><product>P</product><serial>S</serial></monitorspec>";
    let disabled = base.replace(
        "</configuration>",
        &format!("<disabled>{spec}</disabled></configuration>"),
    );
    assert_eq!(refusal(&disabled, Rules::V358), None);
    assert_eq!(refusal(&disabled, Rules::V352), None);
    let other = base.replace(
        "</configuration>",
        "<disabled><x/></disabled></configuration>",
    );
    assert_eq!(refusal(&other, Rules::V358), None);
    // Rotated monitors, flipped, presentation: inside the model.
    let rotated = base.replace(
        "<primary>yes</primary>",
        "<primary>yes</primary><presentation>no</presentation><transform><rotation>left</rotation><flipped>yes</flipped></transform>",
    );
    assert_eq!(refusal(&rotated, Rules::V358), None);
    let normal = rotated.replace("left", "normal");
    assert_eq!(refusal(&normal, Rules::V358), None);
    // Two monitors of unequal modes in a logical monitor.
    let unequal = base.replace(
        "</monitor></logicalmonitor>",
        "</monitor><monitor><monitorspec><connector>X</connector></monitorspec><mode><width>800</width><height>600</height></mode></monitor></logicalmonitor>",
    );
    assert_eq!(refusal(&unequal, Rules::V358), None);
    assert_eq!(refusal(&unequal, Rules::V352), None);
}

#[test]
fn the_release_follows_the_package_version() {
    assert_eq!(rules_of(None, PackageSystem::Dpkg), Rules::V358);
    assert_eq!(
        rules_of(Some("3.52.1-2ubuntu1.1"), PackageSystem::Dpkg),
        Rules::V352
    );
    assert_eq!(
        rules_of(Some("3.58.0-6ubuntu1"), PackageSystem::Dpkg),
        Rules::V358
    );
    assert_eq!(
        rules_of(Some("1:3.60.0-1"), PackageSystem::Dpkg),
        Rules::V358
    );
    assert_eq!(
        rules_of(Some("not a version!"), PackageSystem::Dpkg),
        Rules::V358
    );
    assert_eq!(
        rules_of(Some("3.56.0-1.fc42"), PackageSystem::Rpm),
        Rules::V352
    );
    assert_eq!(
        rules_of(Some("3.58.0-2.fc44"), PackageSystem::Rpm),
        Rules::V358
    );
}

/// An i3 system with gnome-flashback `version` and the user's home.
fn system(version: &str) -> TempTree {
    let t = TempTree::new();
    t.file(
        "/var/lib/dpkg/status",
        format!(
            "Package: dpkg\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.22\n\n\
             Package: gnome-flashback\nStatus: install ok installed\nArchitecture: amd64\nVersion: {version}\n\n"
        ),
    )
    .file(
        "/usr/share/xsessions/regolith-x11.desktop",
        "[Desktop Entry]\nName=Regolith\n",
    )
    .dir(HOME);
    t
}

fn run(t: &TempTree) -> Vec<String> {
    let mut cx = Context::new(RootFs::new(t.root()).unwrap());
    cx.home = Some(HOME.into());
    crate::shown::proposals(&MonitorsRefused.fixes(&cx).unwrap())
}

const BROKEN: &str = "<monitors version=\"2\">\n<configuration><layoutmode>physical</layoutmode>\n</configuration>\n</monitors>\n";

#[test]
fn refused_files_are_reported_from_the_system_folders_and_the_home() {
    let t = system("3.58.0-6ubuntu1");
    let user = "/srv/u/.config/monitors.xml";
    t.file("/etc/xdg/monitors.xml", BROKEN).file(user, BROKEN);
    let shown = run(&t);
    assert_eq!(shown.len(), 2, "{shown:#?}");
    assert_eq!(
        shown[1],
        format!(
            "Error GNOME Flashback refuses {user} as a whole: Monitors config incomplete\n  at {user}:2 Monitors config incomplete\n  fix ReportOnly: Fix or remove the file and save the layout again in Settings ▸ Displays; a home shared with a GNOME on Wayland session is the usual cause, as that session writes logical-mode configurations with mixed scales that X11 cannot use.\n  repair None"
        )
    );
    assert!(shown[0].contains("refuses /etc/xdg/monitors.xml as a whole"));
    // Not UTF-8, a directory, a link loop: skipped.
    t.file(user, b"\xff<monitors/>");
    std::fs::remove_file(t.path("/etc/xdg/monitors.xml")).unwrap();
    t.dir("/etc/xdg/monitors.xml");
    assert!(run(&t).is_empty());
    std::fs::remove_file(t.path(user)).unwrap();
    t.link(user, "monitors.xml");
    assert!(run(&t).is_empty());
}

#[test]
fn accepted_files_are_skipped_and_a_shared_path_is_judged_once() {
    let t = system("3.58.0-6ubuntu1");
    let shared = "/srv/u/settings/monitors.xml";
    t.file(
        "/srv/u/.xsessionrc",
        "export XDG_CONFIG_DIRS=/etc/xdg:/srv/u/settings\nexport XDG_CONFIG_HOME=/srv/u/settings\n",
    )
    .file(
        "/etc/xdg/monitors.xml",
        doc("physical", &[lm(0, 0, "", true, FHD)]),
    )
    .file(shared, BROKEN);
    let shown = run(&t);
    assert_eq!(shown.len(), 1, "{shown:#?}");
    assert!(shown[0].contains(&format!("at {shared}:2 Monitors config incomplete\n")));
}

#[test]
fn unknown_config_home_leaves_only_system_monitors_files_to_check() {
    let t = system("3.58.0-6ubuntu1");
    t.file(
        "/srv/u/.xsessionrc",
        "export XDG_CONFIG_HOME=$(settings_dir)\n",
    )
    .file("/srv/u/.config/monitors.xml", BROKEN)
    .file("/etc/xdg/monitors.xml", BROKEN);
    let shown = run(&t);
    assert_eq!(shown.len(), 1, "{shown:#?}");
    assert!(shown[0].contains("at /etc/xdg/monitors.xml:2 Monitors config incomplete"));
}

#[test]
fn file_lookup_errors_and_the_read_size_limit_are_reported() {
    let t = system("3.58.0-6ubuntu1");
    let user = "/srv/u/.config/monitors.xml";
    let target = format!("/srv/u/{}", "a".repeat(300));
    t.link(user, &target);
    let expected = std::fs::symlink_metadata(t.path(&target)).unwrap_err();
    let mut cx = Context::new(RootFs::new(t.root()).unwrap());
    cx.home = Some(HOME.into());
    assert!(matches!(
        MonitorsRefused.fixes(&cx),
        Err(CheckError::Fs(FsError::Io { path, source }))
            if path == std::path::Path::new(user)
                && source.raw_os_error() == expected.raw_os_error()
    ));
    std::fs::remove_file(t.path(user)).unwrap();
    let file = std::fs::File::create(t.path(user)).unwrap();
    file.set_len(doctor_core::rootfs::MAX_FILE_SIZE + 1)
        .unwrap();
    assert!(matches!(
        MonitorsRefused.fixes(&cx),
        Err(CheckError::Fs(FsError::TooLarge(path))) if path == std::path::Path::new(user)
    ));
}

#[test]
fn nothing_is_judged_without_i3_or_gnome_flashback() {
    let t = system("3.58.0-6ubuntu1");
    t.file("/srv/u/.config/monitors.xml", BROKEN);
    assert_eq!(run(&t).len(), 1);
    std::fs::remove_file(t.path("/usr/share/xsessions/regolith-x11.desktop")).unwrap();
    assert!(run(&t).is_empty());
    let t = system("3.58.0-6ubuntu1");
    t.file("/srv/u/.config/monitors.xml", BROKEN).file(
        "/var/lib/dpkg/status",
        "Package: gnome-flashback\nStatus: deinstall ok config-files\nArchitecture: amd64\nVersion: 3.58.0-6\n\n",
    );
    assert!(run(&t).is_empty());
}
