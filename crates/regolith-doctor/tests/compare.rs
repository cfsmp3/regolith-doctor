//! End-to-end tests of `compare`: two trees or recordings made here, set
//! side by side. No session runs.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::{Command, Output};

use doctor_core::testutil::{Rpm, TempTree, Value, gvdb, json, rpm_database, variant};

fn doctor(args: &[&str]) -> Output {
    // No session: none of the variables a live probe reads.
    Command::new(env!("CARGO_BIN_EXE_regolith-doctor"))
        .args(args)
        .env_remove("SWAYSOCK")
        .env_remove("I3SOCK")
        .env_remove("DISPLAY")
        .env_remove("DBUS_SESSION_BUS_ADDRESS")
        .env("XDG_RUNTIME_DIR", "/nonexistent")
        .output()
        .expect("binary runs")
}

fn path(tree: &TempTree) -> &str {
    tree.root().to_str().unwrap()
}

fn compare(from: &TempTree, to: &TempTree, extra: &[&str]) -> (i32, Value) {
    let mut args = vec!["--json", "compare", "--from", path(from), "--to", path(to)];
    args.extend_from_slice(extra);
    let out = doctor(&args);
    let doc = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "{e}: {}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    });
    (out.status.code().unwrap(), doc)
}

/// `(area, kind, key, session, before, after)` of every change.
fn changes(doc: &Value) -> Vec<(String, String, String, Value, Value, Value)> {
    doc["changes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                c["area"].as_str().unwrap().to_owned(),
                c["kind"].as_str().unwrap().to_owned(),
                c["key"].as_str().unwrap().to_owned(),
                c["session"].clone(),
                c["before"].clone(),
                c["after"].clone(),
            )
        })
        .collect()
}

fn change(
    area: &str,
    kind: &str,
    key: &str,
    session: Value,
    before: Value,
    after: Value,
) -> (String, String, String, Value, Value, Value) {
    (
        area.to_owned(),
        kind.to_owned(),
        key.to_owned(),
        session,
        before,
        after,
    )
}

const KEYRING: &str = "/usr/share/keyrings/regolith-archive-keyring.gpg";

fn stanza(name: &str, arch: &str, version: &str, extra: &str) -> String {
    format!(
        "Package: {name}\nStatus: install ok installed\nArchitecture: {arch}\nVersion: {version}\n{extra}\n"
    )
}

/// Regolith 3.4 on Ubuntu 24.04 with both sessions, the documented
/// one-line Regolith source and an Ubuntu source.
fn noble() -> TempTree {
    let tree = TempTree::new();
    let status = [
        stanza("dpkg", "amd64", "1.22.6ubuntu6", ""),
        stanza(
            "regolith-desktop",
            "all",
            "3.4.0-1regolith-noble",
            "Depends: trawld, i3xrocks | i3status-rs",
        ),
        stanza("trawld", "amd64", "0.2.5-1-1regolith-noble", ""),
        stanza("i3status-rs", "amd64", "0.32.3-1", ""),
        stanza("coreutils", "amd64", "9.4-3ubuntu6", ""),
    ]
    .join("\n");
    tree.file(
        "/etc/os-release",
        "NAME=\"Ubuntu\"\nVERSION_ID=\"24.04\"\nID=ubuntu\nVERSION_CODENAME=noble\n",
    )
    .file("/etc/regolith/version", "REGOLITH_VERSION=3.4\n")
    .file(
        "/usr/share/xsessions/regolith-x11.desktop",
        "[Desktop Entry]\nName=Regolith on X11\n",
    )
    .file(
        "/usr/share/wayland-sessions/regolith-wayland.desktop",
        "[Desktop Entry]\nName=Regolith on Wayland\n",
    )
    .file(
        "/etc/apt/sources.list.d/regolith.list",
        format!(
            "deb [arch=amd64 signed-by={KEYRING}] https://archive.regolith-desktop.com/ubuntu/stable noble v3.4\n"
        ),
    )
    .file(
        "/etc/apt/sources.list.d/ubuntu.sources",
        "Types: deb\nURIs: http://archive.ubuntu.com/ubuntu/\nSuites: noble\nComponents: main\n",
    )
    .file("/var/lib/dpkg/status", status)
    .file(
        "/var/lib/apt/extended_states",
        "Package: i3status-rs\nArchitecture: amd64\nAuto-Installed: 1\n",
    );
    tree
}

/// The same system after a release upgrade to Regolith 3.5 on Ubuntu
/// 26.04: the sources rewritten into deb822, the Wayland session gone.
fn resolute() -> TempTree {
    let tree = TempTree::new();
    let status = [
        stanza("dpkg", "amd64", "1.23.3ubuntu1", ""),
        stanza(
            "regolith-desktop",
            "all",
            "3.5.0-1regolith-resolute",
            "Depends: trawld, i3xrocks | i3status-rs",
        ),
        stanza("trawld", "amd64", "0.3.1-1regolith-resolute", ""),
        stanza("i3status-rs", "amd64", "0.32.3-1", ""),
        stanza("coreutils", "amd64", "9.7-3ubuntu1", ""),
    ]
    .join("\n");
    tree.file(
        "/etc/os-release",
        "NAME=\"Ubuntu\"\nVERSION_ID=\"26.04\"\nID=ubuntu\nVERSION_CODENAME=resolute\n",
    )
    .file("/etc/regolith/version", "REGOLITH_VERSION=3.5\n")
    .file(
        "/usr/share/xsessions/regolith-x11.desktop",
        "[Desktop Entry]\nName=Regolith on X11\n",
    )
    .file(
        "/etc/apt/sources.list.d/regolith.sources",
        format!(
            "Types: deb\nURIs: https://archive.regolith-desktop.com/ubuntu/stable/\nSuites: resolute\nComponents: v3.5\nSigned-By: {KEYRING}\n"
        ),
    )
    .file(
        "/etc/apt/sources.list.d/ubuntu.sources",
        "Types: deb\nURIs: http://archive.ubuntu.com/ubuntu/\nSuites: resolute\nComponents: main\n",
    )
    .file("/var/lib/dpkg/status", status);
    tree
}

/// Every file and directory of a tree with its contents.
fn listing(root: &Path) -> BTreeMap<String, Option<Vec<u8>>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let p = entry.unwrap().path();
            let name = p.strip_prefix(root).unwrap().display().to_string();
            if p.is_dir() {
                out.insert(name, None);
                stack.push(p);
            } else {
                out.insert(name, Some(std::fs::read(&p).unwrap()));
            }
        }
    }
    out
}

#[test]
fn a_side_against_itself_has_no_change_and_nothing_is_written() {
    let tree = noble();
    let before = listing(tree.root());
    let (code, doc) = compare(&tree, &tree, &[]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["schema_version"], 1);
    assert_eq!(doc["changes"], json!([]));
    assert_eq!(
        doc["areas"],
        json!([
            "system", "packages", "sources", "keys", "settings", "session", "findings"
        ])
    );
    // Without session data the live checks take no part in the findings,
    // with the reason `check` gives, and the live area is not compared.
    let skipped = doc["skipped"].as_array().unwrap();
    let (last, checks) = skipped.split_last().unwrap();
    assert_eq!(*last, json!({ "area": "live", "reason": "needs-session" }));
    let mut session_checks = Vec::new();
    for s in checks {
        assert_eq!(s["area"], "findings", "{s}");
        assert_ne!(s["reason"], "failed", "{s}");
        if s["reason"] == "needs-session" {
            session_checks.push(s["check"].as_str().unwrap());
        }
    }
    assert!(
        session_checks.contains(&"CFG-015") && session_checks.contains(&"XRES-009"),
        "{session_checks:?}"
    );
    assert_eq!(doc["from"]["root"], path(&tree));
    assert_eq!(doc["from"]["snapshot"], Value::Null);
    assert_eq!(doc["from"]["home"], Value::Null);
    assert_eq!(doc["from"]["session"], Value::Null);
    // The findings entry is there, with its count, even with no change.
    assert!(doc["summary"]["findings"]["persisting"].is_u64(), "{doc}");
    assert_eq!(listing(tree.root()), before);
}

#[test]
fn an_upgrade_lists_what_changed_for_regolith() {
    let (from, to) = (noble(), resolute());
    let areas = [
        "--area", "system", "--area", "packages", "--area", "sources",
    ];
    let (code, doc) = compare(&from, &to, &areas);
    assert_eq!(code, 1, "{doc}");
    // An entry's state and value object; apt's modernize-sources drops
    // `arch=`, so the deb822 entry has no architectures.
    let source = |component: &str, arch: &[&str]| {
        json!({
            "state": "enabled",
            "components": [component],
            "architectures": arch,
            "signed_by": [KEYRING],
            "trusted": null,
            "allow_insecure": null,
            "allow_weak": null,
        })
    };
    let n = Value::Null;
    assert_eq!(
        changes(&doc),
        [
            change(
                "system",
                "changed",
                "codename",
                n.clone(),
                json!("noble"),
                json!("resolute")
            ),
            change(
                "system",
                "changed",
                "distribution",
                n.clone(),
                json!("ubuntu 24.04"),
                json!("ubuntu 26.04")
            ),
            change(
                "system",
                "changed",
                "regolith",
                n.clone(),
                json!("3.4"),
                json!("3.5")
            ),
            change(
                "system",
                "removed",
                "session",
                json!("sway"),
                json!("sway"),
                n.clone()
            ),
            // `all` is read as the native architecture; `i3status-rs`, a
            // dependency of a Regolith package, lost its automatic mark;
            // `coreutils` concerns no Regolith package.
            change(
                "packages",
                "auto",
                "i3status-rs",
                n.clone(),
                json!(true),
                json!(false)
            ),
            change(
                "packages",
                "upgraded",
                "regolith-desktop",
                n.clone(),
                json!("3.4.0-1regolith-noble"),
                json!("3.5.0-1regolith-resolute")
            ),
            change(
                "packages",
                "upgraded",
                "trawld",
                n.clone(),
                json!("0.2.5-1-1regolith-noble"),
                json!("0.3.1-1regolith-resolute")
            ),
            change(
                "sources",
                "removed",
                "deb https://archive.regolith-desktop.com/ubuntu/stable/ noble",
                n.clone(),
                source("v3.4", &["amd64"]),
                n.clone()
            ),
            change(
                "sources",
                "added",
                "deb https://archive.regolith-desktop.com/ubuntu/stable/ resolute",
                n.clone(),
                n.clone(),
                source("v3.5", &[])
            ),
        ]
    );
    assert_eq!(
        doc["summary"],
        json!({
            "system": { "removed": 1, "changed": 3 },
            "packages": { "upgraded": 2, "auto": 1 },
            "sources": { "added": 1, "removed": 1 },
        })
    );
    // `--all` lifts the relevance filters.
    let mut all = areas.to_vec();
    all.push("--all");
    let (_, doc) = compare(&from, &to, &all);
    let keys: Vec<(String, String)> = changes(&doc)
        .into_iter()
        .map(|(_, kind, key, ..)| (kind, key))
        .collect();
    assert!(keys.contains(&("upgraded".into(), "coreutils".into())));
    assert!(keys.contains(&("upgraded".into(), "dpkg".into())));
    assert!(keys.contains(&(
        "added".into(),
        "deb http://archive.ubuntu.com/ubuntu/ resolute".into()
    )));
}

#[test]
fn sources_moved_into_another_format_or_file_are_no_change() {
    let from = noble();
    let to = noble();
    // The Regolith line rewritten as a deb822 stanza in another file, with
    // the final slash and a comment; the Ubuntu stanza as a one-line entry
    // without the slash.
    std::fs::remove_file(to.path("/etc/apt/sources.list.d/regolith.list")).unwrap();
    std::fs::remove_file(to.path("/etc/apt/sources.list.d/ubuntu.sources")).unwrap();
    to.file(
        "/etc/apt/sources.list.d/regolith.sources",
        format!(
            "# Regolith\nTypes: deb\nURIs: https://archive.regolith-desktop.com/ubuntu/stable/\nSuites: noble\nComponents: v3.4\nArchitectures: amd64\nSigned-By: {KEYRING}\n"
        ),
    )
    .file(
        "/etc/apt/sources.list",
        "deb http://archive.ubuntu.com/ubuntu noble main\n",
    );
    let (code, doc) = compare(&from, &to, &["--area", "sources", "--all"]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["changes"], json!([]));
    // A release upgrade retiring the line is a removal.
    std::fs::rename(
        to.path("/etc/apt/sources.list.d/regolith.sources"),
        to.path("/etc/apt/sources.list.d/regolith.sources.distUpgrade"),
    )
    .unwrap();
    let (code, doc) = compare(&from, &to, &["--area", "sources"]);
    assert_eq!(code, 1);
    let kinds: Vec<String> = changes(&doc).into_iter().map(|c| c.1).collect();
    assert_eq!(kinds, ["removed"]);
}

#[test]
fn output_is_the_same_on_every_run() {
    let (from, to) = (noble(), resolute());
    let args = [
        "compare",
        "--from",
        path(&from),
        "--to",
        path(&to),
        "--area",
        "packages",
    ];
    let text = doctor(&args);
    assert_eq!(text.status.code(), Some(1));
    assert_eq!(doctor(&args).stdout, text.stdout);
    let stdout = String::from_utf8(text.stdout).unwrap();
    assert!(
        stdout.contains(
            "upgraded trawld: \"0.2.5-1-1regolith-noble\" -> \"0.3.1-1regolith-resolute\""
        ),
        "{stdout}"
    );
    // On dpkg systems every area asked for is compared: nothing skipped.
    assert_eq!(
        stdout.lines().last().unwrap(),
        "3 changes (packages: upgraded 2, auto 1)",
        "{stdout}"
    );
    assert!(!stdout.contains("skipped"), "{stdout}");
    let mut json_args = vec!["--json"];
    json_args.extend_from_slice(&args);
    assert_eq!(doctor(&json_args).stdout, doctor(&json_args).stdout);
}

#[test]
fn usage_errors_exit_three_and_user_exits_four() {
    let (from, to) = (noble(), resolute());
    let (a, b) = (path(&from), path(&to));
    let missing = format!("{a}/nonexistent");
    let file = format!("{a}/etc/os-release");
    let snap = TempTree::new();
    snap.file("/snapshot.json", r#"{"schema_version": 1}"#);
    let broken = TempTree::new();
    broken.file("/snapshot.json", "{");
    let cases: [&[&str]; 8] = [
        &["--root", a, "compare", "--from", a, "--to", b],
        &["compare", "--from", a, "--to", b, "--snapshot", path(&snap)],
        &["compare", "--from", a, "--to", b, "--root", "/"],
        &["compare", "--from", &missing, "--to", b],
        &["compare", "--from", a, "--to", &file],
        &["compare", "--from", a, "--to", b, "--area", "nothing"],
        &[
            "compare",
            "--from",
            path(&snap),
            "--to",
            b,
            "--from-snapshot",
            path(&snap),
        ],
        &["compare", "--from", path(&broken), "--to", b],
    ];
    for args in cases {
        let out = doctor(args);
        assert_eq!(out.status.code(), Some(3), "{args:?}");
        assert!(out.stdout.is_empty(), "{args:?}");
    }
    let out = doctor(&["--user", "jroe", "compare", "--from", a, "--to", b]);
    assert_eq!(out.status.code(), Some(4));
}

/// A recording of an i3 session.
fn recording(version: &str, outputs: Value, resources: &str, units: Option<Value>) -> TempTree {
    let ok = |data: Value| json!({"status": "ok", "error": null, "data": data});
    let mut probes = json!({
        "wm.version": ok(json!({"major": 4, "minor": 24, "patch": 0,
            "human_readable": version, "loaded_config_file_name": "/etc/regolith/i3/config"})),
        "wm.outputs": ok(outputs),
        "wm.bar_ids": ok(json!(["bar-0"])),
        "wm.bars": ok(json!({"bar-0": {"id": "bar-0", "mode": "dock", "position": "bottom",
            "tray_outputs": ["primary"], "status_command": "i3xrocks"}})),
        "x11.resources": ok(json!(resources)),
        "systemd.environment": ok(json!(["LANG=C.UTF-8", "XDG_SESSION_TYPE=x11"])),
    });
    if let Some(units) = units {
        probes["systemd.units"] = ok(units);
    }
    let doc = json!({
        "schema_version": 1,
        "session": "i3",
        "socket": "/run/user/1000/i3/ipc-socket.1",
        "probes": probes,
    });
    let tree = TempTree::new();
    tree.file("/snapshot.json", serde_json::to_vec(&doc).unwrap());
    tree
}

fn output(name: &str, active: bool, width: u32) -> Value {
    json!({"name": name, "active": active, "primary": active,
        "rect": {"x": 0, "y": 0, "width": width, "height": 1080}, "current_workspace": null})
}

#[test]
fn recordings_compare_what_the_session_reported() {
    let unit = |state: &str, restarts: u32| {
        json!([{"unit": "regolith-compositor-picom.service", "active_state": state,
            "sub_state": "running", "result": "success", "n_restarts": restarts}])
    };
    let from = recording(
        "4.23",
        json!([output("HDMI-1", true, 1920)]),
        "wm.bar.trayoutput:\tprimary\n",
        Some(unit("active", 0)),
    );
    let to = recording(
        "4.24",
        json!([output("HDMI-1", true, 2560), output("DP-1", false, 0)]),
        "wm.bar.trayoutput:\tnone\n",
        Some(unit("active", 3)),
    );
    let (code, doc) = compare(&from, &to, &[]);
    assert_eq!(code, 1, "{doc}");
    assert_eq!(doc["areas"], json!(["live"]));
    let n = Value::Null;
    assert_eq!(
        changes(&doc),
        [
            change(
                "live",
                "added",
                "output.DP-1",
                n.clone(),
                n.clone(),
                // The output as `live` prints it.
                json!({"name": "DP-1", "active": false, "primary": false,
                    "rect": {"x": 0, "y": 0, "width": 0, "height": 1080},
                    "current_workspace": null, "make": null, "model": null, "serial": null})
            ),
            change(
                "live",
                "changed",
                "output.HDMI-1",
                n.clone(),
                json!({"rect": {"x": 0, "y": 0, "width": 1920, "height": 1080}}),
                json!({"rect": {"x": 0, "y": 0, "width": 2560, "height": 1080}})
            ),
            change(
                "live",
                "value",
                "resource.wm.bar.trayoutput",
                n.clone(),
                json!("primary"),
                json!("none")
            ),
            change(
                "live",
                "value",
                "wm.version",
                n.clone(),
                json!("4.23"),
                json!("4.24")
            ),
        ]
    );
    // The areas that read files need a root on both sides.
    let skipped: Vec<&str> = doc["skipped"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["area"].as_str().unwrap())
        .collect();
    assert_eq!(
        skipped,
        [
            "system", "packages", "sources", "keys", "settings", "session", "findings"
        ]
    );
    assert_eq!(doc["from"]["root"], Value::Null);
    assert_eq!(doc["from"]["snapshot"], path(&from));
    assert_eq!(doc["from"]["session"], "i3");

    // A probe that did not answer on one side makes its items unknown.
    let to = recording(
        "4.23",
        json!([output("HDMI-1", true, 1920)]),
        "wm.bar.trayoutput:\tprimary\n",
        None,
    );
    let (code, doc) = compare(&from, &to, &["--area", "live"]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(
        doc["skipped"],
        json!([{"area": "live", "probe": "systemd.units", "reason": "probe-not-ok"}])
    );
}

#[test]
fn a_recording_attached_to_a_root_brings_the_session_data() {
    let root = noble();
    let snap = recording(
        "4.23",
        json!([output("HDMI-1", true, 1920)]),
        "wm.bar.trayoutput:\tprimary\n",
        None,
    );
    let (code, doc) = compare(
        &root,
        &root,
        &["--from-snapshot", path(&snap), "--area", "live"],
    );
    // Only the "from" side has session data: nothing was compared, so the
    // status cannot say that nothing changed.
    assert_eq!(code, 3, "{doc}");
    assert_eq!(doc["areas"], json!([]));
    assert_eq!(
        doc["skipped"],
        json!([{ "area": "live", "reason": "needs-session" }])
    );
    assert_eq!(doc["from"]["snapshot"], path(&snap));
    assert_eq!(doc["from"]["session"], "i3");
    assert_eq!(doc["to"]["session"], Value::Null);
}

#[test]
fn the_home_counts_only_when_every_root_has_it() {
    let (from, to) = (noble(), noble());
    from.file("/home/user/.Xresources", "wm.bar.trayoutput: primary\n");
    to.file("/home/user/.Xresources", "wm.bar.trayoutput: none\n");
    let (code, doc) = compare(&from, &to, &["--home", "/home/user", "--area", "keys"]);
    assert_eq!(code, 1, "{doc}");
    assert_eq!(doc["from"]["home"], "/home/user");
    let got: Vec<(String, Value, Value, Value)> = changes(&doc)
        .into_iter()
        .map(|(_, kind, key, session, before, after)| {
            assert_eq!(
                (kind.as_str(), key.as_str()),
                ("value", "wm.bar.trayoutput")
            );
            (key, session, before, after)
        })
        .collect();
    assert_eq!(got.len(), 2, "{doc}");
    assert_eq!(got[0].1, "i3");
    assert_eq!(got[1].1, "sway");
    assert_eq!((&got[0].2, &got[0].3), (&json!("primary"), &json!("none")));
    // `--session` keeps the changes about that session.
    let (_, doc) = compare(
        &from,
        &to,
        &[
            "--home",
            "/home/user",
            "--area",
            "keys",
            "--session",
            "sway",
        ],
    );
    let sessions: Vec<Value> = changes(&doc).into_iter().map(|c| c.3).collect();
    assert_eq!(sessions, [json!("sway")]);
    // A backup without the home compares no home at all.
    let backup = noble();
    let (code, doc) = compare(&backup, &to, &["--home", "/home/user", "--area", "keys"]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["from"]["home"], Value::Null);
    assert_eq!(
        doc["skipped"],
        json!([{ "area": null, "reason": "no-home" }])
    );
}

/// The Regolith COPR repository as `dnf copr enable` writes it.
const COPR_ID: &str = "copr:copr.fedorainfracloud.org:group_regolith:regolith-unstable";

/// Regolith from the COPR on Fedora: the X11 session, rpm's database
/// with `packages`, and the COPR repository file.
fn fedora(version: &str, packages: &[Rpm]) -> TempTree {
    let tree = TempTree::new();
    tree.file(
        "/etc/os-release",
        format!("NAME=\"Fedora Linux\"\nID=fedora\nVERSION_ID={version}\n"),
    )
    .file(
        "/usr/share/xsessions/regolith-x11.desktop",
        "[Desktop Entry]\nName=Regolith on X11\n",
    )
    .file(
        &format!("/etc/yum.repos.d/_{COPR_ID}.repo"),
        format!(
            "[{COPR_ID}]\nname=Copr repo for regolith-unstable owned by @regolith\nbaseurl=https://download.copr.fedorainfracloud.org/results/@regolith/regolith-unstable/fedora-$releasever-$basearch/\ntype=rpm-md\nskip_if_unavailable=True\ngpgcheck=1\ngpgkey=https://download.copr.fedorainfracloud.org/results/@regolith/regolith-unstable/pubkey.gpg\nrepo_gpgcheck=0\nenabled=1\nenabled_metadata=1\n"
        ),
    )
    .file("/usr/lib/sysimage/rpm/rpmdb.sqlite", rpm_database(packages));
    tree
}

/// A Regolith package that requires `requires`.
fn regolith_rpm(name: &str, requires: &[&str]) -> Rpm {
    Rpm {
        requires: requires.iter().map(|r| (*r).to_owned()).collect(),
        ..Rpm::regolith(name)
    }
}

/// Before and after: a Regolith look installed, a Regolith package
/// removed and the COPR repository switched off with `dnf config-manager
/// setopt`.
fn fedora_change() -> (TempTree, TempTree) {
    let desktop = regolith_rpm("regolith-desktop", &["i3xrocks-battery", "sway-regolith"]);
    let from = fedora(
        "44",
        &[
            desktop.clone(),
            Rpm::regolith("i3xrocks-battery"),
            Rpm::new("sway-regolith"),
        ],
    );
    let to = fedora(
        "44",
        &[
            desktop,
            Rpm::new("sway-regolith"),
            regolith_rpm("regolith-look-nord", &["nordic"]),
            Rpm::new("nordic"),
        ],
    );
    to.file(
        "/etc/dnf/repos.override.d/99-config_manager.repo",
        format!("# Generated by dnf5 config-manager.\n[{COPR_ID}]\nenabled=0\n"),
    );
    (from, to)
}

#[test]
fn on_fedora_packages_and_sources_compare_rpm_and_dnf_records() {
    let (from, to) = fedora_change();
    let areas = ["--area", "packages", "--area", "sources", "--all"];
    let (code, doc) = compare(&from, &to, &areas);
    assert_eq!(code, 1, "{doc}");
    assert_eq!(doc["areas"], json!(["packages", "sources"]));
    assert_eq!(doc["skipped"], json!([]));
    let n = Value::Null;
    assert_eq!(
        changes(&doc),
        [
            change(
                "packages",
                "removed",
                "i3xrocks-battery",
                n.clone(),
                json!("1.0-1.fc44"),
                n.clone()
            ),
            change(
                "packages",
                "added",
                "nordic",
                n.clone(),
                n.clone(),
                json!("1.0-1.fc44")
            ),
            change(
                "packages",
                "added",
                "regolith-look-nord",
                n.clone(),
                n.clone(),
                json!("1.0-1.fc44")
            ),
            change("sources", "disabled", COPR_ID, n, json!(true), json!(false)),
        ]
    );
    let mut args = vec!["compare", "--from", path(&from), "--to", path(&to)];
    args.extend_from_slice(&areas);
    let out = doctor(&args);
    assert_eq!(out.status.code(), Some(1));
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        stdout.contains(&format!("  disabled {COPR_ID}: true -> false")),
        "{stdout}"
    );
    assert_eq!(
        stdout.lines().last().unwrap(),
        "4 changes (packages: added 2, removed 1; sources: disabled 1)",
        "{stdout}"
    );

    // An upgrade with the same packages: the release changed, the
    // repository files did not (their URLs are compared as written).
    let bash = [Rpm::new("bash")];
    let (from, to) = (fedora("43", &bash), fedora("44", &bash));
    let (code, doc) = compare(
        &from,
        &to,
        &[
            "--area", "system", "--area", "packages", "--area", "sources",
        ],
    );
    assert_eq!(code, 1, "{doc}");
    assert_eq!(doc["areas"], json!(["system", "packages", "sources"]));
    assert_eq!(
        changes(&doc),
        [change(
            "system",
            "changed",
            "distribution",
            Value::Null,
            json!("fedora 43"),
            json!("fedora 44")
        )]
    );
}

#[test]
fn outside_fedora_proper_dnf_repositories_are_skipped() {
    // The RHEL family's dnf configuration is not read, as for the DNF
    // checks: nothing is compared, and status 3 rather than the 0 that
    // says the sides agree.
    let rocky = || {
        let tree = fedora("44", &[Rpm::new("bash")]);
        tree.file(
            "/etc/os-release",
            "ID=rocky\nID_LIKE=\"rhel centos fedora\"\nVERSION_ID=10\n",
        );
        tree
    };
    let (from, to) = (rocky(), rocky());
    let (code, doc) = compare(&from, &to, &["--area", "sources"]);
    assert_eq!(code, 3, "{doc}");
    assert_eq!(doc["areas"], json!([]));
    assert_eq!(doc["changes"], json!([]));
    assert_eq!(doc["summary"], json!({}));
    assert_eq!(
        doc["skipped"],
        json!([{ "area": "sources", "reason": "needs-fedora" }])
    );
    let out = doctor(&[
        "compare",
        "--from",
        path(&from),
        "--to",
        path(&to),
        "--area",
        "sources",
        "--area",
        "packages",
    ]);
    assert_eq!(out.status.code(), Some(0));
    let stdout = String::from_utf8(out.stdout).unwrap();
    let tail: Vec<&str> = stdout.lines().rev().take(2).collect();
    assert_eq!(
        tail,
        [
            "0 changes; skipped: sources",
            "skipped sources: needs-fedora (a side is in the RHEL family, whose dnf configuration is not read)",
        ],
        "{stdout}"
    );
}

#[test]
fn a_dpkg_side_against_an_rpm_side_skips_packages_and_sources() {
    let (from, to) = (noble(), fedora("44", &[Rpm::regolith("regolith-desktop")]));
    let (code, doc) = compare(&from, &to, &["--area", "packages", "--area", "sources"]);
    assert_eq!(code, 3, "{doc}");
    assert_eq!(
        doc["skipped"],
        json!([
            { "area": "packages", "reason": "package-systems-differ" },
            { "area": "sources", "reason": "package-systems-differ" },
        ])
    );
    let out = doctor(&[
        "compare",
        "--from",
        path(&from),
        "--to",
        path(&to),
        "--area",
        "packages",
    ]);
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        stdout.contains("skipped packages: package-systems-differ (one side keeps its packages with dpkg, the other with rpm)"),
        "{stdout}"
    );
}

/// Makes `path` an executable file in `tree`.
fn program(tree: &TempTree, path: &str) {
    use std::os::unix::fs::PermissionsExt;
    tree.file(path, "");
    std::fs::set_permissions(tree.path(path), std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// Both Regolith sessions installed by their packages, as `session` reads
/// them: the session files and units, the portal preferences, the
/// rofication partial and a hidden picom autostart entry, and a user.
fn sessions_tree() -> TempTree {
    let tree = TempTree::new();
    let status: String = [
        "regolith-session-flashback",
        "regolith-session-sway",
        "regolith-compositor-picom-glx",
    ]
    .iter()
    .map(|p| stanza(p, "amd64", "1.0-1regolith-resolute", ""))
    .collect::<Vec<_>>()
    .join("\n");
    tree.file("/var/lib/dpkg/status", status)
        .file("/etc/os-release", "ID=ubuntu\nVERSION_CODENAME=resolute\n")
        .file("/etc/passwd", "user:x:1000:1000:U:/home/user:/bin/bash\n")
        .file("/etc/environment", "PATH=\"/usr/local/bin:/usr/bin:/bin\"\n")
        .link("/usr/lib/environment.d/99-environment.conf", "/etc/environment")
        .file(
            "/usr/share/xsessions/regolith-x11.desktop",
            "[Desktop Entry]\nName=Regolith / X11\nExec=/usr/bin/regolith-session-x11-launch\nType=Application\nDesktopNames=Regolith;GNOME-Flashback;GNOME\n",
        )
        .file(
            "/usr/share/wayland-sessions/regolith-wayland.desktop",
            "[Desktop Entry]\nName=Regolith / Wayland\nExec=/usr/bin/regolith-session-wayland-launch\nType=Application\nDesktopNames=Regolith-Wayland;GNOME;sway\n",
        )
        .file(
            "/usr/lib/systemd/user/regolith-x11.service",
            "[Service]\nExecStart=regolith-session-x11\n",
        )
        .file(
            "/usr/lib/systemd/user/regolith-wayland.service",
            "[Service]\nExecStart=regolith-session-wayland\n",
        )
        .file("/usr/share/gnome-session/sessions/regolith-x11.session", "")
        .file("/usr/share/gnome-session/sessions/regolith-wayland.session", "")
        .file("/etc/regolith/i3/config", "")
        .file("/etc/regolith/sway/config", "")
        .file(
            "/usr/share/regolith/common/config.d/82_rofication-ilia",
            "set_from_resource $wm.program.notifications wm.program.notifications /usr/bin/rofication-daemon\nexec --no-startup-id $wm.program.notifications\n",
        )
        .file(
            "/usr/share/xdg-desktop-portal/regolith-portals.conf",
            "[preferred]\ndefault=gtk\norg.freedesktop.impl.portal.Settings=gtk;gnome\n",
        )
        .file(
            "/usr/share/xdg-desktop-portal/portals/gtk.portal",
            "[portal]\nDBusName=org.freedesktop.impl.portal.desktop.gtk\nInterfaces=org.freedesktop.impl.portal.FileChooser;org.freedesktop.impl.portal.Settings;\nUseIn=gnome\n",
        )
        .file(
            "/usr/share/dbus-1/services/org.freedesktop.impl.portal.desktop.gtk.service",
            "[D-BUS Service]\nName=org.freedesktop.impl.portal.desktop.gtk\nExec=/usr/libexec/xdg-desktop-portal-gtk\n",
        )
        .file(
            "/etc/xdg/autostart/picom.desktop",
            "[Desktop Entry]\nType=Application\nName=picom\nExec=picom\n",
        )
        .file(
            "/etc/xdg/autostart/nm-applet.desktop",
            "[Desktop Entry]\nType=Application\nName=nm-applet\nExec=nm-applet\n",
        )
        .file(
            "/etc/xdg/autostart/blueman.desktop",
            "[Desktop Entry]\nType=Application\nName=blueman\nExec=blueman-applet\n",
        )
        .dir("/home/user");
    for path in [
        "/usr/bin/regolith-session-x11-launch",
        "/usr/bin/regolith-session-wayland-launch",
        "/usr/bin/regolith-session-x11",
        "/usr/bin/regolith-session-wayland",
        "/usr/bin/gnome-session",
        "/usr/bin/i3",
        "/usr/bin/sway",
        "/usr/bin/picom",
        "/usr/bin/nm-applet",
        "/usr/bin/blueman-applet",
        "/usr/bin/rofication-daemon",
        "/usr/bin/dunst",
        "/usr/bin/mako",
    ] {
        program(&tree, path);
    }
    tree
}

#[test]
fn sessions_compare_environment_autostart_portals_notifications_and_desktops() {
    let (from, to) = (sessions_tree(), sessions_tree());
    // An editor set by the user before, by the system after: the same
    // value from another place. A path with one more folder.
    from.file(
        "/home/user/.config/environment.d/50-editor.conf",
        "EDITOR=vim\n",
    );
    to.file("/usr/lib/environment.d/50-editor.conf", "EDITOR=vim\n")
        .file(
            "/etc/environment",
            "PATH=\"/usr/local/bin:/usr/bin:/bin:/opt/bin\"\n",
        );
    // One entry only before, one only after, one hidden after, one
    // overridden by the user with the same entry after.
    from.file(
        "/etc/xdg/autostart/dunst.desktop",
        "[Desktop Entry]\nType=Application\nName=dunst\nExec=dunst\n",
    );
    to.file(
        "/etc/xdg/autostart/mako.desktop",
        "[Desktop Entry]\nType=Application\nName=mako\nExec=mako\n",
    )
    .file(
        "/etc/xdg/autostart/nm-applet.desktop",
        "[Desktop Entry]\nType=Application\nName=nm-applet\nExec=nm-applet\nHidden=true\n",
    )
    .file(
        "/home/user/.config/autostart/blueman.desktop",
        "[Desktop Entry]\nType=Application\nName=blueman\nExec=blueman-applet\n",
    );
    // No portal for the settings after; one more desktop name for i3.
    to.file(
        "/usr/share/xdg-desktop-portal/regolith-portals.conf",
        "[preferred]\ndefault=gtk\norg.freedesktop.impl.portal.Settings=none\n",
    )
    .file(
        "/usr/share/xsessions/regolith-x11.desktop",
        "[Desktop Entry]\nName=Regolith / X11\nExec=/usr/bin/regolith-session-x11-launch\nType=Application\nDesktopNames=Regolith;GNOME-Flashback;GNOME;Extra\n",
    );
    // A variable a profile sets from a command: its value is unknown.
    to.file(
        "/home/user/.profile",
        "REGOLITH_STAMP=$(date)\nexport REGOLITH_STAMP\n",
    );
    let (code, doc) = compare(&from, &to, &["--home", "/home/user", "--area", "session"]);
    assert_eq!(code, 1, "{doc}");
    let both = |kind: &str, key: &str, before: Value, after: Value| {
        ["i3", "sway"].map(|s| {
            change(
                "session",
                kind,
                key,
                json!(s),
                before.clone(),
                after.clone(),
            )
        })
    };
    let i3 = |kind: &str, key: &str, before: Value, after: Value| {
        [change("session", kind, key, json!("i3"), before, after)]
    };
    let editor = |path: &str| json!([{ "layer": "environment.d", "path": path }]);
    let (user, system) = (
        editor("/home/user/.config/environment.d/50-editor.conf"),
        editor("/usr/lib/environment.d/50-editor.conf"),
    );
    let (path, more) = (
        json!("/usr/local/bin:/usr/bin:/bin"),
        json!("/usr/local/bin:/usr/bin:/bin:/opt/bin"),
    );
    let (desktop, extra) = (
        json!("Regolith:GNOME-Flashback:GNOME"),
        json!("Regolith:GNOME-Flashback:GNOME:Extra"),
    );
    let mut expected = Vec::new();
    expected.extend(both(
        "origin",
        "autostart.blueman.desktop",
        json!("/etc/xdg/autostart/blueman.desktop"),
        json!("/home/user/.config/autostart/blueman.desktop"),
    ));
    expected.extend(both(
        "removed",
        "autostart.dunst.desktop",
        json!("started"),
        Value::Null,
    ));
    expected.extend(both(
        "added",
        "autostart.mako.desktop",
        Value::Null,
        json!("started"),
    ));
    expected.extend(both(
        "started",
        "autostart.nm-applet.desktop",
        json!("started"),
        json!("hidden"),
    ));
    expected.extend(i3(
        "value",
        "desktops",
        json!(["Regolith", "GNOME-Flashback", "GNOME"]),
        json!(["Regolith", "GNOME-Flashback", "GNOME", "Extra"]),
    ));
    expected.extend(both(
        "origin",
        "env.session.EDITOR",
        user.clone(),
        system.clone(),
    ));
    expected.extend(both(
        "value",
        "env.session.PATH",
        path.clone(),
        more.clone(),
    ));
    expected.extend(both(
        "value",
        "env.session.REGOLITH_STAMP",
        Value::Null,
        json!(true),
    ));
    expected.extend(i3(
        "value",
        "env.session.XDG_CURRENT_DESKTOP",
        desktop.clone(),
        extra.clone(),
    ));
    expected.extend(both("origin", "env.window_manager.EDITOR", user, system));
    expected.extend(both("value", "env.window_manager.PATH", path, more));
    expected.extend(both(
        "value",
        "env.window_manager.REGOLITH_STAMP",
        Value::Null,
        json!(true),
    ));
    expected.extend(i3(
        "value",
        "env.window_manager.XDG_CURRENT_DESKTOP",
        desktop,
        extra,
    ));
    expected.extend(both(
        "removed",
        "notifications.dunst",
        json!("dunst"),
        Value::Null,
    ));
    expected.extend(both(
        "added",
        "notifications.mako",
        Value::Null,
        json!("mako"),
    ));
    expected.extend(i3("value", "portal.Settings", json!("gtk"), Value::Null));
    assert_eq!(changes(&doc), expected);
    // A Regolith series known on one side only; os-release without a
    // version names the distribution alone, the same on both sides.
    to.file("/etc/regolith/version", "REGOLITH_VERSION=3.5\n");
    let (_, doc) = compare(&from, &to, &["--area", "system"]);
    assert_eq!(
        changes(&doc),
        [change(
            "system",
            "added",
            "regolith",
            Value::Null,
            Value::Null,
            json!("3.5")
        )]
    );
}

const SCHEMA_DIR: &str = "/usr/share/glib-2.0/schemas";

/// The X11 session with a few schemas: one with a fixed path, one of
/// Regolith's own, one nobody sets and one relocatable.
fn settings_tree(regolith_schema: &str) -> TempTree {
    let tree = TempTree::new();
    let schemas = format!(
        "<schemalist>
  <schema id='org.gnome.gnome-flashback' path='/org/gnome/gnome-flashback/'>
    <key name='desktop' type='b'><default>true</default></key>
    <key name='root-background' type='b'><default>false</default></key>
  </schema>
  <schema id='org.regolith.{regolith_schema}' path='/org/regolith/{regolith_schema}/'>
    <key name='look' type='s'><default>'lascaille'</default></key>
  </schema>
  <schema id='org.regolith.kept' path='/org/regolith/kept/'>
    <key name='gaps' type='i'><default>4</default></key>
  </schema>
  <schema id='org.example.quiet' path='/org/example/quiet/'>
    <key name='level' type='i'><default>3</default></key>
  </schema>
  <schema id='org.example.reloc'>
    <key name='name' type='s'><default>''</default></key>
  </schema>
</schemalist>
"
    );
    tree.file(&format!("{SCHEMA_DIR}/gschemas.compiled"), "")
        .file(&format!("{SCHEMA_DIR}/test.gschema.xml"), schemas)
        .file(
            "/usr/share/xsessions/regolith-x11.desktop",
            "[Desktop Entry]\nName=Regolith / X11\nDesktopNames=Regolith;GNOME-Flashback;GNOME\n",
        )
        .file(
            "/usr/share/gnome-session/sessions/regolith-x11.session",
            "[GNOME Session]\nRequiredComponents=gnome-flashback;regolith-x11;\n",
        )
        .file("/etc/dconf/profile/user", "user-db:user\nsystem-db:local\n")
        .file("/etc/dconf/db/local", gvdb(&[], &[]))
        .dir("/home/user");
    tree
}

#[test]
fn settings_compare_values_and_origins_of_keys_that_concern_regolith() {
    let (from, to) = (settings_tree("removed"), settings_tree("added"));
    // The user turns the desktop off; an override sets the background to
    // what the schema already gives; the system database sets the look.
    let off = gvdb(
        &[(
            "/org/gnome/gnome-flashback/desktop",
            variant(&doctor_core::gvariant::Value::Bool(false)),
        )],
        &[],
    );
    to.file("/home/user/.config/dconf/user", off)
        .file(
            &format!("{SCHEMA_DIR}/20_test.gschema.override"),
            "[org.gnome.gnome-flashback]\nroot-background=false\n",
        )
        .file(
            "/etc/dconf/db/local",
            gvdb(
                &[(
                    "/org/regolith/added/look",
                    variant(&doctor_core::gvariant::Value::String("ayu".into())),
                )],
                &["/org/regolith/added/look"],
            ),
        );
    let (code, doc) = compare(&from, &to, &["--home", "/home/user", "--area", "settings"]);
    assert_eq!(code, 1, "{doc}");
    // Neither side installs the sway session, so both sessions are
    // compared. Regolith's key that stays and the key nobody sets in a
    // schema that is not Regolith's make no change, and the relocatable
    // schema has no rows.
    let both = |kind: &str, key: &str, before: Value, after: Value| {
        ["i3", "sway"].map(|s| {
            change(
                "settings",
                kind,
                key,
                json!(s),
                before.clone(),
                after.clone(),
            )
        })
    };
    let flashback = "org.gnome.gnome-flashback:/org/gnome/gnome-flashback/";
    let mut expected = Vec::new();
    expected.extend(both(
        "value",
        &format!("{flashback}:desktop"),
        json!("true"),
        json!("false"),
    ));
    expected.extend(both(
        "origin",
        &format!("{flashback}:root-background"),
        json!({ "kind": "default", "path": format!("{SCHEMA_DIR}/test.gschema.xml") }),
        json!({
            "kind": "override",
            "path": format!("{SCHEMA_DIR}/20_test.gschema.override"),
            "desktop": null,
        }),
    ));
    expected.extend(both(
        "added",
        "org.regolith.added:/org/regolith/added/:look",
        Value::Null,
        json!("'ayu'"),
    ));
    expected.extend(both(
        "removed",
        "org.regolith.removed:/org/regolith/removed/:look",
        json!("'lascaille'"),
        Value::Null,
    ));
    assert_eq!(changes(&doc), expected);
}

#[test]
fn keys_compare_where_a_value_comes_from_who_reads_it_and_the_look() {
    let (from, to) = (noble(), noble());
    // The same gaps from another file; i3 reads them after; the look is
    // chosen by its setting after.
    from.file("/home/user/.Xresources", "wm.gaps.inner: 4\n");
    to.file(
        "/home/user/.config/regolith3/Xresources",
        "wm.gaps.inner: 4\nregolith.look.path: /usr/share/regolith-look/ayu\n",
    )
    .file("/usr/share/regolith-look/ayu/root", "")
    .file(
        "/etc/regolith/i3/config",
        "set_from_resource $gaps wm.gaps.inner 8\ngaps inner $gaps\n",
    );
    let (code, doc) = compare(&from, &to, &["--home", "/home/user", "--area", "keys"]);
    assert_eq!(code, 1, "{doc}");
    let both = |kind: &str, key: &str, before: Value, after: Value| {
        ["i3", "sway"].map(|s| change("keys", kind, key, json!(s), before.clone(), after.clone()))
    };
    let origin = |path: &str| json!({ "entry": "wm.gaps.inner", "path": path });
    let mut expected = Vec::new();
    expected.extend(both(
        "look",
        "look",
        json!({ "folder": null, "source": "default" }),
        json!({ "folder": "/usr/share/regolith-look/ayu", "source": "setting" }),
    ));
    expected.extend(both(
        "value",
        "regolith.look.path",
        Value::Null,
        json!("/usr/share/regolith-look/ayu"),
    ));
    let [i3, sway] = both(
        "origin",
        "wm.gaps.inner",
        origin("/home/user/.Xresources"),
        origin("/home/user/.config/regolith3/Xresources"),
    );
    expected.push(i3);
    // A key whose value stays can still change its readers.
    expected.push(change(
        "keys",
        "readers",
        "wm.gaps.inner",
        json!("i3"),
        json!([]),
        json!([{ "path": "/etc/regolith/i3/config", "variable": "$gaps", "default": "8" }]),
    ));
    expected.push(sway);
    assert_eq!(changes(&doc), expected);
}

/// A recording of sway 1.11 with two outputs and no resources.
fn sway_recording() -> TempTree {
    let ok = |data: Value| json!({"status": "ok", "error": null, "data": data});
    let doc = json!({
        "schema_version": 1,
        "session": "sway",
        "socket": "/run/user/1000/sway-ipc.1000.1.sock",
        "probes": {
            "wm.version": ok(json!({"major": 1, "minor": 11, "patch": 0, "variant": "sway",
                "human_readable": "1.11", "loaded_config_file_name": "/etc/regolith/sway/config"})),
            "wm.outputs": ok(json!([output("HDMI-1", true, 1920), output("eDP-1", true, 2560)])),
            "systemd.environment": ok(json!(["LANG=C.UTF-8", "XDG_SESSION_TYPE=wayland"])),
        },
    });
    let tree = TempTree::new();
    tree.file("/snapshot.json", serde_json::to_vec(&doc).unwrap());
    tree
}

#[test]
fn another_window_manager_is_one_change_and_items_one_side_lacks_are_unknown() {
    let from = recording(
        "4.23",
        json!([output("HDMI-1", true, 1920)]),
        "Xft.dpi:\t96\n",
        None,
    );
    let to = sway_recording();
    let (code, doc) = compare(&from, &to, &[]);
    assert_eq!(code, 1, "{doc}");
    // The window managers differ: their versions are not compared, and
    // only the session is a change. An output sway reports and i3 did not
    // is added; resources, bars and units that one side does not have
    // are unknown and skipped, not removed.
    let added = json!({
        "name": "eDP-1", "active": true, "primary": false, "current_workspace": null,
        "make": null, "model": null, "serial": null,
        "rect": { "x": 0, "y": 0, "width": 2560, "height": 1080 },
    });
    assert_eq!(
        changes(&doc),
        [
            change(
                "live",
                "value",
                "environment.XDG_SESSION_TYPE",
                Value::Null,
                json!("x11"),
                json!("wayland"),
            ),
            change(
                "live",
                "changed",
                "output.HDMI-1",
                Value::Null,
                json!({ "primary": true }),
                json!({ "primary": false }),
            ),
            change(
                "live",
                "added",
                "output.eDP-1",
                Value::Null,
                Value::Null,
                added
            ),
            change(
                "live",
                "value",
                "wm.session",
                Value::Null,
                json!("i3"),
                json!("sway")
            ),
        ]
    );
    let probes: Vec<&str> = doc["skipped"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|s| s["probe"].as_str())
        .collect();
    assert_eq!(
        probes,
        ["systemd.units", "trawl.resources", "wm.bar_ids", "wm.bars"]
    );
}

#[test]
fn the_text_form_names_each_side_every_change_and_why_areas_were_skipped() {
    let (from, to) = (noble(), noble());
    from.file("/home/user/.Xresources", "wm.bar.trayoutput: primary\n");
    to.file("/home/user/.Xresources", "wm.bar.trayoutput: none\n")
        .file("/etc/regolith/version", "REGOLITH_VERSION=3.5\n");
    let out = doctor(&[
        "compare",
        "--from",
        path(&from),
        "--to",
        path(&to),
        "--home",
        "/home/user",
        "--area",
        "system",
        "--area",
        "keys",
        "--area",
        "live",
    ]);
    assert_eq!(out.status.code(), Some(1));
    let (a, b) = (path(&from), path(&to));
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        format!(
            "from: root {a}, home /home/user\nto: root {b}, home /home/user\nsystem\n  changed regolith: \"3.4\" -> \"3.5\"\nkeys\n  value wm.bar.trayoutput [i3]: \"primary\" -> \"none\"\n  value wm.bar.trayoutput [sway]: \"primary\" -> \"none\"\nskipped live: needs-session (a side has no session data)\n3 changes (system: changed 1; keys: value 2); skipped: live\n"
        )
    );
    // A root with a recording against a snapshot: the areas that read
    // files are skipped, the session is named, and a probe the snapshot
    // did not record is skipped without an explanation.
    let snapshot = recording("4.23", json!([]), "", None);
    let s = path(&snapshot);
    let out = doctor(&["compare", "--from", a, "--to", s, "--from-snapshot", s]);
    assert_eq!(out.status.code(), Some(0));
    let mut text = format!(
        "from: root {a} with snapshot {s}, session i3\nto: snapshot {s}, session i3\nlive\n"
    );
    for area in [
        "system", "packages", "sources", "keys", "settings", "session", "findings",
    ] {
        text.push_str(&format!(
            "skipped {area}: needs-root (a snapshot side has no files)\n"
        ));
    }
    text.push_str("skipped live systemd.units: probe-not-ok\n0 changes; skipped: system, packages, sources, keys, settings, session, findings\n");
    assert_eq!(String::from_utf8_lossy(&out.stdout), text);
}

#[test]
fn package_versions_and_source_options_compare_as_apt_reads_them() {
    let (from, to) = (noble(), noble());
    let status = |look: &str, gaps: &str| {
        [
            stanza("dpkg", "amd64", "1.22.6ubuntu6", ""),
            stanza(
                "regolith-desktop",
                "all",
                "3.4.0-1regolith-noble",
                "Depends: x-terminal-emulator",
            ),
            // A package that provides what Regolith depends on concerns it.
            stanza("alacritty", "amd64", look, "Provides: x-terminal-emulator"),
            // A version dpkg's syntax rejects compares byte by byte.
            stanza("regolith-look-ayu", "all", look, ""),
            // A version missing on one side makes no change.
            format!("Package: regolith-i3-gaps\nStatus: install ok installed\nArchitecture: amd64\n{gaps}\n"),
        ]
        .join("\n")
    };
    from.file("/var/lib/dpkg/status", status("1.0 beta", ""));
    to.file(
        "/var/lib/dpkg/status",
        status("1.0 gamma", "Version: 4.22-1\n"),
    );
    // deb822 sources: a second stanza for the same suite is passed over;
    // trusted spelled `no` and `maybe`; an inline key.
    let regolith = "Types: deb\nURIs: https://archive.regolith-desktop.com/ubuntu/stable\nSuites: noble\nComponents: v3.4\n";
    for tree in [&from, &to] {
        std::fs::remove_file(tree.path("/etc/apt/sources.list.d/regolith.list")).unwrap();
    }
    from.file(
        "/etc/apt/sources.list.d/regolith.sources",
        format!("{regolith}Trusted: no\n\n{regolith}Trusted: yes\n"),
    );
    to.file(
        "/etc/apt/sources.list.d/regolith.sources",
        format!("{regolith}Trusted: maybe\nSigned-By:\n -----BEGIN PGP PUBLIC KEY BLOCK-----\n .\n   abc  \n -----END PGP PUBLIC KEY BLOCK-----\n"),
    );
    let upgraded = change(
        "packages",
        "upgraded",
        "alacritty",
        Value::Null,
        json!("1.0 beta"),
        json!("1.0 gamma"),
    );
    let (code, doc) = compare(&from, &to, &["--area", "packages"]);
    assert_eq!(code, 1, "{doc}");
    assert_eq!(changes(&doc), std::slice::from_ref(&upgraded));
    let (code, doc) = compare(
        &from,
        &to,
        &["--area", "packages", "--area", "sources", "--all"],
    );
    assert_eq!(code, 1, "{doc}");
    assert_eq!(
        changes(&doc),
        [
            upgraded,
            change(
                "packages",
                "upgraded",
                "regolith-look-ayu",
                Value::Null,
                json!("1.0 beta"),
                json!("1.0 gamma"),
            ),
            change(
                "sources",
                "options",
                "deb https://archive.regolith-desktop.com/ubuntu/stable/ noble",
                Value::Null,
                json!({ "signed_by": [], "trusted": false }),
                json!({
                    "signed_by": "-----BEGIN PGP PUBLIC KEY BLOCK-----\n\nabc\n-----END PGP PUBLIC KEY BLOCK-----",
                    "trusted": "maybe",
                }),
            ),
        ]
    );
}

#[test]
fn a_side_that_cannot_be_read_is_named() {
    use std::os::unix::fs::PermissionsExt;
    let read = |file: &str, area: &str| {
        let (from, to) = (sessions_tree(), sessions_tree());
        if !to.path(file).exists() {
            to.file(file, "");
        }
        std::fs::set_permissions(to.path(file), std::fs::Permissions::from_mode(0o000)).unwrap();
        let out = doctor(&[
            "compare",
            "--from",
            path(&from),
            "--to",
            path(&to),
            "--home",
            "/home/user",
            "--area",
            area,
        ]);
        std::fs::set_permissions(to.path(file), std::fs::Permissions::from_mode(0o755)).unwrap();
        (
            out.status.code(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };
    // As an unprivileged user, as CI runs the tests: a file of mode 000
    // cannot be read.
    for (file, area) in [
        ("/etc/os-release", "system"),
        ("/etc/os-release", "packages"),
        ("/etc/regolith/version", "system"),
        ("/var/lib/dpkg/status", "packages"),
        ("/var/lib/apt/extended_states", "packages"),
        ("/etc/apt/sources.list", "sources"),
        ("/etc/environment", "session"),
        ("/usr/share/xsessions/regolith-x11.desktop", "settings"),
    ] {
        assert_eq!(
            read(file, area),
            (
                Some(3),
                format!(
                    "regolith-doctor: cannot read the --to side: cannot read `{file}`: Permission denied (os error 13)\n"
                )
            ),
            "{area}"
        );
    }
    // The schema folder itself, too.
    let (from, to) = (sessions_tree(), sessions_tree());
    let schemas = to.path(SCHEMA_DIR);
    to.dir(SCHEMA_DIR);
    std::fs::set_permissions(&schemas, std::fs::Permissions::from_mode(0o000)).unwrap();
    let out = doctor(&[
        "compare",
        "--from",
        path(&from),
        "--to",
        path(&to),
        "--area",
        "settings",
    ]);
    std::fs::set_permissions(&schemas, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(out.status.code(), Some(3));
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        format!(
            "regolith-doctor: cannot read the --to side: cannot read `{SCHEMA_DIR}/gschemas.compiled`: Permission denied (os error 13)\n"
        )
    );
}

#[test]
fn the_same_window_manager_compares_its_version_outputs_and_units() {
    let unit = |result: &str| {
        Some(
            json!([{"unit": "regolith-compositor-picom.service", "active_state": "active",
            "sub_state": "running", "result": result, "n_restarts": 0}]),
        )
    };
    let from = recording(
        "4.24",
        json!([output("HDMI-1", true, 1920), output("DP-2", false, 1280)]),
        "Xft.dpi:\t96\n",
        unit("success"),
    );
    let to = recording(
        "4.24",
        json!([output("HDMI-1", true, 1920)]),
        "Xft.dpi:\t96\n",
        unit("exit-code"),
    );
    let (code, doc) = compare(&from, &to, &["--session", "i3"]);
    assert_eq!(code, 1, "{doc}");
    // The version is the same: no change for it. An output gone and a
    // unit whose result changed are.
    let gone = json!({
        "name": "DP-2", "active": false, "primary": false, "current_workspace": null,
        "make": null, "model": null, "serial": null,
        "rect": { "x": 0, "y": 0, "width": 1280, "height": 1080 },
    });
    assert_eq!(
        changes(&doc),
        [
            change(
                "live",
                "removed",
                "output.DP-2",
                Value::Null,
                gone,
                Value::Null
            ),
            change(
                "live",
                "changed",
                "unit.regolith-compositor-picom.service",
                Value::Null,
                json!({ "result": "success" }),
                json!({ "result": "exit-code" }),
            ),
        ]
    );
    // A recording without the version: the versions are not compared,
    // and the probe is named as skipped.
    let mut doc: Value =
        serde_json::from_slice(&std::fs::read(to.path("/snapshot.json")).unwrap()).unwrap();
    doc["probes"].as_object_mut().unwrap().remove("wm.version");
    to.file("/snapshot.json", serde_json::to_vec(&doc).unwrap());
    let (_, doc) = compare(&from, &to, &["--area", "live"]);
    assert!(changes(&doc).iter().all(|c| c.2 != "wm.version"), "{doc}");
    assert!(
        doc["skipped"]
            .as_array()
            .unwrap()
            .contains(&json!({ "area": "live", "probe": "wm.version", "reason": "probe-not-ok" })),
        "{doc}"
    );
}

#[test]
fn the_running_system_as_a_side_asks_its_session() {
    // No session runs here: the root `/` asked live has no session data,
    // and a snapshot has no files, so nothing is compared.
    let snapshot = recording("4.24", json!([]), "", None);
    let out = doctor(&["--json", "compare", "--from", "/", "--to", path(&snapshot)]);
    assert_eq!(out.status.code(), Some(3));
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["from"]["root"], "/");
    assert_eq!(doc["from"]["session"], Value::Null);
    assert_eq!(doc["areas"], json!([]));
    assert_eq!(
        doc["skipped"].as_array().unwrap().last().unwrap(),
        &json!({ "area": "live", "reason": "needs-session" })
    );
}

#[test]
fn persisting_findings_follow_the_session_asked_for() {
    let (from, to) = (noble(), noble());
    let (_, all) = compare(&from, &to, &["--area", "findings"]);
    let (code, i3) = compare(&from, &to, &["--area", "findings", "--session", "i3"]);
    assert_eq!(code, 0, "{i3}");
    let count = |doc: &Value| doc["summary"]["findings"]["persisting"].as_u64().unwrap();
    assert!(count(&i3) <= count(&all), "{i3} {all}");
}
