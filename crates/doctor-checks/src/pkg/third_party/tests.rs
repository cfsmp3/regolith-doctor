use doctor_core::testutil::{Rpm, rpm_database};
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

// rpm systems (Fedora): the Mesa split from rpm's database.

const DB: &str = "/usr/lib/sysimage/rpm/rpmdb.sqlite";
const FEDORA: &str = "ID=fedora\nVERSION_ID=44\n";

/// An rpm package of `arch` at `[epoch:]version-release`, built from the
/// source rpm `source` at the same version (none when `source` is `None`).
fn rpm(name: &str, evr: &str, arch: &str, source: Option<&str>) -> Rpm {
    let (epoch, rest) = match evr.split_once(':') {
        Some((e, rest)) => (Some(e.parse().unwrap()), rest),
        None => (None, evr),
    };
    let (version, release) = rest.rsplit_once('-').unwrap();
    Rpm {
        epoch,
        version: version.to_owned(),
        release: release.to_owned(),
        arch: Some(arch.to_owned()),
        source_rpm: source.map(|s| format!("{s}-{version}-{release}.src.rpm")),
        ..Rpm::new(name)
    }
}

/// A Mesa package of the source `mesa`.
fn fedora_mesa(name: &str, evr: &str, arch: &str) -> Rpm {
    rpm(name, evr, arch, Some("mesa"))
}

/// Both Regolith sessions from the COPR, and the `rpm` package.
fn copr_sessions() -> Vec<Rpm> {
    vec![
        Rpm::regolith("regolith-session-flashback"),
        Rpm::regolith("regolith-session-sway"),
        rpm("rpm", "6.0.1-1.fc44", "x86_64", Some("rpm")),
    ]
}

/// A Fedora root whose rpm database holds `packages`.
fn rpm_tree(packages: &[Rpm]) -> Tree {
    let tree = Tree::new();
    tree.file("/etc/os-release", FEDORA)
        .file(DB, rpm_database(packages));
    tree
}

/// The packages of [`copr_sessions`] and `more`.
fn with_sessions(more: Vec<Rpm>) -> Vec<Rpm> {
    let mut all = copr_sessions();
    all.extend(more);
    all
}

/// `(package, note)` of each evidence entry of the only finding, checking
/// that each one is rpm's database without a line.
fn rpm_evidence(found: &[Finding]) -> Vec<(String, String)> {
    assert_eq!(found.len(), 1, "{found:?}");
    found[0]
        .evidence
        .iter()
        .map(|e| {
            assert_eq!((e.path.as_deref(), e.line), (Some(DB), None), "{e:?}");
            (e.package.clone().unwrap(), e.note.clone().unwrap())
        })
        .collect()
}

fn pair(package: &str, note: &str) -> (String, String) {
    (package.to_owned(), note.to_owned())
}

#[test]
fn both_checks_run_on_rpm_systems() {
    assert_eq!(ThirdParty.package_system(), None);
}

#[test]
fn an_rpm_mesa_split_names_every_version() {
    let tree = rpm_tree(&with_sessions(vec![
        fedora_mesa("mesa-libGL", "26.3.2-3.fc44", "x86_64"),
        fedora_mesa("mesa-dri-drivers", "26.3.1-1.fc44", "x86_64"),
        fedora_mesa("mesa-libEGL", "26.3.2-3.fc44", "x86_64"),
    ]));
    let found = tree.run(ThirdParty);
    assert_eq!(
        rpm_evidence(&found),
        [
            pair("mesa-libEGL", "26.3.2-3.fc44"),
            pair("mesa-libGL", "26.3.2-3.fc44"),
            pair("mesa-dri-drivers", "26.3.1-1.fc44"),
        ]
    );
    let finding = &found[0];
    assert_eq!(finding.severity, Severity::Error);
    assert_eq!(finding.sessions, [Session::I3, Session::Sway]);
    assert!(
        finding.message.starts_with(
            "Mesa (x86_64) is installed at 2 versions, 26.3.2-3.fc44, 26.3.1-1.fc44: "
        ),
        "{finding:?}"
    );
    assert_eq!(finding.fixes.len(), 1);
    let advice = &finding.fixes[0].summary;
    assert!(
        advice.contains("dnf") && !advice.contains("apt"),
        "{advice}"
    );
}

#[test]
fn other_sources_and_a_whole_set_are_quiet_on_rpm() {
    let tree = rpm_tree(&with_sessions(vec![
        fedora_mesa("mesa-dri-drivers", "26.3.2-3.fc44", "x86_64"),
        fedora_mesa("mesa-libEGL", "26.3.2-3.fc44", "x86_64"),
        rpm("glx-utils", "9.0.0-11.fc44", "x86_64", Some("mesa-demos")),
        rpm(
            "mesa-va-drivers-freeworld",
            "26.3.2-1.fc44",
            "x86_64",
            Some("mesa-freeworld"),
        ),
        rpm(
            "mesa-compat-libOSMesa",
            "25.0.7-7.fc44",
            "x86_64",
            Some("mesa-compat"),
        ),
        rpm("mesa-libgbm", "1-1", "x86_64", None),
    ]));
    assert_eq!(tree.run(ThirdParty), []);
    let tree = rpm_tree(&with_sessions(vec![
        fedora_mesa("mesa-dri-drivers", "25.0.1-1.fc44", "x86_64"),
        fedora_mesa("mesa-libGL", "25.0.1-1.fc44", "x86_64"),
    ]));
    assert_eq!(tree.run(ThirdParty), []);
}

#[test]
fn rpm_versions_compare_with_epochs_and_rpm_order() {
    let tree = rpm_tree(&with_sessions(vec![
        fedora_mesa("mesa-libGL", "1:26.3.2-3.fc44", "x86_64"),
        fedora_mesa("mesa-dri-drivers", "26.3.2-3.fc44", "x86_64"),
    ]));
    assert_eq!(
        rpm_evidence(&tree.run(ThirdParty)),
        [
            pair("mesa-libGL", "1:26.3.2-3.fc44"),
            pair("mesa-dri-drivers", "26.3.2-3.fc44"),
        ]
    );
    let tree = rpm_tree(&with_sessions(vec![
        fedora_mesa("mesa-libGL", "0:26.3.2-3.fc44", "x86_64"),
        fedora_mesa("mesa-dri-drivers", "26.3.2-3.fc44", "x86_64"),
    ]));
    assert_eq!(tree.run(ThirdParty), []);
    // One version spelled two ways is listed once, in the first spelling;
    // the copies of one name stay in a fixed order.
    let tree = rpm_tree(&with_sessions(vec![
        fedora_mesa("mesa-libGL", "26.3.2-3.fc44", "x86_64"),
        fedora_mesa("mesa-libGL", "0:26.3.2-3.fc44", "x86_64"),
        fedora_mesa("mesa-dri-drivers", "26.3.1-1.fc44", "x86_64"),
    ]));
    let found = tree.run(ThirdParty);
    assert_eq!(
        rpm_evidence(&found),
        [
            pair("mesa-libGL", "0:26.3.2-3.fc44"),
            pair("mesa-libGL", "26.3.2-3.fc44"),
            pair("mesa-dri-drivers", "26.3.1-1.fc44"),
        ]
    );
    assert!(
        found[0]
            .message
            .contains("2 versions, 0:26.3.2-3.fc44, 26.3.1-1.fc44: "),
        "{found:?}"
    );
    // rpm puts a `^` snapshot before the next dotted release; Debian's
    // order would not.
    let tree = rpm_tree(&with_sessions(vec![
        fedora_mesa("mesa-libGL", "26.3.2^20261201git-1.fc44", "x86_64"),
        fedora_mesa("mesa-dri-drivers", "26.3.2.1-1.fc44", "x86_64"),
    ]));
    let found = tree.run(ThirdParty);
    assert_eq!(
        rpm_evidence(&found),
        [
            pair("mesa-dri-drivers", "26.3.2.1-1.fc44"),
            pair("mesa-libGL", "26.3.2^20261201git-1.fc44"),
        ]
    );
    assert!(
        found[0]
            .message
            .contains("2 versions, 26.3.2.1-1.fc44, 26.3.2^20261201git-1.fc44: "),
        "{found:?}"
    );
}

#[test]
fn each_rpm_architecture_is_judged_on_its_own() {
    let tree = rpm_tree(&with_sessions(vec![
        fedora_mesa("mesa-dri-drivers", "26.3.2-3.fc44", "x86_64"),
        fedora_mesa("mesa-libGL", "26.3.2-3.fc44", "x86_64"),
        fedora_mesa("mesa-dri-drivers", "26.3.1-1.fc44", "i686"),
        fedora_mesa("mesa-libGL", "26.3.1-1.fc44", "i686"),
    ]));
    assert_eq!(tree.run(ThirdParty), []);
    let tree = rpm_tree(&[
        Rpm::regolith("regolith-session-flashback"),
        fedora_mesa("mesa-dri-drivers", "26.3.2-3.fc44", "i686"),
        fedora_mesa("mesa-libGL", "26.3.1-1.fc44", "i686"),
    ]);
    let found = tree.run(ThirdParty);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0]
            .message
            .starts_with("Mesa (i686) is installed at 2 versions")
    );
    assert_eq!(found[0].sessions, [Session::I3]);
}

#[test]
fn noarch_counts_with_the_rpm_package_or_on_its_own() {
    let filesystem = |evr: &str| fedora_mesa("mesa-filesystem", evr, "noarch");
    let tree = rpm_tree(&with_sessions(vec![
        filesystem("26.3.1-1.fc44"),
        fedora_mesa("mesa-dri-drivers", "26.3.2-3.fc44", "x86_64"),
    ]));
    let found = tree.run(ThirdParty);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].message.starts_with("Mesa (x86_64) "), "{found:?}");

    let sessions = || {
        vec![
            Rpm::regolith("regolith-session-flashback"),
            Rpm::regolith("regolith-session-sway"),
        ]
    };
    let mut packages = sessions();
    packages.extend([
        filesystem("26.3.1-1.fc44"),
        fedora_mesa("mesa-dri-drivers", "26.3.2-3.fc44", "x86_64"),
    ]);
    assert_eq!(rpm_tree(&packages).run(ThirdParty), []);

    let mut packages = sessions();
    packages.extend([
        filesystem("26.3.1-1.fc44"),
        Rpm {
            arch: None,
            ..rpm("mesa", "26.3.2-3.fc44", "noarch", None)
        },
    ]);
    let found = rpm_tree(&packages).run(ThirdParty);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].message.starts_with("Mesa (noarch) "), "{found:?}");
}

#[test]
fn a_package_installed_twice_at_two_versions_is_a_split() {
    let tree = rpm_tree(&with_sessions(vec![
        fedora_mesa("mesa-dri-drivers", "26.3.2-3.fc44", "x86_64"),
        fedora_mesa("mesa-dri-drivers", "26.3.1-1.fc44", "x86_64"),
    ]));
    assert_eq!(
        rpm_evidence(&tree.run(ThirdParty)),
        [
            pair("mesa-dri-drivers", "26.3.2-3.fc44"),
            pair("mesa-dri-drivers", "26.3.1-1.fc44"),
        ]
    );
}

#[test]
fn rpm_needs_a_package_of_the_regolith_copr() {
    let mesa = || {
        vec![
            fedora_mesa("mesa-dri-drivers", "26.3.2-3.fc44", "x86_64"),
            fedora_mesa("mesa-libGL", "26.3.1-1.fc44", "x86_64"),
        ]
    };
    let mut packages = vec![
        Rpm::new("regolith-session-flashback"),
        Rpm {
            vendor: Some("Fedora Copr - user someone".to_owned()),
            ..Rpm::new("regolith-session-sway")
        },
    ];
    packages.extend(mesa());
    assert_eq!(rpm_tree(&packages).run(ThirdParty), []);
    let mut packages = vec![Rpm::regolith("regolith-look-default")];
    packages.extend(mesa());
    let found = rpm_tree(&packages).run(ThirdParty);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].sessions, []);
}

#[test]
fn netcat_is_not_judged_on_rpm() {
    let tree = rpm_tree(&with_sessions(vec![
        Rpm::regolith("i3xrocks-rofication"),
        Rpm::new("netcat-traditional").with_files(vec![doctor_core::testutil::RpmFile::regular(
            "/usr/bin/nc",
            "",
        )]),
    ]));
    tree.file("/usr/bin/nc", "");
    assert_eq!(tree.run(ThirdParty), []);
}

#[test]
fn an_rpm_root_without_its_database_is_quiet() {
    let tree = Tree::new();
    tree.file("/etc/os-release", FEDORA);
    assert_eq!(tree.run(ThirdParty), []);
    std::fs::create_dir_all(tree.host(DB)).unwrap();
    assert_eq!(tree.run(ThirdParty), []);
    let tree = Tree::new();
    tree.file("/etc/os-release", FEDORA).file(
        "/var/lib/rpm/rpmdb.sqlite",
        rpm_database(&with_sessions(vec![
            fedora_mesa("mesa-dri-drivers", "26.3.2-3.fc44", "x86_64"),
            fedora_mesa("mesa-libGL", "26.3.1-1.fc44", "x86_64"),
        ])),
    );
    let found = tree.run(ThirdParty);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(
        found[0].evidence[0].path.as_deref(),
        Some("/var/lib/rpm/rpmdb.sqlite")
    );
}
