use std::fs::{Permissions, set_permissions};
use std::os::unix::fs::PermissionsExt;

use doctor_core::fix::{Edit, FileEdit, Proposal, Repair};
use doctor_core::gvariant::Value;
use doctor_core::testutil::{Rpm, TempTree, gvdb, rpm_database, variant};
use doctor_core::{Check, CheckError, Finding, FixClass, Session, Severity, rpmdb};

use super::super::fixture::{context, fixes, package, regolith, run};
use super::super::{LoginKeyring, NetworkAgent, NightLight, SshAgent};

const COLOR_TARGET: &str = "org.gnome.SettingsDaemon.Color.target";
const GCR_UNIT: &str = "/usr/lib/systemd/user/gcr-ssh-agent.socket";
const GCR_ENABLE: &str = "/etc/systemd/user/sockets.target.wants/gcr-ssh-agent.socket";
const PAM: &str = "/etc/pam.d/lightdm";
const OO7: &str = "/usr/lib/systemd/user/oo7-daemon.service";
const NM: &str = "/usr/lib/systemd/system/NetworkManager.service";
const COLOR_SERVICE: &str = "/usr/lib/systemd/user/org.gnome.SettingsDaemon.Color.service";
const SECRETS: &str = "/usr/share/dbus-1/services/org.freedesktop.secrets.service";
const SSH_ENV: &str = "/home/user/.config/environment.d/50-agent.conf";
const NM_PARTIAL: &str = "/usr/share/regolith/common/config.d/88_network-manager";

fn fedora(tree: &TempTree, extra: &[Rpm]) {
    let mut packages = vec![
        Rpm::regolith("regolith-session-flashback"),
        Rpm::regolith("regolith-session-sway"),
    ];
    packages.extend_from_slice(extra);
    tree.file("/etc/os-release", "ID=fedora\nVERSION_ID=44\n")
        .file(rpmdb::PATHS[0], rpm_database(&packages));
}

fn assert_file(finding: &Finding, path: &str, line: Option<u32>) {
    assert!(
        finding.evidence.iter().any(|item| {
            item.path.as_deref() == Some(path) && (line.is_none() || item.line == line)
        }),
        "missing evidence at {path}: {finding:?}"
    );
}

fn program(tree: &TempTree, path: &str) {
    tree.file(path, "#!/bin/sh\nexit 0\n");
    set_permissions(tree.path(path), Permissions::from_mode(0o755)).unwrap();
}

fn write_dropin(tree: &TempTree, proposal: &Proposal, path: &str, unit: &str) {
    let bytes = format!("[Unit]\nWants={unit}\n").into_bytes();
    assert_eq!(proposal.finding.fixes[0].class, FixClass::Auto);
    assert_eq!(
        proposal.repair,
        Repair::Edits(vec![FileEdit {
            path: path.into(),
            edit: Edit::Create {
                bytes: bytes.clone(),
            },
        }])
    );
    tree.file(path, bytes);
}

fn color(tree: &TempTree, enabled: bool) {
    tree.file("/usr/share/glib-2.0/schemas/gschemas.compiled", "")
        .file(
        "/usr/share/glib-2.0/schemas/color.gschema.xml",
        format!(
            r#"<schemalist>
  <schema id="org.gnome.settings-daemon.plugins.color" path="/org/gnome/settings-daemon/plugins/color/">
    <key name="night-light-enabled" type="b"><default>{enabled}</default></key>
  </schema>
</schemalist>"#
        ),
    );
}

#[test]
fn night_light_checks_the_setting_and_displayd_version() {
    let tree = regolith(&package("regolith-displayd", "0.6.0~rc1"));
    color(&tree, false);
    assert!(run(&NightLight, &tree).is_empty());
    color(&tree, true);
    let proposals = fixes(&NightLight, &tree);
    let [proposal] = proposals.as_slice() else {
        panic!("expected one Night Light finding: {proposals:?}");
    };
    assert_eq!(proposal.finding.sessions, [Session::Sway]);
    assert!(proposal.finding.message.contains("0.6.0~rc1"));
    assert_eq!(proposal.repair, Repair::None);
}

#[test]
fn night_light_does_not_infer_a_path_for_a_relocatable_schema() {
    let tree = regolith(&package("regolith-displayd", "0.6.0~rc1"));
    tree.file("/usr/share/glib-2.0/schemas/gschemas.compiled", "")
        .file(
            "/usr/share/glib-2.0/schemas/color.gschema.xml",
            r#"<schemalist>
  <schema id="org.gnome.settings-daemon.plugins.color">
    <key name="night-light-enabled" type="b"><default>true</default></key>
  </schema>
</schemalist>"#,
        );
    assert!(run(&NightLight, &tree).is_empty());
}

#[test]
fn night_light_can_start_the_color_target_with_a_dropin() {
    let tree = regolith(&package("regolith-displayd", "0.6.0"));
    color(&tree, true);
    tree.file(
        "/usr/lib/systemd/user/org.gnome.SettingsDaemon.Color.target",
        "[Unit]\nDescription=Color\n",
    )
    .file(
        "/usr/lib/systemd/user/org.gnome.SettingsDaemon.Color.service",
        "[Service]\nExecStart=/usr/libexec/gsd-color\n",
    );
    program(&tree, "/usr/libexec/gsd-color");
    let proposals = fixes(&NightLight, &tree);
    let [proposal] = proposals.as_slice() else {
        panic!("expected one Night Light proposal: {proposals:?}");
    };
    write_dropin(
        &tree,
        proposal,
        "/home/user/.config/systemd/user/gnome-session@regolith-wayland.target.d/gsd-color.conf",
        COLOR_TARGET,
    );
    assert!(run(&NightLight, &tree).is_empty());
}

fn keyring_tree() -> TempTree {
    let tree = regolith("");
    tree.file(
        "/etc/systemd/system/display-manager.service",
        "[Service]\nExecStart=/usr/sbin/lightdm\n",
    )
    .file(
        "/usr/share/dbus-1/services/org.freedesktop.secrets.service",
        "[D-BUS Service]\nName=org.freedesktop.secrets\nExec=/usr/bin/gnome-keyring-daemon\n",
    )
    .file("/usr/lib/security/pam_gnome_keyring.so", "");
    program(&tree, "/usr/sbin/lightdm");
    tree
}

#[test]
fn keyring_advises_a_pam_rule_until_login_unlocks_the_provider() {
    let tree = keyring_tree();
    let proposals = fixes(&LoginKeyring, &tree);
    let [proposal] = proposals.as_slice() else {
        panic!("expected one keyring proposal: {proposals:?}");
    };
    assert_eq!(proposal.finding.severity, Severity::Warning);
    assert!(proposal.finding.message.contains(PAM));
    assert!(proposal.finding.message.contains("pam_gnome_keyring.so"));
    assert_eq!(proposal.repair, Repair::None);
    tree.file(PAM, "auth optional pam_gnome_keyring.so\n");
    assert!(run(&LoginKeyring, &tree).is_empty());
}

#[test]
fn keyring_can_start_the_provider_pam_already_unlocks() {
    let tree = keyring_tree();
    tree.file(PAM, "auth optional pam_oo7.so\n")
        .file("/usr/lib/security/pam_oo7.so", "")
        .file(OO7, "[Service]\nExecStart=/usr/bin/oo7-daemon\n")
        .file(
            "/usr/lib/systemd/user/gnome-session@regolith-x11.target.d/oo7.conf",
            "[Unit]\nWants=oo7-daemon.service\n",
        );
    program(&tree, "/usr/bin/oo7-daemon");
    let proposals = fixes(&LoginKeyring, &tree);
    let [proposal] = proposals.as_slice() else {
        panic!("expected one keyring proposal: {proposals:?}");
    };
    assert_eq!(proposal.finding.sessions, [Session::Sway]);
    assert_eq!(proposal.finding.severity, Severity::Error);
    write_dropin(
        &tree,
        proposal,
        "/home/user/.config/systemd/user/gnome-session@regolith-wayland.target.d/oo7-daemon.conf",
        "oo7-daemon.service",
    );
    assert!(run(&LoginKeyring, &tree).is_empty());
}

#[test]
fn ssh_agent_can_start_gcr_with_a_session_dropin() {
    let tree = regolith("");
    tree.file(GCR_UNIT, "[Socket]\nListenStream=%t/gcr/ssh\n")
        .link(
            "/etc/systemd/user/gnome-session@regolith-x11.target.wants/gcr-ssh-agent.socket",
            GCR_UNIT,
        );
    let proposals = fixes(&SshAgent, &tree);
    let [proposal] = proposals.as_slice() else {
        panic!("expected one SSH agent proposal: {proposals:?}");
    };
    assert_eq!(proposal.finding.sessions, [Session::Sway]);
    write_dropin(
        &tree,
        proposal,
        "/home/user/.config/systemd/user/gnome-session@regolith-wayland.target.d/gcr-ssh-agent.conf",
        "gcr-ssh-agent.socket",
    );
    assert!(run(&SshAgent, &tree).is_empty());
}

#[test]
fn ssh_agent_reports_a_user_mask_with_unmask_guidance() {
    let tree = regolith("");
    tree.file(GCR_UNIT, "[Socket]\nListenStream=%t/gcr/ssh\n")
        .link(GCR_ENABLE, GCR_UNIT);
    assert!(run(&SshAgent, &tree).is_empty());
    tree.link(
        "/home/user/.config/systemd/user/gcr-ssh-agent.socket",
        "/dev/null",
    );
    let proposals = fixes(&SshAgent, &tree);
    assert_eq!(proposals.len(), 2);
    for proposal in proposals {
        assert_eq!(proposal.repair, Repair::None);
        let [fix] = proposal.finding.fixes.as_slice() else {
            panic!("expected unmask guidance: {proposal:?}");
        };
        assert_eq!(fix.class, FixClass::Guided);
        assert!(
            fix.summary
                .contains("systemctl --user unmask gcr-ssh-agent.socket")
        );
    }
}

#[test]
fn network_agent_guides_package_install_only_when_network_manager_starts() {
    let tree = regolith("");
    tree.file(NM, "[Service]\nExecStart=/usr/sbin/NetworkManager\n");
    assert!(run(&NetworkAgent, &tree).is_empty());
    tree.link(
        "/etc/systemd/system/dbus-org.freedesktop.NetworkManager.service",
        NM,
    );
    let findings = run(&NetworkAgent, &tree);
    assert_eq!(findings.len(), 2);
    for finding in findings {
        let [fix] = finding.fixes.as_slice() else {
            panic!("expected package guidance: {finding:?}");
        };
        assert_eq!(fix.class, FixClass::Guided);
        assert!(
            fix.summary
                .contains("apt install regolith-wm-networkmanager")
        );
    }
    tree.file(
        "/etc/regolith/sway/config",
        "exec_always /usr/bin/nm-applet\n",
    );
    let findings = run(&NetworkAgent, &tree);
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].sessions, [Session::I3]);
}

#[test]
fn night_light_explains_which_unit_is_unusable_and_accepts_a_required_component() {
    let tree = regolith(&package("regolith-displayd", "0.6.0"));
    let target = format!("/usr/lib/systemd/user/{COLOR_TARGET}");
    color(&tree, true);
    let finding = &run(&NightLight, &tree)[0];
    assert_eq!(finding.id, NightLight::ID);
    assert!(finding.message.contains(COLOR_TARGET));
    assert_file(finding, &target, None);

    let mask = format!("/home/user/.config/systemd/user/{COLOR_TARGET}");
    tree.link(&mask, "/dev/null");
    let finding = &run(&NightLight, &tree)[0];
    assert_file(finding, &mask, None);
    assert!(finding.fixes[0].summary.contains("systemctl --user unmask"));
    std::fs::remove_file(tree.path(&mask)).unwrap();

    tree.file(&target, "[Unit]\nDescription=Color support\n")
        .file(
            COLOR_SERVICE,
            "[Service]\nExecStart=/usr/libexec/gsd-color\n",
        );
    let proposal = &fixes(&NightLight, &tree)[0];
    assert_eq!(proposal.repair, Repair::None);
    assert!(
        proposal
            .finding
            .evidence
            .iter()
            .any(|item| { item.note.as_deref() == Some("The unit's program is absent") })
    );

    program(&tree, "/usr/libexec/gsd-color");
    tree.file(
        "/usr/share/gnome-session/sessions/regolith-wayland.session",
        "[GNOME Session]\nRequiredComponents=sway;org.gnome.SettingsDaemon.Color;\n",
    );
    assert!(run(&NightLight, &tree).is_empty());
}

#[test]
fn night_light_reports_the_effective_settings_layer_and_rpm_version() {
    const KEY: &str = "/org/gnome/settings-daemon/plugins/color/night-light-enabled";
    let tree = regolith("");
    color(&tree, false);
    let displayd = Rpm {
        version: "0.6.0~rc1".into(),
        ..Rpm::regolith("regolith-displayd")
    };
    fedora(&tree, &[displayd]);
    let user = "/home/user/.config/dconf/user";
    let site = "/etc/dconf/db/site";
    let vendor = "/usr/share/glib-2.0/schemas/20-color.gschema.override";
    tree.file(
        vendor,
        "[org.gnome.settings-daemon.plugins.color]\nnight-light-enabled=true\n",
    )
    .file("/etc/dconf/profile/user", "user-db:user\nsystem-db:site\n");
    for (path, layer) in [
        (vendor, "vendor override"),
        (site, "system dconf"),
        (user, "user dconf"),
    ] {
        if path != vendor {
            tree.file(path, gvdb(&[(KEY, variant(&Value::Bool(true)))], &[]));
        }
        let findings = run(&NightLight, &tree);
        let [finding] = findings.as_slice() else {
            panic!("expected one Night Light warning from {layer}: {findings:?}");
        };
        assert!(finding.message.contains("0.6.0~rc1"));
        assert_file(finding, path, None);
        assert_file(finding, rpmdb::PATHS[0], None);
        assert_eq!(
            finding.evidence[0].note.as_deref(),
            Some(format!("Night Light is enabled by the {layer}").as_str())
        );
    }
    fedora(&tree, &[]);
    let finding = &run(&NightLight, &tree)[0];
    assert!(finding.message.contains("regolith-displayd is missing"));
}

#[test]
fn login_keyring_advice_requires_an_installed_provider() {
    let tree = keyring_tree();
    assert!(
        run(&LoginKeyring, &tree)[0]
            .message
            .contains("pam_gnome_keyring.so")
    );
    std::fs::remove_file(tree.path(SECRETS)).unwrap();
    assert!(run(&LoginKeyring, &tree).is_empty());
    tree.file(OO7, "[Service]\nExecStart=/usr/bin/oo7-daemon\n");
    assert!(run(&LoginKeyring, &tree)[0].message.contains("pam_oo7.so"));
    tree.file(
        SECRETS,
        "[D-BUS Service]\nName=org.freedesktop.secrets\nExec=/usr/bin/gnome-keyring-daemon\n",
    );
    assert!(
        run(&LoginKeyring, &tree)[0]
            .message
            .contains("pam_gnome_keyring.so")
    );
}

#[test]
fn keyring_advice_uses_the_provider_selected_by_dbus() {
    let tree = keyring_tree();
    let override_path = "/home/user/.local/share/dbus-1/services/org.freedesktop.secrets.service";
    for (activation, provider, line) in [
        (
            "# systemd activation\nSystemdService=oo7-daemon.service\n",
            "pam_oo7.so",
            4,
        ),
        ("Exec=/usr/bin/oo7-daemon\n", "pam_oo7.so", 3),
        (
            "# no exec or systemd activation\n",
            "pam_gnome_keyring.so",
            2,
        ),
    ] {
        tree.file(OO7, "[Service]\nExecStart=/usr/bin/oo7-daemon\n")
            .file(
                override_path,
                format!("[D-BUS Service]\nName=org.freedesktop.secrets\n{activation}"),
            );
        let findings = run(&LoginKeyring, &tree);
        let [finding] = findings.as_slice() else {
            panic!("expected one login keyring warning: {findings:?}");
        };
        assert_eq!(finding.id, LoginKeyring::ID);
        assert_eq!(finding.severity, Severity::Warning);
        assert!(finding.message.contains(provider));
        assert_file(finding, override_path, Some(line));
    }

    std::fs::remove_file(tree.path(override_path)).unwrap();
    std::fs::remove_file(tree.path(SECRETS)).unwrap();
    let finding = &run(&LoginKeyring, &tree)[0];
    assert!(finding.message.contains("pam_oo7.so"));
    assert_eq!(finding.evidence.len(), 1);
}

#[test]
fn keyring_hang_requires_gnome_activation_and_a_startable_oo7_service() {
    let tree = keyring_tree();
    tree.file(PAM, "auth optional pam_oo7.so\n")
        .file("/usr/lib/security/pam_oo7.so", "");
    assert!(run(&LoginKeyring, &tree).is_empty());
    tree.file(OO7, "[Service]\nExecStart=/usr/bin/oo7-daemon\n");
    assert!(run(&LoginKeyring, &tree).is_empty());
    program(&tree, "/usr/bin/oo7-daemon");
    tree.link(
        "/etc/systemd/user/default.target.wants/oo7-daemon.service",
        OO7,
    );
    assert!(run(&LoginKeyring, &tree).is_empty());
    std::fs::remove_file(tree.path("/etc/systemd/user/default.target.wants/oo7-daemon.service"))
        .unwrap();

    tree.file(
        SECRETS,
        "[D-BUS Service]\nName=org.freedesktop.secrets\nSystemdService=oo7-daemon.service\n",
    );
    assert!(run(&LoginKeyring, &tree).is_empty());
    tree.file(
        SECRETS,
        "[D-BUS Service]\nName=org.freedesktop.secrets\nExec=gnome-keyring-daemon\n",
    );
    let mask = "/etc/systemd/user/oo7-daemon.service";
    tree.link(mask, "/dev/null");
    let proposals = fixes(&LoginKeyring, &tree);
    assert_eq!(proposals.len(), 2);
    for proposal in proposals {
        assert_eq!(proposal.finding.severity, Severity::Error);
        assert_eq!(proposal.repair, Repair::None);
        assert!(proposal.finding.fixes.is_empty());
        assert!(proposal.finding.message.contains("locked login keyring"));
        assert_file(&proposal.finding, mask, None);
    }
}

#[test]
fn network_agent_points_at_the_loaded_partial_or_resource_that_blocks_it() {
    let tree = regolith("");
    let config = "/etc/regolith/sway/config";
    let xres = "/home/user/.config/regolith3/Xresources";
    tree.link(
        "/etc/systemd/system/multi-user.target.wants/NetworkManager.service",
        NM,
    )
    .file(NM_PARTIAL, "# no applet\n");
    let findings = run(&NetworkAgent, &tree);
    assert_eq!(findings.len(), 2);
    for finding in findings {
        assert_eq!(finding.id, NetworkAgent::ID);
        assert_eq!(finding.severity, Severity::Warning);
        assert!(finding.message.contains("partial is not loaded"));
        assert_file(&finding, NM_PARTIAL, None);
    }

    tree.file(config, format!("include {NM_PARTIAL}\n"));
    let sway = || {
        run(&NetworkAgent, &tree)
            .into_iter()
            .find(|finding| finding.sessions == [Session::Sway])
    };
    let finding = sway().unwrap();
    assert!(
        finding
            .message
            .contains("does not set wm.program.nm-applet")
    );
    assert_file(&finding, NM_PARTIAL, None);
    tree.file(
        NM_PARTIAL,
        "set_from_resource $applet wm.program.nm-applet nm-tray\n",
    );
    let finding = sway().unwrap();
    assert!(
        finding
            .message
            .contains("selects nm-tray instead of nm-applet")
    );
    assert_file(&finding, NM_PARTIAL, Some(1));
    tree.file(xres, "wm.program.nm-applet: /usr/bin/another-tray\n");
    let finding = sway().unwrap();
    assert!(finding.message.contains("/usr/bin/another-tray"));
    assert_file(&finding, xres, Some(1));
    tree.file(xres, "wm.program.nm-applet: /usr/bin/nm-applet\n");
    assert!(sway().is_none());
}

#[test]
fn network_agent_accepts_autostart_and_explains_an_inactive_replacement() {
    let tree = regolith("");
    let desktop = "/home/user/.config/autostart/nm-applet.desktop";
    tree.link(
        "/etc/systemd/system/multi-user.target.wants/NetworkManager.service",
        NM,
    )
    .file(
        desktop,
        "[Desktop Entry]\nType=Application\nName=Networks\nExec=nm-tray\n",
    );
    let findings = run(&NetworkAgent, &tree);
    assert_eq!(findings.len(), 2);
    for finding in findings {
        assert!(
            finding.fixes[0]
                .summary
                .contains("regolith-wm-networkmanager")
        );
        assert_file(&finding, desktop, Some(4));
    }
    tree.file(
        desktop,
        "[Desktop Entry]\nType=Application\nName=Networks\nExec=nm-applet\nOnlyShowIn=sway;\n",
    );
    let findings = run(&NetworkAgent, &tree);
    let [finding] = findings.as_slice() else {
        panic!("expected only i3 to lack an agent: {findings:?}");
    };
    assert_eq!(finding.sessions, [Session::I3]);
}

#[test]
fn network_agent_accepts_sways_deferred_startup_command() {
    let tree = regolith("");
    tree.link(
        "/etc/systemd/system/multi-user.target.wants/NetworkManager.service",
        NM,
    )
    .file(
        "/etc/regolith/sway/config",
        "exec $applet\nset $applet /usr/bin/nm-applet\n",
    );
    let findings = run(&NetworkAgent, &tree);
    let [finding] = findings.as_slice() else {
        panic!("expected only i3 to lack an agent: {findings:?}");
    };
    assert_eq!(finding.sessions, [Session::I3]);
}

#[test]
fn ssh_agent_checks_the_socket_provider_named_by_the_user() {
    let tree = regolith("");
    let keyring = "/etc/xdg/autostart/gnome-keyring-ssh.desktop";
    for (env, socket, provider) in [
        (
            "SSH_AUTH_SOCK=/run/user/1000/gcr/ssh\n",
            "/run/user/1000/gcr/ssh",
            GCR_UNIT,
        ),
        (
            "XDG_RUNTIME_DIR=/run/session\nSSH_AUTH_SOCK=/run/session/keyring/ssh\n",
            "/run/session/keyring/ssh",
            keyring,
        ),
        ("SSH_AUTH_SOCK=%t/keyring/ssh\n", "%t/keyring/ssh", keyring),
    ] {
        tree.file(SSH_ENV, env);
        let findings = run(&SshAgent, &tree);
        assert_eq!(findings.len(), 2);
        for finding in findings {
            assert_eq!(finding.id, SshAgent::ID);
            assert_eq!(finding.severity, Severity::Warning);
            assert!(finding.message.contains(socket));
            assert!(finding.message.contains("provider is missing"));
            assert_file(&finding, SSH_ENV, None);
            assert_file(&finding, provider, None);
        }
    }
    tree.file(
        keyring,
        "[Desktop Entry]\nType=Application\nExec=gnome-keyring-daemon\n",
    );
    assert!(run(&SshAgent, &tree).is_empty());
    tree.file(SSH_ENV, "SSH_AUTH_SOCK=/tmp/forwarded-agent\n");
    assert!(run(&SshAgent, &tree).is_empty());
}

#[test]
fn ssh_agent_compares_debian_wrapping_with_sway_and_flags_direct_exec() {
    let tree = regolith("");
    let options = "/etc/X11/Xsession.options";
    let config = "/etc/regolith/i3/config";
    program(&tree, "/usr/bin/ssh-agent");
    tree.file(
        "/etc/X11/Xsession.d/90x11-common_ssh-agent",
        "# OpenSSH wrapper\n",
    )
    .file(options, "# Xsession options\nuse-ssh-agent\n")
    .file(config, "exec --no-startup-id ssh-agent -s\n");
    let findings = run(&SshAgent, &tree);
    let mismatch = findings
        .iter()
        .find(|finding| finding.sessions.len() == 2)
        .unwrap();
    assert!(mismatch.message.contains("sway has no agent"));
    assert!(mismatch.message.contains("Enable gcr-ssh-agent.socket"));
    assert_file(mismatch, options, Some(2));
    let direct = findings
        .iter()
        .find(|finding| finding.message.contains("starts ssh-agent directly"))
        .unwrap();
    assert_file(direct, config, Some(1));
    tree.file(GCR_UNIT, "[Socket]\nListenStream=%t/gcr/ssh\n");
    let findings = run(&SshAgent, &tree);
    let mismatch = findings
        .iter()
        .find(|finding| finding.sessions == [Session::I3, Session::Sway])
        .unwrap();
    assert!(mismatch.message.contains("sway has no agent"));
    assert_file(mismatch, options, Some(2));
    assert_file(
        mismatch,
        "/usr/lib/systemd/user/gnome-session@regolith-wayland.target.d",
        None,
    );
    tree.file(GCR_UNIT, "[Socket]\nListenStream=%t/gcr/ssh\n")
        .link(
            "/etc/systemd/user/gnome-session@regolith-wayland.target.wants/gcr-ssh-agent.socket",
            GCR_UNIT,
        );
    let findings = run(&SshAgent, &tree);
    let mismatch = findings
        .iter()
        .find(|finding| finding.sessions.len() == 2)
        .unwrap();
    assert!(mismatch.message.contains("sway uses gcr"));
    assert_file(mismatch, GCR_UNIT, None);
    tree.file(options, "use-ssh-agent\nno-use-ssh-agent\n");
    assert!(
        run(&SshAgent, &tree)
            .iter()
            .all(|finding| finding.sessions.len() == 1)
    );
}

#[test]
fn ssh_agent_follows_fedora_wrapping_and_the_regolith_x11_hook() {
    let tree = regolith("");
    let wrapper = "/etc/X11/xinit/xinitrc-common";
    let socket = "[Socket]\nListenStream=%t/gcr/ssh\n";
    fedora(&tree, &[]);
    tree.file(
        wrapper,
        "# X11 startup\nexport SSH_AGENT=/usr/bin/ssh-agent -s\n",
    )
    .file(GCR_UNIT, socket)
    .link(GCR_ENABLE, GCR_UNIT);
    let proposals = fixes(&SshAgent, &tree);
    let [proposal] = proposals.as_slice() else {
        panic!("expected the missing Fedora agent: {proposals:?}");
    };
    assert_eq!(proposal.finding.sessions, [Session::I3]);
    assert_eq!(proposal.repair, Repair::None);
    assert_file(&proposal.finding, "/usr/bin/ssh-agent", None);
    program(&tree, "/usr/bin/ssh-agent");
    let finding = &run(&SshAgent, &tree)[0];
    assert!(
        finding
            .message
            .contains("X11 uses OpenSSH but sway uses gcr")
    );
    assert_file(finding, wrapper, Some(2));
    tree.file(
        wrapper,
        "SSH_AGENT=/usr/bin/ssh-agent\n[ -S \"$XDG_RUNTIME_DIR/gcr/ssh\" ]\n",
    );
    assert!(run(&SshAgent, &tree).is_empty());
    tree.file(wrapper, "SSH_AGENT=/usr/bin/ssh-agent\n").file(
        "/etc/X11/xinit/xinitrc.d/60-regolith-x11-ssh-agent.sh",
        "# use the gcr socket\n",
    );
    assert!(run(&SshAgent, &tree).is_empty());
}

#[test]
fn session_service_checks_fail_when_their_input_files_cannot_be_read() {
    let checks: [(&dyn Check, &str); 4] = [
        (&NightLight, COLOR_SERVICE),
        (&LoginKeyring, SECRETS),
        (&SshAgent, GCR_UNIT),
        (&NetworkAgent, NM_PARTIAL),
    ];
    for (check, path) in checks {
        let tree = keyring_tree();
        tree.file(
            "/var/lib/dpkg/status",
            [
                package("regolith-displayd", "0.6.0"),
                package("regolith-session-sway", "1.0-1"),
            ]
            .concat(),
        )
        .file(
            &format!("/usr/lib/systemd/user/{COLOR_TARGET}"),
            "[Unit]\nDescription=Color\n",
        )
        .link(
            "/etc/systemd/system/multi-user.target.wants/NetworkManager.service",
            NM,
        );
        color(&tree, true);
        if tree.path(path).is_file() {
            std::fs::remove_file(tree.path(path)).unwrap();
        }
        tree.link(path, path);
        let error = check.run(&context(&tree)).unwrap_err();
        assert!(matches!(error, CheckError::Fs(_)));
        assert!(error.to_string().contains(path), "{error}");
    }
}

#[test]
fn ssh_agent_reports_an_unreadable_x11_wrapper() {
    let tree = regolith("");
    let wrapper = "/etc/X11/Xsession.d/90x11-common_ssh-agent";
    program(&tree, "/usr/bin/ssh-agent");
    tree.link(wrapper, wrapper);
    let error = SshAgent.run(&context(&tree)).unwrap_err();
    assert!(matches!(error, CheckError::Fs(_)));
    assert!(error.to_string().contains(wrapper), "{error}");
}

#[test]
fn ssh_agent_without_a_home_explains_where_to_add_a_dropin() {
    let tree = regolith("");
    tree.file(GCR_UNIT, "[Socket]\nListenStream=%t/gcr/ssh\n")
        .file(
            "/usr/lib/systemd/user/gnome-session@regolith-x11.target.d/agent.conf",
            "[Unit]\nWants=gcr-ssh-agent.socket\n",
        );
    let mut cx = context(&tree);
    cx.home = None;
    let proposals = SshAgent.fixes(&cx).unwrap();
    let [proposal] = proposals.as_slice() else {
        panic!("expected a missing sway agent: {proposals:?}");
    };
    assert_eq!(proposal.finding.sessions, [Session::Sway]);
    assert_eq!(proposal.repair, Repair::None);
    assert_eq!(proposal.finding.fixes[0].class, FixClass::ReportOnly);
    assert!(proposal.finding.fixes[0].summary.contains(
        "Add a drop-in for gnome-session@regolith-wayland.target with Wants=gcr-ssh-agent.socket."
    ));
}

#[test]
fn ssh_agent_uses_session_target_dropins_to_distinguish_an_absent_agent() {
    let tree = regolith("");
    assert!(run(&SshAgent, &tree).is_empty());
    let dropin = "/etc/systemd/user/gnome-session@regolith-wayland.target.d/session.conf";
    tree.file(dropin, "[Unit]\nDescription=Regolith session\n");
    let findings = run(&SshAgent, &tree);
    let [finding] = findings.as_slice() else {
        panic!("expected only sway to have a missing socket: {findings:?}");
    };
    assert_eq!(finding.sessions, [Session::Sway]);
    assert!(finding.message.contains("has no SSH agent"));
    assert_file(finding, GCR_UNIT, None);
}

#[test]
fn ssh_agent_uses_a_session_target_to_distinguish_an_absent_agent() {
    let tree = regolith("");
    tree.file(
        "/etc/systemd/user/gnome-session@regolith-wayland.target",
        "[Unit]\nDescription=Regolith sway session\n",
    );
    let findings = run(&SshAgent, &tree);
    let [finding] = findings.as_slice() else {
        panic!("expected only sway to have a missing socket: {findings:?}");
    };
    assert_eq!(finding.sessions, [Session::Sway]);
    assert_file(finding, GCR_UNIT, None);
}
