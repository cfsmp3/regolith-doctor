use super::*;

use doctor_core::testutil::TempTree;
use doctor_core::{Check, Context, RootFs};

const HOME: &str = "/srv/u";
const I3_FILE: &str = "/srv/u/.config/regolith3/i3/config.d/90_layout";
const SWAY_FILE: &str = "/srv/u/.config/regolith3/sway/config.d/90_layout";
const COMMON: &str = "/srv/u/.config/regolith3/common-wm/config.d/90_layout";

#[test]
fn x_start_files_visit_first_column_lines_with_original_positions() {
    let tree = TempTree::new();
    let xprofile = "/home/u/.xprofile";
    let xsessionrc = "/home/u/.xsessionrc";
    tree.file(
        xprofile,
        " xrandr --auto\r\nxrandr --fb 2880x1800\r\n\txrandr --auto",
    );
    let fs = RootFs::new(tree.root()).unwrap();
    let lines = || {
        let mut seen = Vec::new();
        x_start_lines(&fs, "/home/u", |path, line, text| {
            seen.push((path.to_owned(), line, text.to_owned()));
        })
        .unwrap();
        seen
    };
    let first = (xprofile.to_owned(), 2, "xrandr --fb 2880x1800".to_owned());
    assert_eq!(lines(), std::slice::from_ref(&first));
    tree.file(xsessionrc, "autorandr --change");
    assert_eq!(
        lines(),
        [
            first,
            (xsessionrc.to_owned(), 1, "autorandr --change".to_owned())
        ]
    );
}

fn judged(line: &str) -> Option<Kind> {
    judge(&words(line), HOME)
}

#[test]
fn layout_commands_are_recognised_after_the_program_normalisation() {
    assert_eq!(
        judged("xrandr --output DP-1 --mode 1920x1080"),
        Some(Kind::Layout)
    );
    assert_eq!(judged("/usr/bin/xrandr --fb 3840x1080"), Some(Kind::Layout));
    assert_eq!(
        judged("env DISPLAY=:0 xrandr --output DP-1 --off"),
        Some(Kind::Switch)
    );
    assert_eq!(judged("xrandr --output DP-1 --auto"), Some(Kind::Switch));
    assert_eq!(
        judged("xrandr --output DP-1 --auto --primary"),
        Some(Kind::Layout)
    );
    assert_eq!(judged("xrandr --output --off --auto"), Some(Kind::Layout));
    assert_eq!(
        judged("xrandr --output DP-1 --off --output"),
        Some(Kind::Layout)
    );
    assert_eq!(judged("xrandr --listmonitors"), None);
    assert_eq!(judged("xrandr --output DP-1"), None);
    assert_eq!(judged("autorandr --change"), Some(Kind::Layout));
    assert_eq!(judged("~/.screenlayout/dual.sh"), Some(Kind::Layout));
    assert_eq!(
        judged("/srv/u/./.screenlayout//a/../dual.sh"),
        Some(Kind::Layout)
    );
    assert_eq!(judged("sh -c /srv/u/.screenlayout/dual.sh"), None);
    assert_eq!(judged("~"), None);
    assert_eq!(judged("/srv/u/.screenlayout"), None);
    assert_eq!(judged("dual.sh"), None);
    assert_eq!(judged(""), None);
}

#[test]
fn a_binding_runs_the_first_exec_command() {
    assert_eq!(
        binding_exec("exec xrandr --output DP-1 --off").as_deref(),
        Some("xrandr --output DP-1 --off")
    );
    assert_eq!(
        binding_exec("focus left; EXEC \"xrandr --auto\"; exec other").as_deref(),
        Some("\"xrandr --auto\"")
    );
    assert_eq!(
        binding_exec("exec 'a;b' ; exec c").as_deref(),
        Some("'a;b'")
    );
    assert_eq!(binding_exec("exec a\\;b").as_deref(), Some("a\\;b"));
    assert_eq!(binding_exec("focus left; ;"), None);
    assert_eq!(normalize("/a/../../b/./c//"), "/b/c");
}

/// A system with the i3 and sway sessions, additive root configurations
/// and the home.
fn system() -> TempTree {
    let t = TempTree::new();
    t.file(
        "/var/lib/dpkg/status",
        "Package: dpkg\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.22\n\n",
    )
    .file(
        "/usr/share/xsessions/regolith-x11.desktop",
        "[Desktop Entry]\nName=Regolith\n",
    )
    .file(
        "/usr/share/wayland-sessions/regolith-wayland.desktop",
        "[Desktop Entry]\nName=Regolith on Wayland\n",
    )
    .dir(HOME);
    for wm in ["i3", "sway"] {
        t.file(
            &format!("/etc/regolith/{wm}/config"),
            format!(
                "include /usr/share/regolith/common/config.d/*\n\
                 include /usr/share/regolith/{wm}/config.d/*\n\
                 include ~/.config/regolith3/common-wm/config.d/*\n\
                 include ~/.config/regolith3/{wm}/config.d/*\n"
            ),
        );
    }
    t
}

fn run(t: &TempTree) -> Vec<String> {
    let mut cx = Context::new(RootFs::new(t.root()).unwrap());
    cx.home = Some(HOME.into());
    crate::shown::proposals(&XrandrLayouts.fixes(&cx).unwrap())
}

fn heads(t: &TempTree) -> Vec<String> {
    run(t)
        .iter()
        .map(|s| s.lines().next().unwrap().to_owned())
        .collect()
}

const I3_TAIL: &str = "arranges monitors behind GNOME Flashback's back: it holds until the next hotplug, resume or Settings apply, when GNOME Flashback re-applies its stored or default layout";
const SWAY_TAIL: &str = "arranges X11 outputs; in the sway session it reaches only Xwayland's outputs and has no effect on the Wayland ones";

#[test]
fn each_session_reports_the_commands_of_its_user_files() {
    let t = system();
    t.file(COMMON, "exec_always --no-startup-id autorandr -c\n")
        .file(
            I3_FILE,
            "bindsym $mod+p exec xrandr --output DP-1 --off\nbindsym $mod+o exec ~/.screenlayout/dual.sh\nbindsym $mod+i focus left\n",
        )
        .file(SWAY_FILE, "exec xrandr --output DP-1 --off\n")
        .file(
            "/usr/share/regolith/i3/config.d/50_shipped",
            "exec xrandr --output DP-1 --auto\n",
        );
    let shown = run(&t);
    assert_eq!(
        shown[0],
        format!(
            "Warning `--no-startup-id autorandr -c` {I3_TAIL}\n  at {COMMON}:1 --no-startup-id autorandr -c\n  fix ReportOnly: Save the layout in Settings ▸ Displays instead, where GNOME Flashback keeps it and applies it again.\n  repair None"
        )
    );
    assert_eq!(
        heads(&t),
        [
            format!("Warning `--no-startup-id autorandr -c` {I3_TAIL}"),
            format!("Info `exec xrandr --output DP-1 --off` {I3_TAIL}"),
            format!("Warning `exec ~/.screenlayout/dual.sh` {I3_TAIL}"),
            format!("Warning `--no-startup-id autorandr -c` {SWAY_TAIL}"),
            format!("Warning `xrandr --output DP-1 --off` {SWAY_TAIL}"),
        ]
    );
    assert!(
        run(&t)[4].contains("fix ReportOnly: Arrange the monitors in Settings ▸ Displays, which saves them for kanshi, or with an output line in the sway configuration.")
    );
}

#[test]
fn i3_reads_the_x_session_start_files_from_the_first_column() {
    let t = system();
    std::fs::remove_file(t.path("/usr/share/wayland-sessions/regolith-wayland.desktop")).unwrap();
    t.file(
        "/srv/u/.xprofile",
        "xrandr --output HDMI-1 --right-of DP-1\r\n  xrandr --fb 1x1\nif true; then\n\txrandr --fb 1x1\nfi\n",
    )
    .file("/srv/u/.xsessionrc", "autorandr --change\n");
    let shown = run(&t);
    assert_eq!(shown.len(), 2, "{shown:#?}");
    assert!(shown[0].contains("at /srv/u/.xprofile:1 xrandr --output HDMI-1 --right-of DP-1\n"));
    assert!(shown[1].contains("at /srv/u/.xsessionrc:1 autorandr --change\n"));
    t.file("/etc/X11/xinit/xinitrc-common", "");
    assert!(run(&t).is_empty());
    // Not for sway.
    let t = system();
    std::fs::remove_file(t.path("/usr/share/xsessions/regolith-x11.desktop")).unwrap();
    t.file("/srv/u/.xprofile", "autorandr --change\n");
    assert!(run(&t).is_empty());
    // Without a home, nothing.
    let t = system();
    t.file("/srv/u/.xprofile", "autorandr --change\n");
    let cx = Context::new(RootFs::new(t.root()).unwrap());
    assert!(XrandrLayouts.fixes(&cx).unwrap().is_empty());
}

#[test]
fn query_only_xrandr_commands_are_ignored() {
    let t = system();
    t.file(
        I3_FILE,
        "exec xrandr --listmonitors\nbindsym $mod+p exec xrandr --query\n",
    )
    .file("/srv/u/.xsessionrc", "autorandr --change\n");
    let shown = run(&t);
    assert_eq!(shown.len(), 1, "{shown:#?}");
    assert!(shown[0].contains("at /srv/u/.xsessionrc:1 autorandr --change\n"));
}

#[test]
fn a_user_root_configuration_is_the_users() {
    let t = system();
    std::fs::remove_file(t.path("/usr/share/wayland-sessions/regolith-wayland.desktop")).unwrap();
    t.file(
        "/srv/u/.config/regolith3/i3/config",
        "exec xrandr --output DP-1 --scale 2x2\n",
    );
    assert_eq!(
        heads(&t),
        [format!(
            "Warning `xrandr --output DP-1 --scale 2x2` {I3_TAIL}"
        )]
    );
}
