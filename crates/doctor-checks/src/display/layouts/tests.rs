use super::*;

#[test]
fn only_monitor_checks_collect_color_profile_parameters() {
    for text in [
        "color_profile srgb scale 2",
        "color_profile icc /home/u/studio-color.icc scale 2",
    ] {
        let words: Vec<_> = text.split_whitespace().map(str::to_owned).collect();
        assert_eq!(
            monitor_parameters(&words),
            [Parameter::ColorProfile, Parameter::Scale]
        );
        let mut display = Vec::new();
        sway_parameters(&words, &mut display);
        assert_eq!(display, [Parameter::Scale]);
    }
}

use doctor_core::testutil::TempTree;
use doctor_core::{Check, Context};

const HOME: &str = "/srv/u";
const REG: &str = "/srv/u/.config/regolith3";
const KANSHI: &str = "/srv/u/.config/regolith3/kanshi/config";
const PROFILES: &str = "/srv/u/.config/regolith3/kanshi/profiles";
const SWAY_FILE: &str = "/srv/u/.config/regolith3/sway/config.d/90_layout";
const DEFAULT: &str = "/srv/u/.config/kanshi/config";
const UNIT: &str = "/usr/lib/systemd/user/regolith-init-kanshi.service";

/// A sway system with kanshi `version` and regolith-displayd, Regolith's
/// kanshi unit, an additive sway root configuration, the reload hook and
/// a kanshi configuration including the profile folder.
fn system(version: &str) -> TempTree {
    let t = TempTree::new();
    let status = format!(
        "Package: dpkg\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.22\n\n\
         Package: kanshi\nStatus: install ok installed\nArchitecture: amd64\nVersion: {version}\n\n\
         Package: regolith-displayd\nStatus: install ok installed\nArchitecture: amd64\nVersion: 0.6.0-1\n\n"
    );
    t.file("/var/lib/dpkg/status", status)
        .file(
            "/usr/share/wayland-sessions/regolith-wayland.desktop",
            "[Desktop Entry]\nName=Regolith on Wayland\nDesktopNames=Regolith-Wayland:GNOME:sway\n",
        )
        .file(
            UNIT,
            "[Service]\nExecStart=/usr/bin/kanshi -c %h/.config/regolith3/kanshi/config\n",
        )
        .file(
            "/etc/regolith/sway/config",
            "include /usr/share/regolith/common/config.d/*\n\
             include /usr/share/regolith/sway/config.d/*\n\
             include ~/.config/regolith3/common-wm/config.d/*\n\
             include ~/.config/regolith3/sway/config.d/*\n",
        )
        .file(RELOAD_HOOK, "exec_always kanshictl reload\n")
        .file(KANSHI, "include ~/.config/regolith3/kanshi/profiles/*\n")
        .dir(HOME);
    t
}

fn run(check: &dyn Check, t: &TempTree) -> Vec<String> {
    let mut cx = Context::new(RootFs::new(t.root()).unwrap());
    cx.home = Some(HOME.into());
    crate::shown::proposals(&check.fixes(&cx).unwrap())
}

/// The first line of each finding.
fn heads(check: &dyn Check, t: &TempTree) -> Vec<String> {
    run(check, t)
        .iter()
        .map(|s| s.lines().next().unwrap().to_owned())
        .collect()
}

const SECOND: &str = "a second kanshi is launched next to Regolith's";

#[test]
fn a_second_kanshi_is_found_in_sway_files_and_started_autostart_entries() {
    let t = system("1.9.0-1");
    t.file(
        SWAY_FILE,
        "exec kanshi\nexec_always /usr/bin/kanshi -c /srv/k\nexec swaybg\n",
    )
    .file(
        "/srv/u/.config/autostart/screens.desktop",
        "[Desktop Entry]\nType=Application\nName=Screens\nExec=env kanshi\n",
    )
    .file(
        "/srv/u/.config/autostart/other.desktop",
        "[Desktop Entry]\nType=Application\nName=Other\nExec=swayidle\n",
    );
    let shown = run(&KanshiLaunches, &t);
    assert_eq!(shown.len(), 3, "{shown:#?}");
    assert_eq!(
        shown[0],
        format!(
            "Error {SECOND}: this line starts kanshi, which Regolith already starts through regolith-init-kanshi.service, and kanshi has no single-instance guard\n  at {SWAY_FILE}:1 exec kanshi\n  fix ReportOnly: Drop this launch: Regolith starts kanshi itself through regolith-init-kanshi.service, and two kanshi instances compete for the same outputs.\n  repair None"
        )
    );
    assert!(
        shown[1].contains("no single-instance guard; every sway reload starts one more\n")
            && shown[1].contains(&format!("at {SWAY_FILE}:2 exec_always /usr/bin/kanshi")),
        "{shown:#?}"
    );
    assert!(
        shown[2].contains("autostart entry \"Screens\" starts kanshi")
            && shown[2].contains("at /srv/u/.config/autostart/screens.desktop:4 Exec=env kanshi"),
        "{shown:#?}"
    );
    // A hidden entry is not started.
    t.file(
        "/srv/u/.config/autostart/screens.desktop",
        "[Desktop Entry]\nType=Application\nName=Screens\nExec=kanshi\nHidden=true\n",
    );
    assert_eq!(run(&KanshiLaunches, &t).len(), 2);
}

#[test]
fn classic_autostart_reports_an_early_kanshi_when_its_condition_matches() {
    let t = system("1.9.0-1");
    let path = "/srv/u/.config/autostart/screens.desktop";
    let entry = "[Desktop Entry]\nType=Application\nName=Screens\nExec=kanshi\nX-GNOME-Autostart-Phase=Initialization\n";
    t.file(path, entry);
    assert!(run(&KanshiLaunches, &t).is_empty());
    t.file("/usr/libexec/gnome-session-binary", "AutostartCondition")
        .file(
            path,
            format!("{entry}AutostartCondition=GNOME3 if-session regolith-x11\n"),
        );
    assert!(run(&KanshiLaunches, &t).is_empty());
    t.file(
        path,
        format!("{entry}AutostartCondition=GNOME3 if-session regolith-wayland\n"),
    );
    let shown = run(&KanshiLaunches, &t);
    assert_eq!(shown.len(), 1, "{shown:#?}");
    assert!(shown[0].contains(&format!("at {path}:4 Exec=kanshi")));
}

#[test]
fn kanshi_own_file_is_reported_unless_regolith_kanshi_reads_it() {
    let t = system("1.9.0-1");
    t.file(DEFAULT, "profile d {\n output DP-1 enable\n}\n");
    let shown = run(&KanshiLaunches, &t);
    assert_eq!(
        shown,
        [format!(
            "Warning kanshi's own configuration file {DEFAULT} is never read: Regolith's kanshi reads {KANSHI} and its includes only, so the profiles in {DEFAULT} do nothing\n  at {DEFAULT} kanshi's own configuration file\n  at {KANSHI} the configuration Regolith's kanshi reads\n  fix ReportOnly: Move the profiles into {REG}/kanshi/profiles/, the folder Regolith's configuration includes, or include {DEFAULT} from {KANSHI}.\n  repair None"
        )]
    );
    // Included (through a link), it is read.
    t.link("/srv/u/layout.conf", DEFAULT)
        .file(KANSHI, "include /srv/u/layout.conf\n");
    let shown = run(&KanshiLaunches, &t);
    assert!(shown.is_empty(), "{shown:#?}");
    // XDG_CONFIG_HOME in the window manager's environment moves the file;
    // a value the model cannot follow drops the warning.
    t.file(KANSHI, "include ~/.config/regolith3/kanshi/profiles/*\n")
        .file("/srv/u/dots/kanshi/config", "# dots\n")
        .file(
            &format!("{REG}/sway/env"),
            "XDG_CONFIG_HOME=relative:/srv/u/dots\n",
        );
    let shown = heads(&KanshiLaunches, &t);
    assert_eq!(shown.len(), 1);
    assert!(shown[0].contains("/srv/u/dots/kanshi/config is never read"));
    // The environment file expands nothing: `$(dots)` is a relative value,
    // so ~/.config holds. A shell profile the model cannot follow makes
    // the value unknown.
    t.file(&format!("{REG}/sway/env"), "XDG_CONFIG_HOME=$(dots)\n");
    let shown = heads(&KanshiLaunches, &t);
    assert_eq!(shown.len(), 1);
    assert!(shown[0].contains(&format!("file {DEFAULT} is never read")));
    std::fs::remove_file(t.path(&format!("{REG}/sway/env"))).unwrap();
    t.file("/srv/u/.profile", "XDG_CONFIG_HOME=$(dots)\n");
    let shown = run(&KanshiLaunches, &t);
    assert!(shown.is_empty(), "{shown:#?}");
    std::fs::remove_file(t.path("/srv/u/.profile")).unwrap();
    // Empty: back to ~/.config. A directory or a dangling link is no file.
    t.file(&format!("{REG}/sway/env"), "XDG_CONFIG_HOME=\n");
    assert_eq!(run(&KanshiLaunches, &t).len(), 1);
    std::fs::remove_file(t.path(DEFAULT)).unwrap();
    t.dir(DEFAULT);
    assert!(run(&KanshiLaunches, &t).is_empty());
    std::fs::remove_dir(t.path(DEFAULT)).unwrap();
    t.link(DEFAULT, "/srv/u/nowhere");
    assert!(run(&KanshiLaunches, &t).is_empty());
    std::fs::remove_file(t.path(DEFAULT)).unwrap();
    t.link(DEFAULT, "config");
    assert!(run(&KanshiLaunches, &t).is_empty());
}

#[test]
fn nothing_is_judged_unless_regolith_starts_kanshi() {
    let t = system("1.9.0-1");
    t.file(SWAY_FILE, "exec kanshi\n");
    assert_eq!(run(&KanshiLaunches, &t).len(), 1);
    // The unit masked, or missing.
    std::fs::remove_file(t.path(UNIT)).unwrap();
    t.link(UNIT, "/dev/null");
    assert!(run(&KanshiLaunches, &t).is_empty());
    std::fs::remove_file(t.path(UNIT)).unwrap();
    assert!(run(&KanshiLaunches, &t).is_empty());
    assert!(run(&KanshiShadowed, &t).is_empty());
    assert!(run(&SwayOutputOverridden, &t).is_empty());
    // No home.
    let t = system("1.9.0-1");
    t.file(SWAY_FILE, "exec kanshi\n");
    let cx = Context::new(RootFs::new(t.root()).unwrap());
    assert!(KanshiLaunches.fixes(&cx).unwrap().is_empty());
}

#[test]
fn an_unresolvable_kanshi_config_path_reports_the_lookup_error() {
    let t = system("1.9.0-1");
    let target = format!("/srv/u/{}", "a".repeat(300));
    t.link(DEFAULT, &target);
    let expected = std::fs::symlink_metadata(t.path(&target)).unwrap_err();
    let mut cx = Context::new(RootFs::new(t.root()).unwrap());
    cx.home = Some(HOME.into());
    assert!(matches!(
        KanshiLaunches.fixes(&cx),
        Err(CheckError::Fs(FsError::Io { path, source }))
            if path == std::path::Path::new(DEFAULT)
                && source.raw_os_error() == expected.raw_os_error()
    ));
}

fn profiles(t: &TempTree, files: &[(&str, &str)]) {
    for (name, text) in files {
        t.file(&format!("{PROFILES}/{name}"), *text);
    }
}

/// The (shadowed, shadowing) profile names DISP-009 reports.
fn shadowing(version: &str, files: &[(&str, &str)]) -> Vec<(String, String)> {
    let t = system(version);
    profiles(&t, files);
    heads(&KanshiShadowed, &t)
        .iter()
        .map(|head| {
            let rest = head
                .strip_prefix("Warning kanshi profile ")
                .unwrap_or_else(|| panic!("{head}"));
            let (p, rest) = rest.split_once(" is never picked").unwrap();
            let rest = rest.split_once("the earlier profile ").unwrap().1;
            let q = rest.split_once(" matches every").unwrap().0;
            (p.to_owned(), q.to_owned())
        })
        .collect()
}

fn pair(p: &str, q: &str) -> (String, String) {
    (p.to_owned(), q.to_owned())
}

#[test]
fn a_shadowed_profile_is_reported_with_both_profile_lines() {
    let t = system("1.9.0-1");
    profiles(
        &t,
        &[
            ("a", "profile wide {\n output *\n}\n"),
            ("b", "profile laptop {\n output eDP-1 enable\n}\n"),
        ],
    );
    let a = format!("{PROFILES}/a");
    let b = format!("{PROFILES}/b");
    assert_eq!(
        run(&KanshiShadowed, &t),
        [format!(
            "Warning kanshi profile laptop is never picked by kanshi's automatic matching: the earlier profile wide matches every monitor set it matches, and kanshi applies the first matching profile\n  at {b}:1 profile laptop\n  at {a}:1 profile wide, read earlier\n  fix ReportOnly: Remove or rename the profile file holding wide so that the saved profile laptop comes first; regolith-displayd names the files it writes so that profiles naming monitors by description sort last, and an upgrade can leave old-named files next to new ones.\n  repair None"
        )]
    );
    // Nothing while kanshi refuses the configuration.
    t.file(&format!("{PROFILES}/c"), "profile broken {\n bogus\n}\n");
    assert!(run(&KanshiShadowed, &t).is_empty());
}

#[test]
fn shadowing_follows_the_stored_order() {
    // Equal fixed outputs, in any written order on 1.9 (fixed regular
    // outputs first, then the ones holding `*`).
    assert_eq!(
        shadowing(
            "1.9.0-1",
            &[
                (
                    "a",
                    "profile q {\n output * enable\n output DP-1 enable\n}\n"
                ),
                (
                    "b",
                    "profile p {\n output DP-1 enable\n output HDMI-A-1 enable\n}\n"
                ),
            ],
        ),
        [pair("p", "q")]
    );
    // Before 1.9, regular outputs are stored in reverse, the lone `*` last.
    assert_eq!(
        shadowing(
            "1.7.0-1",
            &[
                (
                    "a",
                    "profile q {\n output DP-1 enable\n output HDMI-A-1 enable\n}\n"
                ),
                (
                    "b",
                    "profile p {\n output DP-1 enable\n output HDMI-A-1 enable\n}\n"
                ),
                (
                    "c",
                    "profile r {\n output HDMI-A-1 enable\n output DP-1 enable\n}\n"
                ),
            ],
        ),
        [pair("p", "q")]
    );
    // Before 1.9 the lone `*` is stored last, so it stands against P's
    // last entry.
    assert_eq!(
        shadowing(
            "1.7.0-1",
            &[
                (
                    "a",
                    "profile q {\n output * enable\n output DP-1 enable\n}\n"
                ),
                (
                    "b",
                    "profile p {\n output HDMI-A-1 enable\n output DP-1 enable\n}\n"
                ),
            ],
        ),
        [pair("p", "q")]
    );
    // On 1.9 a `*` of Q stored before a later fixed entry that is not `*`
    // (an escaped `*` sorts with the `*` group) could starve it.
    let starving = [
        (
            "a",
            "profile q {\n output * enable\n output \"A\\\\*B\" enable\n}\n",
        ),
        (
            "b",
            "profile p {\n output HDMI-A-1 enable\n output \"A\\\\*B\" enable\n}\n",
        ),
    ];
    assert_eq!(shadowing("1.9.0-1", &starving), []);
    // Nameless profiles are named by their reading order.
    assert_eq!(
        shadowing(
            "1.9.0-1",
            &[
                ("a", "profile {\n output *\n}\n"),
                ("b", "profile {\n output DP-1\n}\n"),
            ],
        ),
        [pair("<anonymous profile 2>", "<anonymous profile 1>")]
    );
    // Different counts of fixed outputs never shadow without flexibility;
    // empty profiles are skipped.
    assert_eq!(
        shadowing(
            "1.9.0-1",
            &[
                ("a", "profile {\n}\n"),
                ("b", "profile q {\n output DP-1 enable\n}\n"),
                (
                    "c",
                    "profile p {\n output DP-1 enable\n output HDMI-A-1 enable\n}\n"
                ),
            ],
        ),
        []
    );
}

#[test]
fn flexible_profiles_shadow_by_their_fixed_prefix() {
    // Q flexible with `*`: Q's fixed outputs as a prefix of P's.
    assert_eq!(
        shadowing(
            "1.9.0-1",
            &[
                (
                    "a",
                    "profile q {\n output DP-1 enable\n ...output * disable\n}\n"
                ),
                (
                    "b",
                    "profile p {\n output DP-1 enable\n output HDMI-A-1 enable\n}\n"
                ),
                (
                    "c",
                    "profile r {\n output DP-1 enable\n ...output HDMI-A-1 enable\n}\n"
                ),
            ],
        ),
        [pair("p", "q"), pair("r", "q")]
    );
    // Q flexible without `*`: P fixed with the same fixed outputs.
    assert_eq!(
        shadowing(
            "1.9.0-1",
            &[
                (
                    "a",
                    "profile q {\n output DP-1 enable\n ...output HDMI-A-1 enable\n}\n"
                ),
                ("b", "profile p {\n output DP-1 enable\n}\n"),
                (
                    "c",
                    "profile r {\n output DP-1 enable\n ...output HDMI-A-2 enable\n}\n"
                ),
                (
                    "d",
                    "profile s {\n output DP-1 enable\n output DP-2 enable\n}\n"
                ),
            ],
        ),
        [pair("p", "q")]
    );
    // Q fixed, P flexible: never.
    assert_eq!(
        shadowing(
            "1.9.0-1",
            &[
                ("a", "profile q {\n output DP-1 enable\n}\n"),
                (
                    "b",
                    "profile p {\n output DP-1 enable\n ...output * enable\n}\n"
                ),
            ],
        ),
        []
    );
}

#[test]
fn aliases_and_globs_follow_the_installed_kanshi() {
    let config = [
        (
            "a",
            "output DP-1 alias $main\nprofile q {\n output $main enable\n}\n",
        ),
        ("b", "profile p {\n output DP-1 enable\n}\n"),
    ];
    // Aliases resolve from 1.7.
    assert_eq!(shadowing("1.9.0-1", &config), [pair("p", "q")]);
    assert_eq!(shadowing("1.7.0-1", &config), [pair("p", "q")]);
    // A glob-bearing criterion takes the profile out of the comparison
    // from 1.8; before, it is compared as text.
    let globbed = [
        ("a", "profile q {\n output \"Dell*\" enable\n}\n"),
        ("b", "profile p {\n output \"Dell*\" enable\n}\n"),
    ];
    assert_eq!(shadowing("1.9.0-1", &globbed), []);
    assert_eq!(shadowing("1.7.0-1", &globbed), [pair("p", "q")]);
}

const USER_SWAY: &str = "/srv/u/.config/regolith3/sway/config.d/90_layout";

#[test]
fn user_output_lines_a_profile_sets_too_are_reported() {
    let t = system("1.9.0-1");
    profiles(
        &t,
        &[(
            "a",
            "profile p {\n output DP-1 enable mode 1920x1080 position 0,0 scale 2\n output HDMI-A-1 disable\n output DP-2 mode 1280x720\n output * enable\n}\n",
        )],
    );
    t.file(
        USER_SWAY,
        "output DP-1 mode --custom 1920x1080@60Hz pos 10 20 bg /srv/x fill\n\
         output HDMI-A-1 {\n  resolution 800 600\n  enable\n}\n\
         output DP-2 scale 2 transform 90 clockwise\n\
         output * scale 1\n\
         output DP-1 dpms on adaptive_sync on\n",
    );
    let shown = run(&SwayOutputOverridden, &t);
    let profile = format!("{PROFILES}/a");
    assert_eq!(
        shown,
        [
            format!(
                "Warning sway output line for DP-1 sets mode, position here, but the kanshi profile output for DP-1 sets them too, and kanshi writes its values over the line's whenever that profile applies and that output is connected\n  at {USER_SWAY}:1 output DP-1\n  at {profile}:2 output DP-1\n  fix ReportOnly: Move the setting into the kanshi profile (Settings ▸ Displays saves layouts there) or drop the line from the sway configuration.\n  repair None"
            ),
            format!(
                "Warning sway output line for HDMI-A-1 sets on/off here, but the kanshi profile output for HDMI-A-1 sets them too, and kanshi writes its values over the line's whenever that profile applies and that output is connected\n  at {USER_SWAY}:2 output HDMI-A-1\n  at {profile}:3 output HDMI-A-1\n  fix ReportOnly: Move the setting into the kanshi profile (Settings ▸ Displays saves layouts there) or drop the line from the sway configuration.\n  repair None"
            ),
        ]
    );
}

#[test]
fn the_reload_hook_and_shadowing_decide_whether_kanshi_writes_over() {
    let t = system("1.9.0-1");
    profiles(
        &t,
        &[("a", "profile p {\n output DP-1 enable scale 2\n}\n")],
    );
    t.file(USER_SWAY, "output DP-1 scale 1\n");
    assert_eq!(run(&SwayOutputOverridden, &t).len(), 1);
    // A user partial of the hook's name replaces it, or (empty) turns it
    // off.
    let partial = format!("{REG}/sway/config.d/81_gsd_integrations");
    t.file(&partial, "");
    assert!(run(&SwayOutputOverridden, &t).is_empty());
    t.file(&partial, "exec_always true\n");
    assert!(run(&SwayOutputOverridden, &t).is_empty());
    // Without the hook loaded, nothing.
    std::fs::remove_file(t.path(&partial)).unwrap();
    assert_eq!(run(&SwayOutputOverridden, &t).len(), 1);
    std::fs::remove_file(t.path(RELOAD_HOOK)).unwrap();
    assert!(run(&SwayOutputOverridden, &t).is_empty());
    // A shadowed profile's outputs, and outputs a global output names,
    // do not count.
    let t = system("1.9.0-1");
    profiles(
        &t,
        &[
            ("a", "profile q {\n output *\n}\n"),
            ("b", "profile p {\n output DP-1 enable scale 2\n}\n"),
        ],
    );
    t.file(USER_SWAY, "output DP-1 scale 1\n");
    assert!(run(&SwayOutputOverridden, &t).is_empty());
    let t = system("1.9.0-1");
    profiles(
        &t,
        &[(
            "a",
            "output DP-1 scale 2\nprofile p {\n output DP-1 enable scale 2\n}\n",
        )],
    );
    t.file(USER_SWAY, "output DP-1 scale 1\n");
    assert!(run(&SwayOutputOverridden, &t).is_empty());
    // Shipped output lines are not the user's.
    let t = system("1.9.0-1");
    profiles(
        &t,
        &[("a", "profile p {\n output DP-1 enable scale 2\n}\n")],
    );
    t.file(
        "/usr/share/regolith/sway/config.d/50_out",
        "output DP-1 scale 1\n",
    );
    assert!(run(&SwayOutputOverridden, &t).is_empty());
}

#[test]
fn unrelated_blocks_and_bare_output_lines_do_not_hide_an_override() {
    let t = system("1.9.0-1");
    t.file(
        USER_SWAY,
        "input type:touchpad {\n  tap enabled\n}\noutput\noutput DP-1 scale 1\n",
    );
    profiles(
        &t,
        &[("a", "profile p {\n output DP-1 enable scale 2\n}\n")],
    );
    let shown = run(&SwayOutputOverridden, &t);
    assert_eq!(shown.len(), 1, "{shown:#?}");
    assert!(shown[0].contains(&format!("at {USER_SWAY}:5 output DP-1\n")));

    // A refused kanshi configuration cannot override the sway line.
    t.file(KANSHI, "profile incomplete {\n");
    assert!(run(&SwayOutputOverridden, &t).is_empty());
}

#[test]
fn profile_outputs_set_what_their_last_state_directive_allows() {
    let output = |settings: Vec<Setting>| ProfileOutput {
        path: String::new(),
        line: 1,
        criterion: "DP-1".into(),
        flexible: false,
        settings,
        mode: None,
        transform: None,
        scale: None,
    };
    assert!(sets(&output(vec![Setting::Mode])).is_empty());
    assert_eq!(
        sets(&output(vec![
            Setting::Enable,
            Setting::Mode,
            Setting::Disable
        ])),
        [Parameter::OnOff]
    );
    assert_eq!(
        sets(&output(vec![
            Setting::Disable,
            Setting::Transform,
            Setting::AdaptiveSync,
            Setting::Enable,
            Setting::Position,
            Setting::Scale,
        ])),
        [
            Parameter::OnOff,
            Parameter::Transform,
            Parameter::AdaptiveSync,
            Parameter::Position,
            Parameter::Scale,
        ]
    );
    let names: Vec<&str> = [
        Parameter::Mode,
        Parameter::Position,
        Parameter::Scale,
        Parameter::Transform,
        Parameter::AdaptiveSync,
        Parameter::OnOff,
    ]
    .iter()
    .map(|p| p.name())
    .collect();
    assert_eq!(
        names,
        [
            "mode",
            "position",
            "scale",
            "transform",
            "adaptive_sync",
            "on/off"
        ]
    );
}

#[test]
fn sway_subcommands_are_read_with_their_arguments() {
    let parse = |line: &str| {
        let words: Vec<String> = line.split_whitespace().map(str::to_owned).collect();
        let mut found = Vec::new();
        sway_parameters(&words, &mut found);
        found
    };
    assert_eq!(
        parse("res 1920 1080 scale_filter nearest"),
        [Parameter::Mode]
    );
    assert_eq!(parse("mode"), [Parameter::Mode]);
    assert_eq!(
        parse("position 1,2 transform flipped"),
        [Parameter::Position, Parameter::Transform]
    );
    assert_eq!(
        parse("background #000000 solid_color disable"),
        [Parameter::OnOff]
    );
    assert_eq!(parse("bg /x fill #000 enable"), [Parameter::OnOff]);
    assert_eq!(
        parse("ADAPTIVE_SYNC on mode 1x1 mode 2x2"),
        [Parameter::AdaptiveSync, Parameter::Mode]
    );
    assert_eq!(parse("power off subpixel rgb hdr on unknown"), []);
}
