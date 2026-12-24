use doctor_core::testutil::{Rpm, RpmFile, rpm_database};
use serde_json::{Value, json};

use super::Tree;

const CLIENT: &str = "/home/user/.config/pulse/client.conf";
const CLIENT_ORIGINAL: &str =
    "# Local settings\ndefault-server = unix:/run/user/1000/old\nautospawn = no\n";
const GDM_LINK: &str = "/etc/systemd/user/default.target.wants/sway-audio-idle-inhibit.service";
const INHIBITOR: &str = "/usr/lib/systemd/user/sway-audio-idle-inhibit.service";
const SOUND: &str = "/etc/regolith/i3status-rust/config.toml";
const RPM_DB: &str = "/usr/lib/sysimage/rpm/rpmdb.sqlite";
const BOTH: [&str; 2] = ["i3", "sway"];

fn unit(tree: &Tree, name: &str, text: &str, target: Option<&str>) {
    let path = format!("/usr/lib/systemd/user/{name}");
    tree.file(&path, text);
    if let Some(target) = target {
        tree.link(
            &format!("/usr/lib/systemd/user/{target}.wants/{name}"),
            &path,
        );
    }
}

fn socket(tree: &Tree, name: &str, target: Option<&str>) {
    unit(
        tree,
        name,
        "[Socket]\nListenStream=%t/pulse/native\n",
        target,
    );
}

fn pipewire_core(tree: &Tree) {
    unit(
        tree,
        "pipewire.socket",
        "[Socket]\n",
        Some("sockets.target"),
    );
    unit(tree, "pipewire.service", "[Service]\n", None);
}

fn clients(tree: &Tree) {
    tree.file(
        "/usr/share/gnome-session/sessions/regolith-x11.session",
        "[GNOME Session]\nRequiredComponents=org.gnome.SettingsDaemon.MediaKeys;\n",
    )
    .file("/usr/bin/volumectl", "#!/bin/sh\nexec pactl\n")
    .file(SOUND, "[[block]]\nblock = 'sound'\ndriver = 'pulseaudio'\n")
    .program("/usr/bin/pactl");
}

fn check(tree: &Tree, id: &str) -> Vec<Value> {
    let (_, report) = tree.json(&["check", "--id", id]);
    report["findings"].as_array().unwrap().clone()
}

fn only(tree: &Tree, id: &str, severity: &str) -> Value {
    let findings = check(tree, id);
    let [finding] = findings.as_slice() else {
        panic!("{id}: {findings:#?}");
    };
    assert_eq!(finding["severity"], severity, "{finding}");
    assert_eq!(finding["sessions"], json!(BOTH), "{finding}");
    finding.clone()
}

fn text(finding: &Value) -> &str {
    finding["message"].as_str().unwrap()
}

fn fix_mentions(finding: &Value, class: &str, detail: &str) {
    assert!(
        finding["fixes"].as_array().unwrap().iter().any(|fix| {
            fix["class"] == class && fix["summary"].as_str().unwrap().contains(detail)
        }),
        "{finding}"
    );
}

#[test]
fn outage_distinguishes_server_activation_and_client_backends() {
    let tree = Tree::new("audio-outage");
    clients(&tree);
    tree.program("/usr/bin/wpctl")
        .file(
            "/etc/regolith/i3/config",
            "bar {\nstatus_command i3xrocks -u ~/.config/regolith3/i3xrocks/conf.d -d /usr/share/i3xrocks/conf.d\n}\n",
        )
        .file("/usr/share/i3xrocks/conf.d/20_volume", "[volume]\n")
        .file("/usr/share/i3xrocks/conf.d/30_mic", "[microphone]\n");
    pipewire_core(&tree);
    unit(
        &tree,
        "wireplumber.service",
        "[Service]\n",
        Some("pipewire.service"),
    );

    let finding = only(&tree, "AUD-001", "error");
    assert!(text(&finding).contains("gsd-media-keys"));
    assert!(text(&finding).contains("i3xrocks volume and microphone blocklets through wpctl"));
    assert!(text(&finding).contains("volumectl (volume keys and on-screen display)"));
    fix_mentions(&finding, "report-only", "Install pipewire-pulse");

    tree.file(
        "/usr/bin/volumectl",
        "#!/bin/sh\nBACKENDS=pactl,wpctl,pamixer\n",
    )
    .remove("/usr/share/i3xrocks/conf.d/30_mic");
    let finding = only(&tree, "AUD-001", "error");
    assert!(text(&finding).contains("volumectl (volume keys) through wpctl"));
    assert!(text(&finding).contains("i3status-rs sound block"));
    assert!(text(&finding).contains("i3xrocks volume blocklet through wpctl"));

    tree.remove("/usr/share/i3xrocks/conf.d/20_volume")
        .file("/usr/share/i3xrocks/conf.d/30_mic", "[microphone]\n")
        .remove("/usr/bin/wpctl")
        .program("/usr/bin/amixer");
    let finding = only(&tree, "AUD-001", "error");
    assert!(text(&finding).contains("i3xrocks microphone blocklet through amixer"));

    socket(&tree, "pulseaudio.socket", None);
    let finding = only(&tree, "AUD-001", "error");
    fix_mentions(
        &finding,
        "guided",
        "systemctl --user enable pulseaudio.socket",
    );
    tree.link(
        "/home/user/.config/systemd/user/pulseaudio.socket",
        "/dev/null",
    );
    fix_mentions(
        &only(&tree, "AUD-001", "error"),
        "guided",
        "systemctl --user unmask pulseaudio.socket",
    );
    tree.remove("/home/user/.config/systemd/user/pulseaudio.socket");
    let system_mask = "/etc/systemd/user/pulseaudio.socket";
    tree.link(system_mask, "/dev/null");
    fix_mentions(
        &only(&tree, "AUD-001", "error"),
        "report-only",
        "review the pulseaudio.socket mask",
    );
    tree.remove(system_mask);
    unit(
        &tree,
        "pulseaudio.service",
        "[Service]\n",
        Some("default.target"),
    );
    assert!(check(&tree, "AUD-001").is_empty());
    assert!(check(&tree, "AUD-002").is_empty());
    assert!(check(&tree, "AUD-003").is_empty());
}

#[test]
fn builtin_sessions_still_judge_the_audio_units_and_inhibitor() {
    let tree = Tree::builtin("audio-builtin", "3.1.0-1regolith-jammy");
    pipewire_core(&tree);
    unit(
        &tree,
        "sway-audio-idle-inhibit.service",
        "[Unit]\nConditionEnvironment=XDG_SESSION_DESKTOP=regolith-wayland\n",
        Some("graphical-session.target"),
    );
    let (_, report) = tree.json(&[
        "check", "--id", "AUD-001", "--id", "AUD-002", "--id", "AUD-003", "--id", "AUD-004",
        "--id", "AUD-005",
    ]);
    let findings = report["findings"].as_array().unwrap();
    assert_eq!(findings.len(), 1, "{report}");
    assert_eq!(findings[0]["id"], "AUD-001");
    assert_eq!(findings[0]["sessions"], json!(["sway"]));
    assert!(text(&findings[0]).contains("sway-audio-idle-inhibit.service"));
    assert_eq!(
        report["checks"],
        json!(["AUD-001", "AUD-002", "AUD-003", "AUD-004", "AUD-005"])
    );
}

#[test]
fn pipewire_only_and_dual_server_report_the_exact_extra_startups() {
    let tree = Tree::new("audio-duplicates");
    clients(&tree);
    pipewire_core(&tree);
    unit(
        &tree,
        "wireplumber.service",
        "[Service]\n",
        Some("pipewire.service"),
    );
    socket(&tree, "pipewire-pulse.socket", Some("sockets.target"));
    assert!(check(&tree, "AUD-001").is_empty());
    assert!(check(&tree, "AUD-002").is_empty());
    assert!(check(&tree, "AUD-003").is_empty());

    let wm = "/home/user/.config/regolith3/i3/config";
    let shared = "/etc/regolith/common.conf";
    let autostart = "/home/user/.config/autostart/pulseaudio.desktop";
    let wants = "/home/user/.config/systemd/user/sockets.target.wants/pulseaudio.socket";
    tree.file(wm, "exec /usr/bin/pulseaudio --start\nexec pulseaudio --check\n")
        .file(shared, "exec pulseaudio -D\nexec pactl info\nexec pulseaudio --start --verbose\n")
        .file(
            autostart,
            "[Desktop Entry]\nType=Application\nName=PulseAudio\nExec=pulseaudio --daemonize=yes\nOnlyShowIn=sway;\n",
        )
        .file(
            "/home/user/.config/autostart/audio-status.desktop",
            "[Desktop Entry]\nType=Application\nName=Audio status\nExec=pulseaudio --check\n",
        )
        .file(
            "/home/user/.config/autostart/mixer.desktop",
            "[Desktop Entry]\nType=Application\nName=Mixer\nExec=pactl info\n",
        );
    socket(&tree, "pulseaudio.socket", None);
    tree.link(wants, "/usr/lib/systemd/user/pulseaudio.socket");
    let (_, report) = tree.json(&["check", "--id", "AUD-002", "--id", "AUTO-002"]);
    let (findings, duplicates): (Vec<_>, Vec<_>) = report["findings"]
        .as_array()
        .unwrap()
        .iter()
        .partition(|finding| finding["id"] == "AUD-002");
    assert_eq!(findings.len(), 4, "{findings:#?}");
    assert_eq!(duplicates.len(), 1, "{duplicates:#?}");
    assert_eq!(duplicates[0]["id"], "AUTO-002");
    assert!(text(duplicates[0]).starts_with("pactl "));
    for (path, sessions, class) in [
        (wm, json!(["i3"]), "guided"),
        (shared, json!(["sway"]), "report-only"),
        (autostart, json!(["sway"]), "guided"),
        (wants, json!(BOTH), "guided"),
    ] {
        let finding = findings
            .iter()
            .find(|finding| finding["evidence"][0]["path"] == path)
            .unwrap();
        assert_eq!(finding["sessions"], sessions, "{finding}");
        assert_eq!(finding["severity"], "warning");
        assert_eq!(
            finding["evidence"][1]["path"],
            "/usr/lib/systemd/user/sockets.target.wants/pipewire-pulse.socket"
        );
        fix_mentions(
            finding,
            class,
            if path == wants {
                "disable pulseaudio.socket"
            } else {
                path
            },
        );
    }

    let (_, plan) = tree.json(&[
        "fix",
        "--dry-run",
        "--id",
        "AUD-001",
        "--id",
        "AUD-002",
        "--id",
        "AUD-003",
    ]);
    assert_eq!(plan["changes"], json!([]));
    assert!(
        plan["manual"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| { item["command"] == "systemctl --user disable pulseaudio.socket" }),
        "{plan}"
    );
    assert!(tree.is_link(wants));

    tree.remove(wm)
        .remove(autostart)
        .remove(wants)
        .file(shared, "");
    let pulse_link = "/usr/lib/systemd/user/sockets.target.wants/pulseaudio.socket";
    let pipewire_link = "/usr/lib/systemd/user/sockets.target.wants/pipewire-pulse.socket";
    tree.link(pulse_link, "/usr/lib/systemd/user/pulseaudio.socket");
    assert!(check(&tree, "AUD-002").is_empty());

    let user_service =
        "/home/user/.config/systemd/user/default.target.wants/pipewire-pulse.service";
    tree.remove(pipewire_link);
    unit(&tree, "pipewire-pulse.service", "[Service]\n", None);
    tree.link(user_service, "/usr/lib/systemd/user/pipewire-pulse.service");
    let finding = only(&tree, "AUD-002", "warning");
    assert_eq!(finding["evidence"][0]["path"], user_service);
    assert_eq!(finding["evidence"][1]["path"], pulse_link);
    fix_mentions(&finding, "guided", "disable pipewire-pulse.service");

    tree.remove(pulse_link)
        .link(wants, "/usr/lib/systemd/user/pulseaudio.socket");
    assert!(check(&tree, "AUD-002").is_empty());
}

#[test]
fn classic_session_audio_uses_the_autostart_phase_and_condition() {
    let tree = Tree::new("audio-classic-autostart");
    socket(&tree, "pipewire-pulse.socket", Some("sockets.target"));
    let path = "/etc/xdg/autostart/pulseaudio.desktop";
    tree.file(
        path,
        "[Desktop Entry]\nType=Application\nExec=pulseaudio\nX-GNOME-Autostart-Phase=Initialization\nAutostartCondition=GNOME3 if-session regolith-wayland\n",
    );
    assert!(check(&tree, "AUD-002").is_empty());

    tree.file("/usr/libexec/gnome-session-binary", "AutostartCondition");
    let findings = check(&tree, "AUD-002");
    assert_eq!(findings.len(), 1, "{findings:#?}");
    assert_eq!(findings[0]["sessions"], json!(["sway"]));
    assert!(
        findings[0]["evidence"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["path"] == path)
    );
}

#[test]
fn pipewire_pulse_checks_the_core_and_accepts_either_manager() {
    let tree = Tree::new("audio-pipewire");
    clients(&tree);
    tree.file("/usr/bin/volumectl", "BACKENDS=pactl,wpctl,pamixer\n");
    socket(&tree, "pipewire-pulse.socket", Some("sockets.target"));
    pipewire_core(&tree);
    let finding = only(&tree, "AUD-003", "error");
    assert!(text(&finding).contains("Dummy Output"));
    assert!(text(&finding).contains("Screen sharing fails in sway"));
    assert!(text(&finding).contains("volumectl (volume keys) wpctl path fails"));
    fix_mentions(&finding, "report-only", "Install wireplumber");
    fix_mentions(&finding, "report-only", "Install pipewire-media-session");

    unit(&tree, "wireplumber.service", "[Service]\n", None);
    unit(&tree, "pipewire-media-session.service", "[Service]\n", None);
    fix_mentions(
        &only(&tree, "AUD-003", "error"),
        "guided",
        "enable wireplumber.service",
    );
    let mask = "/home/user/.config/systemd/user/wireplumber.service";
    tree.link(mask, "/dev/null");
    fix_mentions(
        &only(&tree, "AUD-003", "error"),
        "guided",
        "unmask wireplumber.service",
    );
    unit(
        &tree,
        "pipewire-media-session.service",
        "[Service]\n",
        Some("pipewire.service"),
    );
    assert!(check(&tree, "AUD-003").is_empty());

    tree.link("/etc/systemd/user/pipewire.service", "/dev/null");
    fix_mentions(
        &only(&tree, "AUD-003", "error"),
        "report-only",
        "pipewire.service mask",
    );
}

#[test]
fn client_assignment_follows_the_inspected_users_listener_and_can_be_undone() {
    let tree = Tree::new("audio-routing");
    clients(&tree);
    socket(&tree, "pulseaudio.socket", Some("sockets.target"));
    tree.file("/etc/machine-id", "aabb\n").file(
        CLIENT,
        "default-server = {aabb}unix:/run/user/1000/pulse/native\n",
    );
    assert!(check(&tree, "AUD-004").is_empty());

    tree.file(CLIENT, CLIENT_ORIGINAL);
    let finding = only(&tree, "AUD-004", "warning");
    assert_eq!(finding["evidence"][0]["path"], CLIENT);
    assert_eq!(finding["evidence"][0]["line"], 2);
    assert!(text(&finding).contains("gsd-media-keys"));
    assert!(text(&finding).contains("i3status-rs sound block"));

    let (_, plan) = tree.json(&["fix", "--dry-run", "--id", "AUD-004", "--id", "AUD-001"]);
    let changes = plan["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 1, "{plan}");
    assert_eq!(changes[0]["path"], CLIENT);
    assert_eq!(tree.read(CLIENT).as_deref(), Some(CLIENT_ORIGINAL));
    let (code, applied) = tree.json(&["fix", "--yes", "--id", "AUD-004"]);
    assert_eq!(code, 0, "{applied}");
    assert_eq!(
        tree.read(CLIENT).as_deref(),
        Some("# Local settings\nautospawn = no\n")
    );
    assert!(check(&tree, "AUD-004").is_empty());
    let (code, undone) = tree.json(&["undo"]);
    assert_eq!(code, 0, "{undone}");
    assert_eq!(tree.read(CLIENT).as_deref(), Some(CLIENT_ORIGINAL));

    tree.remove(CLIENT).file(
        "/etc/pulse/client.conf",
        "default-server = tcp:audio.example\n",
    );
    let finding = only(&tree, "AUD-004", "info");
    fix_mentions(&finding, "report-only", "/etc/pulse/client.conf:1");
    let (_, plan) = tree.json(&["fix", "--dry-run", "--id", "AUD-004"]);
    assert_eq!(plan["changes"], json!([]));

    let env = "/home/user/.config/environment.d/60-audio.conf";
    tree.file(env, "PULSE_SERVER=unix:/run/user/1000/other\n");
    let finding = only(&tree, "AUD-004", "warning");
    assert_eq!(finding["evidence"][0]["path"], env);
    assert!(text(&finding).starts_with("PULSE_SERVER"));

    let wm_env = "/home/user/.config/regolith3/sway/env";
    tree.file(wm_env, "PULSE_SERVER=tcp:sway-mixer.example\n");
    let findings = check(&tree, "AUD-004");
    assert_eq!(findings.len(), 2, "{findings:#?}");
    let sway = findings
        .iter()
        .find(|finding| finding["evidence"][0]["path"] == wm_env)
        .unwrap();
    assert_eq!(sway["sessions"], json!(["sway"]));
    assert_eq!(sway["severity"], "info");
    assert!(text(sway).contains("i3status-rs sound block"));
    let session = findings
        .iter()
        .find(|finding| finding["evidence"][0]["path"] == env)
        .unwrap();
    assert_eq!(session["sessions"], json!(["i3"]));
    assert!(text(session).contains("gsd-media-keys"));
}

#[test]
fn client_configuration_search_uses_the_first_file_and_its_drop_ins() {
    let tree = Tree::new("audio-client-search");
    clients(&tree);
    socket(&tree, "pulseaudio.socket", Some("sockets.target"));
    let env = "/home/user/.config/environment.d/60-audio.conf";
    let explicit = "/home/user/audio/client.conf";
    let included = "/home/user/audio/remote.conf";
    let custom = "/home/user/alternate/client.conf";
    let legacy = "/home/user/.pulse/client.conf";
    let drop_in = "/home/user/audio/client.conf.d/90-last.conf";
    tree.file(
        env,
        "PULSE_CLIENTCONFIG=audio/client.conf\nPULSE_CONFIG_PATH=alternate\n",
    )
    .file(explicit, ".include remote.conf\n")
    .file(included, "default-server=tcp:included.example\n")
    .file(
        "/home/user/audio/client.conf.d/20-first.conf",
        "default-server=tcp:first.example\n",
    )
    .file(
        drop_in,
        "default-server=tcp:last.example\nunknown-key=yes\n",
    )
    .file(custom, "default-server=tcp:custom.example\n")
    .file(legacy, "default-server=tcp:legacy.example\n")
    .file(CLIENT, "default-server=tcp:xdg.example\n");
    let finding = only(&tree, "AUD-004", "info");
    assert_eq!(finding["evidence"][0]["path"], drop_in);
    assert!(
        finding["evidence"][0]["note"]
            .as_str()
            .unwrap()
            .contains("last.example")
    );
    tree.remove(drop_in)
        .remove("/home/user/audio/client.conf.d/20-first.conf");
    assert_eq!(
        only(&tree, "AUD-004", "info")["evidence"][0]["path"],
        included
    );
    tree.file(env, "PULSE_CONFIG_PATH=alternate\n");
    for path in [custom, legacy, CLIENT] {
        assert_eq!(only(&tree, "AUD-004", "info")["evidence"][0]["path"], path);
        tree.remove(path);
    }
    assert!(check(&tree, "AUD-004").is_empty());

    tree.file(
        "/etc/pulse/client.conf",
        "default-server=tcp:system.example\n",
    )
    .link(CLIENT, "/etc/pulse/client.conf")
    .file(env, "PULSE_CLIENTCONFIG=/home/user/disabled-client.conf\n");
    assert!(check(&tree, "AUD-004").is_empty());
    tree.remove(env);
    let finding = only(&tree, "AUD-004", "info");
    assert_eq!(finding["evidence"][0]["path"], CLIENT);
    fix_mentions(&finding, "report-only", CLIENT);
}

#[test]
fn old_inhibitor_link_uses_the_installed_gnome_sessions_version_order() {
    let tree = Tree::new("audio-greeter");
    tree.link(GDM_LINK, INHIBITOR);
    assert!(check(&tree, "AUD-005").is_empty());
    tree.file(INHIBITOR, "[Service]\nExecStart=sway-audio-idle-inhibit\n");
    let no_owner = only(&tree, "AUD-005", "warning");
    assert!(text(&no_owner).contains("No installed gnome-session package owns"));
    fix_mentions(&no_owner, "guided", &format!("sudo rm {GDM_LINK}"));

    let status = tree.read("/var/lib/dpkg/status").unwrap();
    tree.file(
        "/var/lib/dpkg/info/gnome-session-bin.list",
        "/usr/bin/gnome-session\n",
    );
    for (version, severity) in [
        ("invalid", "warning"),
        ("50.0~rc1-1", "warning"),
        ("50.0-1", "error"),
    ] {
        tree.file(
            "/var/lib/dpkg/status",
            &format!("{status}Package: gnome-session-bin\nStatus: install ok installed\nArchitecture: amd64\nVersion: {version}\n"),
        );
        let finding = only(&tree, "AUD-005", severity);
        if version == "invalid" {
            assert!(text(&finding).contains("No installed gnome-session package owns"));
        } else {
            assert!(text(&finding).contains(version));
            assert_eq!(finding["evidence"][1]["path"], "/var/lib/dpkg/status");
        }
    }

    tree.file("/etc/os-release", "ID=fedora\nVERSION_ID=45\n");
    let sessions = [
        Rpm::regolith("regolith-session-flashback"),
        Rpm::regolith("regolith-session-sway"),
    ];
    tree.bytes(RPM_DB, &rpm_database(&sessions));
    clients(&tree);
    fix_mentions(
        &only(&tree, "AUD-001", "error"),
        "report-only",
        "Install pipewire-pulseaudio",
    );
    let no_owner = only(&tree, "AUD-005", "warning");
    assert!(text(&no_owner).contains("No installed gnome-session package owns"));

    for (version, severity) in [("50.0~rc1", "warning"), ("50.0", "error")] {
        let gnome = Rpm {
            version: version.into(),
            ..Rpm::new("gnome-session")
                .with_files(vec![RpmFile::regular("/usr/bin/gnome-session", "")])
        };
        tree.bytes(
            RPM_DB,
            &rpm_database(&[sessions[0].clone(), sessions[1].clone(), gnome]),
        );
        let finding = only(&tree, "AUD-005", severity);
        assert!(text(&finding).contains(version));
        assert_eq!(finding["evidence"][1]["path"], RPM_DB);
    }
    tree.link(
        "/etc/systemd/user/sway-audio-idle-inhibit.service",
        "/dev/null",
    );
    assert!(check(&tree, "AUD-005").is_empty());
}
