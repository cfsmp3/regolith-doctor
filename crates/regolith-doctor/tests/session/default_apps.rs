use serde_json::{Value, json};

use super::Tree;

const I3: &str = "/home/user/.config/regolith3/i3/config";
const SWAY: &str = "/home/user/.config/regolith3/sway/config";
const XRESOURCES: &str = "/home/user/.config/regolith3/Xresources";
const CONFIG: &str = "/home/user/.config/mimeapps.list";
const HOME_APP: &str = "/home/user/.local/share/applications/a.desktop";
const A: &str = "/usr/share/applications/a.desktop";
const B: &str = "/usr/share/applications/b.desktop";
const CACHE: &str = "/usr/share/applications/mimeinfo.cache";
const SUBCLASSES: &str = "/usr/share/mime/subclasses";
const SETTINGS: &str = "/usr/bin/xdg-settings";
const SCHEMA: &str =
    "/usr/share/glib-2.0/schemas/org.gnome.settings-daemon.plugins.media-keys.gschema.xml";

const HTTP: &str = "x-scheme-handler/http";
const HTTPS: &str = "x-scheme-handler/https";
const MAIL: &str = "x-scheme-handler/mailto";
const MEDIA: &str = "audio/x-vorbis+ogg";
const GHELP: &str = "x-scheme-handler/ghelp";
const HELP: &str = "x-scheme-handler/help";

fn desktop(tree: &Tree, path: &str, exec: &str, extra: &str) {
    tree.file(
        path,
        &format!("[Desktop Entry]\nType=Application\nName=App\nExec={exec}\n{extra}"),
    );
}

fn applications(tree: &Tree) {
    tree.program("/usr/bin/a").program("/usr/bin/b");
    desktop(tree, A, "a", "");
    desktop(tree, B, "b", "");
}

fn defaults(tree: &Tree, path: &str, mime: &str, id: &str) {
    tree.file(path, &format!("[Default Applications]\n{mime}={id};\n"));
}

fn browser_binding(tree: &Tree) {
    for config in [I3, SWAY] {
        tree.file(
            config,
            "set_from_resource $wm.program.browser wm.program.browser gtk-launch $(xdg-settings get default-web-browser)\n",
        );
    }
}

fn check(tree: &Tree, id: &str, session: Option<&str>) -> Vec<Value> {
    let mut args = vec!["check", "--id", id];
    if let Some(session) = session {
        args.extend(["--session", session]);
    }
    let (code, report) = tree.json(&args);
    assert!(report.get("failures").is_none(), "{report}");
    assert_eq!(report["skipped"], json!([]), "{report}");
    assert_eq!(report["checks"], json!([id]), "{report}");
    let findings = report["findings"].as_array().unwrap();
    let has_warning = findings.iter().any(|f| f["severity"] == "warning");
    assert_eq!(code, i32::from(has_warning), "{report}");
    assert!(findings.iter().all(|f| f["id"] == id), "{report}");
    findings.clone()
}

fn cause(finding: &Value) -> &str {
    finding["evidence"][0]["note"].as_str().unwrap()
}

fn one(tree: &Tree, id: &str, expected: &str, path: &str) -> Value {
    let findings = check(tree, id, None);
    let [finding] = findings.as_slice() else {
        panic!("expected {expected}: {findings:?}");
    };
    assert_eq!(cause(finding), expected, "{finding}");
    assert_eq!(finding["sessions"], json!(["i3", "sway"]), "{finding}");
    assert_eq!(finding["evidence"][1]["path"], path, "{finding}");
    finding.clone()
}

#[test]
fn explains_the_default_application_checks() {
    let tree = Tree::new("default-app-explain");
    for (id, title) in [
        ("LNCH-010", "The browser shortcut opens nothing"),
        (
            "LNCH-011",
            "A session default differs or masks a Settings choice",
        ),
        (
            "LNCH-012",
            "A media key opens different applications across sessions",
        ),
        (
            "LNCH-013",
            "Hidden inputs to xdg-utils change how applications open",
        ),
    ] {
        let result = tree.doctor(&["explain", id]);
        assert!(result.status.success());
        let page = String::from_utf8(result.stdout).unwrap();
        let heading = format!("# {id}: {title}");
        assert_eq!(page.lines().next(), Some(heading.as_str()));
    }
}

#[test]
fn default_application_checks_judge_builtin_sessions() {
    for (version, name) in [
        ("0.9.6-1regolith-jammy", "builtin-defaults-30"),
        ("1.0.5-1regolith-jammy", "builtin-defaults-31"),
    ] {
        let tree = Tree::builtin(name, version);
        browser_binding(&tree);
        for session in ["i3", "sway"] {
            let findings = check(&tree, "LNCH-010", Some(session));
            assert_eq!(findings.len(), 1, "{findings:?}");
            assert_eq!(cause(&findings[0]), "no-helper");
            assert_eq!(findings[0]["sessions"], json!([session]));
            let findings = check(&tree, "LNCH-013", Some(session));
            assert_eq!(findings.len(), 1, "{findings:?}");
            assert_eq!(cause(&findings[0]), "generic-mode");
        }
        for id in ["LNCH-011", "LNCH-012"] {
            assert!(check(&tree, id, None).is_empty());
        }
    }
}

#[test]
fn browser_shortcut_uses_the_effective_resource_and_requires_its_helper() {
    let tree = Tree::new("browser-shortcut-resource");
    browser_binding(&tree);
    for (session, path) in [("i3", I3), ("sway", SWAY)] {
        let findings = check(&tree, "LNCH-010", Some(session));
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert_eq!(cause(&findings[0]), "no-helper");
        assert_eq!(findings[0]["evidence"][1]["path"], path);
        assert_eq!(findings[0]["sessions"], json!([session]));
    }
    tree.file(XRESOURCES, "wm.program.browser: firefox\n");
    assert!(check(&tree, "LNCH-010", None).is_empty());

    tree.file(XRESOURCES, "wm.program.browser:\n");
    assert!(check(&tree, "LNCH-010", Some("i3")).is_empty());
    let findings = check(&tree, "LNCH-010", Some("sway"));
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(cause(&findings[0]), "no-helper");
    assert_eq!(findings[0]["evidence"][1]["path"], SWAY);

    tree.file(
        XRESOURCES,
        "wm.program.browser: /usr/bin/gtk-launch -- \"$(/usr/bin/xdg-settings get default-url-scheme-handler https)\"\n",
    );
    one(&tree, "LNCH-010", "no-helper", XRESOURCES);
    tree.program(SETTINGS).program("/usr/bin/dbus-send");
    applications(&tree);
    defaults(&tree, CONFIG, HTTPS, "a.desktop");
    assert!(check(&tree, "LNCH-010", None).is_empty());
}

#[test]
fn browser_shortcut_reports_unresolved_choices() {
    let tree = Tree::new("browser-shortcut-no-default");
    browser_binding(&tree);
    tree.program(SETTINGS);
    assert!(check(&tree, "LNCH-010", None).is_empty());

    defaults(&tree, CONFIG, HTTP, "missing.desktop");
    let finding = one(&tree, "LNCH-010", "no-default", CONFIG);
    assert_eq!(finding["evidence"][1]["line"], 2);
    assert!(
        finding["message"]
            .as_str()
            .unwrap()
            .contains("missing.desktop")
    );

    tree.remove(CONFIG)
        .file("/etc/environment", "PATH=/usr/bin\nBROWSER=unmapped\n");
    let finding = one(&tree, "LNCH-010", "no-default", "/etc/environment");
    assert!(
        finding["message"]
            .as_str()
            .unwrap()
            .contains("BROWSER=unmapped")
    );

    applications(&tree);
    tree.file("/etc/environment", "PATH=/usr/bin\nBROWSER=a:b\n");
    assert!(check(&tree, "LNCH-010", None).is_empty());
    tree.remove("/etc/environment")
        .link("/usr/bin/x-www-browser", "a");
    assert!(check(&tree, "LNCH-010", None).is_empty());
}

#[test]
fn browser_shortcut_reports_why_gtk_launch_refuses_the_chosen_entry() {
    let tree = Tree::new("browser-shortcut-unlaunchable");
    browser_binding(&tree);
    tree.program(SETTINGS).program("/usr/bin/dbus-send");
    applications(&tree);
    defaults(&tree, CONFIG, HTTP, "a.desktop");

    desktop(&tree, HOME_APP, "a", "Hidden=true\n");
    let finding = one(&tree, "LNCH-010", "unlaunchable", HOME_APP);
    assert!(finding["message"].as_str().unwrap().contains("Hidden=true"));

    desktop(&tree, HOME_APP, "a", "TryExec=absent\n");
    assert!(check(&tree, "LNCH-010", None).is_empty());
    desktop(&tree, A, "absent", "");
    let finding = one(&tree, "LNCH-010", "unlaunchable", HOME_APP);
    assert!(
        finding["message"]
            .as_str()
            .unwrap()
            .contains("TryExec program absent")
    );

    tree.remove(HOME_APP)
        .remove(CONFIG)
        .file(CACHE, &format!("[MIME Cache]\n{HTTP}=a.desktop;\n"));
    let finding = one(&tree, "LNCH-010", "unlaunchable", A);
    assert!(
        finding["message"]
            .as_str()
            .unwrap()
            .contains("Exec program absent")
    );

    tree.file(A, "[Desktop Entry]\nType=Link\nURL=https://example.org\n");
    let finding = one(&tree, "LNCH-010", "unlaunchable", A);
    assert!(
        finding["message"]
            .as_str()
            .unwrap()
            .contains("does not load as an application")
    );
    tree.remove(A);
    let finding = one(&tree, "LNCH-010", "unlaunchable", CACHE);
    assert!(finding["message"].as_str().unwrap().contains("no copy"));
    desktop(&tree, A, "a", "");
    assert!(check(&tree, "LNCH-010", None).is_empty());
}

#[test]
fn session_specific_config_and_data_defaults_report_the_winning_list() {
    let tree = Tree::new("default-app-differs");
    applications(&tree);
    defaults(
        &tree,
        "/usr/share/applications/mimeapps.list",
        HTTP,
        "a.desktop",
    );
    for (path, i3, sway) in [
        (
            "/home/user/.config/sway-mimeapps.list",
            "a.desktop",
            "b.desktop",
        ),
        (
            "/home/user/.local/share/applications/sway-mimeapps.list",
            "a.desktop",
            "b.desktop",
        ),
        (
            "/etc/xdg/xdg-regolith-wayland/mimeapps.list",
            "a.desktop",
            "b.desktop",
        ),
        (
            "/etc/xdg/xdg-regolith-x11/mimeapps.list",
            "b.desktop",
            "a.desktop",
        ),
    ] {
        defaults(&tree, path, HTTP, "b.desktop");
        let finding = one(&tree, "LNCH-011", "differs", path);
        assert_eq!(finding["evidence"][2]["note"], format!("X11 opens {i3}"));
        assert_eq!(finding["evidence"][3]["note"], format!("sway opens {sway}"));
        defaults(&tree, path, HTTP, "a.desktop");
        assert!(check(&tree, "LNCH-011", None).is_empty());
        tree.remove(path);
    }

    tree.remove("/usr/share/applications/mimeapps.list");
    let path = "/home/user/.config/sway-mimeapps.list";
    defaults(&tree, path, HTTP, "b.desktop");
    let finding = one(&tree, "LNCH-011", "differs", path);
    assert_eq!(finding["evidence"][2]["note"], "X11 opens nothing");

    tree.remove("/usr/share/xsessions/regolith-x11.desktop").file(
        "/var/lib/dpkg/status",
        "Package: regolith-session-sway\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.0-1regolith-resolute\n",
    );
    assert!(check(&tree, "LNCH-011", None).is_empty());
    assert!(check(&tree, "LNCH-012", None).is_empty());
}

#[test]
fn only_the_shared_desktop_list_at_home_masks_settings() {
    let tree = Tree::new("default-app-shadowed");
    applications(&tree);
    defaults(&tree, CONFIG, MAIL, "a.desktop");
    let shared = "/home/user/.config/gnome-mimeapps.list";
    defaults(&tree, shared, MAIL, "b.desktop");
    let finding = one(&tree, "LNCH-011", "shadowed", shared);
    assert_eq!(finding["severity"], "info");
    assert_eq!(finding["evidence"][2]["note"], "X11 opens b.desktop");
    assert_eq!(finding["evidence"][3]["note"], "sway opens b.desktop");

    tree.remove(shared);
    defaults(&tree, "/etc/xdg/gnome-mimeapps.list", MAIL, "b.desktop");
    assert!(check(&tree, "LNCH-011", None).is_empty());
    defaults(&tree, shared, "text/plain", "b.desktop");
    defaults(
        &tree,
        "/home/user/.config/sway-mimeapps.list",
        "text/plain",
        "a.desktop",
    );
    assert!(check(&tree, "LNCH-011", None).is_empty());
}

fn media_schema(tree: &Tree, keys: &[(&str, &str)]) {
    let keys: String = keys
        .iter()
        .map(|(name, value)| {
            format!("<key name=\"{name}\" type=\"as\"><default>{value}</default></key>")
        })
        .collect();
    tree.file(
        "/usr/share/gnome-session/sessions/regolith-x11.session",
        "[GNOME Session]\nRequiredComponents=org.gnome.SettingsDaemon.MediaKeys;\n",
    )
    .file("/usr/share/glib-2.0/schemas/gschemas.compiled", "")
    .file(
        SCHEMA,
        &format!(
            "<schemalist><schema id=\"org.gnome.settings-daemon.plugins.media-keys\" path=\"/org/gnome/settings-daemon/plugins/media-keys/\">{keys}</schema></schemalist>"
        ),
    );
}

fn media_tree(name: &str, key: &str, keysym: &str, query: &str) -> Tree {
    let tree = Tree::new(name);
    applications(&tree);
    tree.program("/usr/bin/dbus-send");
    media_schema(&tree, &[(key, &format!("['{keysym}']"))]);
    tree.file(
        SWAY,
        &format!("bindsym {keysym} exec gtk-launch $({query})\n"),
    );
    tree
}

#[test]
fn media_key_detects_a_hidden_entry_even_with_a_usable_copy() {
    let tree = media_tree(
        "media-hidden",
        "www",
        "XF86WWW",
        "xdg-settings get default-web-browser",
    );
    defaults(&tree, CONFIG, HTTP, "a.desktop");
    desktop(&tree, HOME_APP, "a", "Hidden=true\n");
    let finding = one(&tree, "LNCH-012", "hidden", HOME_APP);
    assert_eq!(finding["evidence"][2]["note"], "X11 opens a.desktop");
    assert_eq!(
        finding["evidence"][3]["note"],
        "sway opens nothing. gtk-launch refuses a.desktop"
    );
    let i3_only = "/home/user/.config/gnome-flashback-mimeapps.list";
    defaults(&tree, i3_only, HTTP, "b.desktop");
    let finding = one(&tree, "LNCH-012", "cache-order", CONFIG);
    assert_eq!(finding["evidence"][2]["note"], "X11 opens b.desktop");
    tree.remove(i3_only);
    tree.remove(HOME_APP);
    assert!(check(&tree, "LNCH-012", None).is_empty());
}

#[test]
fn help_key_compares_schemes_only_when_mirrored_with_an_accelerator() {
    let tree = Tree::new("media-help");
    applications(&tree);
    tree.program("/usr/bin/dbus-send").file(
        CONFIG,
        &format!("[Default Applications]\n{GHELP}=a.desktop;\n{HELP}=b.desktop;\n"),
    );
    media_schema(&tree, &[("help", "['Help']")]);
    let status = "/var/lib/dpkg/status";
    let installed = tree.read(status).unwrap();
    tree.with_sway_inputd("0.5.9-1");
    assert!(check(&tree, "LNCH-012", None).is_empty());

    tree.file(status, &installed)
        .remove("/usr/lib/systemd/user/regolith-wayland.target.wants/regolith-init-inputd.service");
    tree.with_sway_inputd("0.6.0-1");
    let finding = one(&tree, "LNCH-012", "scheme", CONFIG);
    assert!(finding["message"].as_str().unwrap().contains("Help"));
    assert_eq!(finding["evidence"][2]["note"], "X11 opens a.desktop");
    assert_eq!(finding["evidence"][3]["note"], "sway opens b.desktop");

    tree.file(
        CONFIG,
        &format!(
            "[Default Applications]\n{GHELP}=a.desktop;\n[Added Associations]\n{HELP}=a.desktop;\n"
        ),
    )
    .file(CACHE, &format!("[MIME Cache]\n{HELP}=b.desktop;\n"));
    let finding = one(&tree, "LNCH-012", "cache-order", CACHE);
    assert_eq!(finding["evidence"][3]["note"], "sway opens b.desktop");
    tree.remove(CACHE);

    media_schema(&tree, &[("help", "[]")]);
    assert!(check(&tree, "LNCH-012", None).is_empty());
    media_schema(&tree, &[("help", "['Help']")]);
    tree.file(
        CONFIG,
        &format!("[Default Applications]\n{GHELP}=b.desktop;\n{HELP}=b.desktop;\n"),
    );
    assert!(check(&tree, "LNCH-012", None).is_empty());
}

#[test]
fn media_key_follows_mime_parents_on_x11() {
    let tree = media_tree(
        "media-parent",
        "media",
        "XF86AudioMedia",
        "xdg-mime query default audio/x-vorbis+ogg",
    );
    tree.file(
        SUBCLASSES,
        &format!("# Ignore malformed lines\n{MEDIA} audio/ogg\naudio/ogg application/ogg\n"),
    )
    .file(CACHE, "[MIME Cache]\napplication/ogg=b.desktop;\n");
    let finding = one(&tree, "LNCH-012", "parent", SUBCLASSES);
    assert_eq!(finding["evidence"][1]["line"], 2);
    assert_eq!(finding["evidence"][3]["note"], "sway opens nothing");
    tree.file(
        CONFIG,
        &format!("[Default Applications]\n{MEDIA}=absent.desktop;\n{MEDIA}=b.desktop;\n"),
    );
    let finding = one(&tree, "LNCH-012", "cache-order", CONFIG);
    assert_eq!(finding["evidence"][1]["line"], 3);
    assert_eq!(finding["evidence"][3]["note"], "sway opens nothing");
    defaults(&tree, CONFIG, MEDIA, "b.desktop");
    assert!(check(&tree, "LNCH-012", None).is_empty());
}

#[test]
fn media_key_distinguishes_added_and_removed_associations() {
    let tree = media_tree(
        "media-associations",
        "email",
        "XF86Mail",
        "xdg-settings get default-url-scheme-handler mailto",
    );
    tree.file(
        CONFIG,
        &format!("[Added Associations]\n{MAIL}=a.desktop;\n"),
    );
    let finding = one(&tree, "LNCH-012", "added-only", CONFIG);
    assert_eq!(finding["evidence"][3]["note"], "sway opens nothing");
    defaults(&tree, CONFIG, MAIL, "a.desktop");
    assert!(check(&tree, "LNCH-012", None).is_empty());

    tree.file(
        CONFIG,
        &format!("[Removed Associations]\n{MAIL}=a.desktop;\n"),
    )
    .file(
        CACHE,
        &format!("[MIME Cache]\n{MAIL}=a.desktop;b.desktop;\n"),
    );
    let finding = one(&tree, "LNCH-012", "removed", CONFIG);
    assert_eq!(finding["evidence"][2]["note"], "X11 opens b.desktop");
    assert_eq!(finding["evidence"][3]["note"], "sway opens a.desktop");
    tree.remove(CONFIG);
    assert!(check(&tree, "LNCH-012", None).is_empty());
}

#[test]
fn media_key_distinguishes_a_broken_first_entry_from_cache_order() {
    let tree = media_tree(
        "media-cache",
        "www",
        "XF86WWW",
        "xdg-settings get default-web-browser",
    );
    tree.file(
        CACHE,
        &format!("[MIME Cache]\n{HTTP}=a.desktop;b.desktop;\n"),
    );
    desktop(&tree, A, "missing", "");
    let finding = one(&tree, "LNCH-012", "missing-first", A);
    assert_eq!(finding["evidence"][2]["note"], "X11 opens b.desktop");

    tree.remove(A);
    let finding = one(&tree, "LNCH-012", "cache-order", CACHE);
    assert_eq!(
        finding["evidence"][3]["note"],
        "sway opens nothing. a.desktop has no desktop entry"
    );
    desktop(&tree, A, "a", "");
    assert!(check(&tree, "LNCH-012", None).is_empty());
}

#[test]
fn xdg_generic_mode_follows_browser_until_gnome_is_detected() {
    let tree = Tree::new("xdg-generic");
    applications(&tree);
    tree.file("/etc/environment", "PATH=/usr/bin\nBROWSER=unmapped\n");
    let findings = check(&tree, "LNCH-013", None);
    assert_eq!(
        findings.iter().map(cause).collect::<Vec<_>>(),
        ["generic-mode"]
    );
    assert_eq!(findings[0]["sessions"], json!(["i3", "sway"]));

    tree.file("/etc/environment", "PATH=/usr/bin\nBROWSER=a\n");
    let findings = check(&tree, "LNCH-013", None);
    assert_eq!(
        findings.iter().map(cause).collect::<Vec<_>>(),
        ["browser-env", "generic-mode"]
    );
    assert!(
        findings[1]["message"]
            .as_str()
            .unwrap()
            .contains("follows BROWSER")
    );
    assert_eq!(findings[0]["evidence"][1]["path"], "/etc/environment");

    tree.file(
        "/etc/environment",
        "PATH=/usr/bin\nBROWSER=a\nGNOME_DESKTOP_SESSION_ID=regolith\n",
    );
    assert!(check(&tree, "LNCH-013", None).is_empty());
    tree.file("/etc/environment", "PATH=/usr/bin\nBROWSER=a\n");
    for path in [
        "/usr/bin/gnome-session",
        "/usr/libexec/gnome-session-binary",
        "/usr/libexec/gnome-session-service",
    ] {
        tree.program(path)
            .file(path, "# GNOME_DESKTOP_SESSION_ID\n");
        assert!(check(&tree, "LNCH-013", None).is_empty(), "{path}");
        tree.remove(path);
    }
    tree.program("/usr/bin/dbus-send");
    assert!(check(&tree, "LNCH-013", None).is_empty());
}

#[test]
fn xdg_reports_override_assignments_only_for_the_generation_that_reads_them() {
    let tree = Tree::new("xdg-overrides");
    tree.program("/usr/bin/dbus-send").program(SETTINGS);
    let variables = [
        "XDG_UTILS_OVERRIDE_DE",
        "XDG_UTILS_OPEN_OVERRIDE_DE",
        "XDG_UTILS_SETTINGS_OVERRIDE_DE",
        "XDG_UTILS_MIME_OVERRIDE_DE",
    ];
    let assignments: String = variables
        .iter()
        .map(|name| format!("{name}=xfce\n"))
        .collect();
    tree.file("/etc/environment", &format!("PATH=/usr/bin\n{assignments}"));
    assert!(check(&tree, "LNCH-013", None).is_empty());

    tree.file(SETTINGS, "# XDG_UTILS_OVERRIDE_DE\n");
    let findings = check(&tree, "LNCH-013", None);
    assert_eq!(findings.len(), variables.len(), "{findings:?}");
    for (i, name) in variables.iter().enumerate() {
        let assignment = format!("{name}=xfce");
        let finding = findings
            .iter()
            .find(|f| f["evidence"][1]["note"] == assignment)
            .unwrap();
        assert_eq!(cause(finding), "override-de");
        assert_eq!(finding["severity"], "info");
        assert_eq!(finding["sessions"], json!(["i3", "sway"]));
        assert_eq!(finding["evidence"][1]["path"], "/etc/environment");
        assert_eq!(finding["evidence"][1]["line"], i + 2);
    }
    tree.file("/etc/environment", "PATH=/usr/bin\n");
    assert!(check(&tree, "LNCH-013", None).is_empty());
}

#[test]
fn xdg_reports_the_helper_that_wins_on_the_window_managers_path() {
    let tree = Tree::new("xdg-helper-path");
    tree.program("/usr/bin/dbus-send");
    let home = "/home/user/bin/xdg-open";
    let env = "/etc/environment";
    tree.program(home)
        .file(env, "PATH=/home/user/bin:/usr/bin\n");
    assert!(check(&tree, "LNCH-013", None).is_empty());
    tree.program("/usr/bin/xdg-open");
    let finding = one(&tree, "LNCH-013", "shadowed-helper", home);
    assert!(
        finding["message"]
            .as_str()
            .unwrap()
            .contains("shadows /usr/bin/xdg-open")
    );
    tree.file(env, "PATH=/usr/bin:/home/user/bin\n");
    assert!(check(&tree, "LNCH-013", None).is_empty());
}
