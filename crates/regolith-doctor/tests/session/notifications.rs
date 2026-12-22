use super::{Tree, install};
use doctor_core::gvariant::Value;
use doctor_core::testutil::{Rpm, RpmFile, gvdb, rpm_database, variant};
use serde_json::{Value as Json, json};

const OWNER: &str = "NOTIF-001";
const COMPATIBILITY: &str = "NOTIF-003";
const QUEUE_CHECK: &str = "NOTIF-004";
const CONSUMERS: &str = "NOTIF-005";
const PARTIAL: &str = "/usr/share/regolith/common/config.d/82_rofication-ilia";
const SITE_RESOURCES: &str = "/etc/site/regolith3/Xresources";
const USER_RESOURCES: &str = "/home/user/settings/regolith3/Xresources";
const QUEUE: &str = "/home/user/.cache/rofication/notifications.json";
const LOADER: &str = "/usr/lib/python3/site-packages/rofication/_queue.py";
const DUNST: &str = "/usr/bin/dunst";

fn findings(tree: &Tree, id: &str) -> Vec<Json> {
    let (_, report) = tree.json(&["check", "--id", id]);
    assert!(report.get("failures").is_none(), "{report}");
    report["findings"].as_array().unwrap().clone()
}

fn plan(tree: &Tree, id: &str) -> Json {
    tree.json(&["fix", "--dry-run", "--id", id]).1
}

fn layers(tree: &Tree) -> &Tree {
    tree.file(
        "/etc/environment",
        "PATH=/usr/local/bin:/usr/bin:/bin\nXDG_CONFIG_DIRS=/etc/site:/etc/xdg\nXDG_CONFIG_HOME=/home/user/settings\n",
    )
}

#[test]
fn flashback_notification_module_follows_the_effective_gsettings_key() {
    const KEY: &str = "/org/gnome/gnome-flashback/notifications";
    const SCHEMA: &str = "/usr/share/glib-2.0/schemas/flashback.gschema.xml";
    const OVERRIDE: &str =
        "/usr/share/glib-2.0/schemas/10_regolith-default-settings.gschema.override";
    const USER: &str = "/home/user/.config/dconf/user";
    const SYSTEM: &str = "/etc/dconf/db/local";
    let tree = Tree::new("notification-flashback");
    tree.file(
        "/usr/share/gnome-session/sessions/regolith-x11.session",
        "[GNOME Session]\nRequiredComponents=gnome-flashback;regolith-x11;\n",
    )
    .file("/usr/share/glib-2.0/schemas/gschemas.compiled", "");
    assert!(findings(&tree, OWNER).is_empty());
    tree.file(
        SCHEMA,
        "<schemalist><schema id='org.gnome.gnome-flashback' path='/org/gnome/gnome-flashback/'>
          <key name='notifications' type='b'><default>true</default></key>
        </schema></schemalist>",
    );
    let expect_owner = |path: &str| {
        let found = findings(&tree, OWNER);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0]["severity"], "warning");
        assert_eq!(found[0]["sessions"], json!(["i3"]));
        assert_eq!(found[0]["evidence"][0]["path"], path);
        assert!(
            found[0]["message"]
                .as_str()
                .unwrap()
                .contains("GNOME Flashback takes")
        );
    };
    expect_owner(SCHEMA);
    let defaults = findings(&tree, OWNER);
    assert_eq!(defaults[0]["fixes"][0]["class"], "report-only");
    let default_plan = plan(&tree, OWNER);
    assert!(
        defaults[0]["fixes"][0]["summary"]
            .as_str()
            .unwrap()
            .contains("Install regolith-default-settings")
    );
    assert!(default_plan["manual"][0]["command"].is_null());

    tree.file(
        OVERRIDE,
        "[org.gnome.gnome-flashback]\nnotifications=false\n",
    );
    assert!(findings(&tree, OWNER).is_empty());
    let on = [(KEY, variant(&Value::Bool(true)))];
    tree.bytes(USER, &gvdb(&on, &[]));
    expect_owner(USER);
    let user_plan = plan(&tree, OWNER);
    let reset = &user_plan["manual"][0];
    assert_eq!(
        reset["command"],
        "gsettings reset org.gnome.gnome-flashback notifications"
    );
    assert_eq!(
        reset["undo_command"],
        "gsettings set org.gnome.gnome-flashback notifications true"
    );
    assert_eq!(user_plan["changes"], json!([]));

    tree.file("/etc/dconf/profile/user", "user-db:user\nsystem-db:local\n")
        .bytes(USER, &gvdb(&[(KEY, variant(&Value::Bool(false)))], &[]))
        .bytes(SYSTEM, &gvdb(&on, &[]));
    assert!(findings(&tree, OWNER).is_empty());
    tree.remove(USER);
    expect_owner(SYSTEM);
    assert!(plan(&tree, OWNER)["manual"][0]["command"].is_null());
    tree.bytes(USER, &gvdb(&[(KEY, variant(&Value::Bool(false)))], &[]))
        .bytes(SYSTEM, &gvdb(&on, &[KEY]));
    expect_owner(SYSTEM);
    assert!(plan(&tree, OWNER)["manual"][0]["command"].is_null());
    tree.file(
        PARTIAL,
        "exec rofication-daemon\nbindsym Mod4+n exec ilia -p notifications\n",
    );
    let consumers = findings(&tree, CONSUMERS);
    assert_eq!(consumers.len(), 1, "{consumers:?}");
    assert_eq!(consumers[0]["sessions"], json!(["i3"]));
    assert_eq!(consumers[0]["evidence"][0]["path"], SYSTEM);
    assert_eq!(consumers[0]["evidence"][1]["path"], PARTIAL);

    tree.file(
        SCHEMA,
        "<schemalist><schema id='org.gnome.gnome-flashback'>
          <key name='notifications' type='b'><default>false</default></key>
        </schema></schemalist>",
    )
    .bytes(
        USER,
        &gvdb(&[("/notifications", variant(&Value::Bool(true)))], &[]),
    );
    expect_owner(USER);
    assert!(plan(&tree, OWNER)["manual"][0]["command"].is_null());
}

#[test]
fn notification_program_comes_from_the_session_resources() {
    let tree = Tree::new("notification-layers");
    layers(&tree)
        .program(DUNST)
        .file(SITE_RESOURCES, "wm.program.notifications: dunst\n")
        .file(
            PARTIAL,
            "set_from_resource $notify wm.program.notifications rofication-daemon\nexec_always $notify\n",
        )
        .file("/etc/site/regolith3/status.toml", "[[block]]\nblock = 'rofication'\n");
    assert!(findings(&tree, OWNER).is_empty());
    // Make the owner visible through a consumer, including its resource origin.
    tree.file(
        SITE_RESOURCES,
        "wm.program.notifications: dunst\nwm.bar.status_config: /etc/site/regolith3/status.toml\n",
    );
    let found = findings(&tree, CONSUMERS);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["sessions"], json!(["sway"]));
    assert_eq!(found[0]["evidence"][0]["path"], SITE_RESOURCES);
    assert_eq!(
        found[0]["evidence"][0]["layer"],
        "administrator /etc/site/regolith3"
    );

    tree.file(USER_RESOURCES, "wm.program.notifications: dunst\n");
    let found = findings(&tree, CONSUMERS);
    assert_eq!(found[0]["evidence"][0]["path"], USER_RESOURCES);
    assert_eq!(found[0]["evidence"][0]["layer"], "user");
    tree.file(USER_RESOURCES, "wm.program.notifications: :\n");
    let found = findings(&tree, OWNER);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["severity"], "error");
    assert_eq!(found[0]["sessions"], json!(["i3", "sway"]));
    assert_eq!(found[0]["evidence"][0]["path"], USER_RESOURCES);
    assert_eq!(found[0]["evidence"][1]["path"], PARTIAL);
    assert_eq!(plan(&tree, OWNER)["changes"], json!([]));
    tree.remove(USER_RESOURCES)
        .file(SITE_RESOURCES, "wm.program.notifications: false\n");
    assert_eq!(
        findings(&tree, OWNER)[0]["evidence"][0]["path"],
        SITE_RESOURCES
    );
    tree.file(SITE_RESOURCES, "i3-wm.program.notifications: false\n");
    tree.file(
        PARTIAL,
        "set_from_resource $notify i3-wm.program.notifications rofication-daemon\nexec $notify\n",
    );
    assert!(findings(&tree, OWNER).is_empty());
}

#[test]
fn replacing_or_switching_off_the_rofication_partial_changes_ownership() {
    const USER: &str = "/home/user/.config/regolith3/common-wm/config.d/82_rofication-ilia";
    let tree = Tree::new("notification-partial");
    tree.file(
        "/etc/regolith/i3/config",
        "include $(/usr/bin/regolith-wm-partials i3)\n",
    )
    .file(
        "/etc/regolith/sway/config",
        "include $(/usr/bin/regolith-wm-partials sway)\n",
    )
    .program(DUNST)
    .file(USER, "exec dunst\n");
    assert!(findings(&tree, OWNER).is_empty());
    tree.file(USER, "# daemon disabled\n");
    let found = findings(&tree, OWNER);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["evidence"][0]["path"], USER);
    tree.file(USER, "exec false\n");
    let found = findings(&tree, OWNER);
    assert_eq!(found[0]["evidence"][1]["line"], 1);
    tree.remove(USER).link(USER, "/dev/null");
    let found = findings(&tree, OWNER);
    assert_eq!(found[0]["severity"], "error");
    assert_eq!(found[0]["evidence"][0]["path"], USER);
    tree.remove(USER)
        .file(
            "/usr/share/regolith/common/config.d/80_other",
            "exec /usr/bin/other\n",
        )
        .link(
            "/home/user/.config/regolith3/common-wm/config.d/80_other",
            "/dev/null",
        );
    assert!(findings(&tree, OWNER).is_empty());
    tree.remove("/usr/bin/rofication-daemon");
    let found = findings(&tree, OWNER);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["evidence"], json!([{"path": PARTIAL}]));
}

#[test]
fn exec_and_autostart_daemons_compete_with_rofication() {
    const CONFIG: &str = "/home/user/.config/regolith3/i3/config";
    const SYSTEM: &str = "/etc/xdg/autostart/dunst.desktop";
    const USER: &str = "/home/user/.config/autostart/dunst.desktop";
    let tree = Tree::new("notification-startup");
    tree.file(
        "/etc/xdg/autostart/empty.desktop",
        "[Desktop Entry]\nType=Application\nName=Empty\n",
    )
    .file(
        SYSTEM,
        "[Desktop Entry]\nType=Application\nName=Dunst\nExec=/usr/bin/dunst\n",
    );
    assert!(findings(&tree, OWNER).is_empty());
    tree.program(DUNST);
    let found = findings(&tree, OWNER);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["evidence"][0]["path"], SYSTEM);
    let proposal = plan(&tree, OWNER);
    assert_eq!(proposal["changes"][0]["path"], USER);
    assert_eq!(
        tree.doctor(&["fix", "--yes", "--id", OWNER]).status.code(),
        Some(0)
    );
    assert!(tree.read(USER).unwrap().contains("Hidden=true"));
    assert!(findings(&tree, OWNER).is_empty());
    assert_eq!(tree.doctor(&["undo"]).status.code(), Some(0));
    assert!(!tree.exists(USER));

    tree.remove(SYSTEM);
    for daemon in [
        "dunst",
        "mako",
        "notify-osd",
        "xfce4-notifyd",
        "swaync",
        "fnott",
    ] {
        tree.program(&format!("/usr/bin/{daemon}")).file(
            CONFIG,
            &format!("include /etc/regolith/i3/config\nexec_always {daemon}\n"),
        );
        let found = findings(&tree, OWNER);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0]["sessions"], json!(["i3"]));
        assert_eq!(found[0]["evidence"][0]["line"], 2);
        assert!(found[0]["message"].as_str().unwrap().starts_with(daemon));
        assert!(findings(&tree, CONSUMERS).is_empty());
    }
}

#[test]
fn partials_attribute_only_the_program_substitution_to_the_resource() {
    let tree = Tree::new("notification-exec-origins");
    layers(&tree)
        .program(DUNST)
        .file(SITE_RESOURCES, "wm.notification.flag: --quiet\n")
        .file(
            PARTIAL,
            "set $daemon dunst\nset_from_resource $flag wm.notification.flag --debug\nexec $daemon $flag\nexec rofication-daemon\nexec --no-startup-id\nbindsym Mod4+n exec --no-startup-id\n",
        );
    assert!(findings(&tree, OWNER).is_empty());
    tree.file(
        PARTIAL,
        "set $daemon dunst\nset_from_resource $flag wm.notification.flag --debug\nexec $daemon $flag\nbindsym Mod4+n exec --no-startup-id\n",
    );
    assert!(findings(&tree, OWNER).is_empty());
    tree.file(
        SITE_RESOURCES,
        "wm.notification.flag: --quiet\nwm.bar.status_config: /etc/site/status.toml\n",
    )
    .file("/etc/site/status.toml", "[[block]]\nblock = 'rofication'\n");
    let found = findings(&tree, CONSUMERS);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["evidence"][0], json!({"path": PARTIAL, "line": 3}));
}

#[test]
fn dbus_activates_only_the_first_service_when_nothing_starts() {
    const USER: &str = "/home/user/.local/share/dbus-1/services/z.service";
    const LOCAL: &str = "/usr/local/share/dbus-1/services/b.service";
    const SYSTEM: &str = "/usr/share/dbus-1/services/a.service";
    const ROFICATION: &str = "/usr/share/dbus-1/services/org.regolith.rofication.service";
    let tree = Tree::new("notification-dbus");
    tree.remove(PARTIAL).program(DUNST).program("/usr/bin/mako");
    let service = |path, program| {
        tree.file(
            path,
            &format!("[D-BUS Service]\nName=org.freedesktop.Notifications\nExec={program}\n"),
        );
    };
    service(SYSTEM, "dunst");
    service(LOCAL, "mako");
    service(USER, "dunst");
    service(ROFICATION, "/usr/bin/rofication-daemon");
    assert!(findings(&tree, OWNER).is_empty());
    assert!(findings(&tree, COMPATIBILITY).is_empty());
    tree.remove(USER);
    let found = findings(&tree, COMPATIBILITY);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["sessions"], json!(["i3"]));
    assert_eq!(found[0]["evidence"][0]["path"], LOCAL);
    tree.remove(LOCAL);
    assert!(findings(&tree, COMPATIBILITY).is_empty());
    tree.remove(SYSTEM);
    assert!(findings(&tree, OWNER).is_empty());
    tree.file(PARTIAL, "exec rofication-daemon\n");
    assert!(findings(&tree, OWNER).is_empty());
    tree.remove(PARTIAL);
    tree.file(
        ROFICATION,
        "[D-BUS Service]\nName=org.freedesktop.Notifications\n",
    );
    assert_eq!(findings(&tree, OWNER)[0]["severity"], "error");
}

#[test]
fn compatibility_uses_the_session_xwayland_setting_and_all_started_daemons() {
    let tree = Tree::new("notification-compatibility");
    layers(&tree)
        .program("/usr/bin/mako")
        .program("/usr/bin/notify-osd")
        .file(PARTIAL, "exec mako\n");
    let found = findings(&tree, COMPATIBILITY);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["sessions"], json!(["i3"]));
    assert_eq!(found[0]["evidence"][0]["path"], PARTIAL);
    tree.file(PARTIAL, "exec notify-osd\n");
    assert!(findings(&tree, COMPATIBILITY).is_empty());
    tree.file(SITE_RESOURCES, "wm.xwayland.mode: disable\n");
    let found = findings(&tree, COMPATIBILITY);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["severity"], "error");
    assert_eq!(found[0]["sessions"], json!(["sway"]));
    tree.file(USER_RESOURCES, "wm.xwayland.mode: enable\n");
    assert!(findings(&tree, COMPATIBILITY).is_empty());
    tree.remove(USER_RESOURCES)
        .file(PARTIAL, "exec notify-osd\nexec mako\n");
    assert!(findings(&tree, COMPATIBILITY).is_empty());
}

#[test]
fn sway_reports_a_blocked_x11_launch_and_notification_availability_independently() {
    const SWAY: &str = "/etc/regolith/sway/config";
    const X11_COMMAND: &str = "XWL-002";
    let tree = Tree::new("notification-xwayland");
    layers(&tree)
        .program("/usr/bin/notify-osd")
        .program("/usr/bin/mako")
        .file(SITE_RESOURCES, "wm.xwayland.mode: disable\n")
        .file(
            SWAY,
            "set_from_resource $mode wm.xwayland.mode force\nxwayland $mode\ninclude /usr/share/regolith/common/config.d/82_rofication*\n",
        )
        .file(PARTIAL, "exec env GDK_BACKEND=x11 notify-osd\n");
    for id in [COMPATIBILITY, X11_COMMAND] {
        let found = findings(&tree, id);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0]["sessions"], json!(["sway"]));
        assert_eq!(found[0]["evidence"][0]["path"], PARTIAL);
    }

    tree.file(PARTIAL, "exec env GDK_BACKEND=x11 notify-osd\nexec mako\n");
    assert!(findings(&tree, COMPATIBILITY).is_empty());
    assert_eq!(findings(&tree, X11_COMMAND).len(), 1);
}

#[test]
fn dunst_wayland_support_is_based_on_the_package_owning_the_executable() {
    const STATUS: &str = "/var/lib/dpkg/status";
    let tree = Tree::new("notification-version");
    layers(&tree)
        .file(SITE_RESOURCES, "wm.xwayland.mode: disable\n")
        .file(PARTIAL, "exec dunst\n")
        .program(DUNST);
    let expect_old = |old: bool| {
        let found = findings(&tree, COMPATIBILITY);
        if old {
            assert_eq!(found.len(), 1, "{found:?}");
            assert_eq!(found[0]["sessions"], json!(["sway"]));
            assert!(found[0]["message"].as_str().unwrap().starts_with("dunst"));
        } else {
            assert!(found.is_empty(), "{found:?}");
        }
    };
    let status = tree.read(STATUS).unwrap();
    tree.file("/var/lib/dpkg/info/dunst.list", "/usr/bin/dunst\n");
    for (version, old) in [("1.5.0-1", true), ("1.6.0-1", false), ("unknown", false)] {
        tree.file(
            STATUS,
            &format!("{status}Package: dunst\nStatus: install ok installed\nArchitecture: amd64\nVersion: {version}\n\n"),
        );
        expect_old(old);
    }
    tree.link("/usr/local/bin/dunst", DUNST).file(
        STATUS,
        &format!("{status}Package: dunst\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.5.0-1\n\n"),
    );
    expect_old(true);
    tree.remove("/usr/local/bin/dunst")
        .program("/usr/local/bin/dunst");
    expect_old(false);
    tree.remove(STATUS)
        .remove("/usr/local/bin/dunst")
        .file("/etc/os-release", "ID=fedora\nVERSION_ID=45\n");
    for (version, old) in [("1.5.0", true), ("1.6.0", false)] {
        let packages = [
            Rpm::new("rpm"),
            Rpm::regolith("regolith-session-sway"),
            Rpm {
                version: version.into(),
                files: vec![RpmFile::regular(DUNST, "#!/bin/sh\n")],
                ..Rpm::new("dunst")
            },
        ];
        tree.bytes(
            "/usr/lib/sysimage/rpm/rpmdb.sqlite",
            &rpm_database(&packages),
        );
        expect_old(old);
    }
}

#[test]
fn xfce_notification_daemon_needs_xwayland_before_0_9_7() {
    let tree = Tree::new("notification-xfce");
    const DAEMON: &str = "/usr/lib/xfce4/notifyd/xfce4-notifyd";
    const STATUS: &str = "/var/lib/dpkg/status";
    layers(&tree)
        .program(DAEMON)
        .file(PARTIAL, &format!("exec {DAEMON}\n"))
        .file(SITE_RESOURCES, "wm.xwayland.mode: disable\n")
        .file(
            "/var/lib/dpkg/info/xfce4-notifyd.list",
            &format!("{DAEMON}\n"),
        );
    let status = tree.read(STATUS).unwrap();
    tree.file(
        STATUS,
        &format!("{status}Package: xfce4-notifyd\nStatus: install ok installed\nArchitecture: amd64\nVersion: 0.9.6-1\n\n"),
    );
    let found = findings(&tree, COMPATIBILITY);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["sessions"], json!(["sway"]));
    assert_eq!(found[0]["evidence"][0]["path"], PARTIAL);
    tree.file(
        STATUS,
        &tree.read(STATUS).unwrap().replace("0.9.6-1", "0.9.7-1"),
    );
    assert!(findings(&tree, COMPATIBILITY).is_empty());
}

#[test]
fn queue_repair_preserves_good_entries_and_undo_restores_the_original_bytes() {
    let tree = Tree::new("notification-queue-repair");
    let original = "[\n{\"id\": 1.0, \"urgency\": true},\n{\"id\": 2, \"actions\": false}\n]\n";
    tree.file(QUEUE, original)
        .file(LOADER, "def load(): pass\n");
    assert!(findings(&tree, QUEUE_CHECK).is_empty());
    install(&tree, &[("regolith-rofication", &[LOADER])]);
    let found = findings(&tree, QUEUE_CHECK);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["severity"], "warning");
    assert_eq!(found[0]["sessions"], json!(["i3", "sway"]));
    assert_eq!(found[0]["evidence"][0], json!({"path": QUEUE, "line": 3}));
    let proposal = plan(&tree, QUEUE_CHECK);
    assert_eq!(proposal["changes"][0]["path"], QUEUE);
    assert_eq!(
        proposal["changes"][0]["kind"],
        "notification-queue-replaced"
    );
    let dry_run = tree.doctor(&["fix", "--dry-run", "--id", QUEUE_CHECK]);
    assert!(String::from_utf8_lossy(&dry_run.stderr).contains("notification-queue-replaced"));
    assert_eq!(tree.read(QUEUE).as_deref(), Some(original));
    assert_eq!(
        tree.doctor(&["fix", "--yes", "--id", QUEUE_CHECK])
            .status
            .code(),
        Some(0)
    );
    assert_eq!(
        tree.read(QUEUE).as_deref(),
        Some("[{\"id\": 1.0, \"urgency\": true}]\n")
    );
    assert!(findings(&tree, QUEUE_CHECK).is_empty());
    assert_eq!(tree.doctor(&["undo"]).status.code(), Some(0));
    assert_eq!(
        std::fs::read(tree.host(QUEUE)).unwrap(),
        original.as_bytes()
    );
}

#[test]
fn queue_diagnosis_follows_the_installed_loader() {
    let tree = Tree::new("notification-queue-loader");
    install(&tree, &[("regolith-rofication", &[LOADER])]);
    assert!(findings(&tree, QUEUE_CHECK).is_empty());
    tree.file(QUEUE, "[\n").file(LOADER, "def load(): pass\n");
    assert_eq!(findings(&tree, QUEUE_CHECK)[0]["severity"], "warning");
    assert_eq!(
        tree.doctor(&["fix", "--yes", "--id", QUEUE_CHECK])
            .status
            .code(),
        Some(0)
    );
    assert_eq!(tree.read(QUEUE).as_deref(), Some("[]\n"));
    tree.file(QUEUE, "[{\"id\": []}]");
    assert_eq!(findings(&tree, QUEUE_CHECK)[0]["severity"], "warning");
    tree.file(LOADER, "def load_all(): pass\n");
    let found = findings(&tree, QUEUE_CHECK);
    assert_eq!(found[0]["severity"], "error");
    assert!(
        found[0]["message"]
            .as_str()
            .unwrap()
            .contains("before it claims")
    );
    tree.file(
        LOADER,
        "def load_all(): pass\ndef damaged_filename(): pass\n",
    );
    assert!(findings(&tree, QUEUE_CHECK).is_empty());
    tree.remove(LOADER);
    assert_eq!(findings(&tree, QUEUE_CHECK)[0]["severity"], "warning");
    tree.remove(PARTIAL);
    assert!(findings(&tree, QUEUE_CHECK).is_empty());
}

#[test]
fn a_linked_queue_is_diagnosed_without_rewriting_its_target() {
    const TARGET: &str = "/home/user/.saved-notifications.json";
    let tree = Tree::new("notification-queue-link");
    install(&tree, &[("regolith-rofication", &[])]);
    tree.file(TARGET, "[null]\n").link(QUEUE, TARGET);
    assert_eq!(findings(&tree, QUEUE_CHECK)[0]["severity"], "warning");
    assert_eq!(plan(&tree, QUEUE_CHECK)["changes"], json!([]));
    assert_eq!(tree.read(TARGET).as_deref(), Some("[null]\n"));
}

#[test]
fn notification_consumers_follow_layered_status_configs_and_viewer_bindings() {
    const BLOCKLET: &str = "/etc/site/blocks/80_rofication";
    const STATUS: &str = "/etc/site/status.toml";
    let tree = Tree::new("notification-consumers");
    let status = "[[block]]\nblock = 'rofication'\nif_command = 'false'\n\n\
                  [[block]]\nblock = 'rofication'\nif_command = 'command -v rofication-daemon'\n\n\
                  [[block]]\nblock = 'rofication'\nif_command = 'command -v missing-rofication'\n\n\
                  [[block]]\nblock = 'rofication'\nif_command = '/usr/bin/ilia'\n\n\
                  [[block]]\nblock = 'rofication'\nif_command = '/usr/bin/missing-rofication'\n\n\
                  [[block]]\nblock = 'rofication'\n";
    layers(&tree)
        .program(DUNST)
        .program("/usr/bin/rofication-gui")
        .file(
            PARTIAL,
            "exec dunst\nbindsym Mod4+n exec ilia -p notifications\nbindsym Mod4+Shift+n exec_always rofication-gui\nbindsym Mod4+x mode default\n",
        )
        .file(
            SITE_RESOURCES,
            "wm.bar.status_command: i3xrocks -u /home/user/blocks -d /etc/site/blocks\nwm.bar.status_config: /etc/site/status.toml\n",
        )
        .file(BLOCKLET, "[rofication]\ncommand=rofication\n")
        .file(STATUS, status);
    let found = findings(&tree, CONSUMERS);
    assert_eq!(found.len(), 2, "{found:?}");
    assert_eq!(found[0]["sessions"], json!(["i3"]));
    assert_eq!(found[0]["evidence"][1]["path"], BLOCKLET);
    assert_eq!(found[0]["evidence"][2]["path"], PARTIAL);
    assert_eq!(found[0]["evidence"][3]["line"], 3);
    assert_eq!(found[1]["sessions"], json!(["sway"]));
    let lines: Vec<_> = found[1]["evidence"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["path"] == STATUS)
        .map(|e| e["line"].as_u64().unwrap())
        .collect();
    assert_eq!(lines, [5, 13, 21]);
    tree.file(
        USER_RESOURCES,
        "wm.bar.status_command: i3blocks\nwm.bar.status_config: /home/user/status.toml\n",
    )
    .file(PARTIAL, "exec dunst\nbindsym Mod4+n exec ilia -p apps\n");
    assert!(findings(&tree, CONSUMERS).is_empty());
    tree.remove(USER_RESOURCES)
        .remove("/usr/bin/rofication-daemon");
    assert!(findings(&tree, CONSUMERS).is_empty());
}
