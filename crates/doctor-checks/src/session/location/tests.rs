use doctor_core::fix::{Edit, Repair};
use doctor_core::gvariant::Value;
use doctor_core::testutil::{TempTree, gvdb, variant};
use doctor_core::{FixClass, Session, Severity};

use super::super::fixture::{HOME, builtin, context, fixes, package, regolith, run};
use super::*;

fn items(value: &str) -> Vec<String> {
    whitelist_items(value)
}

#[test]
fn the_whitelist_splits_like_a_glib_string_list() {
    assert_eq!(items("a;b;"), ["a", "b"]);
    assert_eq!(items("a;b"), ["a", "b"]);
    // An escaped separator stays inside the item.
    assert_eq!(
        items("other\\;geoclue-demo-agent;"),
        ["other;geoclue-demo-agent"]
    );
    // Empty items in the middle stay; the one after a final `;` does not.
    assert_eq!(items("a;;b"), ["a", "", "b"]);
    assert_eq!(items("a;"), ["a"]);
    // Blanks belong to the item.
    assert_eq!(
        items("gnome-shell; geoclue-demo-agent;"),
        ["gnome-shell", " geoclue-demo-agent"]
    );
    // The empty singleton is one item; only an empty value has none.
    assert_eq!(items(";"), [""]);
    assert!(items("").is_empty());
    assert!(!may_register(
        true,
        false,
        &items("gnome-shell; geoclue-demo-agent;"),
        DEMO_ID
    ));
    assert!(!may_register(true, false, &items(";"), DEMO_ID));
}

fn file(path: &str, text: &str) -> (String, Option<Vec<u8>>) {
    (path.to_owned(), Some(text.as_bytes().to_vec()))
}

#[test]
fn files_layer_in_order_and_a_list_is_replaced_whole() {
    let config = Config::layer(&[
        file(
            MAIN,
            "[agent]\nwhitelist=gnome-shell;geoclue-demo-agent;\n[wifi]\nurl=https://a.example/\n",
        ),
        file("/etc/geoclue/conf.d/10-a.conf", "[agent]\nwhitelist=x;\n"),
        file("/etc/geoclue/conf.d/20-b.conf", "[wifi]\nenable=false\n"),
    ]);
    let whitelist = config.whitelist.as_ref().unwrap();
    assert_eq!(whitelist.value, ["x"]);
    assert_eq!(whitelist.at.path, "/etc/geoclue/conf.d/10-a.conf");
    assert_eq!(whitelist.at.line, 2);
    // A file that does not set a key leaves the earlier value.
    assert_eq!(config.url.as_ref().unwrap().at.path, MAIN);
    assert!(!config.enables["wifi"].value);
}

#[test]
fn bad_files_are_skipped_and_the_rest_still_apply() {
    let broken = Config::layer(&[
        file(MAIN, "[agent]\nwhitelist=gnome-shell;\n[broken\n"),
        ("/etc/geoclue/conf.d/50-unreadable.conf".to_owned(), None),
    ]);
    assert_eq!(broken.whitelist, None);
    assert!(broken.open());
    let later = Config::layer(&[
        file(MAIN, "[agent]\nwhitelist=gnome-shell;\n"),
        file(
            "/etc/geoclue/conf.d/50-bad.conf",
            "[agent]\nwhitelist=x;\nnot a key line\n",
        ),
        ("/etc/geoclue/conf.d/60-gone.conf".to_owned(), None),
    ]);
    assert_eq!(later.items(), ["gnome-shell"]);
    let readable_without_key = Config::layer(&[file(MAIN, "[wifi]\nenable=true\n")]);
    assert!(readable_without_key.open());
    let emptied = Config::layer(&[file(MAIN, "[agent]\nwhitelist=\n")]);
    assert!(emptied.open());
    assert_eq!(emptied.whitelist.unwrap().at.line, 2);
}

#[test]
fn enable_takes_four_spellings_and_an_invalid_value_keeps_the_state() {
    for (value, parsed) in [
        ("true", Some(true)),
        ("1", Some(true)),
        ("false", Some(false)),
        ("0", Some(false)),
        ("TRUE", None),
        ("False", None),
        ("yes", None),
        ("", None),
    ] {
        assert_eq!(parse_enable(value), parsed, "{value}");
    }
    let config = Config::layer(&[
        file(MAIN, "[compass]\nenable=false\n"),
        file("/etc/geoclue/conf.d/50.conf", "[compass]\nenable=TRUE\n"),
    ]);
    assert!(!config.enables["compass"].value);
    assert_eq!(config.enables["compass"].at.path, MAIN);
    let default = Config::layer(&[file(MAIN, "[compass]\nenable=yes\n")]);
    let states = sources(&default, false);
    assert!(states.iter().all(|s| s.enabled));
}

#[test]
fn an_empty_wifi_url_turns_wifi_and_3g_off() {
    let all_but_radio: String = [
        "cdma",
        "modem-gps",
        "network-nmea",
        "compass",
        "static-source",
    ]
    .iter()
    .map(|s| format!("[{s}]\nenable=false\n"))
    .collect();
    let config = Config::layer(&[file(MAIN, &format!("[wifi]\nurl=\n{all_but_radio}"))]);
    let states = sources(&config, false);
    assert!(states.iter().all(|s| !s.enabled));
    let wifi = states.iter().find(|s| s.name == "wifi").unwrap();
    assert_eq!(
        wifi.decided_by,
        [Setter {
            path: MAIN.into(),
            line: 2
        }]
    );
    // With the marker, [ip] is known and stays on.
    let with_ip = sources(&config, true);
    assert_eq!(with_ip.len(), 8);
    assert!(with_ip.iter().any(|s| s.name == "ip" && s.enabled));
    // An unset URL is GeoClue's built-in one, not an empty one.
    let unset = Config::layer(&[file(MAIN, &all_but_radio)]);
    assert!(sources(&unset, false).iter().any(|s| s.enabled));

    for (wifi, cellular) in [("false", "true"), ("false", "false")] {
        let config = Config::layer(&[file(
            MAIN,
            &format!("[wifi]\nenable={wifi}\nurl=\n[3g]\nenable={cellular}\n"),
        )]);
        let states = sources(&config, false);
        assert!(!states[0].enabled && !states[1].enabled);
        assert_eq!(states[0].decided_by.len(), 1);
        assert_eq!(
            states[1].decided_by.len(),
            if cellular == "true" { 2 } else { 1 }
        );
    }
}

#[test]
fn the_url_host_is_compared_alone_and_without_case() {
    for url in [
        "https://location.services.mozilla.com/v1/geolocate?key=x",
        "HTTPS://Location.Services.Mozilla.COM:443/v1",
        "http://location.services.mozilla.com:8080/path",
        "//location.services.mozilla.com/path",
    ] {
        assert!(is_retired(url), "{url}");
    }
    for url in [
        "https://api.beacondb.net/v1/geolocate",
        "location.services.mozilla.com",
        "https://location.services.mozilla.com.example/",
        "https:///path",
        "1http://location.services.mozilla.com/path",
        "https://[::1/path",
        "",
    ] {
        assert!(!is_retired(url), "{url}");
    }
    assert_eq!(url_host("http://[::1]:80/").as_deref(), Some("::1"));
}

#[test]
fn markers_are_byte_strings_anywhere_in_the_binary() {
    let mut binary = vec![0u8, 1, 2];
    binary.extend_from_slice(b"xxreallyfreegeoipyy");
    assert!(has_marker(&binary, IP_MARKER));
    assert!(!has_marker(b"reallyfree geoip", IP_MARKER));
    assert!(has_marker(
        b"\0location.services.mozilla.com\0",
        RETIRED_HOST.as_bytes()
    ));
    assert!(!has_marker(b"", IP_MARKER));
}

#[test]
fn the_demo_agent_registers_only_with_a_running_geoclue_that_lists_it() {
    let listed = items("gnome-shell;geoclue-demo-agent;");
    assert!(may_register(true, false, &listed, DEMO_ID));
    assert!(!may_register(false, false, &listed, DEMO_ID));
    assert!(!may_register(true, true, &listed, DEMO_ID));
    assert!(!may_register(true, false, &items("gnome-shell;"), DEMO_ID));
    assert!(!may_register(true, false, &[], DEMO_ID));
}

const SCHEMAS: &str = "/usr/share/glib-2.0/schemas";

/// GeoClue installed with `conf`, and the location schema with `cap` as
/// the accuracy default.
fn geoclue(conf: &str, cap: &str) -> TempTree {
    let tree = regolith(&package("geoclue-2.0", "2.7.2-1"));
    tree.file(MAIN, conf)
        .file(BINARY, "fixture\n")
        .file(&format!("{SCHEMAS}/gschemas.compiled"), "")
        .file(
            &format!("{SCHEMAS}/location.gschema.xml"),
            format!(
                r#"<schemalist>
  <schema id="org.gnome.system.location" path="/org/gnome/system/location/">
    <key name="enabled" type="b"><default>false</default></key>
    <key name="max-accuracy-level" type="s"><default>'{cap}'</default></key>
  </schema>
</schemalist>"#
            ),
        );
    tree
}

fn demo_entry(tree: &TempTree, id: &str) -> String {
    let path = format!("/etc/xdg/autostart/{id}");
    tree.file(
        &path,
        format!("[Desktop Entry]\nType=Application\nName={id}\nExec={DEMO_PROGRAM}\n"),
    );
    path
}

fn switch_off(tree: &TempTree) {
    switch(tree, false);
}

fn switch(tree: &TempTree, enabled: bool) {
    tree.file(
        &format!("{HOME}/.config/dconf/user"),
        gvdb(
            &[(
                "/org/gnome/system/location/enabled",
                variant(&Value::Bool(enabled)),
            )],
            &[],
        ),
    );
}

#[test]
fn each_demo_entry_has_its_own_finding_and_each_refused_agent_one() {
    let tree = geoclue("[agent]\nwhitelist=geoclue-demo-agent;\n", "city");
    let first = demo_entry(&tree, "a-agent.desktop");
    let second = demo_entry(&tree, "b-agent.desktop");
    let findings = run(&LocationCheck::Meaning, &tree);
    // Two entries in two sessions: four accuracy findings.
    assert_eq!(findings.len(), 4, "{findings:?}");
    for session in [Session::I3, Session::Sway] {
        for path in [&first, &second] {
            assert!(
                findings.iter().any(|f| f.severity == Severity::Info
                    && f.sessions == [session]
                    && f.evidence.iter().any(|e| e.path.as_deref() == Some(path))),
                "{session} {path}: {findings:?}"
            );
        }
    }
    // A whitelist without the demo agent: one refusal per session, citing
    // both entries and the whitelist line.
    tree.file(MAIN, "[agent]\nwhitelist=gnome-shell;\n");
    assert!(run(&LocationCheck::Meaning, &tree).is_empty());
    let refused = run(&LocationCheck::Service, &tree);
    assert_eq!(refused.len(), 2, "{refused:?}");
    for finding in &refused {
        assert_eq!(finding.severity, Severity::Error);
        for path in [MAIN, first.as_str(), second.as_str()] {
            assert!(
                finding
                    .evidence
                    .iter()
                    .any(|e| e.path.as_deref() == Some(path))
            );
        }
        assert!(
            finding
                .evidence
                .iter()
                .any(|e| e.path.as_deref() == Some(MAIN) && e.line == Some(2))
        );
    }
}

#[test]
fn an_explicit_off_switch_hides_a_shipped_entry_for_the_user() {
    let tree = geoclue("[agent]\nwhitelist=geoclue-demo-agent;\n", "exact");
    let path = demo_entry(&tree, "demo.desktop");
    // Off by schema default only: nothing.
    assert!(run(&LocationCheck::Meaning, &tree).is_empty());
    switch_off(&tree);
    let proposals = fixes(&LocationCheck::Meaning, &tree);
    assert_eq!(proposals.len(), 2, "{proposals:?}");
    for proposal in &proposals {
        assert_eq!(proposal.finding.severity, Severity::Warning);
        assert_eq!(proposal.finding.fixes[0].class, FixClass::Auto);
        let Repair::Edits(edits) = &proposal.repair else {
            panic!("{proposal:?}");
        };
        assert_eq!(
            edits[0].path,
            format!("{HOME}/.config/autostart/demo.desktop")
        );
        assert!(matches!(&edits[0].edit, Edit::Create { bytes }
            if String::from_utf8_lossy(bytes).contains("Hidden=true\n")));
        assert!(
            proposal
                .finding
                .evidence
                .iter()
                .any(|e| e.path.as_deref() == Some(path.as_str()))
        );
    }
    // The user's own entry gets advice only.
    std::fs::remove_file(tree.path(&path)).unwrap();
    tree.file(
        &format!("{HOME}/.config/autostart/own.desktop"),
        format!("[Desktop Entry]\nType=Application\nExec={DEMO_PROGRAM}\n"),
    );
    let proposals = fixes(&LocationCheck::Meaning, &tree);
    assert_eq!(proposals.len(), 2);
    assert!(
        proposals
            .iter()
            .all(|p| p.repair == Repair::None && p.finding.fixes[0].class == FixClass::ReportOnly)
    );
}

#[test]
fn the_session_agent_fix_enables_or_unmasks_for_the_user() {
    let tree = geoclue("[agent]\nwhitelist=gnome-shell;\n", "exact");
    tree.file(
        &format!("{HOME}/.config/dconf/user"),
        gvdb(
            &[(
                "/org/gnome/system/location/enabled",
                variant(&Value::Bool(true)),
            )],
            &[],
        ),
    );
    let unit = format!("/usr/lib/systemd/user/{AGENT_UNIT}");
    tree.file(&unit, "[Service]\nExecStart=/usr/bin/agent\n");
    let sway = |tree: &TempTree| {
        fixes(&LocationCheck::Switch, tree)
            .into_iter()
            .find(|p| p.finding.sessions == [Session::Sway])
            .unwrap()
    };
    let wants = format!("{HOME}/.config/systemd/user/{AGENT_TARGET}.wants/{AGENT_UNIT}");
    let proposal = sway(&tree);
    assert_eq!(proposal.finding.fixes[0].class, FixClass::Guided);
    let Repair::Edits(edits) = &proposal.repair else {
        panic!("{proposal:?}");
    };
    assert_eq!(edits[0].path, wants);
    assert_eq!(
        edits[0].edit,
        Edit::CreateLink {
            target: unit.clone()
        }
    );

    let mask = format!("{HOME}/.config/systemd/user/{AGENT_UNIT}");
    tree.link(
        &format!("/etc/systemd/user/{AGENT_TARGET}.wants/{AGENT_UNIT}"),
        &unit,
    )
    .file("/dev/null", "")
    .link(
        &format!("{HOME}/.config/systemd/user/masked-agent"),
        "/dev/null",
    )
    .link(&mask, "masked-agent");
    let proposal = sway(&tree);
    let Repair::Edits(edits) = &proposal.repair else {
        panic!("{proposal:?}");
    };
    assert_eq!(edits.len(), 1);
    assert_eq!(edits[0].path, mask);
    assert_eq!(
        edits[0].edit,
        Edit::RemoveLink {
            target: PathBuf::from("masked-agent"),
        }
    );

    std::fs::remove_file(tree.path(&mask)).unwrap();
    tree.file(&mask, "");
    let proposal = sway(&tree);
    assert_eq!(proposal.repair, Repair::None);
    assert_eq!(proposal.finding.fixes[0].class, FixClass::ReportOnly);

    // An administrator's mask is theirs to lift.
    tree.link(&format!("/etc/systemd/user/{AGENT_UNIT}"), "/dev/null");
    let proposal = sway(&tree);
    assert_eq!(proposal.repair, Repair::None);
    assert_eq!(proposal.finding.fixes[0].class, FixClass::ReportOnly);
}

#[test]
fn nothing_is_reported_without_the_inputs() {
    let tree = regolith("");
    for check in [
        &LocationCheck::Switch,
        &LocationCheck::Service,
        &LocationCheck::Meaning,
        &LocationCheck::Sources,
    ] {
        assert!(run(check, &tree).is_empty());
    }
}

#[test]
fn location_settings_follow_the_session_and_dconf_precedence() {
    let tree = geoclue("[agent]\nwhitelist=geoclue-demo-agent;\n", "exact");
    let vendor = format!("{SCHEMAS}/20-location.gschema.override");
    tree.file(
        &vendor,
        "[org.gnome.system.location:Regolith-Wayland]\nenabled=true\nmax-accuracy-level='city'\n",
    );
    let finding = &run(&LocationCheck::Switch, &tree)[0];
    assert_eq!(finding.sessions, [Session::Sway]);
    assert!(finding.message.contains("a vendor override"));
    assert_eq!(finding.evidence[0].path.as_deref(), Some(vendor.as_str()));
    assert_eq!(finding.fixes[0].class, FixClass::ReportOnly);

    demo_entry(&tree, "demo.desktop");
    let cap = run(&LocationCheck::Meaning, &tree);
    assert_eq!(cap.len(), 1, "{cap:?}");
    assert_eq!(cap[0].sessions, [Session::Sway]);
    assert!(cap[0].message.contains("city"));
    assert_eq!(cap[0].evidence[0].path.as_deref(), Some(vendor.as_str()));

    let db = "/etc/dconf/db/site";
    tree.file("/etc/dconf/profile/user", "user-db:user\nsystem-db:site\n")
        .file(
            db,
            gvdb(
                &[
                    (
                        "/org/gnome/system/location/enabled",
                        variant(&Value::Bool(false)),
                    ),
                    (
                        "/org/gnome/system/location/max-accuracy-level",
                        variant(&Value::String("exact".into())),
                    ),
                ],
                &[],
            ),
        );
    let off = run(&LocationCheck::Meaning, &tree);
    assert_eq!(off.len(), 2, "{off:?}");
    for finding in off {
        assert_eq!(finding.severity, Severity::Warning);
        assert_eq!(finding.evidence[0].path.as_deref(), Some(db));
        assert!(finding.message.contains("a system dconf database"));
    }
    switch(&tree, true);
    assert!(run(&LocationCheck::Meaning, &tree).is_empty());
}

#[test]
fn the_switch_identifies_dependents_and_installed_clients() {
    let tree = geoclue("[agent]\nwhitelist=gnome-shell;\n", "exact");
    switch(&tree, true);
    let mut status = std::fs::read_to_string(tree.path(dpkg::STATUS)).unwrap();
    status.push_str(&package("gnome-weather", "1"));
    status.push_str(&package("gnome-clocks", "1"));
    tree.file(dpkg::STATUS, status)
        .file(
            &format!("{SCHEMAS}/plugins.gschema.xml"),
            r#"<schemalist>
  <schema id="org.gnome.settings-daemon.plugins.color" path="/org/gnome/settings-daemon/plugins/color/">
    <key name="night-light-enabled" type="b"><default>true</default></key>
    <key name="night-light-schedule-automatic" type="b"><default>true</default></key>
  </schema>
  <schema id="org.gnome.desktop.datetime" path="/org/gnome/desktop/datetime/">
    <key name="automatic-timezone" type="b"><default>true</default></key>
  </schema>
</schemalist>"#,
        )
        .file(
            "/usr/share/gnome-session/sessions/regolith-x11.session",
            "[GNOME Session]\nRequiredComponents=org.gnome.SettingsDaemon.Color;\n",
        )
        .file(
            "/usr/lib/systemd/user/org.gnome.SettingsDaemon.Datetime.target",
            "[Unit]\n",
        )
        .file("/usr/lib/systemd/user/regolith-x11.target", "[Unit]\n")
        .link(
            "/usr/lib/systemd/user/gnome-session@regolith-x11.target.wants/org.gnome.SettingsDaemon.Datetime.target",
            "/usr/lib/systemd/user/org.gnome.SettingsDaemon.Datetime.target",
        );
    let findings = run(&LocationCheck::Switch, &tree);
    assert_eq!(findings.len(), 2, "{findings:?}");
    let i3 = &findings[0];
    assert_eq!(i3.sessions, [Session::I3]);
    assert_eq!(i3.severity, Severity::Warning);
    assert!(i3.message.contains("Night Light"), "{i3:?}");
    assert!(i3.message.contains("automatic-timezone"), "{i3:?}");
    assert_eq!(i3.evidence.len(), 4);
    let sway = &findings[1];
    assert_eq!(sway.sessions, [Session::Sway]);
    assert_eq!(sway.severity, Severity::Info);
    assert!(sway.message.contains("gnome-weather, gnome-clocks"));
    assert!(!sway.message.contains("gnome-maps"));
}

#[test]
fn service_reports_a_missing_package_and_a_system_mask_only_when_in_use() {
    let tree = geoclue("[agent]\nwhitelist=geoclue-demo-agent;\n", "exact");
    tree.link(SYSTEM_MASK, "/dev/null");
    assert!(run(&LocationCheck::Service, &tree).is_empty());
    let entry = demo_entry(&tree, "demo.desktop");
    let masked = run(&LocationCheck::Service, &tree);
    assert_eq!(masked.len(), 1, "{masked:?}");
    assert_eq!(masked[0].severity, Severity::Error);
    assert_eq!(masked[0].evidence[0].path.as_deref(), Some(SYSTEM_MASK));
    assert_eq!(masked[0].evidence[1].path.as_deref(), Some(entry.as_str()));
    assert!(run(&LocationCheck::Meaning, &tree).is_empty());

    let status = std::fs::read_to_string(tree.path(dpkg::STATUS)).unwrap();
    tree.file(dpkg::STATUS, status.replace("geoclue-2.0", "other-package"));
    let absent = run(&LocationCheck::Service, &tree);
    assert_eq!(absent.len(), 1, "{absent:?}");
    assert_eq!(absent[0].evidence[0].path.as_deref(), Some(dpkg::STATUS));
    assert!(
        absent[0]
            .message
            .contains("GeoClue (geoclue-2.0) is not installed")
    );
}

#[test]
fn sway_uses_the_unit_and_wants_link_from_different_directories() {
    let tree = geoclue("[agent]\nwhitelist=other;\n", "exact");
    switch(&tree, true);
    let unit = format!("/etc/systemd/user/{AGENT_UNIT}");
    let vendor_unit = format!("/usr/lib/systemd/user/{AGENT_UNIT}");
    let wants = format!("/usr/local/lib/systemd/user/{AGENT_TARGET}.wants/{AGENT_UNIT}");
    let masked_wants = format!("/etc/systemd/user/{AGENT_TARGET}.wants/{AGENT_UNIT}");
    tree.file(&unit, "[Service]\nExecStart=/usr/bin/agent\n")
        .file(&vendor_unit, "[Service]\nExecStart=/usr/bin/vendor-agent\n")
        .link(&masked_wants, "/dev/null")
        .link(&wants, &vendor_unit);
    let refused = run(&LocationCheck::Service, &tree);
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert_eq!(refused[0].sessions, [Session::Sway]);
    assert!(refused[0].message.contains(SESSION_AGENT_ID));
    assert_eq!(refused[0].evidence.len(), 3);
    for (evidence, path) in refused[0].evidence.iter().zip([MAIN, &unit, &wants]) {
        assert_eq!(evidence.path.as_deref(), Some(path));
    }
    tree.file(MAIN, "[agent]\nwhitelist=gnome-shell;\n");
    assert!(run(&LocationCheck::Service, &tree).is_empty());
    assert_eq!(
        run(&LocationCheck::Switch, &tree)[0].sessions,
        [Session::I3]
    );

    tree.file(MAIN, "[agent]\nwhitelist=\n");
    assert!(run(&LocationCheck::Service, &tree).is_empty());
    assert!(run(&LocationCheck::Switch, &tree).is_empty());

    tree.link(SYSTEM_MASK, "/dev/null");
    let masked = run(&LocationCheck::Service, &tree);
    assert_eq!(masked.len(), 1, "{masked:?}");
    assert!(
        masked[0]
            .evidence
            .iter()
            .any(|e| e.path.as_deref() == Some(&wants))
    );
    std::fs::remove_file(tree.path(SYSTEM_MASK)).unwrap();
    tree.file(MAIN, "[agent]\nwhitelist=gnome-shell;\n");

    let mask = unit;
    tree.file(&mask, "");
    let findings = run(&LocationCheck::Switch, &tree);
    assert_eq!(findings.len(), 2, "{findings:?}");
    assert_eq!(findings[1].fixes[0].class, FixClass::ReportOnly);
    assert!(
        findings[1]
            .evidence
            .iter()
            .any(|e| e.path.as_deref() == Some(&mask))
    );
}

#[test]
fn the_last_readable_drop_in_sets_the_whitelist() {
    use std::os::unix::fs::PermissionsExt;

    let tree = geoclue("[agent]\nwhitelist=geoclue-demo-agent;\n", "exact");
    let first = "/etc/geoclue/conf.d/20-local.conf";
    let last = "/etc/geoclue/conf.d/90-local.conf";
    let unreadable = "/etc/geoclue/conf.d/95-unreadable.conf";
    tree.file(last, "[agent]\nwhitelist=\n")
        .file(first, "[agent]\nwhitelist=gnome-shell;\n")
        .file(unreadable, "[agent]\nwhitelist=other;\n")
        .file("/etc/geoclue/conf.d/99-bad.conf", "[agent\n")
        .file(
            "/etc/geoclue/conf.d/99-ignored",
            "[agent]\nwhitelist=other;\n",
        );
    let permissions = std::fs::Permissions::from_mode(0o000);
    std::fs::set_permissions(tree.path(unreadable), permissions).unwrap();
    if std::fs::read(tree.path(unreadable)).is_ok() {
        std::fs::remove_file(tree.path(unreadable)).unwrap();
    }
    let open = run(&LocationCheck::Meaning, &tree);
    assert_eq!(open.len(), 1, "{open:?}");
    assert_eq!(open[0].evidence[0].path.as_deref(), Some(last));
    assert_eq!(open[0].evidence[0].line, Some(2));
    assert_eq!(open[0].fixes[0].class, FixClass::ReportOnly);

    std::fs::remove_file(tree.path(last)).unwrap();
    demo_entry(&tree, "demo.desktop");
    let refused = run(&LocationCheck::Service, &tree);
    assert_eq!(refused.len(), 2, "{refused:?}");
    assert_eq!(refused[0].evidence[0].path.as_deref(), Some(first));

    std::fs::remove_file(tree.path(first)).unwrap();
    for contents in [Some("[agent\n"), Some("[wifi]\nenable=1\n"), None] {
        if let Some(contents) = contents {
            tree.file(MAIN, contents);
        } else {
            std::fs::remove_file(tree.path(MAIN)).unwrap();
        }
        let open = run(&LocationCheck::Meaning, &tree);
        assert_eq!(open.len(), 1, "{open:?}");
        assert_eq!(open[0].evidence[0].path.as_deref(), Some(BINARY));
        assert!(
            open[0].evidence[0]
                .note
                .as_deref()
                .unwrap()
                .contains("whitelist is unset")
        );
    }
}

#[test]
fn position_source_reports_use_the_effective_url_and_binary_markers() {
    let tree = geoclue("[agent]\nwhitelist=gnome-shell;\n", "exact");
    let config =
        format!("[agent]\nwhitelist=gnome-shell;\n[wifi]\nurl=https://{RETIRED_HOST}/v1\n");
    tree.file(MAIN, &config);
    assert!(run(&LocationCheck::Sources, &tree).is_empty());
    switch(&tree, true);
    let retired = run(&LocationCheck::Sources, &tree);
    assert_eq!(retired.len(), 1, "{retired:?}");
    assert_eq!(retired[0].evidence[0].path.as_deref(), Some(MAIN));
    assert_eq!(retired[0].evidence[0].line, Some(4));

    let drop_in = "/etc/geoclue/conf.d/30-wifi.conf";
    tree.file(MAIN, "[agent]\nwhitelist=gnome-shell;\n")
        .file(drop_in, format!("[wifi]\nurl=https://{RETIRED_HOST}/v1\n"))
        .file(BINARY, format!("\0{RETIRED_HOST}\0reallyfreegeoip\0"));
    let retired = run(&LocationCheck::Sources, &tree);
    assert_eq!(retired[0].evidence[0].path.as_deref(), Some(drop_in));
    tree.file(
        drop_in,
        "[wifi]\nurl=https://api.beacondb.net/v1/geolocate\n",
    );
    assert!(run(&LocationCheck::Sources, &tree).is_empty());
    std::fs::remove_file(tree.path(drop_in)).unwrap();
    let built_in = run(&LocationCheck::Sources, &tree);
    assert_eq!(built_in.len(), 1, "{built_in:?}");
    assert_eq!(built_in[0].evidence[0].path.as_deref(), Some(BINARY));

    let non_radio: String = SOURCES[2..]
        .iter()
        .map(|source| format!("[{source}]\nenable=0\n"))
        .collect();
    tree.file(MAIN, format!("[wifi]\nurl=\n{non_radio}"));
    assert!(run(&LocationCheck::Sources, &tree).is_empty());
    tree.file(drop_in, "[ip]\nenable=false\n[compass]\nenable=no\n");
    let off = run(&LocationCheck::Sources, &tree);
    assert_eq!(off.len(), 1, "{off:?}");
    assert!(off[0].message.contains("[ip]"));
    assert_eq!(off[0].evidence.len(), 8, "{off:?}");
    tree.file(BINARY, RETIRED_HOST);
    let off = run(&LocationCheck::Sources, &tree);
    assert_eq!(off.len(), 1, "{off:?}");
    assert!(!off[0].message.contains("[ip]"));
    assert_eq!(off[0].evidence.len(), 6, "{off:?}");
    tree.file(MAIN, format!("{config}enable=false\n"));
    assert!(run(&LocationCheck::Sources, &tree).is_empty());
}

#[test]
fn all_four_checks_share_the_model_for_one_run() {
    let tree = geoclue("[agent]\nwhitelist=geoclue-demo-agent;\n", "exact");
    switch(&tree, true);
    let cx = context(&tree);
    let mut check_run = CheckRun::default();
    assert_eq!(
        LocationCheck::Switch
            .judge_in(&cx, &mut check_run)
            .unwrap()
            .findings
            .len(),
        2
    );
    tree.link(SYSTEM_MASK, "/dev/null");
    assert!(
        LocationCheck::Service
            .judge_in(&cx, &mut check_run)
            .unwrap()
            .findings
            .is_empty()
    );
    assert!(
        LocationCheck::Meaning
            .fixes_in(&cx, &mut check_run)
            .unwrap()
            .is_empty()
    );
    assert!(
        LocationCheck::Sources
            .fixes_in(&cx, &mut check_run)
            .unwrap()
            .is_empty()
    );
    assert_eq!(LocationCheck::Service.judge(&cx).unwrap().findings.len(), 1);
}

#[test]
fn a_failed_location_read_can_be_retried_in_the_same_run() {
    let tree = geoclue("[agent]\nwhitelist=gnome-shell;\n", "exact");
    switch(&tree, true);
    tree.link(CONF_D, CONF_D);
    let cx = context(&tree);
    let mut check_run = CheckRun::default();
    let error = LocationCheck::Switch
        .judge_in(&cx, &mut check_run)
        .unwrap_err();
    assert!(error.to_string().contains(CONF_D), "{error}");

    std::fs::remove_file(tree.path(CONF_D)).unwrap();
    let judged = LocationCheck::Switch.judge_in(&cx, &mut check_run).unwrap();
    assert_eq!(judged.findings.len(), 2, "{judged:?}");
    assert!(
        LocationCheck::Service
            .judge_in(&cx, &mut check_run)
            .unwrap()
            .findings
            .is_empty()
    );
}

#[test]
fn a_wants_link_alone_does_not_supply_the_sway_unit() {
    let tree = TempTree::new();
    let unit = "/opt/regolith/regolith-geoclue-agent.service";
    let wants = format!("/etc/systemd/user/{AGENT_TARGET}.wants/{AGENT_UNIT}");
    tree.file(unit, "[Service]\n").link(&wants, unit);
    let fs = RootFs::new(tree.root()).unwrap();
    let agent = SessionAgent::read(&fs, None).unwrap();
    assert!(agent.unit.is_none());
    assert_eq!(agent.wants.as_deref(), Some(wants.as_str()));
    assert!(!agent.starts());
    let evidence = agent.evidence();
    assert_eq!(evidence.len(), 1);
    assert_eq!(evidence[0].path.as_deref(), Some(wants.as_str()));

    std::fs::remove_file(tree.path(&wants)).unwrap();
    let unit = format!("/usr/lib/systemd/user/{AGENT_UNIT}");
    tree.file(&unit, "[Service]\n");
    let agent = SessionAgent::read(&fs, None).unwrap();
    assert_eq!(agent.unit.as_deref(), Some(unit.as_str()));
    assert!(agent.wants.is_none());
    assert!(!agent.starts());
    let evidence = agent.evidence();
    assert_eq!(evidence.len(), 1);
    assert_eq!(evidence[0].path.as_deref(), Some(unit.as_str()));
}

#[test]
fn builtin_sessions_skip_all_four_location_checks() {
    let tree = builtin("3.1.0-1regolith");
    demo_entry(&tree, "demo.desktop");
    let cx = context(&tree);
    let mut check_run = CheckRun::default();
    for check in checks() {
        let judged = check.judge_in(&cx, &mut check_run).unwrap();
        assert!(judged.findings.is_empty());
        assert_eq!(
            judged.unjudged,
            [
                (Session::I3, "needs-3.2-session"),
                (Session::Sway, "needs-3.2-session"),
            ],
        );
    }
}

#[test]
fn an_unwanted_sway_unit_without_a_home_gets_advice() {
    let tree = geoclue("[agent]\nwhitelist=gnome-shell;\n", "exact");
    tree.file(
        &format!("{SCHEMAS}/20-location.gschema.override"),
        "[org.gnome.system.location:Regolith-Wayland]\nenabled=true\n",
    );
    let unit = format!("/usr/lib/systemd/user/{AGENT_UNIT}");
    tree.file(&unit, "[Service]\nExecStart=/usr/bin/agent\n");
    let mut cx = context(&tree);
    cx.home = None;
    let proposals = LocationCheck::Switch.fixes(&cx).unwrap();
    let [proposal] = proposals.as_slice() else {
        panic!("{proposals:?}");
    };
    assert_eq!(proposal.finding.sessions, [Session::Sway]);
    assert_eq!(proposal.finding.fixes[0].class, FixClass::ReportOnly);
    assert_eq!(proposal.repair, Repair::None);
    assert_eq!(
        proposal.finding.evidence[1].path.as_deref(),
        Some(unit.as_str())
    );
}
