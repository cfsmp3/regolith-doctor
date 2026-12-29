//! The power checks against a small Regolith 3.5-like tree.

use std::os::unix::fs::PermissionsExt;

use doctor_core::fix::{Edit, Repair};
use doctor_core::gvariant::Value;
use doctor_core::testutil::{TempTree, gvdb, variant};
use doctor_core::{Check, Context, RootFs, Session, Severity};

use super::*;

const SCHEMAS: &str = "/usr/share/glib-2.0/schemas";
const HOME: &str = "/fixture/user";
const USER_DB: &str = "/fixture/user/.config/dconf/user";
const UNITS: &str = "/usr/lib/systemd/user";
const POWERD_LINK: &str =
    "/etc/systemd/user/regolith-wayland.target.wants/regolith-init-powerd.service";
const DROPIN: &str = "/usr/lib/systemd/user/gnome-session@regolith-x11.target.d/session.conf";
const CONFIG: &str = "/fixture/user/.config/swayidle/config";
const DOT_CONFIG: &str = "/fixture/user/.swayidle/config";

const SCHEMA_XML: &str = r#"<schemalist>
  <enum id="org.gnome.settings-daemon.GsdPowerActionType">
    <value nick="blank" value="4"/><value nick="suspend" value="1"/><value nick="shutdown" value="2"/>
    <value nick="hibernate" value="3"/><value nick="interactive" value="5"/><value nick="nothing" value="6"/>
    <value nick="logout" value="7"/>
  </enum>
  <schema id="org.gnome.settings-daemon.plugins.power" path="/org/gnome/settings-daemon/plugins/power/">
    <key name="sleep-inactive-ac-timeout" type="i"><default>900</default></key>
    <key name="sleep-inactive-ac-type" enum="org.gnome.settings-daemon.GsdPowerActionType"><default>'suspend'</default></key>
    <key name="sleep-inactive-battery-timeout" type="i"><default>900</default></key>
    <key name="sleep-inactive-battery-type" enum="org.gnome.settings-daemon.GsdPowerActionType"><default>'suspend'</default></key>
    <key name="power-button-action" enum="org.gnome.settings-daemon.GsdPowerActionType"><default>'interactive'</default></key>
  </schema>
  <schema id="org.gnome.desktop.screensaver" path="/org/gnome/desktop/screensaver/">
    <key name="lock-enabled" type="b"><default>true</default></key>
    <key name="ubuntu-lock-on-suspend" type="b"><default>true</default></key>
  </schema>
  <schema id="org.gnome.desktop.lockdown" path="/org/gnome/desktop/lockdown/">
    <key name="disable-lock-screen" type="b"><default>false</default></key>
  </schema>
  <schema id="org.gnome.gnome-flashback" path="/org/gnome/gnome-flashback/">
    <key name="screensaver" type="b"><default>true</default></key>
    <key name="end-session-dialog" type="b"><default>true</default></key>
  </schema>
</schemalist>
"#;

/// A program file.
fn program(tree: &TempTree, path: &str) {
    tree.file(path, "#!/bin/sh\nexit 0\n");
    std::fs::set_permissions(tree.path(path), std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn unit(tree: &TempTree, name: &str, exec: &str) {
    tree.file(
        &format!("{UNITS}/{name}"),
        format!("[Unit]\nDescription={name}\n\n[Service]\nExecStart={exec}\n"),
    );
}

/// A fresh Regolith 3.5 install with both sessions and powerd 0.10.0.
fn fresh() -> TempTree {
    let tree = TempTree::new();
    let mut status = String::new();
    for (name, version) in [
        ("regolith-session-flashback", "1.3.1-1-1regolith-resolute"),
        ("regolith-session-sway", "1.3.1-1-1regolith-resolute"),
        ("regolith-powerd", "0.10.0-1regolith-resolute"),
    ] {
        status.push_str(&format!(
            "Package: {name}\nStatus: install ok installed\nArchitecture: amd64\nVersion: {version}\n\n"
        ));
    }
    tree.file("/var/lib/dpkg/status", status)
        .file(
            "/etc/passwd",
            "root:x:0:0:root:/root:/bin/bash\nu:x:1000:1000:U:/fixture/user:/bin/bash\n",
        )
        .file(&format!("{SCHEMAS}/gschemas.compiled"), "")
        .file(&format!("{SCHEMAS}/power.gschema.xml"), SCHEMA_XML)
        .file(
            "/usr/share/xsessions/regolith-x11.desktop",
            "[Desktop Entry]\nName=Regolith\nExec=/usr/bin/regolith-session-x11-launch\nDesktopNames=Regolith;GNOME-Flashback;GNOME\n",
        )
        .file(
            "/usr/share/wayland-sessions/regolith-wayland.desktop",
            "[Desktop Entry]\nName=Regolith\nExec=/usr/bin/regolith-session-wayland-launch\nDesktopNames=Regolith-Wayland;GNOME;sway\n",
        )
        .file(
            "/usr/share/gnome-session/sessions/regolith-x11.session",
            "[GNOME Session]\nName=Regolith\nRequiredComponents=org.gnome.SettingsDaemon.Power;gnome-flashback;regolith-x11;\n",
        )
        .file(
            "/usr/share/gnome-session/sessions/regolith-wayland.session",
            "[GNOME Session]\nName=Regolith\nRequiredComponents=regolith-wayland;\n",
        )
        .file(
            DROPIN,
            "[Unit]\nWants=gnome-flashback.target\nWants=gnome-flashback-idle-monitor.service\n",
        )
        .file("/etc/pam.d/gnome-flashback", "auth include common-auth\n")
        .file(
            "/etc/systemd/logind.conf",
            "[Login]\n#HandleLidSwitch=suspend\n#HandleLidSwitchDocked=ignore\n",
        )
        .file(
            "/etc/regolith/i3/config",
            "include $HOME/.config/regolith3/i3/config.d/*\n",
        )
        .file(
            "/etc/regolith/sway/config",
            "include $HOME/.config/regolith3/sway/config.d/*\n",
        )
        .dir("/fixture/user/.config/regolith3")
        .link(POWERD_LINK, "/usr/lib/systemd/user/regolith-init-powerd.service");
    unit(
        &tree,
        "regolith-init-powerd.service",
        "/usr/bin/regolith-powerd",
    );
    unit(
        &tree,
        "org.gnome.SettingsDaemon.Power.service",
        "/usr/libexec/gsd-power",
    );
    unit(
        &tree,
        "gnome-flashback-idle-monitor.service",
        "/usr/libexec/gnome-flashback-idle-monitor",
    );
    unit(&tree, "gnome-flashback.service", "/usr/bin/gnome-flashback");
    for path in [
        "/usr/bin/regolith-powerd",
        "/usr/libexec/gsd-power",
        "/usr/libexec/gnome-flashback-idle-monitor",
        "/usr/bin/gnome-flashback",
        "/usr/bin/swayidle",
    ] {
        program(&tree, path);
    }
    tree
}

#[test]
fn builtin_sessions_leave_power_checks_unjudged() {
    use crate::session::fixture::{builtin, context};

    let tree = builtin("0.9.6-1regolith-jammy");
    tree.file(
        "/etc/systemd/logind.conf",
        "[Login]\nHandleLidSwitch=ignore\n",
    );
    let cx = context(&tree);
    let both = &[
        (Session::I3, "needs-3.2-session"),
        (Session::Sway, "needs-3.2-session"),
    ];
    for (check, expected) in [
        (&IdleTwice as &dyn Check, both.as_slice()),
        (&SleepNotDone, both.as_slice()),
        (&LogindLid, both.as_slice()),
        (&PowerBinding, &both[1..]),
        (&BlockedPowerAction, both.as_slice()),
        (&LogindKeys, both.as_slice()),
        (&VmShutdown, &both[1..]),
    ] {
        let judged = check.judge(&cx).unwrap();
        assert_eq!(judged.unjudged, expected);
        assert!(judged.findings.is_empty());
        assert!(check.fixes(&cx).unwrap().is_empty());
    }
}

#[test]
fn power_checks_keep_the_modern_sessions_findings() {
    let tree = fresh();
    tree.file(
        "/etc/systemd/logind.conf",
        "[Login]\nHandleLidSwitch=ignore\n",
    )
    .file(
        "/usr/share/wayland-sessions/regolith-sway.desktop",
        "[Desktop Entry]\nExec=/usr/bin/gnome-session --builtin --session=regolith-wayland\n",
    );
    std::fs::remove_file(tree.path("/usr/libexec/gsd-power")).unwrap();
    std::fs::remove_file(tree.path("/usr/share/wayland-sessions/regolith-wayland.desktop"))
        .unwrap();

    let cx = context(&tree);
    let keeps_i3_finding = |check: &dyn Check, note| {
        let judged = check.judge(&cx).unwrap();
        assert_eq!(judged.unjudged, [(Session::Sway, "needs-3.2-session")]);
        assert_eq!(judged.findings.len(), 1, "{:?}", judged.findings);
        assert_eq!(judged.findings[0].sessions, [Session::I3]);
        assert_eq!(judged.findings[0].evidence[0].note.as_deref(), Some(note));
    };
    keeps_i3_finding(&SleepNotDone, "idle-suspend");
    keeps_i3_finding(&LogindLid, "lid-no-sleep");
    tree.file(
        "/fixture/user/.config/regolith3/i3/config.d/90_lock",
        "exec --no-startup-id xss-lock -- i3lock\n",
    );
    keeps_i3_finding(&IdleTwice, "second-instance");
}

/// Writes the user's settings database.
fn user_values(tree: &TempTree, values: &[(&str, Value)]) {
    let bytes: Vec<(&str, Vec<u8>)> = values.iter().map(|(p, v)| (*p, variant(v))).collect();
    tree.file(USER_DB, gvdb(&bytes, &[]));
}

fn context(tree: &TempTree) -> Context {
    let mut cx = Context::new(RootFs::new(tree.root()).unwrap());
    cx.home = Some(HOME.into());
    cx
}

/// `(kind, severity, session, first evidence "path[:line]")` of a check's
/// findings.
fn found(tree: &TempTree, check: &dyn Check) -> Vec<(String, Severity, Session, String)> {
    check
        .run(&context(tree))
        .unwrap()
        .into_iter()
        .map(|f| {
            assert_eq!(f.sessions.len(), 1, "{f:#?}");
            let first = &f.evidence[0];
            let place = match first.line {
                Some(line) => format!("{}:{line}", first.path.as_deref().unwrap()),
                None => first.path.clone().unwrap(),
            };
            (
                first.note.clone().unwrap(),
                f.severity,
                f.sessions[0],
                place,
            )
        })
        .collect()
}

fn kinds(tree: &TempTree, check: &dyn Check) -> Vec<(String, Session)> {
    found(tree, check)
        .into_iter()
        .map(|(kind, _, session, _)| (kind, session))
        .collect()
}

fn k(kind: &str, session: Session) -> (String, Session) {
    (kind.to_owned(), session)
}

const POWER_ACTION: &str = "/org/gnome/settings-daemon/plugins/power/power-button-action";
const LOGIND_CONFIG: &str = "/etc/systemd/logind.conf";
const SLEEP_CONFIG: &str = "/etc/systemd/sleep.conf";
const MACHINE_INFO: &str = "/etc/machine-info";
const POWERD_PROGRAM: &str = "/usr/bin/regolith-powerd";
const KEY_BINDINGS: &str = "/fixture/user/.config/regolith3/sway/config.d/90_keys";
const X11_SESSION: &str = "/usr/share/gnome-session/sessions/regolith-x11.session";

fn media_keys(tree: &TempTree) {
    tree.file(
        X11_SESSION,
        "[GNOME Session]\nName=Regolith\nRequiredComponents=org.gnome.SettingsDaemon.MediaKeys;gnome-flashback;regolith-x11;\n",
    );
}

fn current_powerd(tree: &TempTree) {
    tree.file(
        POWERD_PROGRAM,
        "#!/bin/sh\n# nop regolith-powerd power-key\nexit 0\n",
    );
}

fn power_action(tree: &TempTree, value: &str) {
    user_values(tree, &[(POWER_ACTION, Value::String(value.into()))]);
}

#[test]
fn powerd_replaces_plain_bindings_and_only_current_powerd_replaces_locked_ones() {
    let tree = fresh();
    tree.file(
        "/etc/regolith/sway/config",
        "bindsym XF86PowerOff nop vendor\ninclude $HOME/.config/regolith3/sway/config.d/*\n",
    )
    .file(
        KEY_BINDINGS,
        "bindsym XF86PowerOff nop replaced\nbindsym xf86poweroff nop user\nbindsym --locked XF86PowerOff nop locked\nbindsym Ctrl+XF86PowerOff nop keep\n",
    );
    for (value, effect) in [
        ("suspend", "runs systemctl suspend"),
        ("hibernate", "runs systemctl hibernate"),
        ("interactive", "opens the shutdown confirmation prompt"),
        ("nothing", "has no effect"),
    ] {
        power_action(&tree, value);
        let proposals = PowerBinding.fixes(&context(&tree)).unwrap();
        let [plain, locked] = proposals.as_slice() else {
            panic!("{proposals:?}");
        };
        for (proposal, line, severity, class) in [
            (plain, 2, Severity::Warning, FixClass::Guided),
            (locked, 3, Severity::Info, FixClass::ReportOnly),
        ] {
            let finding = &proposal.finding;
            assert_eq!(finding.sessions, [Session::Sway]);
            assert_eq!(finding.severity, severity);
            assert_eq!(finding.fixes[0].class, class);
            assert!(finding.message.contains(effect), "{finding:?}");
            assert_eq!(finding.evidence[0].path.as_deref(), Some(KEY_BINDINGS));
            assert_eq!(finding.evidence[0].line, Some(line));
            assert_eq!(finding.evidence[1].path.as_deref(), Some(USER_DB));
            assert_eq!(finding.evidence[2].path.as_deref(), Some(POWERD_PROGRAM));
        }
        assert!(matches!(&plain.repair, Repair::Edits(edits) if edits.len() == 1));
        assert_eq!(locked.repair, Repair::None);
    }
    current_powerd(&tree);
    assert_eq!(
        kinds(&tree, &PowerBinding),
        [
            k("power-key-replaced", Session::Sway),
            k("power-key-replaced", Session::Sway)
        ]
    );
    for proposal in PowerBinding.fixes(&context(&tree)).unwrap() {
        assert_eq!(proposal.finding.severity, Severity::Warning);
        assert_eq!(proposal.finding.fixes[0].class, FixClass::Guided);
    }
    power_action(&tree, "invalid");
    assert_eq!(kinds(&tree, &PowerBinding), []);
    power_action(&tree, "shutdown");
    assert_eq!(kinds(&tree, &PowerBinding), []);
    power_action(&tree, "interactive");
    std::fs::remove_file(tree.path(KEY_BINDINGS)).unwrap();
    let proposals = PowerBinding.fixes(&context(&tree)).unwrap();
    let [vendor] = proposals.as_slice() else {
        panic!("{proposals:?}");
    };
    assert_eq!(vendor.finding.severity, Severity::Warning);
    assert_eq!(vendor.finding.fixes[0].class, FixClass::ReportOnly);
    assert_eq!(vendor.repair, Repair::None);
}

#[test]
fn a_powerd_unit_that_cannot_start_cannot_replace_bindings() {
    let tree = fresh();
    tree.file(KEY_BINDINGS, "bindsym XF86PowerOff nop user\n");
    assert_eq!(
        kinds(&tree, &PowerBinding),
        [k("power-key-replaced", Session::Sway)]
    );
    std::fs::remove_file(tree.path(POWERD_LINK)).unwrap();
    assert_eq!(kinds(&tree, &PowerBinding), []);
    tree.link(
        POWERD_LINK,
        "/usr/lib/systemd/user/regolith-init-powerd.service",
    );
    std::fs::remove_file(tree.path(POWERD_PROGRAM)).unwrap();
    assert_eq!(kinds(&tree, &PowerBinding), []);
    program(&tree, POWERD_PROGRAM);
    tree.link(
        "/etc/systemd/user/regolith-init-powerd.service",
        "/dev/null",
    );
    assert_eq!(kinds(&tree, &PowerBinding), []);
}

#[test]
fn sleep_policy_reports_each_handlers_consequence_and_effective_assignment() {
    for (action, permission) in [
        ("suspend", "AllowSuspend"),
        ("hibernate", "AllowHibernation"),
    ] {
        let tree = fresh();
        media_keys(&tree);
        power_action(&tree, action);
        let dropin = "/etc/systemd/sleep.conf.d/20-local.conf";
        tree.file(SLEEP_CONFIG, format!("[Sleep]\n{permission}=yes\n"));
        for value in ["no", "false", "off", "0"] {
            tree.file(
                dropin,
                format!("[Sleep]\n{permission}={value}\n{permission}=invalid\n"),
            );
            assert_eq!(
                found(&tree, &BlockedPowerAction),
                [
                    (
                        "power-key-sleep-fallback".into(),
                        Severity::Info,
                        Session::I3,
                        format!("{dropin}:2")
                    ),
                    (
                        "power-key-sleep-blocked".into(),
                        Severity::Error,
                        Session::Sway,
                        format!("{dropin}:2")
                    ),
                ]
            );
        }
        tree.file(SLEEP_CONFIG, format!("[Sleep]\n{permission}=no\n"));
        tree.file(dropin, format!("[Sleep]\n{permission}=true\n"));
        assert_eq!(kinds(&tree, &BlockedPowerAction), []);
        std::fs::remove_file(tree.path(dropin)).unwrap();
        current_powerd(&tree);
        let findings = BlockedPowerAction.run(&context(&tree)).unwrap();
        let [x11, sway] = findings.as_slice() else {
            panic!("{findings:?}");
        };
        assert!(
            x11.message
                .contains("Media-keys requests the end-session dialog")
        );
        assert!(
            sway.message
                .contains("Powerd opens the shutdown prompt instead")
        );
        for finding in findings {
            assert_eq!(finding.severity, Severity::Info);
            assert!(finding.message.contains(&format!("{permission}=no")));
            assert_eq!(finding.evidence[0].path.as_deref(), Some(SLEEP_CONFIG));
            assert_eq!(finding.evidence[1].path.as_deref(), Some(USER_DB));
        }
        tree.file(MACHINE_INFO, "CHASSIS=vm\n");
        assert_eq!(kinds(&tree, &BlockedPowerAction), []);
        program(&tree, POWERD_PROGRAM);
        assert_eq!(
            kinds(&tree, &BlockedPowerAction),
            [k("power-key-sleep-blocked", Session::Sway)]
        );
        power_action(&tree, "nothing");
        assert_eq!(kinds(&tree, &BlockedPowerAction), []);
    }
}

#[test]
fn media_keys_requests_the_dialog_only_when_it_owns_the_key() {
    let tree = fresh();
    tree.file(SLEEP_CONFIG, "[Sleep]\nAllowSuspend=no\n");
    for (action, path, line) in [
        ("interactive", X11_SESSION, None),
        ("suspend", SLEEP_CONFIG, Some(2)),
    ] {
        user_values(
            &tree,
            &[
                (POWER_ACTION, Value::String(action.into())),
                (
                    "/org/gnome/gnome-flashback/end-session-dialog",
                    Value::Bool(false),
                ),
            ],
        );
        current_powerd(&tree);
        std::fs::remove_file(tree.path(POWERD_LINK)).unwrap();
        assert_eq!(kinds(&tree, &BlockedPowerAction), []);
        let without_media_keys = std::fs::read(tree.path(X11_SESSION)).unwrap();
        media_keys(&tree);
        let findings = BlockedPowerAction.run(&context(&tree)).unwrap();
        let [finding] = findings.as_slice() else {
            panic!("{findings:?}");
        };
        assert_eq!(finding.sessions, [Session::I3]);
        assert_eq!(finding.severity, Severity::Error);
        assert_eq!(
            finding.evidence[0].note.as_deref(),
            Some("power-key-dialog-disabled")
        );
        assert_eq!(finding.evidence[0].path.as_deref(), Some(path));
        assert_eq!(finding.evidence[0].line, line);
        assert_eq!(finding.evidence[2].path.as_deref(), Some(USER_DB));
        assert!(
            finding.evidence[2]
                .note
                .as_deref()
                .unwrap()
                .contains("end-session-dialog = false")
        );
        tree.file(X11_SESSION, without_media_keys).link(
            POWERD_LINK,
            "/usr/lib/systemd/user/regolith-init-powerd.service",
        );
    }
}

#[test]
fn logind_uses_the_session_inhibitors_for_all_six_key_settings() {
    let tree = fresh();
    media_keys(&tree);
    let settings = [
        "HandlePowerKey=halt",
        "HandlePowerKeyLongPress=lock",
        "HandleSuspendKey=ignore",
        "HandleSuspendKeyLongPress=halt",
        "HandleHibernateKey=suspend",
        "HandleHibernateKeyLongPress=poweroff",
    ];
    tree.file(LOGIND_CONFIG, format!("[Login]\n{}\n", settings.join("\n")));
    for count in [2, 1] {
        let findings = LogindKeys.run(&context(&tree)).unwrap();
        assert_eq!(findings.len(), count, "{findings:?}");
        for (finding, (session, settings)) in findings.iter().zip([
            (Session::I3, settings.as_slice()),
            (Session::Sway, &settings[..2]),
        ]) {
            assert_eq!(finding.sessions, [session]);
            assert_eq!(finding.severity, Severity::Info);
            assert!(finding.message.ends_with(&settings.join(", ")));
            assert_eq!(finding.evidence.len(), settings.len());
            for (offset, evidence) in finding.evidence.iter().enumerate() {
                assert_eq!(evidence.path.as_deref(), Some(LOGIND_CONFIG));
                assert_eq!(evidence.line, Some(offset as u32 + 2));
            }
        }
        if count == 2 {
            std::fs::remove_file(tree.path(POWERD_LINK)).unwrap();
        }
    }
}

#[test]
fn sway_bindings_and_logind_can_both_handle_short_presses() {
    for (key, setting, default) in [
        ("XF86PowerOff", "HandlePowerKey", "poweroff"),
        ("XF86Sleep", "HandleSuspendKey", "suspend"),
        ("XF86Suspend", "HandleHibernateKey", "hibernate"),
    ] {
        let tree = fresh();
        std::fs::remove_file(tree.path(POWERD_LINK)).unwrap();
        tree.file(
            KEY_BINDINGS,
            format!("# custom keys\nbindsym {key} nop user\n"),
        );
        for (value, evidence_count) in [(default, 1), ("halt", 2)] {
            let findings = LogindKeys.run(&context(&tree)).unwrap();
            let [finding] = findings.as_slice() else {
                panic!("{findings:?}");
            };
            assert_eq!(finding.sessions, [Session::Sway]);
            assert_eq!(finding.severity, Severity::Warning);
            assert!(finding.message.contains(&format!("{setting}={value}")));
            assert_eq!(finding.evidence.len(), evidence_count);
            assert_eq!(finding.evidence[0].path.as_deref(), Some(KEY_BINDINGS));
            assert_eq!(finding.evidence[0].line, Some(2));
            if let Some(evidence) = finding.evidence.get(1) {
                assert_eq!(evidence.path.as_deref(), Some(LOGIND_CONFIG));
                assert_eq!(evidence.line, Some(2));
            }
            tree.file(LOGIND_CONFIG, format!("[Login]\n{setting}=halt\n"));
        }
        tree.file(LOGIND_CONFIG, format!("[Login]\n{setting}=ignore\n"));
        assert_eq!(kinds(&tree, &LogindKeys), []);
    }
}

#[test]
fn only_classic_powerd_uses_the_configured_action_for_vm_shutdown() {
    let tree = fresh();
    for chassis in ["vm", "'vm'", "\"vm\""] {
        tree.file(
            MACHINE_INFO,
            format!("# CHASSIS=vm\nCHASSIS=server\nCHASSIS={chassis}\nCHASSIS=\"invalid\n"),
        );
        assert_eq!(
            found(&tree, &VmShutdown),
            [(
                "vm-shutdown-uses-power-key-action".into(),
                Severity::Info,
                Session::Sway,
                format!("{MACHINE_INFO}:3")
            )]
        );
    }
    tree.file(MACHINE_INFO, "CHASSIS=vm\nCHASSIS=desktop\n");
    assert_eq!(kinds(&tree, &VmShutdown), []);
    tree.file(MACHINE_INFO, "CHASSIS=vm\n");
    power_action(&tree, "nothing");
    assert_eq!(kinds(&tree, &VmShutdown), []);
    power_action(&tree, "interactive");
    current_powerd(&tree);
    assert_eq!(kinds(&tree, &VmShutdown), []);
    program(&tree, POWERD_PROGRAM);
    std::fs::remove_file(tree.path("/usr/share/wayland-sessions/regolith-wayland.desktop"))
        .unwrap();
    std::fs::remove_file(tree.path("/usr/share/gnome-session/sessions/regolith-wayland.session"))
        .unwrap();
    tree.file(
        "/var/lib/dpkg/status",
        "Package: regolith-session-flashback\nStatus: install ok installed\nVersion: 1\n",
    );
    assert_eq!(kinds(&tree, &VmShutdown), []);
    assert_eq!(kinds(&tree, &PowerBinding), []);
}

#[test]
fn lid_reader_keeps_the_last_valid_action_and_its_location() {
    let tree = fresh();
    tree.file(
        LOGIND_CONFIG,
        "[Login]\nHandleLidSwitch=lock\nHandleLidSwitch=invalid\n",
    );
    let lid = logind::read(&context(&tree).fs).unwrap();
    let (action, assignment) = lid.action(logind::LID);
    assert_eq!(action, "lock");
    let assignment = assignment.unwrap();
    assert_eq!(
        (assignment.path.as_str(), assignment.line),
        (LOGIND_CONFIG, 2)
    );
}

#[test]
fn power_key_checks_report_unreadable_inputs_only_when_they_need_them() {
    let tree = fresh();
    tree.file(KEY_BINDINGS, "bindsym XF86PowerOff nop user\n")
        .link(MACHINE_INFO, MACHINE_INFO);
    let failed_at = |check: &dyn Check, path: &str| {
        let error = check.run(&context(&tree)).unwrap_err().to_string();
        assert!(error.contains(path), "{error}");
        assert!(
            error.contains("too many levels of symbolic links"),
            "{error}"
        );
    };
    failed_at(&VmShutdown, MACHINE_INFO);
    assert_eq!(
        kinds(&tree, &PowerBinding),
        [k("power-key-replaced", Session::Sway)]
    );
    std::fs::remove_file(tree.path(MACHINE_INFO)).unwrap();

    std::fs::remove_file(tree.path(POWERD_PROGRAM)).unwrap();
    tree.link(POWERD_PROGRAM, POWERD_PROGRAM);
    program(&tree, "/usr/local/bin/regolith-powerd");
    unit(&tree, POWERD_UNIT, "/usr/local/bin/regolith-powerd");
    failed_at(&PowerBinding, POWERD_PROGRAM);
    assert_eq!(kinds(&tree, &LogindKeys), []);

    let service = "/etc/systemd/user/regolith-init-powerd.service";
    tree.link(service, service);
    failed_at(&PowerBinding, service);
}

#[test]
fn infos_match_the_docs() {
    for check in checks() {
        let info = check.info();
        let doc = crate::docs::doc(info.id).unwrap();
        assert!(
            doc.starts_with(&format!("# {}: {}\n", info.id, info.title)),
            "{}",
            info.id
        );
        let class = match info.fix_class {
            FixClass::ReportOnly => "| Fix class | report-only |",
            FixClass::Guided => "| Fix class | guided |",
            FixClass::Auto => "| Fix class | auto |",
        };
        assert!(doc.contains(class), "{}: {class}", info.id);
        assert!(doc.contains("| Status | implemented |"), "{}", info.id);
    }
    let ids: Vec<String> = checks().iter().map(|c| c.info().id.to_string()).collect();
    assert_eq!(
        ids,
        [
            "PWR-004", "PWR-005", "PWR-006", "PWR-007", "PWR-008", "PWR-009", "PWR-010", "PWR-011",
            "PWR-012", "PWR-013", "PWR-014", "PWR-015", "PWR-016", "PWR-017", "PWR-018", "PWR-019",
            "PWR-020", "PWR-021", "PWR-022", "PWR-023", "PWR-024", "PWR-025",
        ]
    );
}

#[test]
fn a_fresh_install_has_nothing_to_report() {
    let tree = fresh();
    let proxy = "org.gnome.SettingsDaemon.ScreensaverProxy";
    program(&tree, "/usr/bin/gnome-session");
    program(&tree, "/usr/libexec/gsd-screensaver-proxy");
    unit(
        &tree,
        &format!("{proxy}.service"),
        "/usr/libexec/gsd-screensaver-proxy",
    );
    tree.file(&format!("{UNITS}/{proxy}.target"), "[Unit]\n");
    for (session, components) in [
        (
            "regolith-x11",
            "org.gnome.SettingsDaemon.Power;gnome-flashback;regolith-x11;",
        ),
        ("regolith-wayland", "regolith-wayland;"),
    ] {
        tree.file(
            &format!("/usr/share/gnome-session/sessions/{session}.session"),
            format!("[GNOME Session]\nName=Regolith\nRequiredComponents={components}{proxy};\n"),
        )
        .file(
            &format!("{UNITS}/gnome-session@{session}.target.d/50-proxy.conf"),
            format!("[Unit]\nWants={proxy}.target\n"),
        );
    }
    for check in checks() {
        assert_eq!(found(&tree, check.as_ref()), [], "{}", check.info().id);
    }
    // Without a home, too.
    let cx = Context::new(RootFs::new(tree.root()).unwrap());
    for check in checks() {
        assert!(check.run(&cx).unwrap().is_empty());
    }
    // Without any settings schema nothing asks for idle suspend or a lock,
    // even with no daemon at all.
    std::fs::remove_file(tree.path(&format!("{SCHEMAS}/power.gschema.xml"))).unwrap();
    std::fs::remove_file(tree.path("/usr/bin/regolith-powerd")).unwrap();
    std::fs::remove_file(tree.path("/usr/libexec/gsd-power")).unwrap();
    assert_eq!(kinds(&tree, &SleepNotDone), []);
}

#[test]
fn a_fatal_file_stops_regolith_swayidle() {
    let tree = fresh();
    tree.file(
        CONFIG,
        "timeout 600 \"notify-send x\"\nbefore-slep \"swaylock -f\"\nlock\n",
    );
    let findings = IdleTwice.run(&context(&tree)).unwrap();
    assert_eq!(findings.len(), 1);
    let f = &findings[0];
    assert_eq!(f.severity, Severity::Error);
    assert_eq!(f.sessions, [Session::Sway]);
    assert_eq!(f.evidence.len(), 1);
    assert_eq!(f.evidence[0].path.as_deref(), Some(CONFIG));
    assert_eq!(f.evidence[0].line, Some(2));
    assert_eq!(f.evidence[0].note.as_deref(), Some("config-fatal"));
    assert!(f.message.contains("before-slep"), "{}", f.message);
    // Nothing idles in sway now, and PWR-005 leaves sway alone.
    tree.file(
        "/etc/systemd/logind.conf.d/x.conf",
        "[Login]\nHandleLidSwitch=ignore\n",
    );
    assert_eq!(kinds(&tree, &SleepNotDone), []);
}

#[test]
fn replacing_and_adding_files() {
    let tree = fresh();
    tree.file(
        CONFIG,
        "# mine\n\ntimeout 0 \"x\"\ntimeout 600 \"notify-send idle\"\nbefore-sleep \"swaylock -f\"\n",
    );
    let findings = IdleTwice.run(&context(&tree)).unwrap();
    assert_eq!(findings.len(), 1);
    let f = &findings[0];
    assert_eq!(f.severity, Severity::Warning);
    let lines: Vec<Option<u32>> = f.evidence.iter().map(|e| e.line).collect();
    assert_eq!(lines, [Some(4), Some(5)]);
    assert_eq!(f.evidence[0].note.as_deref(), Some("config-replaces"));
    // The file replaces before-sleep: no sway lock judgment, even with the
    // lock screen disabled.
    user_values(
        &tree,
        &[(
            "/org/gnome/desktop/lockdown/disable-lock-screen",
            Value::Bool(true),
        )],
    );
    assert_eq!(
        kinds(&tree, &SleepNotDone),
        [k("lock-before-sleep", Session::I3)]
    );

    let tree = fresh();
    tree.file(DOT_CONFIG, "t 600 \"x\"\nunlock \"y\"\n");
    assert_eq!(
        found(&tree, &IdleTwice),
        [(
            "config-adds".to_owned(),
            Severity::Info,
            Session::Sway,
            format!("{DOT_CONFIG}:1")
        )]
    );
    // Only the first readable file counts.
    tree.file(CONFIG, "lo \"swaylock -f\"\n");
    assert_eq!(
        found(&tree, &IdleTwice),
        [(
            "config-replaces".to_owned(),
            Severity::Warning,
            Session::Sway,
            format!("{CONFIG}:1")
        )]
    );
    // An unreadable file is skipped.
    std::fs::set_permissions(tree.path(CONFIG), std::fs::Permissions::from_mode(0o000)).unwrap();
    assert_eq!(kinds(&tree, &IdleTwice), [k("config-adds", Session::Sway)]);
    std::fs::set_permissions(tree.path(CONFIG), std::fs::Permissions::from_mode(0o644)).unwrap();
}

#[test]
fn xdg_config_home_from_the_session_scope() {
    let tree = fresh();
    tree.file(
        "/fixture/user/.config/environment.d/10-dots.conf",
        "XDG_CONFIG_HOME=/fixture/user/dots\n",
    )
    .file("/fixture/user/dots/swayidle/config", "timeout 600 \"x\"\n")
    .file(CONFIG, "lock \"y\"\n");
    assert_eq!(
        found(&tree, &IdleTwice),
        [(
            "config-adds".to_owned(),
            Severity::Info,
            Session::Sway,
            "/fixture/user/dots/swayidle/config:1".to_owned()
        )]
    );
    // A relative value is taken from the home.
    tree.file(
        "/fixture/user/.config/environment.d/10-dots.conf",
        "XDG_CONFIG_HOME=dots\n",
    );
    assert_eq!(kinds(&tree, &IdleTwice), [k("config-adds", Session::Sway)]);
}

#[test]
fn files_count_only_while_regolith_swayidle_reads_them() {
    type Change = fn(&TempTree);
    let cases: [(&str, Change); 5] = [
        ("not installed", |t| {
            t.file(
                "/var/lib/dpkg/status",
                "Package: regolith-session-flashback\nStatus: install ok installed\nVersion: 1\n\nPackage: regolith-session-sway\nStatus: install ok installed\nVersion: 1\n",
            );
        }),
        ("masked in the home", |t| {
            t.link(
                "/fixture/user/.config/systemd/user/regolith-init-powerd.service",
                "/dev/null",
            );
        }),
        ("masked by an empty file", |t| {
            t.file("/etc/systemd/user/regolith-init-powerd.service", "");
        }),
        ("no wants link", |t| {
            std::fs::remove_file(t.path(POWERD_LINK)).unwrap();
        }),
        ("no program", |t| {
            std::fs::remove_file(t.path("/usr/bin/regolith-powerd")).unwrap();
        }),
    ];
    for (name, change) in cases {
        let tree = fresh();
        tree.file(CONFIG, "before-sleep \"swaylock -f\"\n");
        change(&tree);
        assert_eq!(kinds(&tree, &IdleTwice), [], "{name}");
        // Nothing idles or locks in sway, and logind has the sway lid.
        assert_eq!(
            kinds(&tree, &SleepNotDone),
            [
                k("idle-suspend", Session::Sway),
                k("lock-before-sleep", Session::Sway)
            ],
            "{name}"
        );
    }
    // A dangling wants link breaks the chain; so does one to another name.
    let tree = fresh();
    std::fs::remove_file(tree.path(POWERD_LINK)).unwrap();
    tree.link(POWERD_LINK, "/usr/lib/systemd/user/missing.service");
    let findings = SleepNotDone.run(&context(&tree)).unwrap();
    let last = findings[0].evidence.last().unwrap();
    assert_eq!((last.path.as_deref(), last.line), (Some(POWERD_LINK), None));
    std::fs::remove_file(tree.path(POWERD_LINK)).unwrap();
    tree.link(POWERD_LINK, "/usr/lib/systemd/user/gnome-flashback.service");
    assert_eq!(kinds(&tree, &SleepNotDone).len(), 2);
}

#[test]
fn the_own_file_unit_of_the_newer_powerd() {
    let own = "/usr/bin/swayidle -w -C %t/regolith-powerd/swayidle.conf";
    // With -C the default file is not read; idle and lock are the daemon's.
    let tree = fresh();
    tree.file(CONFIG, "before-slep x\n");
    unit(&tree, "regolith-swayidle.service", own);
    assert_eq!(kinds(&tree, &IdleTwice), []);
    assert_eq!(kinds(&tree, &SleepNotDone), []);
    // Without -C it reads the default file as the direct start does.
    unit(&tree, "regolith-swayidle.service", "/usr/bin/swayidle -w");
    assert_eq!(kinds(&tree, &IdleTwice), [k("config-fatal", Session::Sway)]);
    // A mask first: Regolith's swayidle does not run, the lid stays the
    // daemon's.
    unit(&tree, "regolith-swayidle.service", own);
    tree.link(
        "/fixture/user/.config/systemd/user/regolith-swayidle.service",
        "/dev/null",
    );
    assert_eq!(kinds(&tree, &IdleTwice), []);
    assert_eq!(
        kinds(&tree, &SleepNotDone),
        [
            k("idle-suspend", Session::Sway),
            k("lock-before-sleep", Session::Sway)
        ]
    );
    tree.file(
        "/etc/systemd/logind.conf.d/x.conf",
        "[Login]\nHandleLidSwitch=ignore\n",
    );
    assert_eq!(kinds(&tree, &LogindLid), [k("lid-no-sleep", Session::I3)]);
    // A lone mask on the stable build changes nothing.
    let tree = fresh();
    tree.file(CONFIG, "before-slep x\n");
    tree.link("/etc/systemd/user/regolith-swayidle.service", "/dev/null");
    assert_eq!(kinds(&tree, &IdleTwice), [k("config-fatal", Session::Sway)]);
}

#[test]
fn second_idle_programs() {
    let tree = fresh();
    tree.file(
        "/fixture/user/.config/regolith3/sway/config.d/90_idle",
        "exec swayidle -w timeout 1200 'systemctl suspend'\nexec sh -c 'swayidle -w'\n",
    )
    .file(CONFIG, "timeout 600 \"x\"\n");
    let findings = IdleTwice.run(&context(&tree)).unwrap();
    let second: Vec<_> = findings
        .iter()
        .filter(|f| f.evidence[0].note.as_deref() == Some("second-instance"))
        .collect();
    assert_eq!(second.len(), 1, "{findings:#?}");
    let paths: Vec<_> = second[0]
        .evidence
        .iter()
        .map(|e| (e.path.as_deref().unwrap(), e.line))
        .collect();
    assert_eq!(
        paths,
        [
            (
                "/fixture/user/.config/regolith3/sway/config.d/90_idle",
                Some(1)
            ),
            (CONFIG, None)
        ]
    );
    // With the daemon gone the second swayidle is the sway idle handler.
    let tree = fresh();
    tree.file(
        "/fixture/user/.config/regolith3/sway/config.d/90_idle",
        "exec swayidle -w timeout 1200 'systemctl suspend' before-sleep 'swaylock -f'\n",
    );
    std::fs::remove_file(tree.path(POWERD_LINK)).unwrap();
    assert_eq!(kinds(&tree, &IdleTwice), []);
    assert_eq!(kinds(&tree, &SleepNotDone), []);
    // An i3 locker next to gnome-flashback's screensaver.
    let tree = fresh();
    tree.file(
        "/fixture/user/.config/regolith3/i3/config.d/90_lock",
        "exec --no-startup-id xss-lock -- i3lock\n",
    )
    .file(
        "/fixture/user/.config/autostart/xautolock.desktop",
        "[Desktop Entry]\nType=Application\nName=x\nExec=xautolock -time 5\n",
    );
    assert_eq!(
        found(&tree, &IdleTwice),
        [
            (
                "second-instance".to_owned(),
                Severity::Warning,
                Session::I3,
                "/fixture/user/.config/regolith3/i3/config.d/90_lock:1".to_owned()
            ),
            (
                "second-instance".to_owned(),
                Severity::Warning,
                Session::I3,
                "/fixture/user/.config/autostart/xautolock.desktop:4".to_owned()
            ),
        ]
    );
    user_values(
        &tree,
        &[("/org/gnome/gnome-flashback/screensaver", Value::Bool(false))],
    );
    assert_eq!(kinds(&tree, &IdleTwice), []);
}

#[test]
fn idle_suspend_in_i3() {
    let tree = fresh();
    std::fs::remove_file(tree.path("/usr/libexec/gsd-power")).unwrap();
    let findings = SleepNotDone.run(&context(&tree)).unwrap();
    assert_eq!(findings.len(), 1);
    let f = &findings[0];
    assert_eq!(f.sessions, [Session::I3]);
    assert_eq!(f.evidence[0].note.as_deref(), Some("idle-suspend"));
    let last = f.evidence.last().unwrap();
    assert_eq!(
        (last.path.as_deref(), last.line),
        (
            Some("/usr/lib/systemd/user/org.gnome.SettingsDaemon.Power.service"),
            Some(5)
        )
    );
    let fix = f.fixes[0].summary.to_lowercase();
    assert!(fix.contains("ac") && fix.contains("battery"), "{fix}");
    // The idle monitor's Wants= line is missing.
    let tree = fresh();
    tree.file(DROPIN, "[Unit]\nWants=gnome-flashback.target\n");
    let found = found(&tree, &SleepNotDone);
    assert_eq!(found.len(), 1);
    // The unit is missing: cited at the Wants= line.
    let tree = fresh();
    std::fs::remove_file(tree.path(&format!("{UNITS}/gnome-flashback-idle-monitor.service")))
        .unwrap();
    let f = &SleepNotDone.run(&context(&tree)).unwrap()[0];
    let last = f.evidence.last().unwrap();
    assert_eq!((last.path.as_deref(), last.line), (Some(DROPIN), Some(3)));
    // Never asked for: nothing.
    let tree = fresh();
    std::fs::remove_file(tree.path("/usr/libexec/gsd-power")).unwrap();
    user_values(
        &tree,
        &[
            (
                "/org/gnome/settings-daemon/plugins/power/sleep-inactive-ac-type",
                Value::String("nothing".into()),
            ),
            (
                "/org/gnome/settings-daemon/plugins/power/sleep-inactive-battery-timeout",
                Value::Int32(0),
            ),
        ],
    );
    assert_eq!(kinds(&tree, &SleepNotDone), []);
}

#[test]
fn the_lock_before_sleep() {
    let tree = fresh();
    user_values(
        &tree,
        &[(
            "/org/gnome/desktop/screensaver/lock-enabled",
            Value::Bool(false),
        )],
    );
    assert_eq!(
        kinds(&tree, &SleepNotDone),
        [k("lock-before-sleep", Session::I3)]
    );
    let tree = fresh();
    user_values(
        &tree,
        &[(
            "/org/gnome/desktop/screensaver/ubuntu-lock-on-suspend",
            Value::Bool(false),
        )],
    );
    assert_eq!(
        found(&tree, &SleepNotDone),
        [(
            "lock-before-sleep-unasked".to_owned(),
            Severity::Info,
            Session::I3,
            USER_DB.to_owned()
        )]
    );
    // No PAM file, or a link to a regular one.
    let tree = fresh();
    std::fs::remove_file(tree.path("/etc/pam.d/gnome-flashback")).unwrap();
    assert_eq!(
        kinds(&tree, &SleepNotDone),
        [k("lock-before-sleep", Session::I3)]
    );
    tree.file("/etc/pam.d/other", "x\n")
        .link("/etc/pam.d/gnome-flashback", "other");
    assert_eq!(kinds(&tree, &SleepNotDone), []);
    // A powerd before 0.8.0 always locked: no sway judgment.
    let tree = fresh();
    tree.file(
        "/var/lib/dpkg/status",
        "Package: regolith-session-flashback\nStatus: install ok installed\nVersion: 1\n\nPackage: regolith-session-sway\nStatus: install ok installed\nVersion: 1\n\nPackage: regolith-powerd\nStatus: install ok installed\nVersion: 0.7.0-1regolith-resolute\n",
    );
    user_values(
        &tree,
        &[(
            "/org/gnome/desktop/lockdown/disable-lock-screen",
            Value::Bool(true),
        )],
    );
    assert_eq!(
        kinds(&tree, &SleepNotDone),
        [k("lock-before-sleep", Session::I3)]
    );
}

#[test]
fn logind_layering() {
    let tree = fresh();
    tree.file(
        "/usr/lib/systemd/logind.conf.d/10-vendor.conf",
        "[Login]\nHandleLidSwitch=lock\n",
    )
    .file(
        "/etc/systemd/logind.conf.d/05-early.conf",
        "[Login]\nHandleLidSwitch=suspend\n",
    )
    .file(
        "/usr/lib/systemd/logind.conf.d/50-same.conf",
        "[Login]\nHandleLidSwitchExternalPower=ignore\n",
    )
    .file(
        "/etc/systemd/logind.conf.d/60-bogus.conf",
        "[Login]\nHandleLidSwitchExternalPower=bogus\n[Other]\nHandleLidSwitchDocked=suspend\n",
    );
    assert_eq!(
        found(&tree, &LogindLid),
        [
            (
                "lid-no-sleep".to_owned(),
                Severity::Warning,
                Session::I3,
                "/usr/lib/systemd/logind.conf.d/10-vendor.conf:2".to_owned()
            ),
            (
                "lid-no-sleep-ac".to_owned(),
                Severity::Info,
                Session::I3,
                "/usr/lib/systemd/logind.conf.d/50-same.conf:2".to_owned()
            ),
        ]
    );
    // A same-name file higher up replaces it; a /dev/null link masks it.
    tree.file(
        "/etc/systemd/logind.conf.d/50-same.conf",
        "[Login]\nHandleLidSwitchExternalPower=suspend\n",
    )
    .link("/etc/systemd/logind.conf.d/10-vendor.conf", "/dev/null");
    assert_eq!(kinds(&tree, &LogindLid), []);
    // The docked case: gsd-power holds the lid in i3, nothing in sway
    // without the daemon.
    tree.file(
        "/etc/systemd/logind.conf",
        "[Login]\nHandleLidSwitchDocked=suspend\n",
    );
    assert_eq!(kinds(&tree, &LogindLid), []);
    std::fs::remove_file(tree.path("/usr/libexec/gsd-power")).unwrap();
    std::fs::remove_file(tree.path(POWERD_LINK)).unwrap();
    assert_eq!(
        found(&tree, &LogindLid),
        [
            (
                "lid-docked-sleeps".to_owned(),
                Severity::Warning,
                Session::I3,
                "/etc/systemd/logind.conf:2".to_owned()
            ),
            (
                "lid-docked-sleeps".to_owned(),
                Severity::Warning,
                Session::Sway,
                "/etc/systemd/logind.conf:2".to_owned()
            ),
        ]
    );
    // The main file: /etc before /usr/lib.
    let tree = fresh();
    tree.file(
        "/usr/lib/systemd/logind.conf",
        "[Login]\nHandleLidSwitch=ignore\n",
    );
    assert_eq!(kinds(&tree, &LogindLid), []);
    std::fs::remove_file(tree.path("/etc/systemd/logind.conf")).unwrap();
    assert_eq!(kinds(&tree, &LogindLid), [k("lid-no-sleep", Session::I3)]);
}

#[test]
fn the_fix_moves_every_home_file() {
    let tree = fresh();
    tree.file(CONFIG, "before-slep x\n")
        .file(DOT_CONFIG, "timeout 600 x\n");
    let proposals = IdleTwice.fixes(&context(&tree)).unwrap();
    assert_eq!(proposals.len(), 1);
    let Repair::Edits(edits) = &proposals[0].repair else {
        panic!("{:?}", proposals[0].repair);
    };
    let moves: Vec<(&str, &str)> = edits
        .iter()
        .map(|e| match &e.edit {
            Edit::Move { to } => (e.path.as_str(), to.as_str()),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(
        moves,
        [
            (CONFIG, "/fixture/user/.config/swayidle/config.disabled"),
            (DOT_CONFIG, "/fixture/user/.swayidle/config.disabled")
        ]
    );
    // Report-only: a file that only adds, and the system file.
    let tree = fresh();
    tree.file(DOT_CONFIG, "timeout 600 x\n");
    assert_eq!(
        IdleTwice.fixes(&context(&tree)).unwrap()[0].repair,
        Repair::None
    );
    let tree = fresh();
    tree.file("/etc/swayidle/config", "before-slep x\n");
    let proposals = IdleTwice.fixes(&context(&tree)).unwrap();
    assert_eq!(proposals[0].repair, Repair::None);
    assert_eq!(proposals[0].finding.fixes[0].class, FixClass::ReportOnly);
}

#[test]
fn swayidle_configuration_errors_name_the_problem_and_offer_to_move_the_file() {
    let tree = fresh();
    for (line, explanation) in [
        ("timeout 10 echo | cat", "the unquoted `|`"),
        ("timeout 10 'unclosed", "unbalanced quote"),
        ("timeout 10", "needs its seconds and a command"),
        ("timeout never x", "\"never\" is not a number of seconds"),
        ("lock", "the command is missing"),
        ("idlehint", "the number of seconds is missing"),
        ("idlehint 10\nidlehint 20", "takes only one idlehint"),
        ("   x bad command", "the line begins with a space"),
    ] {
        tree.file(CONFIG, format!("# custom settings\n{line}\n"));
        let proposals = IdleTwice.fixes(&context(&tree)).unwrap();
        let [proposal] = proposals.as_slice() else {
            panic!("{line}: {proposals:?}");
        };
        let finding = &proposal.finding;
        assert_eq!(finding.id, IdleTwice::ID);
        assert_eq!(finding.severity, Severity::Error);
        assert_eq!(finding.sessions, [Session::Sway]);
        assert!(finding.message.contains(explanation), "{}", finding.message);
        assert_eq!(finding.evidence[0].path.as_deref(), Some(CONFIG));
        assert_eq!(
            finding.evidence[0].line,
            Some(if line.contains('\n') { 3 } else { 2 })
        );
        assert_eq!(finding.fixes[0].class, FixClass::Guided);
        assert!(matches!(&proposal.repair, Repair::Edits(edits) if edits.len() == 1));
    }
}

#[test]
fn only_autostart_entries_with_a_program_count_as_second_lockers() {
    let tree = fresh();
    let file = "/fixture/user/.config/autostart/locker.desktop";
    let desktop = "[Desktop Entry]\nType=Application\nName=Locker\n";
    for command in ["", "Exec=\n", "Exec=notify-send locked\n"] {
        tree.file(file, format!("{desktop}{command}"));
        assert_eq!(kinds(&tree, &IdleTwice), [], "{command:?}");
    }
    tree.file(file, format!("{desktop}Exec=/usr/bin/xss-lock -- i3lock\n"));
    assert_eq!(
        found(&tree, &IdleTwice),
        [(
            "second-instance".into(),
            Severity::Warning,
            Session::I3,
            format!("{file}:4")
        )]
    );
}

#[test]
fn unusable_power_units_name_the_first_service_failure() {
    let tree = fresh();
    tree.file("/dev/null", "")
        .link("/dev/unit-mask", "/dev/null");
    let powerd = format!("{UNITS}/{POWERD_UNIT}");
    let monitor = format!("{UNITS}/{IDLE_MONITOR_UNIT}");
    for (session, path) in [
        (Session::Sway, powerd.as_str()),
        (Session::I3, monitor.as_str()),
    ] {
        let missing = |location: &str, reason: &str| {
            let findings = SleepNotDone.run(&context(&tree)).unwrap();
            let f = findings
                .iter()
                .find(|f| {
                    f.sessions == [session] && f.evidence[0].note.as_deref() == Some("idle-suspend")
                })
                .unwrap_or_else(|| panic!("{location}: {findings:?}"));
            assert_eq!(f.id, SleepNotDone::ID);
            assert_eq!(f.severity, Severity::Warning);
            assert!(
                f.evidence.iter().any(|e| {
                    e.path.as_deref() == Some(location)
                        && e.note.as_deref().is_some_and(|note| note.contains(reason))
                }),
                "{f:?}"
            );
        };
        let original = std::fs::read(tree.path(path)).unwrap();
        std::fs::remove_file(tree.path(path)).unwrap();
        tree.dir(path);
        if session == Session::Sway {
            missing(path, "is not installed");
        } else {
            missing(DROPIN, "is not installed");
        }
        std::fs::remove_dir(tree.path(path)).unwrap();
        tree.link(path, "/dev/unit-mask");
        missing(path, "is masked");
        std::fs::remove_file(tree.path(path)).unwrap();
        tree.file(path, "[Service]\nType=exec\n");
        missing(path, "has no ExecStart= command");
        tree.file(path, original);
    }
    assert_eq!(kinds(&tree, &SleepNotDone), []);
}

#[test]
fn later_target_dropin_resets_idle_monitor_wants_until_a_valid_unit_section_restores_it() {
    let tree = fresh();
    let folder = format!("/etc/systemd/user/{X11_DROPINS}");
    let reset = format!("{folder}/zz-local.conf");
    tree.dir(&format!("{folder}/10-directory.conf"))
        .file(&format!("{folder}/00-ignore.txt"), "ignored")
        .link(&format!("{folder}/session.conf"), "/dev/null")
        .file(&reset, format!("[Unit]\nDescription=test\nWants={IDLE_MONITOR_UNIT}\nWants=  \n[Service]\nWants={IDLE_MONITOR_UNIT}\n"));
    let findings = SleepNotDone.run(&context(&tree)).unwrap();
    let [finding] = findings.as_slice() else {
        panic!("{findings:?}");
    };
    assert_eq!(finding.sessions, [Session::I3]);
    assert_eq!(finding.evidence[0].note.as_deref(), Some("idle-suspend"));
    assert!(finding.evidence.iter().any(|e| {
        e.note
            .as_deref()
            .is_some_and(|note| note.contains("no Wants="))
    }));
    tree.file(
        &reset,
        format!("[Unit]\nWants={IDLE_MONITOR_UNIT} graphical-session.target\n"),
    );
    assert_eq!(kinds(&tree, &SleepNotDone), []);
}

#[test]
fn absent_lock_keys_and_lockdown_explain_missing_sleep_lock() {
    let tree = fresh();
    let schema = format!("{SCHEMAS}/power.gschema.xml");
    let without = |key: &str| {
        SCHEMA_XML
            .lines()
            .filter(|line| !line.contains(key))
            .collect::<Vec<_>>()
            .join("\n")
    };
    tree.file(&schema, without("ubuntu-lock-on-suspend"));
    assert_eq!(kinds(&tree, &SleepNotDone), []);
    tree.file(&schema, without("lock-enabled"));
    let findings = SleepNotDone.run(&context(&tree)).unwrap();
    let [finding] = findings.as_slice() else {
        panic!("{findings:?}");
    };
    assert_eq!(finding.sessions, [Session::I3]);
    assert!(finding.evidence.iter().any(|e| {
        e.note
            .as_deref()
            .is_some_and(|note| note.contains("lock-enabled is not an installed key"))
    }));
    tree.file(&schema, SCHEMA_XML);
    user_values(
        &tree,
        &[(
            "/org/gnome/desktop/lockdown/disable-lock-screen",
            Value::Bool(true),
        )],
    );
    let findings = SleepNotDone.run(&context(&tree)).unwrap();
    assert_eq!(findings.len(), 2, "{findings:?}");
    for finding in &findings {
        assert_eq!(finding.severity, Severity::Warning);
        assert_eq!(
            finding.evidence[0].note.as_deref(),
            Some("lock-before-sleep")
        );
        assert!(finding.evidence.iter().any(|e| {
            e.path.as_deref() == Some(USER_DB)
                && e.note
                    .as_deref()
                    .is_some_and(|note| note.contains("disable-lock-screen = true"))
        }));
    }
}

#[test]
fn no_screensaver_schema_means_no_request_to_lock_before_sleep() {
    let tree = fresh();
    let start = SCHEMA_XML
        .find("  <schema id=\"org.gnome.desktop.screensaver\"")
        .unwrap();
    let end = start + SCHEMA_XML[start..].find("</schema>\n").unwrap() + "</schema>\n".len();
    tree.file(
        &format!("{SCHEMAS}/power.gschema.xml"),
        format!("{}{}", &SCHEMA_XML[..start], &SCHEMA_XML[end..]),
    )
    .file("/etc/pam.d/gnome-flashback", "");
    assert_eq!(kinds(&tree, &SleepNotDone), []);
}

#[test]
fn independent_swayidle_uses_its_own_scope_to_find_the_configuration() {
    let tree = fresh();
    let config = "/fixture/user/.config/regolith3/sway/config.d/90_idle";
    tree.file(config, "exec swayidle -C /etc/other-swayidle.conf\n")
        .file(CONFIG, "before-sleep x\nbefore-sleep y\n");
    let findings = IdleTwice.run(&context(&tree)).unwrap();
    assert_eq!(findings.len(), 2, "{findings:?}");
    assert_eq!(findings[0].message.matches("before-sleep").count(), 1);
    assert_eq!(findings[0].evidence.len(), 2);
    assert_eq!(findings[1].evidence.len(), 1);
    assert_eq!(findings[1].evidence[0].path.as_deref(), Some(config));

    tree.file(config, "exec swayidle -w\n").file(
        "/fixture/user/.profile",
        "export XDG_CONFIG_HOME=$(pick-config)\n",
    );
    let findings = IdleTwice.run(&context(&tree)).unwrap();
    let [duplicate] = findings.as_slice() else {
        panic!("{findings:?}");
    };
    assert_eq!(duplicate.evidence.len(), 1);
    assert_eq!(
        duplicate.evidence[0].note.as_deref(),
        Some("second-instance")
    );
}

#[test]
fn swayidle_config_that_is_a_directory_is_not_diagnosed_as_a_file() {
    let tree = fresh();
    tree.link(CONFIG, "/");
    assert_eq!(kinds(&tree, &IdleTwice), []);
}

#[test]
fn root_session_config_that_the_doctor_cannot_read_is_ignored() {
    let tree = fresh();
    tree.file(CONFIG, "misspelled lock\n");
    let path = tree.path(CONFIG);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
    let mut cx = context(&tree);
    cx.user = Some("root".into());
    let result = IdleTwice.run(&cx).unwrap();
    let readable_by_doctor = std::fs::File::open(&path).is_ok();
    assert_eq!(result.len(), usize::from(readable_by_doctor), "{result:?}");
    if let Some(finding) = result.first() {
        assert_eq!(finding.evidence[0].note.as_deref(), Some("config-fatal"));
    }
}

#[test]
fn logind_ignores_masked_main_file_and_unrecognized_login_lines() {
    let tree = fresh();
    std::fs::remove_file(tree.path("/etc/systemd/logind.conf")).unwrap();
    let dropin = "/etc/systemd/logind.conf.d/20-local.conf";
    tree.link("/etc/systemd/logind.conf", "/dev/null")
        .file(
            "/usr/lib/systemd/logind.conf",
            "[Login]\nHandleLidSwitch=ignore\n",
        )
        .dir("/etc/systemd/logind.conf.d/10-directory.conf")
        .file(
            dropin,
            "[Login]\nnot an assignment\nUnknownKey=ignore\nHandleLidSwitchExternalPower=ignore\n",
        );
    assert_eq!(
        found(&tree, &LogindLid),
        [(
            "lid-no-sleep-ac".into(),
            Severity::Info,
            Session::I3,
            format!("{dropin}:4")
        )]
    );
}

#[test]
fn swayidle_checks_group_and_other_read_bits_when_selecting_config() {
    let tree = fresh();
    let fs = RootFs::new(tree.root()).unwrap();
    let external = "/srv/idle/config";
    let owner_group = std::fs::metadata(tree.root()).unwrap();
    use std::os::unix::fs::MetadataExt;
    let other_uid = if owner_group.uid() == 1 { 2 } else { 1 };
    let other_gid = if owner_group.gid() == 1 { 2 } else { 1 };
    tree.file(external, "lock swaylock\n")
        .link(CONFIG, external)
        .link("/root-config", "/")
        .file(
            "/etc/group",
            format!("idle:x:{}:u\nwrong:x:nan:u\n", owner_group.gid()),
        );
    let mut account = swayidle::account(&fs, "u").unwrap().unwrap();
    assert_eq!(account.gids, [1000, owner_group.gid()]);
    account.uid = other_uid;
    assert!(swayidle::account(&fs, "missing").unwrap().is_none());
    let mode = |bits| {
        std::fs::set_permissions(tree.path(external), std::fs::Permissions::from_mode(bits))
            .unwrap()
    };
    mode(0o040);
    assert!(swayidle::readable(&fs, CONFIG, Some(&account)).unwrap());
    account.gids = vec![other_gid];
    assert!(!swayidle::readable(&fs, CONFIG, Some(&account)).unwrap());
    assert!(swayidle::readable(&fs, CONFIG, None).unwrap());
    mode(0o004);
    assert!(swayidle::readable(&fs, CONFIG, Some(&account)).unwrap());
    assert!(swayidle::readable(&fs, "/root-config", None).unwrap());
    std::fs::set_permissions(
        tree.path("/srv/idle"),
        std::fs::Permissions::from_mode(0o111),
    )
    .unwrap();
    assert!(swayidle::readable(&fs, CONFIG, Some(&account)).unwrap());
    std::fs::set_permissions(
        tree.path("/srv/idle"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
}
