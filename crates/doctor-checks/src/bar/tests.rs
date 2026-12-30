//! The bar checks on trees built at run time: each finding they make, and
//! the cases where they stay silent.

use doctor_core::fix::{Edit, FileEdit, Proposal, Reason, Repair};
use doctor_core::i3status_rs::doctor;
use doctor_core::spawn::Output;
use doctor_core::testutil::TempTree;
use doctor_core::{Check, CheckId, Context, Evidence, Finding, RootFs, Session, Severity};

use super::program::{DEFAULT_FONT, PROGRAM, StatusProgram, VersionSource, sway_programs, version};
use super::{
    BarConfig, BarDevices, BarDoctor, BarFiles, BarFragments, BarParity, BarPrograms, BarReturns,
    BarTime, BarVersion, STATUS_CONFIG,
};
use crate::desktop::Desktop;

const HOME: &str = "/home/user";
const CONF_D: &str = "/home/user/.config/regolith3/i3xrocks/conf.d";
const SHIPPED_CONF_D: &str = "/usr/share/i3xrocks/conf.d";
const XRESOURCES: &str = "/home/user/.config/regolith3/Xresources";
const SWAY_PARTIAL: &str = "/usr/share/regolith/sway/config.d/70_bar_i3status-rs";
const I3_PARTIAL: &str = "/usr/share/regolith/i3/config.d/70_bar";
const USER_SWAY: &str = "/home/user/.config/regolith3/sway/config.d";
const USER_I3: &str = "/home/user/.config/regolith3/i3/config.d";
/// A binary path no test system has, so that a run the tests let through
/// fails to start instead of starting a real i3status-rs.
const BINARY: &str = "/opt/regolith-doctor-tests/bin/i3status-rs";

/// A system with a home and neither session.
pub(super) fn tree() -> TempTree {
    let tree = TempTree::new();
    tree.file(
        "/etc/os-release",
        "ID=ubuntu\nVERSION_ID=\"26.04\"\nVERSION_CODENAME=resolute\n",
    )
    .dir(HOME);
    tree
}

/// The shipped i3 bar partial: a bar running the i3xrocks of
/// `wm.bar.status_command`.
const I3_BAR: &str = "set_from_resource $wm.bar.status_command wm.bar.status_command i3xrocks -u ~/.config/regolith3/i3xrocks/conf.d -d /usr/share/i3xrocks/conf.d\nbar {\n  status_command $wm.bar.status_command\n}\n";

/// The shipped sway bar partial: a bar starting i3status-rs.
const SWAY_BAR: &str = "bar {\n  status_command i3status-rs\n}\n";

/// The i3 session, its root configuration with the shipped bar partial
/// and the shipped bar folder.
pub(super) fn i3(tree: &TempTree) {
    tree.file(
        "/usr/share/xsessions/regolith-x11.desktop",
        "[Desktop Entry]\nName=Regolith on X11\n",
    )
    .file(
        "/etc/regolith/i3/config",
        format!("include /usr/share/regolith/i3/config.d/*\ninclude {USER_I3}/*\n"),
    )
    .file(I3_PARTIAL, I3_BAR)
    .file(
        &format!("{SHIPPED_CONF_D}/01_setup"),
        "command=/usr/share/i3xrocks/scripts/$BLOCK_NAME\n",
    )
    .file(&format!("{SHIPPED_CONF_D}/80_time"), "[time]\ninterval=1\n");
}

/// The sway session, its root configuration and the shipped bar partial.
pub(super) fn sway(tree: &TempTree) {
    tree.file(
        "/usr/share/wayland-sessions/regolith-wayland.desktop",
        "[Desktop Entry]\nName=Regolith on Wayland\n",
    )
    .file(
        "/etc/regolith/sway/config",
        format!("include /usr/share/regolith/sway/config.d/*\ninclude {USER_SWAY}/*\n"),
    )
    .file(SWAY_PARTIAL, SWAY_BAR);
}

/// dpkg's database: each package with its version, `Depends` and files.
fn packages(tree: &TempTree, list: &[(&str, &str, &str, &[&str])]) {
    let mut status = String::new();
    for (name, version, depends, files) in list {
        status.push_str(&format!(
            "Package: {name}\nStatus: install ok installed\nArchitecture: amd64\nVersion: {version}\n"
        ));
        if !depends.is_empty() {
            status.push_str(&format!("Depends: {depends}\n"));
        }
        status.push('\n');
        let listed: String = files.iter().map(|f| format!("{f}\n")).collect();
        tree.file(&format!("/var/lib/dpkg/info/{name}.list"), listed);
    }
    tree.file("/var/lib/dpkg/status", status);
}

/// An executable file.
pub(super) fn executable(tree: &TempTree, path: &str) {
    use std::os::unix::fs::PermissionsExt;
    tree.file(path, "");
    std::fs::set_permissions(tree.path(path), std::fs::Permissions::from_mode(0o755)).unwrap();
}

pub(super) fn cx(tree: &TempTree) -> Context {
    let mut cx = Context::new(RootFs::new(tree.root()).unwrap());
    cx.home = Some(HOME.into());
    cx
}

fn proposals(check: &dyn Check, tree: &TempTree) -> Vec<Proposal> {
    check.fixes(&cx(tree)).unwrap()
}

/// A finding's evidence as (path, line, note).
fn evidence(finding: &Finding) -> Vec<(String, Option<u32>, String)> {
    finding
        .evidence
        .iter()
        .map(|e: &Evidence| {
            (
                e.path.clone().unwrap_or_default(),
                e.line,
                e.note.clone().unwrap_or_default(),
            )
        })
        .collect()
}

fn ev(path: &str, line: Option<u32>, note: &str) -> (String, Option<u32>, String) {
    (path.to_owned(), line, note.to_owned())
}

/// A finding's id, severity, sessions, message and fix text.
fn summary(finding: &Finding) -> (CheckId, Severity, Vec<Session>, &str, &str) {
    (
        finding.id,
        finding.severity,
        finding.sessions.clone(),
        &finding.message,
        &finding.fixes[0].summary,
    )
}

fn messages(found: &[Proposal]) -> Vec<&str> {
    found.iter().map(|p| p.finding.message.as_str()).collect()
}

const SWAY_FRAGMENTS: &str = "/usr/share/regolith/i3status-rust/conf.d";
const USER_FRAGMENTS: &str = "/home/user/.config/regolith3/i3status-rust/conf.d";
const STATUS_BIN: &str = "/usr/bin/i3status-rs";
const FRAGMENT_MARKER: &str = "Skipped configuration fragments: ";
const TIME_HELPER: &str = "/usr/libexec/i3status-rs/regolith-bar-time";

fn installed_bar_pair() -> TempTree {
    let tree = tree();
    i3(&tree);
    sway(&tree);
    packages(
        &tree,
        &[
            ("regolith-session-flashback", "1", "", &[]),
            ("regolith-session-sway", "1", "", &[]),
            ("i3status-rust", "0.40.0-4", "", &[STATUS_BIN]),
        ],
    );
    tree.file("/usr/bin/i3xrocks", "user directory %s and directory %s");
    executable(&tree, STATUS_BIN);
    tree
}

fn sway_command(tree: &TempTree, command: &str) {
    tree.file(
        SWAY_PARTIAL,
        format!("bar {{\n  status_command {command}\n}}\n"),
    );
}

fn fragment_bar(tree: &TempTree) {
    tree.file(STATUS_BIN, FRAGMENT_MARKER);
    sway_command(
        tree,
        &format!("{STATUS_BIN} -d {SWAY_FRAGMENTS} -u {USER_FRAGMENTS}"),
    );
}

#[test]
fn layered_bar_skips_only_bad_lines_and_unreadable_files() {
    let tree = installed_bar_pair();
    tree.dir(CONF_D);
    assert!(proposals(&BarFiles, &tree).is_empty());

    let shipped = format!("{SHIPPED_CONF_D}/24_chart");
    let user = format!("{CONF_D}/36_preface");
    let unreadable = format!("{SHIPPED_CONF_D}/47_unreadable");
    tree.file(&format!("{SHIPPED_CONF_D}/01_setup"), "interval=8\n")
        .file(&shipped, "[chart]\nbare\n")
        .file(&user, "interval=6\nbare\n")
        .link(&unreadable, "47_unreadable")
        .file(
            &format!("{CONF_D}/92_caption"),
            format!("[caption]\nlabel={}\n", "w".repeat(9000)),
        );
    let found = proposals(&BarFiles, &tree);
    assert_eq!(found.len(), 4, "{:?}", messages(&found));
    for (proposal, path, line, skipped) in [
        (&found[0], &shipped, Some(2), "line 2"),
        (&found[1], &user, Some(2), "line 2"),
        (&found[2], &unreadable, None, "the file"),
    ] {
        assert_eq!(proposal.finding.severity, Severity::Error);
        assert_eq!(
            proposal.finding.evidence[0].path.as_deref(),
            Some(path.as_str())
        );
        assert_eq!(proposal.finding.evidence[0].line, line);
        assert!(
            proposal
                .finding
                .message
                .contains(&format!("skips {skipped}"))
        );
        assert!(proposal.finding.message.contains("remaining blocks"));
    }
    let globals = &found[3].finding;
    assert_eq!(globals.severity, Severity::Warning);
    assert!(globals.message.contains("replaces"));
    assert!(globals.message.contains("[caption]"));
    assert_eq!(
        evidence(globals)[1],
        ev(
            &format!("{SHIPPED_CONF_D}/01_setup"),
            Some(1),
            "the global it replaces"
        )
    );
}

#[test]
fn a_layered_bar_is_judged_only_when_i3_starts_it() {
    let tree = installed_bar_pair();
    tree.file(&format!("{CONF_D}/01_setup"), "")
        .file(I3_PARTIAL, "bar {\n  status_command other-bar\n}\n");
    assert!(proposals(&BarReturns, &tree).is_empty());
    tree.file(I3_PARTIAL, I3_BAR);
    tree.file(XRESOURCES, "wm.bar.status_command: other-bar\n");
    assert!(proposals(&BarReturns, &tree).is_empty());
    tree.file(XRESOURCES, "");
    assert_eq!(proposals(&BarReturns, &tree).len(), 1);
}

#[test]
fn returned_blocks_require_a_copied_setup_and_a_shipped_section() {
    let tree = installed_bar_pair();
    tree.file(&format!("{SHIPPED_CONF_D}/38_old~"), "[old]\n")
        .file(&format!("{SHIPPED_CONF_D}/54_environment"), "colour=blue\n")
        .file(&format!("{CONF_D}/29_personal"), "[personal]\n");
    assert!(proposals(&BarReturns, &tree).is_empty());
    tree.file(&format!("{CONF_D}/01_setup"), "interval=3\n");
    let found = proposals(&BarReturns, &tree);
    assert_eq!(found.len(), 1, "{:?}", messages(&found));
    assert_eq!(found[0].finding.severity, Severity::Warning);
    assert_eq!(
        found[0].repair,
        Repair::Edits(vec![FileEdit {
            path: format!("{CONF_D}/80_time"),
            edit: Edit::Create { bytes: Vec::new() },
        }])
    );
    tree.file("/usr/bin/i3xrocks", "");
    assert!(proposals(&BarReturns, &tree).is_empty());
    assert!(messages(&proposals(&BarFiles, &tree))[0].contains("not shown"));
}

#[test]
fn folder_support_follows_the_binary_and_keeps_the_resource_origin() {
    let tree = installed_bar_pair();
    tree.file(
        SWAY_PARTIAL,
        "set_from_resource $status wm.bar.status_command i3status-rs\nbar {\n  status_command $status\n}\n",
    )
    .file(
        XRESOURCES,
        format!("# sway bar\nwm.bar.status_command: {STATUS_BIN} -d {SWAY_FRAGMENTS}\n"),
    );
    let programs = sway_programs(&cx(&tree)).unwrap();
    assert_eq!(programs.len(), 1);
    assert_eq!(programs[0].source, Some(VersionSource::Package));
    assert_eq!(programs[0].version, doctor::Version::of_package("0.40.0-4"));
    let found = proposals(&BarFragments, &tree);
    assert_eq!(found.len(), 1, "{:?}", messages(&found));
    assert_eq!(found[0].finding.severity, Severity::Error);
    let locations = evidence(&found[0].finding);
    assert_eq!(locations.len(), 2);
    assert_eq!(locations[0], ev(XRESOURCES, Some(2), "unsupported"));
    assert_eq!(locations[1].0, STATUS_BIN);
    assert_eq!(locations[1].1, None);

    tree.file(STATUS_BIN, FRAGMENT_MARKER);
    assert!(proposals(&BarFragments, &tree).is_empty());
    sway_command(
        &tree,
        &format!("{STATUS_BIN} {STATUS_CONFIG} -u {USER_FRAGMENTS}"),
    );
    let found = proposals(&BarFragments, &tree);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].finding.severity, Severity::Error);
    let locations = evidence(&found[0].finding);
    assert_eq!(locations.len(), 2);
    assert_eq!(locations[0], ev(SWAY_PARTIAL, Some(2), "conflict"));
    assert_eq!(locations[1].0, STATUS_BIN);
    assert_eq!(locations[1].1, None);
}

#[test]
fn skipped_home_fragments_and_unread_user_folder_are_reported() {
    let tree = installed_bar_pair();
    fragment_bar(&tree);
    for (name, text) in [
        ("21_bracket.toml", "[[block\n"),
        ("22_root_key.toml", "undocumented_key = true\n"),
        ("23_block_kind.toml", "[[block]]\nblock = 'weather_vane'\n"),
    ] {
        tree.file(&format!("{USER_FRAGMENTS}/{name}"), text);
    }
    tree.file(&format!("{SWAY_FRAGMENTS}/22_bad_vendor.toml"), "[[block\n");
    let found = proposals(&BarFragments, &tree);
    assert_eq!(found.len(), 3, "{:?}", messages(&found));
    for (proposal, basename) in
        found
            .iter()
            .zip(["21_bracket.toml", "22_root_key.toml", "23_block_kind.toml"])
    {
        assert_eq!(proposal.finding.severity, Severity::Warning);
        assert_eq!(
            proposal.finding.evidence[0].path.as_deref(),
            Some(format!("{USER_FRAGMENTS}/{basename}").as_str())
        );
        assert!(proposal.finding.message.contains("skipped"));
    }
    sway_command(&tree, &format!("{STATUS_BIN} {STATUS_CONFIG}"));
    let found = proposals(&BarFragments, &tree);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].finding.severity, Severity::Warning);
    assert_eq!(
        evidence(&found[0].finding)[0],
        ev(USER_FRAGMENTS, None, "ignored")
    );
    for name in ["21_bracket.toml", "22_root_key.toml", "23_block_kind.toml"] {
        assert!(found[0].finding.message.contains(name));
    }
}

#[test]
fn parity_reports_each_side_and_requires_home_configuration_for_both() {
    let tree = installed_bar_pair();
    fragment_bar(&tree);
    let shipped = format!("{SHIPPED_CONF_D}/50_memory");
    let user = format!("{CONF_D}/50_memory");
    let shipped_sway = format!("{SWAY_FRAGMENTS}/50_memory.toml");
    let user_sway = format!("{USER_FRAGMENTS}/50_memory.toml");
    let i3_partial = format!("{USER_I3}/24_i3_local");
    let sway_partial = format!("{USER_SWAY}/24_sway_local");
    let sway_memory = "[[block]]\nblock = 'memory'\nid = 'ram_meter'\n";
    tree.file(&shipped, "[memory]\ninterval=7\n")
        .file(&shipped_sway, sway_memory)
        .file(&i3_partial, "set $meter i3\n")
        .file(&user, "");
    assert!(proposals(&BarParity, &tree).is_empty());

    tree.file(&sway_partial, "set $meter sway\n");
    let hidden = proposals(&BarParity, &tree);
    assert_parity(
        &hidden,
        Session::I3,
        Severity::Warning,
        &user,
        &shipped_sway,
    );
    tree.file(&user, "[memory]\ninterval=3\n");
    let changed = proposals(&BarParity, &tree);
    assert_parity(&changed, Session::I3, Severity::Info, &user, &shipped_sway);

    tree.file(&user, "[memory]\ninterval=7\n")
        .file(&user_sway, "");
    let hidden = proposals(&BarParity, &tree);
    assert_parity(
        &hidden,
        Session::Sway,
        Severity::Warning,
        &user_sway,
        &shipped,
    );
    tree.file(&user_sway, format!("{sway_memory}interval = 3\n"));
    let changed = proposals(&BarParity, &tree);
    assert_parity(
        &changed,
        Session::Sway,
        Severity::Info,
        &user_sway,
        &shipped,
    );

    tree.file(&user_sway, sway_memory);
    assert!(proposals(&BarParity, &tree).is_empty());
    sway_command(&tree, &format!("{STATUS_BIN} ~/memoryless.toml"));
    tree.file(
        &format!("{HOME}/memoryless.toml"),
        "[[block]]\nblock='cpu'\n",
    );
    let hidden = proposals(&BarParity, &tree);
    assert_parity(
        &hidden,
        Session::Sway,
        Severity::Warning,
        &format!("{HOME}/memoryless.toml"),
        &shipped,
    );
}

fn assert_parity(
    found: &[Proposal],
    session: Session,
    severity: Severity,
    path: &str,
    other: &str,
) {
    assert_eq!(found.len(), 1, "{:?}", messages(found));
    let finding = &found[0].finding;
    assert_eq!(finding.sessions, [session]);
    assert_eq!(finding.severity, severity);
    assert_eq!(finding.evidence[0].path.as_deref(), Some(path));
    assert_eq!(finding.evidence[1].path.as_deref(), Some(other));
}

#[test]
fn parity_distinguishes_an_either_or_override_from_a_broken_folder() {
    let tree = installed_bar_pair();
    fragment_bar(&tree);
    let shipped = format!("{SHIPPED_CONF_D}/80_battery");
    let other = format!("{SWAY_FRAGMENTS}/80_battery.toml");
    let user = format!("{CONF_D}/80_battery");
    tree.file("/usr/bin/i3xrocks", "")
        .file(&format!("{USER_I3}/23_i3_bar"), "set $meter i3\n")
        .file(&format!("{USER_SWAY}/23_sway_bar"), "set $meter sway\n")
        .file(&shipped, "[battery]\ninterval=10\n")
        .file(&other, "[[block]]\nblock='battery'\nid='charge_level'\n")
        .dir(CONF_D);
    assert_parity(
        &proposals(&BarParity, &tree),
        Session::I3,
        Severity::Warning,
        CONF_D,
        &other,
    );
    tree.file(&user, "[battery]\ninterval=20\n");
    assert_parity(
        &proposals(&BarParity, &tree),
        Session::I3,
        Severity::Info,
        &user,
        &other,
    );
    tree.file(&user, "[broken\n");
    assert!(proposals(&BarParity, &tree).is_empty());
    tree.file(&user, "[battery]\ninterval=10\n");
    assert!(proposals(&BarParity, &tree).is_empty());
}

#[test]
fn parity_counts_matching_sections_and_fragment_ids_across_different_files() {
    let tree = installed_bar_pair();
    fragment_bar(&tree);
    let shipped = format!("{SHIPPED_CONF_D}/80_volume");
    let other = format!("{SWAY_FRAGMENTS}/80_volume.toml");
    let overlay = format!("{CONF_D}/83_volume_setting");
    let fragment = format!("{USER_FRAGMENTS}/84_audio_setting.toml");
    tree.file(&format!("{USER_I3}/23_i3_bar"), "set $meter i3\n")
        .file(&format!("{USER_SWAY}/23_sway_bar"), "set $meter sway\n")
        .file(&shipped, "[volume]\ninstance=main\n")
        .file(&other, "[[block]]\nblock='sound'\nid='main_audio'\n")
        .file(&overlay, "[volume]\ninstance=main\nlabel=mixer\n");
    assert_parity(
        &proposals(&BarParity, &tree),
        Session::I3,
        Severity::Info,
        &overlay,
        &other,
    );
    tree.file(&fragment, "[[block]]\nid='main_audio'\nformat='volume'\n");
    assert!(proposals(&BarParity, &tree).is_empty());
    tree.file(&fragment, "[[block]]\nid='main_audio'\nremove=true\n");
    assert_parity(
        &proposals(&BarParity, &tree),
        Session::Sway,
        Severity::Warning,
        &fragment,
        &shipped,
    );
}

#[test]
fn parity_uses_the_loaded_bar_and_reports_a_shared_change_once() {
    let tree = installed_bar_pair();
    let shipped = format!("{SHIPPED_CONF_D}/90_time");
    let user = format!("{CONF_D}/90_time");
    let sway_clock = format!("{SWAY_FRAGMENTS}/90_time.toml");
    let home_status = format!("{HOME}/desk-clock.toml");
    tree.file(STATUS_BIN, FRAGMENT_MARKER)
        .file(&format!("{USER_I3}/45_i3_meter"), "set $meter i3\n")
        .file(&format!("{USER_SWAY}/45_sway_meter"), "set $meter sway\n")
        .file(&shipped, "[time]\ninterval=3\n")
        .file(&user, "")
        .file(&sway_clock, "[[block]]\nblock='time'\nid='time'\n")
        .file(&format!("{SHIPPED_CONF_D}/72_workbench"), "[instruments]\n")
        .file(&format!("{SWAY_FRAGMENTS}/72_workbench.toml"), "[[block]]\nblock='net'\n")
        .file(&format!("{SHIPPED_CONF_D}/73_preflight"), "[preflight]\n")
        .file(&format!("{SWAY_FRAGMENTS}/73_preflight.toml"), "[[block\n")
        .file(&format!("{SHIPPED_CONF_D}/74_empty"), "[blank]\n")
        .file(&format!("{SWAY_FRAGMENTS}/74_empty.toml"), "")
        .file(&format!("{SWAY_FRAGMENTS}/75_sway_extra.toml"), "[[block]]\nblock='cpu'\n")
        .file(
            &format!("{USER_FRAGMENTS}/93_second_face.toml"),
            "[[block]]\nblock='time'\nid='secondary_face'\n",
        )
        .file(XRESOURCES, "wm.bar.status_config: ~/desk-clock.toml\n")
        .file(
            &home_status,
            format!("[[block]]\nblock='custom'\ncommand='{TIME_HELPER} time'\n"),
        )
        .file(
            SWAY_PARTIAL,
            format!(
                "bar {{\n  status_command {STATUS_BIN}\n}}\nbar {{\n  status_command {STATUS_BIN}\n}}\nbar {{\n  status_command {STATUS_BIN} -d {SWAY_FRAGMENTS} -u {USER_FRAGMENTS}\n}}\nbar {{\n  status_command {STATUS_BIN} -d {SWAY_FRAGMENTS} -u /etc/bar-parts\n}}\nbar {{\n  status_command {STATUS_BIN} -d {SWAY_FRAGMENTS} {STATUS_CONFIG}\n}}\n"
            ),
        )
        .file(I3_PARTIAL, "bar {\n  status_command other-status\n}\n");
    assert!(proposals(&BarParity, &tree).is_empty());

    tree.file(I3_PARTIAL, I3_BAR);
    assert_parity(
        &proposals(&BarParity, &tree),
        Session::I3,
        Severity::Warning,
        &user,
        &sway_clock,
    );

    tree.file(&user, "[time]\ninterval=3\n");
    assert!(proposals(&BarParity, &tree).is_empty());
}

#[test]
fn clock_formats_point_to_the_bar_that_misses_the_customization() {
    use doctor_core::gvariant::Value;
    use doctor_core::testutil::{gvdb, variant};

    let tree = installed_bar_pair();
    let clock_key = "/org/gnome/desktop/interface/clock-format";
    let clock_db = gvdb(&[(clock_key, variant(&Value::String("12h".into())))], &[]);
    let user_db = "/home/user/.config/dconf/user";
    let schemas = "/usr/share/glib-2.0/schemas";
    let stock = "[[block]]\nblock='time'\nformat=' $timestamp '\n";
    sway_command(&tree, &format!("{STATUS_BIN} {STATUS_CONFIG}"));
    tree.file(STATUS_CONFIG, stock)
        .file(&format!("{schemas}/gschemas.compiled"), "")
        .file(
            &format!("{schemas}/org.gnome.desktop.interface.gschema.xml"),
            r#"<schemalist><schema id="org.gnome.desktop.interface" path="/org/gnome/desktop/interface/"><key name="clock-show-date" type="b"><default>true</default></key></schema></schemalist>"#,
        );
    assert!(proposals(&BarTime, &tree).is_empty());
    tree
        .file(
            &format!("{schemas}/org.gnome.desktop.interface.gschema.xml"),
            r#"<schemalist><schema id="org.gnome.desktop.interface" path="/org/gnome/desktop/interface/"><key name="clock-format" type="s"><default>'24h'</default></key></schema></schemalist>"#,
        )
        .file("/etc/dconf/profile/user", "user-db:user\nsystem-db:distribution\n")
    .file("/etc/dconf/db/distribution", &clock_db)
    .file("/etc/xdg/regolith3/Xresources", "i3xrocks.date.format2: %R\n");
    assert!(proposals(&BarTime, &tree).is_empty());
    tree.file(STATUS_CONFIG, "[[block]]\nblock='time'\n");
    assert!(proposals(&BarTime, &tree).is_empty());

    tree.file(XRESOURCES, "i3xrocks.date.format2: %A %R\n");
    tree.file(STATUS_CONFIG, "[[block]]\nblock='cpu'\n");
    assert!(proposals(&BarTime, &tree).is_empty());
    tree.file(STATUS_CONFIG, stock);
    assert_clock(&tree, Session::Sway, Severity::Warning, XRESOURCES);
    tree.file(XRESOURCES, "").file(user_db, &clock_db);
    assert_clock(&tree, Session::Sway, Severity::Warning, user_db);

    tree.file(
        STATUS_CONFIG,
        format!("[[block]]\nblock='custom'\ncommand='{TIME_HELPER} datetime'\n"),
    );
    assert_clock(&tree, Session::Sway, Severity::Warning, user_db);
    tree.file(TIME_HELPER, "");
    assert!(proposals(&BarTime, &tree).is_empty());
    tree.file(XRESOURCES, "i3xrocks.date.format2: %A %R\n");
    assert!(proposals(&BarTime, &tree).is_empty());

    tree.file(XRESOURCES, "").file(
        user_db,
        gvdb(&[(clock_key, variant(&Value::String("24h".into())))], &[]),
    );
    let home_status = format!("{HOME}/afternoon.toml");
    sway_command(&tree, &format!("{STATUS_BIN} {home_status}"));
    tree.file(&home_status, stock);
    assert_clock(&tree, Session::I3, Severity::Info, &home_status);

    fragment_bar(&tree);
    let home_fragment = format!("{USER_FRAGMENTS}/96_clock_style.toml");
    tree.file(
        &format!("{SWAY_FRAGMENTS}/90_time.toml"),
        "[[block]]\nblock='time'\nid='clock_face'\n",
    )
    .file(
        &home_fragment,
        "[[block]]\nid='clock_face'\nformat=' $timestamp '\n",
    );
    assert_clock(&tree, Session::I3, Severity::Info, &home_fragment);
}

#[test]
fn multiple_sway_bars_share_decisions_but_retain_distinct_command_evidence() {
    let tree = installed_bar_pair();
    let package_clock = format!("{SWAY_FRAGMENTS}/90_time.toml");
    let user_clock = format!("{USER_FRAGMENTS}/94_local_clock.toml");
    let command = format!("{STATUS_BIN} --conf-dir {SWAY_FRAGMENTS} -u {USER_FRAGMENTS}");
    tree.file(STATUS_BIN, FRAGMENT_MARKER)
        .file(
            SWAY_PARTIAL,
            format!(
                "bar {{\n  status_command {command}\n}}\nbar {{\n  status_command {command}\n}}\nbar {{\n  status_command {STATUS_BIN} -d{SWAY_FRAGMENTS} -- {STATUS_CONFIG}\n}}\nbar {{\n  status_command ./i3status-rs -d{SWAY_FRAGMENTS}\n}}\n"
            ),
        )
        .file(&package_clock, "[[block]]\nblock='time'\nid='office_clock'\n")
        .file(&user_clock, "[[block]]\nid='office_clock'\nformat='weekday'\n");
    assert_clock(&tree, Session::I3, Severity::Info, &user_clock);
    let found = proposals(&BarFragments, &tree);
    assert_eq!(found.len(), 2, "{:?}", messages(&found));
    assert_eq!(
        evidence(&found[0].finding)[0],
        ev(SWAY_PARTIAL, Some(8), "conflict")
    );
    assert_eq!(
        evidence(&found[1].finding),
        [ev(SWAY_PARTIAL, Some(11), "unsupported")]
    );
}

fn assert_clock(tree: &TempTree, session: Session, severity: Severity, source: &str) {
    let found = proposals(&BarTime, tree);
    assert_eq!(found.len(), 1, "{source}: {:?}", messages(&found));
    let finding = &found[0].finding;
    assert_eq!(finding.sessions, [session]);
    assert_eq!(finding.severity, severity);
    assert_eq!(finding.evidence[0].path.as_deref(), Some(source));
}

// BAR-001

#[test]
fn a_broken_user_file_names_what_it_skipped_and_the_shipped_blocks() {
    let tree = tree();
    i3(&tree);
    tree.file(&format!("{CONF_D}/10_a"), "[a]\n")
        .file(&format!("{CONF_D}/20_b"), " # indented\n")
        .file(&format!("{CONF_D}/30_c"), "[c]\n");
    let found = proposals(&BarFiles, &tree);
    assert_eq!(found.len(), 1);
    let broken = &found[0].finding;
    assert_eq!(
        summary(broken),
        (
            BarFiles::ID,
            Severity::Error,
            vec![Session::I3],
            "i3xrocks cannot read /home/user/.config/regolith3/i3xrocks/conf.d/20_b at line 1 (syntax): the user files after it are skipped and the shipped blocks of /usr/share/i3xrocks/conf.d follow the user blocks that loaded",
            "Correct the line: comments start in the first column, sections are [name] alone on their line, and keys need key=value.",
        )
    );
    assert_eq!(
        evidence(broken),
        [
            ev(
                &format!("{CONF_D}/20_b"),
                Some(1),
                "i3xrocks stops here: syntax"
            ),
            ev(
                &format!("{CONF_D}/30_c"),
                None,
                "not read: a file before it broke"
            ),
            ev(
                SHIPPED_CONF_D,
                None,
                "the shipped folder, read after the user blocks that loaded"
            ),
        ]
    );
    assert_eq!(found[0].repair, Repair::None);
}

#[test]
fn a_user_entry_that_cannot_be_read_without_a_shipped_folder() {
    let tree = tree();
    i3(&tree);
    std::fs::remove_dir_all(tree.path(SHIPPED_CONF_D)).unwrap();
    tree.dir(&format!("{CONF_D}/10_folder"));
    let found = proposals(&BarFiles, &tree);
    assert_eq!(found.len(), 1);
    let broken = &found[0].finding;
    assert_eq!(
        broken.message,
        "i3xrocks cannot read /home/user/.config/regolith3/i3xrocks/conf.d/10_folder (not-a-file): the user files after it are skipped and with no shipped folder the bar shows an error entry"
    );
    assert_eq!(
        evidence(broken),
        [ev(
            &format!("{CONF_D}/10_folder"),
            None,
            "i3xrocks stops here: not-a-file"
        )]
    );
}

#[test]
fn a_user_folder_without_blocks_leaves_the_bar_empty() {
    let tree = tree();
    i3(&tree);
    tree.dir(CONF_D);
    let hidden = "The i3xrocks folder /home/user/.config/regolith3/i3xrocks/conf.d loads completely, so the shipped block of /usr/share/i3xrocks/conf.d is not shown";
    let found = proposals(&BarFiles, &tree);
    assert_eq!(
        messages(&found),
        [
            "The i3xrocks folder /home/user/.config/regolith3/i3xrocks/conf.d is empty, so the X11 bar shows nothing",
            hidden,
        ]
    );
    assert_eq!(
        summary(&found[0].finding),
        (
            BarFiles::ID,
            Severity::Warning,
            vec![Session::I3],
            found[0].finding.message.as_str(),
            "Add blocks to the folder, or remove it to get the shipped bar back."
        )
    );
    assert_eq!(
        summary(&found[1].finding),
        (
            BarFiles::ID,
            Severity::Info,
            vec![Session::I3],
            hidden,
            "Copy the shipped blocks you want into the folder."
        )
    );
    assert_eq!(
        evidence(&found[1].finding),
        [
            ev(
                CONF_D,
                None,
                "the user folder i3xrocks reads instead of the shipped one"
            ),
            ev(SHIPPED_CONF_D, None, "the shipped folder, not read"),
        ]
    );
    // Two shipped blocks are counted.
    let second = format!("{SHIPPED_CONF_D}/90_date");
    tree.file(&second, "[date]\ninterval=60\n");
    assert_eq!(
        messages(&proposals(&BarFiles, &tree))[1],
        "The i3xrocks folder /home/user/.config/regolith3/i3xrocks/conf.d loads completely, so the 2 shipped blocks of /usr/share/i3xrocks/conf.d are not shown"
    );
    std::fs::remove_file(tree.path(&second)).unwrap();
    // Files that define no block say so; with no shipped block nothing is
    // hidden.
    tree.file(&format!("{CONF_D}/10_globals"), "interval=5\n")
        .file(&format!("{SHIPPED_CONF_D}/80_time"), "interval=1\n");
    assert_eq!(
        messages(&proposals(&BarFiles, &tree)),
        [
            "The files of the i3xrocks folder /home/user/.config/regolith3/i3xrocks/conf.d define no block, so the X11 bar shows nothing"
        ]
    );
    // A folder with blocks and nothing shipped: silent.
    tree.file(&format!("{CONF_D}/20_time"), "[time]\n");
    assert!(proposals(&BarFiles, &tree).is_empty());
}

#[test]
fn a_lost_last_line_gets_its_newline_or_the_leftover_moves() {
    let tree = tree();
    i3(&tree);
    std::fs::remove_dir_all(tree.path(SHIPPED_CONF_D)).unwrap();
    tree.file(&format!("{CONF_D}/10_time"), "[time]\ninterval=5")
        .file(&format!("{CONF_D}/20_x~"), "[x]");
    let found = proposals(&BarFiles, &tree);
    let disabled = "/home/user/.config/regolith3/i3xrocks/disabled/20_x~";
    assert_eq!(
        messages(&found),
        [
            "The last line of /home/user/.config/regolith3/i3xrocks/conf.d/10_time has no newline, so i3xrocks loses it",
            "The last line of /home/user/.config/regolith3/i3xrocks/conf.d/20_x~ has no newline, so i3xrocks loses it",
            "/home/user/.config/regolith3/i3xrocks/conf.d/20_x~ is a leftover file, yet i3xrocks reads it as configuration",
        ]
    );
    assert_eq!(
        evidence(&found[0].finding),
        [ev(
            &format!("{CONF_D}/10_time"),
            Some(2),
            "the line i3xrocks never reads"
        )]
    );
    assert_eq!(
        found[0].finding.fixes[0].summary,
        "Add the missing newline."
    );
    assert_eq!(
        found[0].repair,
        Repair::Edits(vec![FileEdit {
            path: format!("{CONF_D}/10_time"),
            edit: Edit::EndWithNewline,
        }])
    );
    let moved = Repair::Edits(vec![FileEdit {
        path: format!("{CONF_D}/20_x~"),
        edit: Edit::Move {
            to: disabled.to_owned(),
        },
    }]);
    assert_eq!(
        found[1].finding.fixes[0].summary,
        format!("Move the leftover to {disabled}.")
    );
    assert_eq!(found[1].repair, moved);
    assert_eq!(
        found[2].finding.fixes[0].summary,
        format!("Move it to {disabled}.")
    );
    assert_eq!(
        evidence(&found[2].finding),
        [ev(
            &format!("{CONF_D}/20_x~"),
            None,
            "every entry of the folder is read, leftovers included"
        )]
    );
    assert_eq!(found[2].repair, moved);
}

#[test]
fn a_shipped_leftover_needs_root() {
    let tree = tree();
    i3(&tree);
    tree.file(&format!("{SHIPPED_CONF_D}/90_x.dpkg-old"), "[x]\n");
    let found = proposals(&BarFiles, &tree);
    assert_eq!(
        messages(&found),
        [
            "/usr/share/i3xrocks/conf.d/90_x.dpkg-old is a leftover file, yet i3xrocks reads it as configuration"
        ]
    );
    assert_eq!(
        found[0].finding.fixes[0].summary,
        "Remove it as root; it is in the shipped folder."
    );
    assert_eq!(found[0].repair, Repair::Refused(Reason::NeedsRoot));
}

#[test]
fn the_files_check_needs_a_home_the_session_and_the_shipped_command() {
    let tree = tree();
    tree.dir(CONF_D);
    // No i3 session.
    assert!(proposals(&BarFiles, &tree).is_empty());
    i3(&tree);
    // No home.
    let mut no_home = cx(&tree);
    no_home.home = None;
    assert!(BarFiles.fixes(&no_home).unwrap().is_empty());
    // A status command that is not i3xrocks.
    tree.file(XRESOURCES, "wm.bar.status_command: i3blocks\n");
    assert!(proposals(&BarFiles, &tree).is_empty());
}

// BAR-002

#[test]
fn bar_commands_that_are_missing_or_lack_dependencies() {
    let tree = tree();
    i3(&tree);
    sway(&tree);
    executable(&tree, "/usr/share/i3xrocks/scripts/time");
    executable(&tree, "/usr/bin/battery-script");
    executable(&tree, "/usr/bin/unowned");
    packages(
        &tree,
        &[
            (
                "i3xrocks-time",
                "1.0",
                "acpi, gawk | mawk, i3xrocks",
                &["/usr/share/i3xrocks/scripts/time"],
            ),
            ("i3xrocks", "1.0", "", &[]),
            ("battery", "1.0", "i3xrocks", &["/usr/bin/battery-script"]),
        ],
    );
    tree.file(&format!("{CONF_D}/00_first"), "[first]\nlabel=no command yet\n")
        .file(
        &format!("{CONF_D}/10_blocks"),
        "[time]\n[mail]\ncommand=fetch-mail --instance $BLOCK_INSTANCE\ninstance=work\n[label]\nfull_text=x\n[battery]\ncommand=/usr/bin/battery-script\n[echo]\ncommand=echo hi\n[local]\ncommand=/usr/bin/unowned\n",
    )
    .file(&format!("{CONF_D}/01_setup"), "command=/usr/share/i3xrocks/scripts/$BLOCK_NAME\n")
    .file(
        STATUS_CONFIG,
        "[[block]]\nblock = \"custom\"\ncommand = \"weather ${BLOCK_INSTANCE}\"\ninstance = \"oslo\"\ncycle = [\"cycle-a\", 3, \"cycle-b $BLOCK_NAME\"]\n[[block]]\nblock = \"cpu\"\nif_command = \"test -e /sys/class/thermal\"\n[[block]]\nblock = \"custom\"\n",
    );
    let found = proposals(&BarPrograms, &tree);
    let summaries: Vec<_> = found.iter().map(|p| summary(&p.finding)).collect();
    assert_eq!(
        summaries,
        [
            (
                BarPrograms::ID,
                Severity::Warning,
                vec![Session::I3],
                "The bar block time runs /usr/share/i3xrocks/scripts/time from i3xrocks-time, whose dependencies are not all installed: install acpi, gawk",
                "Install acpi, gawk.",
            ),
            (
                BarPrograms::ID,
                Severity::Error,
                vec![Session::I3],
                "The command of the bar block mail runs fetch-mail, which is not installed",
                "Install the package that provides fetch-mail, or change the block's command.",
            ),
            // The global command of 01_setup applies to every later block.
            (
                BarPrograms::ID,
                Severity::Error,
                vec![Session::I3],
                "The command of the bar block label runs /usr/share/i3xrocks/scripts/label, which is not installed",
                "Install the package that provides /usr/share/i3xrocks/scripts/label, or change the block's command.",
            ),
            (
                BarPrograms::ID,
                Severity::Error,
                vec![Session::Sway],
                "The command of the bar block custom runs weather, which is not installed",
                "Install the package that provides weather, or change the block's command.",
            ),
            (
                BarPrograms::ID,
                Severity::Error,
                vec![Session::Sway],
                "The cycle of the bar block custom runs cycle-a, which is not installed",
                "Install the package that provides cycle-a, or change the block's cycle.",
            ),
            (
                BarPrograms::ID,
                Severity::Error,
                vec![Session::Sway],
                "The cycle of the bar block custom runs cycle-b, which is not installed",
                "Install the package that provides cycle-b, or change the block's cycle.",
            ),
        ]
    );
    assert_eq!(
        evidence(&found[0].finding),
        [
            ev(
                &format!("{CONF_D}/01_setup"),
                Some(1),
                "the command of the block [time]"
            ),
            ev(
                "/usr/share/i3xrocks/scripts/time",
                None,
                "shipped by i3xrocks-time"
            ),
        ]
    );
    assert_eq!(
        evidence(&found[1].finding),
        [ev(
            &format!("{CONF_D}/10_blocks"),
            Some(3),
            "the command of the block [mail]"
        )]
    );
    assert_eq!(
        evidence(&found[3].finding),
        [ev(
            STATUS_CONFIG,
            Some(1),
            "the command of the block custom (number 1)"
        )]
    );
    assert!(found.iter().all(|p| p.repair == Repair::None));
    // The `if_command` runs `test`, a builtin; the missing program is
    // found once the block's own variables are replaced.
    tree.file(
        STATUS_CONFIG,
        "[[block]]\nblock = \"net\"\ninstance = \"wlan0\"\nif_command = \"/usr/lib/$BLOCK_NAME/${BLOCK_INSTANCE}-up\"\n",
    );
    let found = proposals(&BarPrograms, &tree);
    assert_eq!(
        found.last().unwrap().finding.message,
        "The if_command of the bar block net runs /usr/lib/net/wlan0-up, which is not installed"
    );
}

#[test]
fn the_programs_check_reads_the_installed_sessions_only() {
    let tree = tree();
    tree.file(&format!("{CONF_D}/10_x"), "[x]\ncommand=missing-i3\n")
        .file(
            STATUS_CONFIG,
            "[[block]]\nblock = \"custom\"\ncommand = \"missing-sway\"\n",
        );
    sway(&tree);
    assert_eq!(
        messages(&proposals(&BarPrograms, &tree)),
        ["The command of the bar block custom runs missing-sway, which is not installed"]
    );
    std::fs::remove_file(tree.path("/usr/share/wayland-sessions/regolith-wayland.desktop"))
        .unwrap();
    i3(&tree);
    assert_eq!(
        messages(&proposals(&BarPrograms, &tree)),
        ["The command of the bar block x runs missing-i3, which is not installed"]
    );
}

#[test]
fn the_programs_check_reads_only_what_the_bars_load() {
    let tree = tree();
    i3(&tree);
    sway(&tree);
    // The i3 bar is not i3xrocks, and the sway bar's configuration is
    // missing.
    tree.file(XRESOURCES, "wm.bar.status_command: i3blocks\n")
        .file(&format!("{CONF_D}/10_x"), "[x]\ncommand=missing\n");
    assert!(proposals(&BarPrograms, &tree).is_empty());
}

// BAR-003

/// Power supplies and interfaces under /sys.
fn devices(tree: &TempTree) {
    tree.file("/sys/class/power_supply/BAT0/type", "Battery\n")
        .file("/sys/class/power_supply/AC/type", "Mains\n")
        .dir("/sys/class/power_supply/ucsi")
        .dir("/sys/class/net/lo")
        .dir("/sys/class/net/eth0")
        .dir("/sys/class/net/wlan0");
}

#[test]
fn devices_that_are_not_there_and_the_one_to_put_in_their_place() {
    let tree = tree();
    i3(&tree);
    devices(&tree);
    tree.file(
        &format!("{CONF_D}/10_blocks"),
        "[battery]\ninstance=BAT9\n[net-traffic]\ninstance=eth9\n[battery]\n[battery]\ninstance=DisplayDevice\n[battery]\ninstance=BAT0\n[battery]\ninstance=\n[time]\ninstance=x\n[battery]\ninstance=../BAT0\n",
    );
    let found = proposals(&BarDevices, &tree);
    let summaries: Vec<_> = found.iter().map(|p| summary(&p.finding)).collect();
    assert_eq!(
        summaries,
        [
            (
                BarDevices::ID,
                Severity::Warning,
                vec![Session::I3],
                "The bar block [battery] watches the battery BAT9, which is not under /sys/class/power_supply; the candidates are BAT0",
                "Set instance to BAT0.",
            ),
            (
                BarDevices::ID,
                Severity::Warning,
                vec![Session::I3],
                "The bar block [net-traffic] watches the network interface eth9, which is not under /sys/class/net; the candidates are eth0, wlan0",
                "Set instance to the network interface to watch; the candidates are eth0, wlan0.",
            ),
            (
                BarDevices::ID,
                Severity::Warning,
                vec![Session::I3],
                "The bar block [battery] watches the battery ../BAT0, which is not under /sys/class/power_supply; the candidates are BAT0",
                "Set instance to BAT0.",
            ),
        ]
    );
    let path = format!("{CONF_D}/10_blocks");
    assert_eq!(
        evidence(&found[0].finding),
        [ev(&path, Some(2), "instance = BAT9")]
    );
    assert_eq!(
        found[0].repair,
        Repair::Edits(vec![FileEdit {
            path: path.clone(),
            edit: Edit::Splice {
                range: 19..23,
                expect: b"BAT9".to_vec(),
                with: b"BAT0".to_vec(),
            },
        }])
    );
    assert_eq!(found[1].repair, Repair::None);
    assert!(matches!(&found[2].repair, Repair::Edits(_)));
}

#[test]
fn sway_bar_devices_are_quoted_and_patterns_are_left_alone() {
    let tree = tree();
    sway(&tree);
    tree.file(
        &format!("{HOME}/.config/regolith3/i3status-rust/config.toml"),
        "[[block]]\nblock = \"battery\"\ndevice = \"BAT9\"\n[[block]]\nblock = \"net\"\ndevice = \"^wl.*\"\n[[block]]\nblock = \"net\"\ndevice = \"eth9\"\n[[block]]\nblock = \"net\"\n[[block]]\nblock = \"time\"\n",
    )
    .file(
        XRESOURCES,
        "wm.bar.status_config: ~/.config/regolith3/i3status-rust/config.toml\n",
    );
    // Without devices under /sys there is no candidate.
    let found = proposals(&BarDevices, &tree);
    assert_eq!(
        messages(&found),
        [
            "The bar block battery watches the battery BAT9, which is not under /sys/class/power_supply; there is no battery under /sys/class/power_supply",
            "The bar block net watches the network interface eth9, which is not under /sys/class/net; there is no network interface under /sys/class/net",
        ]
    );
    assert_eq!(
        found[0].finding.fixes[0].summary,
        "Set device to the battery to watch; there is no battery under /sys/class/power_supply."
    );
    assert!(found.iter().all(|p| p.repair == Repair::None));
    // With one battery, the home file's value is replaced, quoted.
    devices(&tree);
    let found = proposals(&BarDevices, &tree);
    let config = format!("{HOME}/.config/regolith3/i3status-rust/config.toml");
    assert_eq!(
        found[0].repair,
        Repair::Edits(vec![FileEdit {
            path: config.clone(),
            edit: Edit::Splice {
                range: 37..43,
                expect: b"\"BAT9\"".to_vec(),
                with: b"\"BAT0\"".to_vec(),
            },
        }])
    );
    assert_eq!(
        evidence(&found[0].finding),
        [ev(&config, Some(1), "device = BAT9")]
    );
    assert_eq!(found[1].repair, Repair::None);
}

#[test]
fn a_device_setting_outside_the_home_is_left_to_the_user() {
    let tree = tree();
    sway(&tree);
    devices(&tree);
    tree.file(
        STATUS_CONFIG,
        "[[block]]\nblock = \"battery\"\ndevice = \"BAT9\"\n",
    );
    let found = proposals(&BarDevices, &tree);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].repair, Repair::None);
    assert_eq!(
        found[0].finding.fixes[0].summary,
        "Set device to the battery to watch; the candidates are BAT0."
    );
    // A missing configuration, an i3 bar that is not i3xrocks: nothing.
    std::fs::remove_file(tree.path(STATUS_CONFIG)).unwrap();
    i3(&tree);
    tree.file(XRESOURCES, "wm.bar.status_command: i3blocks\n");
    assert!(proposals(&BarDevices, &tree).is_empty());
}

// BAR-005

#[test]
fn a_missing_or_refused_sway_bar_configuration() {
    let tree = tree();
    sway(&tree);
    tree.file(SWAY_PARTIAL, "bar {\n  status_command i3status-rs\n}\n");
    // Not shipped by a package, and no user bar: nothing.
    assert!(proposals(&BarConfig, &tree).is_empty());
    packages(
        &tree,
        &[("regolith-sway-i3status-rs", "1.0", "", &[SWAY_PARTIAL])],
    );
    let found = proposals(&BarConfig, &tree);
    assert_eq!(
        summary(&found[0].finding),
        (
            BarConfig::ID,
            Severity::Error,
            vec![Session::Sway],
            "The i3status-rs configuration /etc/regolith/i3status-rust/config.toml cannot be found, so the sway bar shows one error line",
            "Correct the configuration, or remove wm.bar.status_config to use the shipped one.",
        )
    );
    assert_eq!(
        evidence(&found[0].finding),
        [
            ev(
                STATUS_CONFIG,
                None,
                "wm.bar.status_config, searched as i3status-rs searches it"
            ),
            ev(
                SWAY_PARTIAL,
                None,
                "the shipped bar partial starting i3status-rs"
            ),
        ]
    );
    assert_eq!(found[0].repair, Repair::None);
    // A configuration that is not TOML.
    tree.file(STATUS_CONFIG, "[[block]\n");
    let found = proposals(&BarConfig, &tree);
    let refused = &found[0].finding;
    assert!(
        refused.message.starts_with(
            "i3status-rs refuses the configuration /etc/regolith/i3status-rust/config.toml: "
        ),
        "{}",
        refused.message
    );
    assert!(
        refused
            .message
            .ends_with("; the sway bar shows one error line and no blocks")
    );
    assert_eq!(refused.evidence[0].path.as_deref(), Some(STATUS_CONFIG));
    assert_eq!(refused.evidence[0].line, Some(1));
    // A loaded configuration: nothing.
    tree.file(STATUS_CONFIG, "[[block]]\nblock = \"time\"\n");
    assert!(proposals(&BarConfig, &tree).is_empty());
}

#[test]
fn a_user_bar_starting_i3status_rs_counts_as_a_launch() {
    let tree = tree();
    sway(&tree);
    tree.file(
        &format!("{USER_SWAY}/80_bar"),
        "bar {\n  status_command ~/bin/i3status-rs ~/bar.toml\n}\nbar {\n  status_command i3blocks\n}\nbar {\n  position top\n}\n",
    );
    let found = proposals(&BarConfig, &tree);
    assert_eq!(found.len(), 1);
    assert_eq!(
        evidence(&found[0].finding)[1],
        ev(
            &format!("{USER_SWAY}/80_bar"),
            Some(1),
            "a user bar block starting i3status-rs"
        )
    );
    tree.file(
        &format!("{USER_SWAY}/80_bar"),
        "bar {\n  status_command i3status-rs\n}\n",
    );
    assert_eq!(proposals(&BarConfig, &tree).len(), 1);
}

#[test]
fn a_copied_bar_block_lists_the_resources_that_reproduce_it() {
    let tree = tree();
    i3(&tree);
    sway(&tree);
    tree.file(
        I3_PARTIAL,
        "bar {\n  position bottom\n  status_command i3xrocks -u ~/.config/regolith3/i3xrocks/conf.d -d /usr/share/i3xrocks/conf.d\n}\n",
    )
    .file(SWAY_PARTIAL, "bar {\n  status_command i3status-rs\n}\n")
    .file(STATUS_CONFIG, "[[block]]\nblock = \"time\"\n")
    .file(
        &format!("{USER_I3}/70_bar"),
        "bar {\n  position top\n  status_command i3xrocks -u ~/.config/regolith3/i3xrocks/conf.d -d /usr/share/i3xrocks/conf.d\n  font pango:Source Code Pro 12\n  colors {\n  }\n  hidden_state hide\n  tray_output none\n}\n",
    )
    .file(&format!("{USER_SWAY}/70_bar"), "bar {\n  status_command i3status-rs\n}\n");
    packages(
        &tree,
        &[
            ("regolith-i3-bar", "1.0", "", &[I3_PARTIAL]),
            ("regolith-sway-i3status-rs", "1.0", "", &[SWAY_PARTIAL]),
        ],
    );
    let found = proposals(&BarConfig, &tree);
    assert_eq!(found.len(), 2);
    let lines = vec![
        "wm.bar.position: top".to_owned(),
        "wm.bar.font: Source Code Pro 12".to_owned(),
        "wm.bar.trayoutput: none".to_owned(),
    ];
    assert_eq!(
        summary(&found[0].finding),
        (
            BarConfig::ID,
            Severity::Warning,
            vec![Session::I3],
            "/home/user/.config/regolith3/i3/config.d/70_bar defines a second bar next to the shipped bar of /usr/share/regolith/i3/config.d/70_bar, so two bars are drawn",
            "Remove the copied bar block and add these lines to ~/.config/regolith3/Xresources instead: wm.bar.position: top; wm.bar.font: Source Code Pro 12; wm.bar.trayoutput: none",
        )
    );
    assert_eq!(
        evidence(&found[0].finding),
        [
            ev(&format!("{USER_I3}/70_bar"), Some(1), "a user bar block"),
            ev(I3_PARTIAL, Some(1), "the shipped bar block"),
        ]
    );
    assert_eq!(found[0].repair, Repair::Resources(lines));
    assert_eq!(
        found[1].finding.fixes[0].summary,
        "Remove the copied bar block; none of its settings departs from the shipped bar."
    );
    assert_eq!(found[1].repair, Repair::Resources(Vec::new()));
    // A shipped partial that the configuration does not include.
    tree.file(
        "/etc/regolith/sway/config",
        format!("include {USER_SWAY}/*\n"),
    );
    let found = proposals(&BarConfig, &tree);
    assert_eq!(
        evidence(&found[1].finding)[1],
        ev(SWAY_PARTIAL, None, "the shipped bar block")
    );
    // Without the sway session only the i3 copy is judged.
    std::fs::remove_file(tree.path("/usr/share/wayland-sessions/regolith-wayland.desktop"))
        .unwrap();
    let found = proposals(&BarConfig, &tree);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].finding.sessions, [Session::I3]);
    // Without a home the copies are not judged.
    let mut no_home = cx(&tree);
    no_home.home = None;
    assert!(BarConfig.fixes(&no_home).unwrap().is_empty());
}

// The status program, BAR-006 and BAR-007

/// The sway session with a bar starting `command`, owned by i3status-rs
/// `version` when one is given.
fn sway_bar_program(tree: &TempTree, command: &str, version: Option<&str>) {
    sway(tree);
    tree.file(
        SWAY_PARTIAL,
        format!("bar {{\n  status_command {command} {STATUS_CONFIG}\n}}\n"),
    )
    .file(STATUS_CONFIG, "[[block]]\nblock = \"time\"\n");
    executable(tree, BINARY);
    if let Some(version) = version {
        packages(tree, &[("i3status-rs", version, "", &[BINARY])]);
    }
}

fn recorded(cx: &Context, key: Vec<String>, status: i32, stdout: &str) {
    cx.runs
        .once(key, || {
            Ok(Output {
                status: Some(status),
                timed_out: false,
                stdout: stdout.as_bytes().to_vec(),
                stderr: Vec::new(),
                private: std::path::PathBuf::new(),
            })
        })
        .unwrap();
}

fn doctor_key(font: &str) -> Vec<String> {
    let mut key = vec![BINARY.to_owned()];
    key.extend(doctor::doctor_args(font, STATUS_CONFIG));
    key
}

#[test]
fn the_bars_status_program_its_package_version_and_font() {
    let tree = tree();
    sway_bar_program(&tree, BINARY, Some("1:0.41.2-1regolith"));
    tree.file(
        &format!("{USER_SWAY}/80_bars"),
        "bar {\n  status_command ~/bin/i3status-rs -d ~/conf.d\n  font pango:Source Code Pro 12\n}\nbar {\n  status_command relative/i3status-rs\n}\nbar {\n  status_command i3status\n}\nbar {\n  status_command \"\"\n}\nbar {\n  status_command\n}\nbar {\n  position top\n}\n",
    );
    executable(&tree, "/home/user/bin/i3status-rs");
    let programs = sway_programs(&cx(&tree)).unwrap();
    assert_eq!(
        programs,
        [
            StatusProgram {
                bar_path: SWAY_PARTIAL.to_owned(),
                bar_line: 1,
                user: false,
                command: BINARY.to_owned(),
                path: Some(BINARY.to_owned()),
                package: Some("i3status-rs".to_owned()),
                version: doctor::Version::of_package("0.41.2"),
                source: Some(VersionSource::Package),
                fragments: false,
                font: DEFAULT_FONT.to_owned(),
            },
            StatusProgram {
                bar_path: format!("{USER_SWAY}/80_bars"),
                bar_line: 1,
                user: true,
                command: "~/bin/i3status-rs".to_owned(),
                path: Some("/home/user/bin/i3status-rs".to_owned()),
                package: None,
                version: None,
                source: None,
                fragments: true,
                font: "pango:Source Code Pro 12".to_owned(),
            },
            StatusProgram {
                bar_path: format!("{USER_SWAY}/80_bars"),
                bar_line: 5,
                user: true,
                command: "relative/i3status-rs".to_owned(),
                path: None,
                package: None,
                version: None,
                source: None,
                fragments: false,
                font: DEFAULT_FONT.to_owned(),
            },
        ]
    );
    assert!(programs[0].has_doctor().unwrap());
    assert_eq!(programs[1].has_doctor(), None);
    assert_eq!(programs[0].version_origin(), "the package i3status-rs");
    assert_eq!(programs[1].version_origin(), "nowhere");
    assert_eq!(VersionSource::Package.as_str(), "package");
    assert_eq!(VersionSource::Program.as_str(), "program");
}

#[test]
fn a_bare_program_name_is_looked_up_on_the_sessions_path() {
    let tree = tree();
    sway_bar_program(&tree, PROGRAM, None);
    executable(&tree, "/usr/bin/i3status-rs");
    tree.file(
        &format!("{USER_SWAY}/80_bar"),
        "bar {\n  status_command i3status-rs ~/bar.toml\n}\n",
    );
    let programs = sway_programs(&cx(&tree)).unwrap();
    assert_eq!(programs[0].path.as_deref(), Some("/usr/bin/i3status-rs"));
    assert_eq!(programs[1].path.as_deref(), Some("/usr/bin/i3status-rs"));
    // A program nowhere on the path.
    std::fs::remove_file(tree.path("/usr/bin/i3status-rs")).unwrap();
    let programs = sway_programs(&cx(&tree)).unwrap();
    assert_eq!(programs[0].path, None);
}

#[test]
fn the_version_comes_from_the_program_where_programs_run() {
    let tree = tree();
    sway_bar_program(&tree, BINARY, None);
    let cx = cx(&tree);
    let desktop = Desktop::load(&cx).unwrap();
    let blank = |path: Option<&str>| StatusProgram {
        bar_path: SWAY_PARTIAL.to_owned(),
        bar_line: 1,
        user: false,
        command: BINARY.to_owned(),
        path: path.map(str::to_owned),
        package: None,
        version: None,
        source: None,
        fragments: false,
        font: DEFAULT_FONT.to_owned(),
    };
    // Not where programs may not run, and not for a program not found.
    let mut program = blank(Some(BINARY));
    version(&desktop, &mut program, false).unwrap();
    assert_eq!(program, blank(Some(BINARY)));
    let mut program = blank(None);
    version(&desktop, &mut program, true).unwrap();
    assert_eq!(program, blank(None));
    // The binary is in no test system: its start fails and it stays
    // unknown.
    let mut program = blank(Some(BINARY));
    version(&desktop, &mut program, true).unwrap();
    assert_eq!(program, blank(Some(BINARY)));
    // A recorded --version answer.
    let cx = self::cx(&tree);
    let mut key = vec![BINARY.to_owned()];
    key.extend(doctor::version_args());
    recorded(&cx, key.clone(), 0, "i3status-rs 0.39.1\n");
    let desktop = Desktop::load(&cx).unwrap();
    let mut program = blank(Some(BINARY));
    version(&desktop, &mut program, true).unwrap();
    assert_eq!(program.version, doctor::Version::of_package("0.39.1"));
    assert_eq!(program.source, Some(VersionSource::Program));
    assert_eq!(program.version_origin(), "--version");
    // A failing --version tells nothing.
    let cx = self::cx(&tree);
    recorded(&cx, key, 2, "usage\n");
    let desktop = Desktop::load(&cx).unwrap();
    let mut program = blank(Some(BINARY));
    version(&desktop, &mut program, true).unwrap();
    assert_eq!(program, blank(Some(BINARY)));
}

#[test]
fn an_i3status_rs_too_old_for_a_doctor_once_per_binary() {
    let tree = tree();
    sway_bar_program(&tree, BINARY, Some("0.33.1-1"));
    tree.file(
        &format!("{USER_SWAY}/80_bars"),
        format!("bar {{\n  status_command {BINARY}\n}}\nbar {{\n  status_command relative/i3status-rs\n}}\n"),
    );
    let found = proposals(&BarVersion, &tree);
    assert_eq!(found.len(), 1);
    assert_eq!(
        summary(&found[0].finding),
        (
            BarVersion::ID,
            Severity::Warning,
            vec![Session::Sway],
            "The sway bar's i3status-rs /opt/regolith-doctor-tests/bin/i3status-rs is version 0.33.1 (from the package i3status-rs), older than 0.40.0, so it has no --doctor to check the bar's configuration",
            "Install i3status-rs 0.40.0 or newer, Regolith's package or an upstream build alike.",
        )
    );
    assert_eq!(
        evidence(&found[0].finding),
        [
            ev(
                BINARY,
                None,
                "i3status-rs 0.33.1, from the package i3status-rs"
            ),
            ev(
                SWAY_PARTIAL,
                None,
                "the shipped bar partial starting i3status-rs"
            ),
        ]
    );
    assert_eq!(
        found[0].finding.evidence[0].package.as_deref(),
        Some("i3status-rs")
    );
    // A release with a doctor, and no sway session: nothing.
    packages(&tree, &[("i3status-rs", "0.40.0", "", &[BINARY])]);
    assert!(proposals(&BarVersion, &tree).is_empty());
    std::fs::remove_file(tree.path("/usr/share/wayland-sessions/regolith-wayland.desktop"))
        .unwrap();
    assert!(proposals(&BarVersion, &tree).is_empty());
}

#[test]
fn the_launch_evidence_names_the_bar_block() {
    let tree = tree();
    sway_bar_program(&tree, BINARY, Some("0.30.0"));
    tree.file(
        &format!("{USER_SWAY}/80_bar"),
        format!("bar {{\n  status_command {BINARY}\n}}\n"),
    )
    .file(
        "/etc/regolith/sway/config",
        format!("include {USER_SWAY}/*\nbar {{\n  status_command {BINARY}\n}}\n"),
    );
    let programs = sway_programs(&cx(&tree)).unwrap();
    let notes: Vec<_> = programs
        .iter()
        .map(|p| {
            let e = super::launch_evidence(p);
            (e.path.unwrap(), e.line, e.note.unwrap())
        })
        .collect();
    assert_eq!(
        notes,
        [
            ev(
                &format!("{USER_SWAY}/80_bar"),
                Some(1),
                "a user bar block starting i3status-rs"
            ),
            ev(
                "/etc/regolith/sway/config",
                Some(2),
                "the bar block starting i3status-rs"
            ),
        ]
    );
}

const REPORT: &str = "Config: /etc/regolith/i3status-rust/config.toml\nProblems (2)\n1. Configuration does not validate: unknown block 'temperature' behind a feature gate 'sensors'\n   (no fix suggestion)\n2. Block `cpu` cannot be prepared from its configuration: unknown field `intervall`\n   Fix: Use interval.\n";

#[test]
fn the_bars_own_doctor_report_becomes_findings() {
    let tree = tree();
    sway_bar_program(&tree, BINARY, Some("0.41.0"));
    // The same binary and font twice, a bar with fragments and one with
    // another font.
    tree.file(
        &format!("{USER_SWAY}/80_bars"),
        format!("bar {{\n  status_command {BINARY} {STATUS_CONFIG}\n}}\nbar {{\n  status_command {BINARY} -d /etc/fragments\n}}\nbar {{\n  status_command {BINARY}\n  font pango:Mono 9\n}}\nbar {{\n  status_command relative/i3status-rs\n}}\n"),
    );
    let cx = cx(&tree);
    recorded(&cx, doctor_key(DEFAULT_FONT), 1, REPORT);
    recorded(&cx, doctor_key("pango:Mono 9"), 1, "not a report\n");
    let found = super::doctor::findings(&cx, true).unwrap();
    let summaries: Vec<_> = found
        .iter()
        .map(|f| {
            (
                f.id,
                f.severity,
                f.message.as_str(),
                f.fixes.first().map(|x| x.summary.as_str()),
            )
        })
        .collect();
    assert_eq!(
        summaries,
        [
            (
                BarDoctor::ID,
                Severity::Error,
                "Configuration does not validate: unknown block 'temperature' behind a feature gate 'sensors'",
                None,
            ),
            (
                BarDoctor::ID,
                Severity::Warning,
                "Block `cpu` cannot be prepared from its configuration: unknown field `intervall`",
                Some("Use interval."),
            ),
        ]
    );
    assert_eq!(
        found[0].evidence[0].note.as_deref(),
        Some(
            "/opt/regolith-doctor-tests/bin/i3status-rs lacks the sensors block, which was compiled out of this build; the sway bar shows one error line"
        )
    );
    // Where programs may not run, nothing is asked.
    assert!(super::doctor::findings(&cx, false).unwrap().is_empty());
    assert!(BarDoctor.run(&cx).unwrap().is_empty());
}

#[test]
fn a_regolith_only_setting_names_a_build_no_package_owns() {
    let tree = tree();
    sway_bar_program(&tree, BINARY, None);
    let cx = cx(&tree);
    let mut key = vec![BINARY.to_owned()];
    key.extend(doctor::version_args());
    recorded(&cx, key, 0, "i3status-rs 0.40.1\n");
    recorded(
        &cx,
        doctor_key(DEFAULT_FONT),
        1,
        "Problems (1)\n1. Configuration does not validate: Failed to deserialize TOML file /c.toml at line 3: unknown field `regolith_look`\n   (no fix suggestion)\n",
    );
    let found = super::doctor::findings(&cx, true).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].evidence[0].line, Some(3));
    assert_eq!(
        found[0].evidence[0].note.as_deref(),
        Some(
            "the configuration relies on regolith_look, a setting only Regolith's build of i3status-rs reads, and /opt/regolith-doctor-tests/bin/i3status-rs, a build no installed package owns, does not read it; the sway bar shows one error line"
        )
    );
}

#[test]
fn the_doctor_is_not_run_without_its_inputs() {
    let tree = tree();
    let cx = || cx(&tree);
    // No sway session.
    assert!(super::doctor::findings(&cx(), true).unwrap().is_empty());
    // No bar starting i3status-rs.
    sway(&tree);
    assert!(super::doctor::findings(&cx(), true).unwrap().is_empty());
    // A bar, but no configuration.
    sway_bar_program(&tree, BINARY, Some("0.41.0"));
    std::fs::remove_file(tree.path(STATUS_CONFIG)).unwrap();
    assert!(super::doctor::findings(&cx(), true).unwrap().is_empty());
    // With the configuration, the run of a binary no test system has fails
    // to start, which is no finding.
    tree.file(STATUS_CONFIG, "[[block]]\nblock = \"time\"\n");
    assert!(super::doctor::findings(&cx(), true).unwrap().is_empty());
    // A version without a doctor is not asked.
    packages(&tree, &[("i3status-rs", "0.39.0", "", &[BINARY])]);
    assert!(super::doctor::findings(&cx(), true).unwrap().is_empty());
}

#[test]
fn reconciling_needs_a_readable_home_and_a_configuration() {
    let tree = tree();
    sway(&tree);
    let refused = || vec![Finding::new(BarConfig::ID, Severity::Error, "refused")];
    // No configuration: the refusal stays.
    let mut findings = refused();
    BarDoctor.reconcile(&cx(&tree), &mut findings);
    assert_eq!(findings, refused());
    // An unreadable settings file is absent. The probed configuration
    // still reconciles the refusal when it has no file-level problems.
    tree.file(STATUS_CONFIG, "[[block]]\nblock = \"time\"\n")
        .file(XRESOURCES, "wm.bar.position: top\n");
    std::fs::set_permissions(
        tree.path(XRESOURCES),
        std::os::unix::fs::PermissionsExt::from_mode(0o000),
    )
    .unwrap();
    let cx = cx(&tree);
    recorded(
        &cx,
        doctor_key(DEFAULT_FONT),
        0,
        "Problems: none statically provable (no live test)\n",
    );
    let mut findings = refused();
    BarDoctor.reconcile(&cx, &mut findings);
    assert!(findings.is_empty());
}

// The models

#[test]
fn the_sway_bar_configuration_follows_a_home_relative_resource() {
    let tree = tree();
    tree.file(
        XRESOURCES,
        "wm.bar.status_config: ~/.config/regolith3/i3status-rust/config.toml\n",
    )
    .file(
        &format!("{HOME}/.config/regolith3/i3status-rust/config.toml"),
        "[[block]]\nblock = \"time\"\n",
    );
    let cx = cx(&tree);
    let resources = doctor_core::resources::Resources::load(&cx.fs, Some(HOME)).unwrap();
    let config = super::sway_bar(&cx.fs, &resources, Some(HOME)).unwrap();
    assert_eq!(
        config.path.as_deref(),
        Some("/home/user/.config/regolith3/i3status-rust/config.toml")
    );
    // Without a home the name is taken as written.
    let config = super::sway_bar(&cx.fs, &resources, None).unwrap();
    assert_eq!(config.name, "~/.config/regolith3/i3status-rust/config.toml");
}

#[test]
fn the_i3_bar_is_modelled_only_in_its_shipped_form() {
    let tree = tree();
    i3(&tree);
    let cx = cx(&tree);
    let resources = doctor_core::resources::Resources::load(&cx.fs, Some(HOME)).unwrap();
    let bar = super::i3_bar(&cx.fs, &resources, Some(HOME))
        .unwrap()
        .unwrap();
    assert_eq!(bar.command, super::I3_STATUS_COMMAND);
    assert_eq!(bar.bar.read, [SHIPPED_CONF_D]);
    tree.file(
        XRESOURCES,
        "wm.bar.status_command: i3blocks -c ~/.i3blocks\n",
    );
    let resources = doctor_core::resources::Resources::load(&cx.fs, Some(HOME)).unwrap();
    assert!(
        super::i3_bar(&cx.fs, &resources, Some(HOME))
            .unwrap()
            .is_none()
    );
}

#[test]
fn bars_no_bar_block_runs_are_not_judged() {
    const I3_ROOT: &str = "/home/user/.config/regolith3/i3/config";
    const SWAY_ROOT: &str = "/home/user/.config/regolith3/sway/config";
    let tree = tree();
    i3(&tree);
    sway(&tree);
    packages(
        &tree,
        &[("regolith-sway-i3status-rs", "1.0", "", &[SWAY_PARTIAL])],
    );
    // Seen live: a user root configuration that leaves out the shipped
    // partials, so no bar block runs i3xrocks; the bar meant is polybar,
    // started by an exec line. Its i3xrocks blocks are never read, and the
    // sway one has no bar starting i3status-rs either.
    let no_bar = "include ~/.config/regolith3/i3/config.d/*\nexec_always --no-startup-id ~/.config/polybar/launch.sh\n";
    tree.file(I3_ROOT, no_bar)
        .file(SWAY_ROOT, no_bar.replace("/i3/", "/sway/"))
        .file(
            &format!("{CONF_D}/10_blocks"),
            "[x]\ncommand=missing-i3\n[battery]\ninstance=BAT9\n[y]",
        )
        .file(
            STATUS_CONFIG,
            "[[block]]\nblock = \"custom\"\ncommand = \"missing-sway\"\n[[block]]\nblock = \"battery\"\ndevice = \"BAT9\"\n",
        );
    let checks: [&dyn Check; 4] = [&BarFiles, &BarPrograms, &BarDevices, &BarConfig];
    for check in checks {
        assert!(proposals(check, &tree).is_empty(), "{}", check.info().id);
    }
    // A sway configuration that is refused, or missing, is no bar's
    // either.
    std::fs::remove_file(tree.path(STATUS_CONFIG)).unwrap();
    assert!(proposals(&BarConfig, &tree).is_empty());

    // Bars that run other programs, or i3xrocks with other folders, do
    // not run these blocks.
    tree.file(
        I3_ROOT,
        format!("{no_bar}bar {{\n  status_command i3xrocks -u ~/other -d {SHIPPED_CONF_D}\n}}\n"),
    )
    .file(
        SWAY_ROOT,
        format!(
            "{}bar {{\n  status_command i3blocks\n}}\n",
            no_bar.replace("/i3/", "/sway/")
        ),
    );
    for check in &checks[..3] {
        assert!(proposals(*check, &tree).is_empty(), "{}", check.info().id);
    }
    let errors = |tree: &TempTree| -> Vec<String> {
        proposals(&BarConfig, tree)
            .into_iter()
            .filter(|p| p.finding.severity == Severity::Error)
            .map(|p| p.finding.message)
            .collect()
    };
    assert!(errors(&tree).is_empty());

    // Bars that run them: the blocks are judged again.
    tree.file(
        I3_ROOT,
        format!(
            "{no_bar}bar {{\n  status_command i3xrocks -u ~/.config/regolith3/i3xrocks/conf.d -d {SHIPPED_CONF_D}\n}}\n"
        ),
    )
    .file(
        SWAY_ROOT,
        format!(
            "{}bar {{\n  status_command /usr/bin/i3status-rs\n}}\n",
            no_bar.replace("/i3/", "/sway/")
        ),
    );
    assert_eq!(
        errors(&tree),
        [
            "The i3status-rs configuration /etc/regolith/i3status-rust/config.toml cannot be found, so the sway bar shows one error line"
        ]
    );
    tree.file(
        STATUS_CONFIG,
        "[[block]]\nblock = \"custom\"\ncommand = \"missing-sway\"\n[[block]]\nblock = \"battery\"\ndevice = \"BAT9\"\n",
    );
    let sessions = |check: &dyn Check| -> Vec<Vec<Session>> {
        proposals(check, &tree)
            .into_iter()
            .map(|p| p.finding.sessions)
            .collect()
    };
    assert_eq!(sessions(&BarFiles), [vec![Session::I3], vec![Session::I3]]);
    assert_eq!(
        messages(&proposals(&BarPrograms, &tree)),
        [
            "The command of the bar block x runs missing-i3, which is not installed",
            "The command of the bar block custom runs missing-sway, which is not installed",
        ]
    );
    assert_eq!(
        sessions(&BarDevices),
        [vec![Session::I3], vec![Session::Sway]]
    );
}

#[test]
fn brightness_block_requires_the_loaded_i3_bar() {
    let tree = tree();
    i3(&tree);
    let block = format!("{SHIPPED_CONF_D}/80_brightness");
    tree.file(&block, "[brightness]\ninterval=2\n");
    let cx = cx(&tree);
    assert_eq!(super::brightness_block(&cx).unwrap(), Some(block));

    tree.file("/etc/regolith/i3/config", "font pango:monospace 10\n");
    assert_eq!(super::brightness_block(&cx).unwrap(), None);
}
