use doctor_core::gvariant::Value as Setting;
use doctor_core::testutil::{Rpm, gvdb, variant};
use serde_json::{Value, json};

use super::{Tree, fedora, install};

const IDS: [&str; 4] = ["MEDIA-001", "MEDIA-002", "MEDIA-003", "MEDIA-004"];
const I3: &str = "/etc/regolith/i3/config";
const SWAY: &str = "/etc/regolith/sway/config";
const FLASHBACK: &str = "/usr/lib/systemd/user/gnome-flashback.service";
const FLASHBACK_SESSION: &str = "/usr/share/gnome-session/sessions/regolith-x11.session";
const FLASHBACK_SCHEMA: &str = "/usr/share/glib-2.0/schemas/org.gnome.gnome-flashback.gschema.xml";
const POWERD: &str = "/usr/bin/regolith-powerd";
const POWERD_UNIT: &str = "/usr/lib/systemd/user/regolith-init-powerd.service";
const POWERD_LINK: &str =
    "/etc/systemd/user/regolith-wayland.target.wants/regolith-init-powerd.service";
const MONITOR: &str = "/usr/share/gvfs/remote-volume-monitors/udisks2.monitor";
const SCHEMA: &str = "/usr/share/glib-2.0/schemas/org.gnome.desktop.media-handling.gschema.xml";
const OVERRIDE: &str = "/usr/share/glib-2.0/schemas/90-local.gschema.override";
const USER_DB: &str = "/home/user/.config/dconf/user";
const PROMPTER: &str = "/usr/share/dbus-1/services/crypto.service";
const MOUNTS: &str = "removable media won't be mounted";
const PROMPTS: &str = "You have just inserted a medium with";
const SCHEMA_XML: &str = r#"<schemalist>
  <schema id="org.gnome.desktop.media-handling" path="/org/gnome/desktop/media-handling/">
    <key name="automount" type="b"><default>true</default></key>
    <key name="automount-open" type="b"><default>true</default></key>
    <key name="autorun-never" type="b"><default>false</default></key>
    <key name="autorun-x-content-start-app" type="as"><default>[]</default></key>
    <key name="autorun-x-content-ignore" type="as"><default>[]</default></key>
    <key name="autorun-x-content-open-folder" type="as"><default>[]</default></key>
  </schema>
</schemalist>"#;

fn flashback_schema(tree: &Tree, default: bool) {
    tree.file(
        FLASHBACK_SCHEMA,
        &format!(
            "<schemalist><schema id=\"org.gnome.gnome-flashback\" path=\"/org/gnome/gnome-flashback/\">\
             <key name=\"automount-manager\" type=\"b\"><default>{default}</default></key>\
             </schema></schemalist>"
        ),
    );
}

fn powerd(tree: &Tree) {
    tree.program(POWERD)
        .file(POWERD, MOUNTS)
        .file(
            POWERD_UNIT,
            "[Service]\nExecStart=/usr/bin/regolith-powerd\n",
        )
        .link(POWERD_LINK, POWERD_UNIT);
}

fn stock(tree: &Tree) {
    install(
        tree,
        &[
            ("gsettings-desktop-schemas", &[SCHEMA]),
            ("udisks2", &[]),
            ("gnome-flashback", &[FLASHBACK]),
            ("regolith-powerd", &[POWERD, POWERD_UNIT]),
        ],
    );
    tree.file("/usr/share/glib-2.0/schemas/gschemas.compiled", "")
        .file(SCHEMA, SCHEMA_XML)
        .file(
            MONITOR,
            "[RemoteVolumeMonitor]\nName=UDisks2VolumeMonitor\n",
        )
        .file(
            FLASHBACK_SESSION,
            "[GNOME Session]\nRequiredComponents=gnome-flashback;\n",
        )
        .program("/usr/bin/gnome-flashback")
        .file(FLASHBACK, "[Service]\nExecStart=/usr/bin/gnome-flashback\n")
        .link(
            "/etc/systemd/user/gnome-session@regolith-x11.target.wants/gnome-flashback.service",
            FLASHBACK,
        );
    powerd(tree);
    flashback_schema(tree, true);
}

fn settings(tree: &Tree, keys: &str) {
    tree.file(
        OVERRIDE,
        &format!("[org.gnome.desktop.media-handling]\n{keys}"),
    );
}

fn kinds(tree: &Tree, id: &str, session: Option<&str>) -> Vec<Value> {
    let mut args = vec!["check", "--id", id];
    if let Some(session) = session {
        args.extend(["--session", session]);
    }
    let (_, report) = tree.json(&args);
    assert_eq!(report["checks"], json!([id]), "{report}");
    assert!(report.get("failures").is_none(), "{report}");
    report["findings"].as_array().unwrap().clone()
}

fn kind(row: &Value) -> &str {
    row["evidence"][0]["note"].as_str().unwrap()
}

fn only(rows: &[Value], expected: &str, session: &str, path: &str) {
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(kind(&rows[0]), expected, "{rows:?}");
    assert_eq!(rows[0]["sessions"], json!([session]), "{rows:?}");
    assert_eq!(rows[0]["evidence"][1]["path"], path, "{rows:?}");
}

#[test]
fn pages_match_and_builtin_sessions_can_select_every_check() {
    for version in ["3.0.0", "3.1.0"] {
        let tree = Tree::builtin(&format!("media-{version}"), version);
        let (_, report) = tree.json(&["check", "--area", "media"]);
        assert_eq!(report["checks"], json!(IDS));
        assert_eq!(report["findings"], json!([]), "{report}");
        for (id, page) in IDS.into_iter().zip([
            include_bytes!("../../../../docs/checks/MEDIA-001.md").as_slice(),
            include_bytes!("../../../../docs/checks/MEDIA-002.md").as_slice(),
            include_bytes!("../../../../docs/checks/MEDIA-003.md").as_slice(),
            include_bytes!("../../../../docs/checks/MEDIA-004.md").as_slice(),
        ]) {
            let out = tree.doctor(&["explain", id]);
            assert!(out.status.success(), "{out:?}");
            assert_eq!(out.stdout, page);
            for session in ["i3", "sway"] {
                assert!(kinds(&tree, id, Some(session)).is_empty());
            }
        }
    }
}

#[test]
fn mount_reports_the_first_obstruction_in_each_session() {
    let tree = Tree::new("media-mount");
    let check = |session| kinds(&tree, "MEDIA-001", Some(session));
    stock(&tree);
    assert!(kinds(&tree, "MEDIA-001", None).is_empty());
    let status = "/var/lib/dpkg/status";
    let packages = tree.read(status).unwrap();
    let missing = packages.replace("Package: udisks2\n", "Package: unrelated\n");
    tree.file(status, &missing)
        .file(FLASHBACK_SESSION, "")
        .remove(POWERD_LINK)
        .file(POWERD, "")
        .remove(SCHEMA)
        .remove(MONITOR);
    only(&check("i3"), "automount-manager", "i3", FLASHBACK_SESSION);
    only(&check("sway"), "powerd-not-started", "sway", POWERD_LINK);
    tree.file(
        FLASHBACK_SESSION,
        "[GNOME Session]\nRequiredComponents=gnome-flashback;\n",
    )
    .link(POWERD_LINK, POWERD_UNIT)
    .remove(FLASHBACK_SCHEMA);
    only(&check("i3"), "automount-manager", "i3", FLASHBACK_SCHEMA);
    only(&check("sway"), "no-automount", "sway", POWERD);
    flashback_schema(&tree, false);
    only(&check("i3"), "automount-manager", "i3", FLASHBACK_SCHEMA);
    tree.file(POWERD, MOUNTS);
    only(&check("sway"), "no-schema", "sway", SCHEMA);
    flashback_schema(&tree, true);
    only(&check("i3"), "udisks2", "i3", status);
    tree.file(SCHEMA, SCHEMA_XML);
    only(&check("sway"), "no-monitor", "sway", MONITOR);
    tree.file(MONITOR, "");
    only(&check("sway"), "udisks2", "sway", status);
    tree.file(status, &packages);
    for mask in [
        "/etc/systemd/system/udisks2.service",
        "/run/systemd/system/udisks2.service",
    ] {
        tree.link(mask, "/dev/null");
        for session in ["i3", "sway"] {
            only(&check(session), "udisks2", session, mask);
        }
        settings(&tree, "automount=false\n");
        assert!(kinds(&tree, "MEDIA-001", None).is_empty());
        tree.remove(OVERRIDE).remove(mask);
    }
}

#[test]
fn fedora_recommends_missing_phone_and_camera_backends() {
    let tree = Tree::new("media-fedora");
    stock(&tree);
    let mut desktop = Rpm::regolith("regolith-desktop");
    desktop.recommends = vec!["gvfs-mtp".into(), "gvfs-gphoto2".into()];
    fedora(&tree, vec![desktop, Rpm::regolith("regolith-powerd")]);
    let rows = kinds(&tree, "MEDIA-001", None);
    assert_eq!(
        rows.iter().map(kind).collect::<Vec<_>>(),
        ["udisks2", "udisks2", "phone-camera"],
    );
    assert_eq!(rows[2]["sessions"], json!(["i3", "sway"]));
    assert_eq!(rows[2]["severity"], "info");
    assert_eq!(
        rows[2]["evidence"][1]["path"],
        "/usr/lib/sysimage/rpm/rpmdb.sqlite"
    );
    assert!(
        rows[2]["evidence"][1]["note"]
            .as_str()
            .unwrap()
            .contains("gvfs-mtp, gvfs-gphoto2")
    );
    let rows = kinds(&tree, "MEDIA-004", Some("sway"));
    assert_eq!(kind(&rows[0]), "no-prompter");
    assert!(
        rows[0]["message"]
            .as_str()
            .unwrap()
            .ends_with("Check gcr3.")
    );
}

#[test]
fn sway_autorun_distinguishes_defaults_explicit_choices_and_prompt_support() {
    let tree = Tree::new("media-parity");
    stock(&tree);
    let check = || kinds(&tree, "MEDIA-002", None);
    assert!(check().is_empty());
    tree.file(
        SCHEMA,
        &SCHEMA_XML.replace(
            "name=\"autorun-never\" type=\"b\"><default>false",
            "name=\"autorun-never\" type=\"b\"><default>true",
        ),
    );
    assert!(check().is_empty());
    settings(&tree, "automount-open=true\n");
    let rows = check();
    assert_eq!(kind(&rows[0]), "never-ignored");
    assert_eq!(rows[0]["evidence"][1]["path"], OVERRIDE);
    assert_eq!(rows[0]["evidence"][1]["line"], 2);
    tree.remove(OVERRIDE).bytes(
        USER_DB,
        &gvdb(
            &[(
                "/org/gnome/desktop/media-handling/autorun-never",
                variant(&Setting::Bool(true)),
            )],
            &[],
        ),
    );
    let rows = check();
    assert_eq!(kind(&rows[0]), "never-ignored");
    assert_eq!(rows[0]["sessions"], json!(["i3", "sway"]));
    assert_eq!(rows[0]["evidence"][1]["path"], USER_DB);
    assert!(rows[0]["evidence"][1].get("line").is_none());

    tree.remove(USER_DB).file(SCHEMA, SCHEMA_XML);
    settings(
        &tree,
        "autorun-x-content-start-app=['x-content/audio-cdda', 'x-content/image-dcf']\n\
         autorun-x-content-ignore=['x-content/image-dcf', 'x-content/video-dvd']\n\
         autorun-x-content-open-folder=['x-content/image-dcf']\n",
    );
    let rows = check();
    assert_eq!(
        rows.iter().map(kind).collect::<Vec<_>>(),
        ["never-asks", "types-ignored"]
    );
    assert_eq!(
        rows[1]["evidence"][1]["note"],
        "autorun-x-content-start-app: x-content/audio-cdda",
    );
    assert_eq!(
        rows[1]["evidence"][2]["note"],
        "autorun-x-content-ignore: x-content/video-dvd",
    );
    tree.file(POWERD, &format!("{MOUNTS}\n{PROMPTS}"));
    let rows = check();
    assert_eq!(rows.len(), 1);
    assert_eq!(kind(&rows[0]), "never-asks");
    assert_eq!(rows[0]["evidence"][1]["path"], "/usr/bin/swaynag");
    tree.program("/usr/bin/swaynag");
    assert!(check().is_empty());
}

fn desktop(tree: &Tree, path: &str, exec: &str) {
    tree.file(
        path,
        &format!("[Desktop Entry]\nType=Application\nName=Media\nExec={exec}\n"),
    );
}

fn user_unit(tree: &Tree, name: &str, exec: &str) -> String {
    let dir = "/home/user/.config/systemd/user";
    let path = format!("{dir}/{name}.service");
    tree.file(&path, &format!("[Service]\nExecStart={exec}\n"))
        .link(&format!("{dir}/default.target.wants/{name}.service"), &path);
    path
}

#[test]
fn extra_automounters_follow_each_launch_path_and_are_deduplicated() {
    let tree = Tree::new("media-launches");
    stock(&tree);
    let auto = "/home/user/.config/autostart/mounter.desktop";
    let dex = "/etc/xdg/autostart/dex-mounter.desktop";
    let legacy = "/usr/share/regolith/common/config.d/90_user-programs";
    desktop(&tree, auto, "/usr/bin/udiskie -t");
    tree.file(
        dex,
        "[Desktop Entry]\nType=Application\nOnlyShowIn=XFCE;\nExec=pcmanfm -d\n",
    )
    .file(
        "/etc/xdg/autostart/org.example.Media.desktop",
        "[Desktop Entry]\nType=Application\nDBusActivatable=true\n",
    )
    .file(
        legacy,
        "set_from_resource $wm.program.2 wm.program.2 devmon\nexec --no-startup-id $wm.program.2\n",
    );
    let unit = user_unit(&tree, "mount", "-/usr/bin/devmon");
    for (session, config) in [("i3", I3), ("sway", SWAY)] {
        let check = || kinds(&tree, "MEDIA-003", Some(session));
        tree.file(
            config,
            "exec --no-startup-id env DISPLAY=:0 udiskie --automount\n\
             exec devmon --mount-all\n\
             bindsym Mod4+m exec pcmanfm --desktop\n\
             bindsym Mod4+n nop\n\
             exec :\n",
        );
        let rows = check();
        assert_eq!(
            rows.iter().map(kind).collect::<Vec<_>>(),
            ["devmon", "pcmanfm", "udiskie"]
        );
        assert_eq!(rows[2]["evidence"][1]["path"], auto);
        assert_eq!(rows[1]["evidence"][1]["path"], config);
        assert_eq!(rows[1]["evidence"][1]["line"], 3);
        assert_eq!(rows[0]["evidence"][1]["path"], unit);
        assert_eq!(rows[0]["evidence"][1]["note"], "Command: -/usr/bin/devmon");
        tree.file(
            config,
            "exec pcmanfm --daemon-mode\ninclude /usr/share/regolith/common/config.d/90_user-programs\n",
        );
        let rows = check();
        assert_eq!(
            rows.iter().map(kind).collect::<Vec<_>>(),
            ["devmon", "pcmanfm", "udiskie"]
        );
        assert_eq!(rows[1]["evidence"][1]["line"], 1);
        assert_eq!(rows[1]["evidence"][1]["path"], config);
        assert_eq!(rows[0]["evidence"][1]["path"], unit);
        tree.file(config, "exec dex --autostart --environment=XFCE\n");
        let rows = check();
        assert_eq!(
            rows.iter().map(kind).collect::<Vec<_>>(),
            ["devmon", "pcmanfm", "udiskie"]
        );
        assert_eq!(rows[1]["evidence"][1]["path"], dex);
        assert_eq!(rows[1]["evidence"][1]["line"], 4);
    }
    tree.remove(MONITOR);
    assert!(kinds(&tree, "MEDIA-003", Some("sway")).is_empty());
    assert_eq!(kinds(&tree, "MEDIA-003", Some("i3")).len(), 3);
    settings(&tree, "automount=false\n");
    assert!(kinds(&tree, "MEDIA-003", None).is_empty());
}

#[test]
fn auto_002_keeps_its_finding_and_plan_for_an_unrelated_program() {
    let tree = Tree::new("media-auto-002");
    stock(&tree);
    user_unit(&tree, "clipboard-sync", "/usr/bin/clipboard-sync");
    let entry = "/home/user/.config/autostart/clipboard-sync.desktop";
    desktop(&tree, entry, "clipboard-sync");
    let (_, original) = tree.json(&["check", "--id", "AUTO-002"]);
    assert_eq!(
        original["findings"].as_array().unwrap().len(),
        2,
        "{original}"
    );
    assert!(
        original["findings"][0]["message"]
            .as_str()
            .unwrap()
            .contains("clipboard-sync")
    );
    let (_, plan) = tree.json(&["fix", "--id", "AUTO-002"]);
    let manual = plan["manual"].as_array().unwrap();
    assert_eq!(manual.len(), 2, "{plan}");
    for item in manual {
        assert_eq!(item["path"], entry);
        assert_eq!(item["line"], 4);
        assert_eq!(
            item["message"],
            "clipboard-sync starts through multiple mechanisms: session autostart, systemd user units",
        );
    }
    assert_eq!(plan["actions"], json!([]));
    for (name, command) in [("udiskie", "udiskie -t"), ("pcmanfm", "pcmanfm --desktop")] {
        desktop(
            &tree,
            &format!("/home/user/.config/autostart/{name}.desktop"),
            command,
        );
        user_unit(&tree, name, &format!("/usr/bin/{name}"));
    }
    assert_eq!(tree.json(&["check", "--id", "AUTO-002"]).1, original);
    assert_eq!(tree.json(&["fix", "--id", "AUTO-002"]).1, plan);
    for session in ["i3", "sway"] {
        let rows = kinds(&tree, "MEDIA-003", Some(session));
        assert_eq!(
            rows.iter().map(kind).collect::<Vec<_>>(),
            ["pcmanfm", "udiskie"]
        );
    }
}

#[test]
fn handlers_report_preference_fallbacks_and_compare_only_unfiltered_sessions() {
    let tree = Tree::new("media-handlers");
    let check = |session| kinds(&tree, "MEDIA-004", session);
    stock(&tree);
    let generic = "/home/user/.config/mimeapps.list";
    let sway = "/home/user/.config/regolith-wayland-mimeapps.list";
    let files = "/usr/share/applications/files.desktop";
    let alt = "/home/user/.local/share/applications/alternate.desktop";
    let broken = "/usr/share/applications/broken.desktop";
    let rows = check(None);
    assert_eq!(
        rows.iter().map(kind).collect::<Vec<_>>(),
        ["no-prompter", "no-handler", "no-handler"]
    );
    assert!(rows[0]["message"].as_str().unwrap().ends_with("Check gcr."));
    tree.file(
        generic,
        "[Default Applications]\ninode/directory=broken.desktop;\n",
    )
    .file(
        PROMPTER,
        "[D-BUS Service]\nName=org.gnome.keyring.SystemPrompter\n",
    )
    .program("/usr/bin/files")
    .program("/usr/bin/with space");
    desktop(&tree, broken, "/usr/bin/files \"unfinished");
    only(&check(Some("i3")), "no-handler", "i3", generic);
    desktop(&tree, files, "\"/usr/bin/with space\" %f");
    tree.file(
        generic,
        "[Default Applications]\ninode/directory=broken.desktop;files.desktop;\n",
    );
    for session in ["i3", "sway"] {
        let rows = check(Some(session));
        only(&rows, "bad-handler", session, generic);
        assert_eq!(rows[0]["evidence"][2]["path"], files);
    }
    desktop(&tree, alt, "/usr/bin/files %U");
    tree.file(
        generic,
        "[Default Applications]\ninode/directory=files.desktop;\n",
    )
    .file(
        sway,
        "[Default Applications]\ninode/directory=alternate.desktop;\n",
    );
    let rows = check(None);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(kind(&rows[0]), "differs");
    assert_eq!(rows[0]["sessions"], json!(["i3", "sway"]));
    assert_eq!(rows[0]["evidence"][1]["path"], generic);
    assert_eq!(rows[0]["evidence"][2]["path"], sway);
    for session in ["i3", "sway"] {
        assert!(check(Some(session)).is_empty());
    }
    tree.remove(sway);
    assert!(check(None).is_empty());
    tree.file(
        sway,
        "[Default Applications]\ninode/directory=alternate.desktop;\n",
    )
    .remove(alt)
    .file(
        generic,
        "[Default Applications]\ninode/directory=broken.desktop;\n",
    )
    .file(
        "/home/user/.config/regolith-mimeapps.list",
        "[Default Applications]\ninode/directory=files.desktop;\n",
    );
    let rows = check(None);
    only(&rows, "no-handler", "sway", sway);
    desktop(&tree, alt, "/usr/bin/files %U");
    tree.file(
        sway,
        "[Default Applications]\ninode/directory=alternate.desktop;\n",
    );
    let status = "/var/lib/dpkg/status";
    tree.remove(PROMPTER);
    assert_eq!(kind(&check(Some("sway"))[0]), "no-prompter");
    tree.file(
        status,
        &tree
            .read(status)
            .unwrap()
            .replace("Package: regolith-powerd\n", "Package: unrelated\n"),
    );
    assert!(check(Some("sway")).is_empty());
    tree.file(
        status,
        &tree
            .read(status)
            .unwrap()
            .replace("Package: regolith-session-flashback\n", "Package: no-i3\n"),
    );
    assert!(check(None).is_empty());
}

#[test]
fn a_single_session_keeps_the_other_sessions_mounter_and_handlers_out() {
    let tree = Tree::new("media-single-session");
    stock(&tree);
    let status = "/var/lib/dpkg/status";
    let packages = tree.read(status).unwrap();
    tree.file(
        status,
        &packages.replace("Package: regolith-session-sway\n", "Package: no-sway\n"),
    )
    .remove(SCHEMA);
    assert!(kinds(&tree, "MEDIA-001", None).is_empty());
    assert!(kinds(&tree, "MEDIA-001", Some("sway")).is_empty());
    assert!(kinds(&tree, "MEDIA-002", None).is_empty());
    let rows = kinds(&tree, "MEDIA-004", None);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(kind(&rows[0]), "no-handler");
    assert_eq!(rows[0]["sessions"], json!(["i3"]));

    tree.file(SCHEMA, SCHEMA_XML).file(
        status,
        &packages.replace("Package: regolith-session-flashback\n", "Package: no-i3\n"),
    );
    settings(&tree, "autorun-never=true\n");
    assert!(kinds(&tree, "MEDIA-002", Some("i3")).is_empty());
    only(
        &kinds(&tree, "MEDIA-002", Some("sway")),
        "never-ignored",
        "sway",
        OVERRIDE,
    );
}

#[test]
fn an_unreadable_autostart_entry_fails_the_launch_check() {
    let tree = Tree::new("media-autostart-loop");
    stock(&tree);
    let entry = "/home/user/.config/autostart/loop.desktop";
    tree.link(entry, entry);
    let (_, report) = tree.json(&["check", "--id", "MEDIA-003"]);
    assert_eq!(report["checks"], json!(["MEDIA-003"]), "{report}");
    assert_eq!(report["findings"], json!([]), "{report}");
    let failures = report["failures"].as_array().unwrap();
    assert_eq!(failures.len(), 1, "{report}");
    assert_eq!(failures[0]["id"], "MEDIA-003", "{report}");
    assert!(
        failures[0]["message"].as_str().unwrap().contains(entry),
        "{report}"
    );
}

#[test]
fn handlers_judge_explicit_content_types_and_search_session_data_directories() {
    let tree = Tree::new("media-content");
    stock(&tree);
    tree.file(
        "/etc/environment",
        "PATH=/usr/bin:/bin\nXDG_DATA_HOME=/home/user/data\nXDG_DATA_DIRS=/home/user/data/:/usr/share\n",
    )
    .file(
        "/home/user/data/dbus-1/services/readme",
        "[D-BUS Service]\nName=org.gnome.keyring.SystemPrompter\n",
    )
    .file(
        "/home/user/data/dbus-1/services/other.service",
        "[D-BUS Service]\nName=org.example.Other\n",
    )
    .file(
        "/home/user/data/applications/defaults.list",
        "[Default Applications]\ninode/directory=folders.desktop;\n",
    )
    .file(
        "/home/user/data/applications/folders.desktop",
        "[Desktop Entry]\nType=Application\n",
    );
    let check = || kinds(&tree, "MEDIA-004", Some("sway"));
    assert_eq!(kind(&check()[0]), "no-prompter");
    tree.file(
        "/home/user/data/dbus-1/services/prompter.service",
        "[D-BUS Service]\nName=org.gnome.keyring.SystemPrompter\n",
    );
    settings(
        &tree,
        "autorun-x-content-start-app=['text/plain','x-content/audio-cdda','x-content/video-dvd','x-content/audio-cdda','x-content/image-dcf']\n\
         autorun-x-content-ignore=['x-content/video-dvd']\n\
         autorun-x-content-open-folder=['x-content/image-dcf']\n",
    );
    let rows = check();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(kind(&rows[0]), "no-handler");
    assert_eq!(
        rows[0]["message"],
        "There is no default application for x-content/audio-cdda"
    );
    settings(
        &tree,
        "autorun-never=true\nautorun-x-content-start-app=['x-content/audio-cdda']\n",
    );
    assert!(check().is_empty());
    tree.file(
        SCHEMA,
        &SCHEMA_XML.replace("autorun-x-content-start-app", "unused-start-app"),
    );
    settings(&tree, "autorun-never=false\n");
    assert!(check().is_empty());
}
