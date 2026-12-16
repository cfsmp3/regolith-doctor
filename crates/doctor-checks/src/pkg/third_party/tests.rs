use doctor_core::{Check, Severity};

use super::super::testing::{dpkg, installed};
use super::*;
use crate::apt::testing::Tree;

const STATUS: &str = "/var/lib/dpkg/status";
const V: &str = "4.13.1-1regolith-resolute";
const MESA: &str = "26.2.4-1ubuntu1~26.04.1";
const OLD_MESA: &str = "26.0.8-1ubuntu0.3";

/// `(severity, sessions, [(path, line, package, note)])` of each finding.
type Row = (
    Severity,
    Vec<Session>,
    Vec<(Option<String>, Option<u32>, Option<String>, Option<String>)>,
);

fn rows(tree: &Tree) -> Vec<Row> {
    tree.run(ThirdParty)
        .into_iter()
        .map(|f| {
            (
                f.severity,
                f.sessions,
                f.evidence
                    .into_iter()
                    .map(|e| (e.path, e.line, e.package, e.note))
                    .collect(),
            )
        })
        .collect()
}

fn mesa(name: &str, version: &str, extra: &[&str]) -> String {
    let source = format!("Source: mesa ({version})");
    let mut fields = vec![source.as_str()];
    fields.extend_from_slice(extra);
    installed(name, version, &fields)
}

fn base() -> String {
    [
        dpkg(),
        installed("regolith-session-flashback", V, &[]),
        installed("regolith-session-sway", V, &[]),
    ]
    .concat()
}

#[test]
fn a_split_mesa_names_every_version() {
    let tree = Tree::new();
    let text = [
        base(),
        mesa("libglx-mesa0", MESA, &[]),
        mesa("libgl1-mesa-dri", OLD_MESA, &[]),
        mesa("libegl-mesa0", MESA, &[]),
        installed("mesa-utils", "9.0.0-2build1", &["Source: mesa-demos"]),
    ]
    .concat();
    tree.file(STATUS, &text);
    let found = tree.run(ThirdParty);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].message.contains(MESA) && found[0].message.contains(OLD_MESA));
    let evidence: Vec<(Option<String>, Option<String>)> = found[0]
        .evidence
        .iter()
        .map(|e| (e.package.clone(), e.note.clone()))
        .collect();
    let row = |name: &str, version: &str| (Some(name.to_owned()), Some(version.to_owned()));
    assert_eq!(
        evidence,
        [
            row("libegl-mesa0", MESA),
            row("libglx-mesa0", MESA),
            row("libgl1-mesa-dri", OLD_MESA),
        ]
    );
    assert_eq!(found[0].severity, Severity::Error);
    assert_eq!(found[0].sessions, [Session::I3, Session::Sway]);
    assert!(
        found[0]
            .evidence
            .iter()
            .all(|e| e.path.as_deref() == Some(STATUS) && e.line.is_some())
    );
}

#[test]
fn malformed_mesa_versions_are_listed_after_valid_versions() {
    let tree = Tree::new();
    for malformed_first in [true, false] {
        let mut packages = [
            mesa("libegl-mesa0", "invalid", &[]),
            mesa("libglx-mesa0", "unknown", &[]),
            mesa("libgbm1", "invalid", &[]),
            mesa("libgl1-mesa-dri", MESA, &[]),
        ];
        if !malformed_first {
            packages.reverse();
        }
        tree.file(STATUS, base() + &packages.concat());
        let findings = tree.run(ThirdParty);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert!(
            findings[0]
                .message
                .contains(&format!("3 versions, {MESA}, invalid, unknown")),
            "{findings:?}"
        );
    }
}

#[test]
fn one_version_per_architecture_and_by_source_only() {
    let tree = Tree::new();
    // `all` counts with the native packages; i386 on its own.
    let text = [
        base(),
        mesa("libegl-mesa0", MESA, &[]),
        mesa("mesa-vulkan-drivers", MESA, &["Architecture: all"])
            .replace("Architecture: amd64\n", ""),
        mesa("libgl1-mesa-dri", OLD_MESA, &[]).replace("amd64", "i386"),
        installed("mesa-utils", "8.0-1", &["Source: mesa-demos"]),
        installed("libmesa-unrelated", OLD_MESA, &[]),
    ]
    .concat();
    tree.file(STATUS, &text);
    assert_eq!(rows(&tree), []);
    // A whole Mesa at a PPA's version is not a finding.
    let ppa = "26.3.0~kisak1~resolute";
    let text = [
        base(),
        mesa("libegl-mesa0", ppa, &[]),
        mesa("libgl1-mesa-dri", ppa, &[]),
    ]
    .concat();
    tree.file(STATUS, &text);
    assert_eq!(rows(&tree), []);
    // A package without `Source:` is its own source: mesa itself.
    let text = [
        base(),
        installed("mesa", OLD_MESA, &[]),
        mesa("libegl-mesa0", MESA, &[]),
    ]
    .concat();
    tree.file(STATUS, &text);
    assert_eq!(rows(&tree).len(), 1);
}

#[test]
fn nothing_without_a_regolith_package() {
    let tree = Tree::new();
    let text = [
        dpkg(),
        mesa("libegl-mesa0", MESA, &[]),
        mesa("libgl1-mesa-dri", OLD_MESA, &[]),
    ]
    .concat();
    tree.file(STATUS, &text);
    assert_eq!(rows(&tree), []);
}

fn netcat_tree(target: &str) -> Tree {
    let tree = Tree::new();
    let text = [
        base(),
        installed("i3xrocks-rofication", "6.0.1-1regolith-resolute", &[]),
        installed("netcat-traditional", "1.10-50.1build1", &[]),
        installed("netcat-openbsd", "1.234-1", &[]),
    ]
    .concat();
    tree.file(STATUS, &text)
        .file(
            "/var/lib/dpkg/info/netcat-traditional.list",
            "/.\n/bin\n/bin/nc.traditional\n",
        )
        .file(
            "/var/lib/dpkg/info/netcat-openbsd.list",
            "/.\n/bin\n/bin/nc.openbsd\n",
        )
        .file("/usr/bin/nc.traditional", "")
        .file("/usr/bin/nc.openbsd", "")
        .link("/bin", "usr/bin")
        .link("/etc/alternatives/nc", target)
        .link("/usr/bin/nc", "/etc/alternatives/nc");
    tree
}

#[test]
fn traditional_netcat_under_the_rofication_block() {
    let tree = netcat_tree("/bin/nc.traditional");
    assert_eq!(
        rows(&tree),
        [(
            Severity::Warning,
            vec![Session::I3],
            vec![
                (
                    Some("/usr/bin/nc".to_owned()),
                    None,
                    Some("netcat-traditional".to_owned()),
                    None
                ),
                (Some(STATUS.to_owned()), Some(17), None, None),
            ],
        )]
    );
    let found = tree.run(ThirdParty);
    assert!(found[0].message.contains("UNIX sockets"), "{found:?}");
    assert_eq!(rows(&netcat_tree("/bin/nc.openbsd")), []);
}

#[test]
fn netcat_matters_only_with_the_block_and_the_i3_session() {
    let tree = netcat_tree("/bin/nc.traditional");
    let text = [
        dpkg(),
        installed("regolith-session-sway", V, &[]),
        installed("i3xrocks-rofication", "6.0.1-1regolith-resolute", &[]),
        installed("netcat-traditional", "1.10-50.1build1", &[]),
    ]
    .concat();
    tree.file(STATUS, &text);
    assert_eq!(rows(&tree), []);
    let text = [
        base(),
        installed("netcat-traditional", "1.10-50.1build1", &[]),
    ]
    .concat();
    tree.file(STATUS, &text);
    assert_eq!(rows(&tree), []);
}

#[test]
fn a_missing_netcat_target_is_quiet_but_an_unreadable_list_is_reported() {
    let tree = netcat_tree("/bin/nc.traditional");
    std::fs::remove_file(tree.host("/usr/bin/nc.traditional")).unwrap();
    assert_eq!(rows(&tree), []);

    tree.file("/usr/bin/nc.traditional", "");
    let list = "/var/lib/dpkg/info/netcat-traditional.list";
    std::fs::remove_file(tree.host(list)).unwrap();
    tree.link(list, "netcat-traditional.list");
    assert!(ThirdParty.run(&tree.context()).is_err());
}
