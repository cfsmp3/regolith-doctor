//! End-to-end tests of `compare`: two trees or recordings made here, set
//! side by side. No session runs.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::{Command, Output};

use doctor_core::testutil::{Rpm, TempTree, Value, json, rpm_database};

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
