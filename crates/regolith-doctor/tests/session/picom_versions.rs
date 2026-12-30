use doctor_core::testutil::{Rpm, rpm_database};
use serde_json::{Value, json};

use super::{Tree, install};

const I3: &str = "/etc/regolith/i3/config";
const INIT: &str = "/usr/share/regolith-compositor/init";
const USER: &str = "/home/user/.config/regolith3/picom/config";
const PACKAGED: &str = "/etc/regolith/picom/config";
const XRES: &str = "/home/user/.config/regolith3/Xresources";
const RPM_DB: &str = "/usr/lib/sysimage/rpm/rpmdb.sqlite";
const PROVIDER: &str = "regolith-compositor-picom-glx";
const GLX: &str = "backend = \"glx\";\n";
const LOCK: &str = "backend = \"glx\";\nvsync = true;\nunredir-if-possible = true;\n";
const BAD_RULES: &str = "rules = ({ match = \"(\"; });\n";

#[derive(Clone, Copy, Debug)]
enum Build {
    V11,
    V12,
    V13,
}

impl Build {
    fn install(self, tree: &Tree, version: &str) {
        let common =
            "The sw-opti\nglx-swap-method has been removed\nglx-use-gpushader4 has been removed";
        let markers = match self {
            Self::V11 => format!("Target type cannot be determined\nlibconfig.so.9\n{common}"),
            Self::V12 => format!("Backend not specified\n{common}"),
            Self::V13 => "Backend not specified\nis deprecated, please remove it from your config file\npicom Warning!\nCouldn't parse window rules".to_owned(),
        };
        let status = tree.read("/var/lib/dpkg/status").unwrap();
        tree.file("/usr/bin/picom", &markers).file(
            "/var/lib/dpkg/status",
            &format!("{status}Package: picom\nStatus: install ok installed\nArchitecture: amd64\nVersion: {version}\n\n"),
        );
    }
}

fn init_tree(name: &str, build: Build, version: &str) -> Tree {
    let tree = Tree::new(name);
    build.install(&tree, version);
    tree.program(INIT)
        .file(I3, &format!("exec {INIT}\n"))
        .file(PACKAGED, GLX);
    tree
}

fn findings(tree: &Tree, id: &str) -> Vec<Value> {
    let (_, report) = tree.json(&["check", "--id", id, "--session", "i3"]);
    assert_eq!(report["checks"], json!([id]), "{report}");
    assert!(report.get("failures").is_none(), "{report}");
    assert_eq!(report["skipped"], json!([]), "{report}");
    report["findings"].as_array().unwrap().clone()
}

fn finding(tree: &Tree, id: &str, kind: &str, severity: &str) -> Value {
    let rows = findings(tree, id);
    assert_eq!(rows.len(), 1, "{id} {kind}: {rows:#?}");
    assert_eq!(rows[0]["severity"], severity, "{rows:#?}");
    assert_eq!(rows[0]["evidence"][0]["note"], kind, "{rows:#?}");
    rows.into_iter().next().unwrap()
}

fn notes(row: &Value) -> Vec<&str> {
    row["evidence"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|entry| entry["note"].as_str())
        .collect()
}

#[test]
fn unreadable_picom_files_keep_the_error_location() {
    for (build, version, config, line) in [
        (Build::V13, "13-1", "\nbackend = ;\n", 2),
        (Build::V12, "12.5-1", "@include \"missing.conf\"\n", 1),
        (
            Build::V11,
            "11.2.4-1",
            "shadow = true;\nshadow = false;\n",
            2,
        ),
        (
            Build::V11,
            "11.2.4-1",
            "@include \"/etc/regolith/picom/config\"\n",
            1,
        ),
    ] {
        let tree = init_tree("picom-unreadable", build, version);
        tree.file(USER, config);
        let row = finding(&tree, "COMP-005", "unreadable", "error");
        assert_eq!(row["evidence"][2]["path"], USER, "{row}");
        assert_eq!(row["evidence"][2]["line"], line, "{row}");
        assert_eq!(row["evidence"][3]["package"], "picom", "{row}");
        assert!(findings(&tree, "COMP-008").is_empty());
    }
}

#[test]
fn both_picom_start_paths_require_a_backend_on_newer_builds() {
    for (build, version) in [(Build::V12, "12.5-1"), (Build::V13, "13-1")] {
        let tree = init_tree("picom-backend-required", build, version);
        tree.file(USER, "shadow = true;\n");
        let row = finding(&tree, "COMP-005", "no-backend", "error");
        assert_eq!(row["evidence"][2]["path"], USER, "{row}");
        tree.file(I3, &format!("exec picom --config={USER}\n"));
        let row = finding(&tree, "COMP-005", "no-backend", "error");
        assert_eq!(row["evidence"][2]["path"], USER, "{row}");
        tree.file(I3, "exec picom\n");
        let row = finding(&tree, "COMP-005", "no-backend", "error");
        assert!(notes(&row).contains(&"picom found no configuration in its default search"));
        tree.file(I3, &format!("exec picom --config={USER} --backend EGL\n"));
        assert!(findings(&tree, "COMP-005").is_empty());
    }
}

#[test]
fn the_command_line_can_override_the_backend_in_the_file() {
    let tree = init_tree("picom-backend-precedence", Build::V12, "12.5-1");
    tree.file(USER, "backend = \"hybrid\";\n");
    let row = finding(&tree, "COMP-005", "bad-backend", "error");
    assert_eq!(row["evidence"][2]["path"], USER);
    assert!(notes(&row).contains(&"backend hybrid"));
    tree.file(
        I3,
        &format!("exec picom --config {USER} --backend xrender\n"),
    );
    assert!(findings(&tree, "COMP-005").is_empty());
    tree.file(USER, GLX).file(
        I3,
        &format!("exec picom --config {USER} --backend=hybrid\n"),
    );
    let row = finding(&tree, "COMP-005", "bad-backend", "error");
    assert_eq!(row["evidence"][2]["path"], I3);
    assert!(notes(&row).contains(&"backend from the command line: hybrid"));
}

#[test]
fn fatal_settings_follow_the_installed_picom_build() {
    for (build, version, name, value) in [
        (Build::V11, "11.2.4-1", "vsync", "\"opengl-swc\""),
        (Build::V13, "13-1", "blur-method", "\"kawase\""),
        (Build::V12, "12.5-1", "sw-opti", "true"),
        (
            Build::V12,
            "12.5-1",
            "shadow-exclude-reg",
            "\"100x100+0+0\"",
        ),
        (Build::V13, "13-1", "shadow-exclude-reg", "\"100x100+0+0\""),
        (Build::V12, "12.5-1", "glx-swap-method", "\"copy\""),
        (Build::V11, "11.2.4-1", "glx-use-gpushader4", "true"),
    ] {
        let tree = init_tree("picom-fatal-option", build, version);
        tree.file(USER, &format!("{GLX}{name} = {value};\n"));
        let row = finding(&tree, "COMP-005", "fatal-option", "error");
        assert_eq!(row["evidence"][2]["path"], USER, "{row}");
        assert_eq!(row["evidence"][2]["line"], 2, "{row}");
        assert!(notes(&row).contains(&name), "{row}");
        assert!(findings(&tree, "COMP-007").is_empty());
    }
}

#[test]
fn bad_conditions_are_reported_where_the_build_refuses_them() {
    for (build, version, option, note) in [
        (
            Build::V11,
            "11.2.4-1",
            "shadow-exclude = [\"_PROP@\"];\n",
            "shadow-exclude: _PROP@",
        ),
        (Build::V13, "13-1", BAD_RULES, "rules match"),
    ] {
        let tree = init_tree("picom-bad-condition", build, version);
        tree.file(USER, &format!("{GLX}{option}"));
        let row = finding(&tree, "COMP-005", "bad-condition", "error");
        assert_eq!(row["evidence"][2]["path"], USER, "{row}");
        assert_eq!(row["evidence"][2]["line"], 2, "{row}");
        assert!(notes(&row).contains(&note), "{row}");
    }
}

#[test]
fn lock_abort_points_to_the_configuration_that_enables_both_settings() {
    let tree = init_tree("picom-lock-source", Build::V12, "2:12.5-1build1");
    tree.file(PACKAGED, LOCK);
    let row = finding(&tree, "COMP-006", "packaged", "warning");
    assert_eq!(row["evidence"][2]["path"], PACKAGED);
    assert_eq!(row["evidence"][3]["path"], PACKAGED);
    let homeless = tree.homeless("COMP-006");
    assert_eq!(homeless.len(), 1, "{homeless:#?}");
    assert!(homeless[0].3.contains("~/.config/regolith3/picom/config"));
    assert!(
        notes(&row)
            .iter()
            .any(|note| note.contains("picom 2:12.5-1build1"))
    );
    tree.file(USER, LOCK);
    let row = finding(&tree, "COMP-006", "user", "warning");
    assert_eq!(row["evidence"][2]["path"], USER);
    tree.remove(USER)
        .file(XRES, "regolith.look.path: /usr/share/regolith-look/nord\n")
        .file(
            "/usr/share/regolith-look/nord/root",
            "regolith.compositor.picom.config: /usr/share/regolith-look/nord/picom.conf\n",
        )
        .file("/usr/share/regolith-look/nord/picom.conf", LOCK);
    let row = finding(&tree, "COMP-006", "look", "warning");
    assert_eq!(
        row["evidence"][2]["path"],
        "/usr/share/regolith-look/nord/picom.conf"
    );
    tree.file(I3, &format!("exec picom --config {PACKAGED}\n"));
    finding(&tree, "COMP-006", "packaged", "warning");
}

#[test]
fn lock_abort_requires_a_new_enough_upstream_version_and_both_settings() {
    let old = init_tree("picom-lock-old", Build::V11, "2:11.2.4-12.5");
    old.file(PACKAGED, LOCK);
    assert!(findings(&old, "COMP-006").is_empty());

    let new = init_tree("picom-lock-quiet", Build::V12, "12.5-1");
    for config in [
        GLX,
        "backend = \"glx\";\nunredir-if-possible = true;\n",
        "backend = \"glx\";\nvsync = false;\nunredir-if-possible = true;\n",
        "backend = \"glx\";\nvsync = true;\nunredir-if-possible = false;\n",
        "vsync = true;\nunredir-if-possible = true;\n",
        "backend = ;\n",
    ] {
        new.file(PACKAGED, config);
        assert!(findings(&new, "COMP-006").is_empty(), "{config}");
    }
}

#[test]
fn removed_options_are_grouped_at_their_source_and_warn_when_disruptive() {
    let tree = init_tree("picom-removed-options", Build::V13, "13-1");
    tree.file(USER, "backend = \"glx\";\nsw-opti = true;\nglx-swap-method = 2;\nglx-use-gpushader4 = true;\nmenu-opacity = 0.9;\nclear-shadow = true;\nrespect-prop-shadow = true;\nvsync-aggressive = true;\nglx-fshader-win = \"\";\n");
    let row = finding(&tree, "COMP-007", "removed", "warning");
    assert_eq!(row["evidence"][1]["path"], USER);
    assert_eq!(
        &notes(&row)[1..9],
        [
            "sw-opti",
            "glx-swap-method",
            "glx-use-gpushader4",
            "menu-opacity",
            "clear-shadow",
            "respect-prop-shadow",
            "vsync-aggressive",
            "glx-fshader-win"
        ]
    );
    tree.file(USER, &format!("{GLX}glx-swap-method = 2;\n"));
    let row = finding(&tree, "COMP-007", "removed", "info");
    assert!(notes(&row).contains(&"glx-swap-method"));
    let older = init_tree("picom-removed-blur", Build::V12, "12.5-1");
    older.file(USER, &format!("{GLX}blur: {{ method = \"kawase\"; }};\n"));
    let row = finding(&older, "COMP-007", "removed", "warning");
    assert!(notes(&row).contains(&"blur.method"));
    older.file(USER, &format!("{GLX}glx-swap-method = 2;\n"));
    finding(&older, "COMP-007", "removed", "info");
}

#[test]
fn deprecated_options_follow_the_warning_window_of_the_installed_build() {
    for (build, version, severity, option, value) in [
        (Build::V11, "11.2.4-1", "info", "sw-opti", "true"),
        (Build::V12, "12.5-1", "info", "menu-opacity", "0.9"),
        (Build::V13, "13-1", "warning", "glx-no-stencil", "true"),
    ] {
        let tree = init_tree("picom-deprecated-options", build, version);
        tree.file(
            USER,
            &format!("{GLX}{option} = {value};\nxinerama-shadow-crop = true;\n"),
        );
        let row = finding(&tree, "COMP-007", "deprecated", severity);
        assert!(notes(&row).contains(&option));
        assert!(notes(&row).contains(&"xinerama-shadow-crop"));
        assert_eq!(
            row["message"].as_str().unwrap().contains(
                "picom Warning! window can block an immediate restart for about fifteen seconds"
            ),
            severity == "warning",
            "{row}"
        );
        tree.file(USER, &format!("{GLX}shadow = true;\n"));
        assert!(findings(&tree, "COMP-007").is_empty());
    }
}

#[test]
fn ignored_rules_and_settings_follow_the_installed_rules_parser() {
    for (build, version, config, expected) in [
        (
            Build::V11,
            "11.2.4-1",
            "rules = ({ match = \"focused\"; });\n",
            &["rules"][..],
        ),
        (Build::V12, "12.5-1", BAD_RULES, &["rules match"][..]),
        (
            Build::V12,
            "12.5-1",
            "rules = ({ match = \"focused\"; });\nopacity-rule = [\"90:focused\"];\nwintypes = {};\n",
            &["opacity-rule", "wintypes"][..],
        ),
        (
            Build::V13,
            "13-1",
            "rules = ({ match = \"focused\"; });\nshadow-exclude = [\"focused\"];\n",
            &["shadow-exclude"][..],
        ),
    ] {
        let tree = init_tree("picom-ignored-options", build, version);
        tree.file(USER, &format!("{GLX}{config}"));
        let row = finding(&tree, "COMP-007", "ignored", "warning");
        assert_eq!(&notes(&row)[1..1 + expected.len()], expected, "{row}");
    }
}

#[test]
fn portability_lists_other_builds_for_the_home_config_and_include() {
    let tree = init_tree("picom-portability", Build::V11, "11.2.4-1");
    let include = "/home/user/.config/regolith3/picom/part.conf";
    tree.file(USER, "@include \"part.conf\"\n")
        .file(include, "shadow = true;\n");
    let rows = findings(&tree, "COMP-008");
    assert_eq!(rows.len(), 2, "{rows:#?}");
    assert_eq!(rows[0]["evidence"][1]["path"], USER);
    assert_eq!(rows[1]["evidence"][1]["path"], include);
    for row in rows {
        assert_eq!(row["severity"], "info", "{row}");
        assert_eq!(row["evidence"][0]["note"], "other-targets", "{row}");
        let notes = notes(&row);
        assert!(
            notes[1].starts_with("picom 12.5") && notes[1].contains("no-backend"),
            "{row}"
        );
        assert!(
            notes[2].starts_with("picom 13") && notes[2].contains("no-backend"),
            "{row}"
        );
    }

    let tree = init_tree("picom-portability-other-parsers", Build::V12, "12.5-1");
    tree.file(USER, &format!("{GLX}@include \"part.conf\"\n"))
        .file(include, &format!("{GLX}{BAD_RULES}"));
    let rows = findings(&tree, "COMP-008");
    assert_eq!(rows.len(), 2, "{rows:#?}");
    assert_eq!(rows[0]["evidence"][1]["path"], USER);
    assert_eq!(rows[1]["evidence"][1]["path"], include);
    assert!(notes(&rows[0])[1].contains("unreadable"));
    assert!(notes(&rows[1])[1].contains("ignored-rules"));
    for row in rows {
        assert!(notes(&row)[2].contains("bad-condition"), "{row}");
    }
}

#[test]
fn portability_carries_the_command_line_backend_and_skips_refused_starts() {
    let tree = init_tree("picom-portable-start", Build::V11, "11.2.4-1");
    tree.file(USER, "shadow = true;\n")
        .file(I3, &format!("exec picom --config {USER} --backend glx\n"));
    assert!(findings(&tree, "COMP-008").is_empty());
    tree.file(USER, "shadow-exclude = [\"_PROP@\"];\n");
    finding(&tree, "COMP-005", "bad-condition", "error");
    assert!(findings(&tree, "COMP-008").is_empty());
}

#[test]
fn a_missing_config_in_another_home_is_diagnosed_by_xresources() {
    let tree = init_tree("picom-other-home", Build::V12, "12.5-1");
    install(&tree, &[("regolith-session-common", &[])]);
    tree.file("/usr/share/regolith-look/default/root", "").file(
        XRES,
        "regolith.compositor.picom.config: /home/elsewhere/settings/picom.conf\n",
    );
    assert!(findings(&tree, "COMP-005").is_empty());
    let rows = findings(&tree, "XRES-006");
    assert_eq!(rows.len(), 1, "{rows:#?}");
    assert!(
        rows[0]["message"]
            .as_str()
            .unwrap()
            .contains("/home/elsewhere")
    );

    tree.file(
        XRES,
        "regolith.compositor.picom.config: /etc/missing.conf\n",
    );
    let row = finding(&tree, "COMP-005", "unreadable", "error");
    assert_eq!(row["evidence"][2]["path"], "/etc/missing.conf");
    assert!(findings(&tree, "XRES-006").is_empty());
}

fn rpm_packages(tree: &Tree, provider_version: &str) {
    let mut picom = Rpm::new("picom");
    picom.version = "13".to_owned();
    picom.release = "1.fc45".to_owned();
    let mut provider = Rpm::regolith(PROVIDER);
    provider.version = provider_version.to_owned();
    provider.release = "1.fc45".to_owned();
    tree.bytes(
        RPM_DB,
        &rpm_database(&[Rpm::regolith("regolith-session-flashback"), provider, picom]),
    );
}

#[test]
fn glx_reports_nvidia_and_software_fallback_on_rpm() {
    let tree = init_tree("picom-glx-rpm", Build::V13, "13-1");
    tree.file("/etc/os-release", "ID=fedora\nVERSION_ID=45\n")
        .dir("/sys/module/nvidia");
    rpm_packages(&tree, "1.4.1");
    let rows = findings(&tree, "COMP-001");
    assert_eq!(rows.len(), 1, "{rows:#?}");
    assert_eq!(rows[0]["severity"], "warning");
    assert!(
        rows[0]["evidence"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["path"] == "/sys/module/nvidia")
    );

    std::fs::remove_dir(tree.host("/sys/module/nvidia")).unwrap();
    tree.file(
        "/home/user/.local/share/xorg/Xorg.0.log",
        "(II) GLX: Initialized DRISWRAST GL provider for screen 0\n",
    );
    assert!(findings(&tree, "COMP-001").is_empty());

    tree.file(XRES, "regolith.compositor.picom.software_fallback: false\n");
    let rows = findings(&tree, "COMP-001");
    assert_eq!(rows.len(), 1, "{rows:#?}");
    assert_eq!(rows[0]["severity"], "warning");
    assert!(
        rows[0]["evidence"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["path"] == XRES)
    );

    tree.remove(XRES);
    rpm_packages(&tree, "1.4.0");
    let rows = findings(&tree, "COMP-001");
    assert_eq!(rows.len(), 1, "{rows:#?}");
    let evidence = rows[0]["evidence"].as_array().unwrap().last().unwrap();
    assert_eq!(evidence["path"], RPM_DB);
    assert_eq!(evidence["package"], PROVIDER);
    assert_eq!(
        evidence["note"],
        "regolith-compositor-picom-glx 1.4.0-1.fc45"
    );
    tree.file(PACKAGED, "shadow = true;\n");
    assert!(findings(&tree, "COMP-001").is_empty());
    finding(&tree, "COMP-005", "no-backend", "error");
}

#[test]
fn picom_findings_keep_binary_evidence_without_a_package_record() {
    let tree = Tree::new("picom-no-package-record");
    let status = tree.read("/var/lib/dpkg/status").unwrap();
    Build::V12.install(&tree, "12.5-1");
    tree.file("/var/lib/dpkg/status", &status)
        .file(I3, "exec picom --config relative.conf\n");
    let row = finding(&tree, "COMP-005", "unreadable", "error");
    assert_eq!(row["evidence"][2]["path"], "relative.conf");
    assert_eq!(row["evidence"][3]["path"], "/usr/bin/picom");
    assert!(notes(&row)[2].contains("package version unavailable"));
    tree.file(PACKAGED, LOCK)
        .file(I3, &format!("exec picom --config {PACKAGED}\n"));
    assert!(findings(&tree, "COMP-006").is_empty());

    tree.remove("/usr/bin/picom")
        .file(PACKAGED, "menu-opacity = 0.8;\nvsync = \"opengl\";\n");
    for id in ["COMP-005", "COMP-006", "COMP-007", "COMP-008"] {
        assert!(findings(&tree, id).is_empty(), "{id}");
    }
}

#[test]
fn shared_picom_includes_keep_one_finding_per_file_and_category() {
    let tree = init_tree("picom-shared-include", Build::V13, "13-1");
    let part = "/home/user/.config/regolith3/picom/part.conf";
    tree.file(USER, "@include \"part.conf\"\n")
        .file(PACKAGED, &format!("@include \"{part}\"\n"))
        .file(part, &format!("{GLX}sw-opti = true;\n"))
        .file(
            I3,
            &format!("exec {INIT}\nexec picom --config {PACKAGED}\n"),
        );
    let row = finding(&tree, "COMP-007", "removed", "info");
    assert_eq!(row["evidence"][1]["path"], part);
    assert_eq!(
        notes(&row)
            .iter()
            .filter(|note| **note == "sw-opti")
            .count(),
        1
    );

    let rows = findings(&tree, "COMP-008");
    assert_eq!(rows.len(), 2, "{rows:#?}");
    assert_eq!(rows[0]["evidence"][1]["path"], USER);
    assert_eq!(rows[1]["evidence"][1]["path"], part);
    for row in rows {
        let note = row["evidence"][2]["note"].as_str().unwrap();
        assert!(note.starts_with("picom 12.5"), "{row}");
        assert!(note.ends_with(&format!("fatal-option {part}:2")), "{row}");
    }
}
