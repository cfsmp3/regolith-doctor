//! The `packages` area: the installed package set, identified by name and
//! architecture. On a dpkg system: versions in Debian order, dpkg states,
//! holds and apt's automatic marks. On an rpm system: rpm's database with
//! versions in rpm's order, dnf's versionlock as the hold and dnf5's
//! install reasons as the automatic mark.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use doctor_core::version::Version;
use doctor_core::{Context, apt_state, dpkg, installed as installed_set, rpmdb};
use serde_json::{Value, json};

use super::change::{Change, CompareArea};

/// One installed package.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Installed {
    /// `Version:`, when there is one; rpm's `[epoch:]version-release`.
    version: Option<String>,
    /// The last word of `Status:`; `installed` for every rpm package.
    state: String,
    /// Whether the selection is `hold`, or dnf's versionlock names it.
    held: bool,
    /// Whether `extended_states` marks it `Auto-Installed: 1`, or dnf5
    /// installed it as a dependency.
    auto: bool,
}

/// The installed packages of one side.
#[derive(Debug, Clone, Default)]
pub struct Packages {
    /// The native architecture, from the installed `dpkg` (or `rpm`)
    /// package.
    native: Option<String>,
    /// Installed packages by name and architecture, `all` (`noarch`) read
    /// as native.
    installed: BTreeMap<(String, String), Installed>,
    /// Names that concern Regolith: the Regolith packages, every name their
    /// `Depends` and `Pre-Depends` (`Requires`) name in any alternative,
    /// and the installed packages that provide one of those names.
    regolith: BTreeSet<String>,
    /// Whether the set is rpm's: versions in rpm's order, and a foreign
    /// architecture written `name.arch`.
    rpm: bool,
}

/// The architecture a stanza is identified by: `all` (or none) is the
/// native architecture, as in apt's `extended_states`.
fn identity_arch(arch: Option<&str>, native: Option<&str>) -> String {
    match arch.filter(|a| !a.is_empty()) {
        None | Some("all") => native.or(arch).unwrap_or_default().to_owned(),
        Some(arch) => arch.to_owned(),
    }
}

/// Reads the installed set of one side.
pub fn read(cx: &Context) -> Result<Packages, String> {
    let packages = dpkg::read_status(&cx.fs)
        .map_err(|e| e.to_string())?
        .unwrap_or_default();
    let native = dpkg::native_architecture(&packages).map(str::to_owned);
    let native = native.as_deref();
    let mut auto = BTreeMap::new();
    let states = cx
        .fs
        .read_to_string(apt_state::EXTENDED_STATES)
        .map_err(|e| e.to_string())?;
    for stanza in states
        .as_deref()
        .map(dpkg::parse_status)
        .unwrap_or_default()
    {
        let arch = identity_arch(stanza.architecture.as_deref(), native);
        let marked = stanza.field("Auto-Installed").map(str::trim) == Some("1");
        // A later stanza for the same package wins, as apt reads the file.
        auto.insert((stanza.name, arch), marked);
    }
    let mut installed = BTreeMap::new();
    let mut wanted = BTreeSet::new();
    let mut regolith = BTreeSet::new();
    let present: Vec<&dpkg::Package> = packages.iter().filter(|p| p.is_present()).collect();
    for package in &present {
        let arch = identity_arch(package.architecture.as_deref(), native);
        let identity = (package.name.clone(), arch);
        let state = package
            .status
            .as_deref()
            .and_then(|s| s.split_whitespace().last())
            .unwrap_or_default()
            .to_owned();
        let entry = Installed {
            version: package.version.clone().filter(|v| !v.is_empty()),
            state,
            held: package.is_held(),
            auto: auto.get(&identity).copied().unwrap_or(false),
        };
        installed.entry(identity).or_insert(entry);
        if doctor_checks::pkg::is_regolith(package) {
            regolith.insert(package.name.clone());
            for field in ["Depends", "Pre-Depends"] {
                for group in package.relations(field) {
                    wanted.extend(group.into_iter().map(|alternative| alternative.name));
                }
            }
        }
    }
    for package in &present {
        if package.provides().iter().any(|p| wanted.contains(&p.name)) {
            regolith.insert(package.name.clone());
        }
    }
    regolith.extend(wanted);
    Ok(Packages {
        native: native.map(str::to_owned),
        installed,
        regolith,
        rpm: false,
    })
}

/// The name rpm gives the pseudo-packages of imported signing keys.
const GPG_PUBKEY: &str = "gpg-pubkey";

/// Reads the installed set of an rpm side: rpm's database, dnf's
/// versionlock and dnf5's install reasons.
pub fn read_rpm(cx: &Context) -> Result<Packages, String> {
    let packages = installed_set::rpm_packages(&cx.fs)
        .map_err(|e| e.to_string())?
        .unwrap_or_default();
    let locked = doctor_checks::pkg::rpm_locked(&cx.fs).map_err(|e| e.to_string())?;
    let dependencies = doctor_checks::pkg::rpm_dependencies(&cx.fs)
        .map_err(|e| e.to_string())?
        .unwrap_or_default();
    let present: Vec<&rpmdb::RpmPackage> =
        packages.iter().filter(|p| p.name != GPG_PUBKEY).collect();
    let native = present
        .iter()
        .find(|p| p.name == "rpm")
        .and_then(|p| p.arch.clone());
    let mut installed: BTreeMap<(String, String), Installed> = BTreeMap::new();
    let mut wanted = BTreeSet::new();
    let mut regolith = BTreeSet::new();
    for package in &present {
        let arch = match package.arch.as_deref() {
            None | Some("noarch") => native.clone().or_else(|| package.arch.clone()),
            Some(arch) => Some(arch.to_owned()),
        };
        let identity = (package.name.clone(), arch.unwrap_or_default());
        let entry = Installed {
            version: Some(package.evr()),
            state: "installed".to_owned(),
            held: locked.contains(&package.name),
            auto: dependencies.contains(&package.name_arch()),
        };
        // Of several installed versions (an install-only package such as
        // the kernel), the newest counts.
        let newer = installed.get(&identity).is_none_or(|old| {
            rpmdb::evrcmp(old.version.as_deref().unwrap_or_default(), &package.evr())
                == Ordering::Less
        });
        if newer {
            installed.insert(identity, entry);
        }
        if doctor_checks::pkg::is_regolith_rpm(package) {
            regolith.insert(package.name.clone());
            for requirement in &package.requires {
                let names = doctor_checks::pkg::rpm_dependency_names(requirement);
                wanted.extend(names.into_iter().map(str::to_owned));
            }
        }
    }
    for package in &present {
        let provides = package.provides.iter().map(|(name, _)| name);
        if provides.chain(&package.files).any(|n| wanted.contains(n)) {
            regolith.insert(package.name.clone());
        }
    }
    regolith.extend(wanted);
    Ok(Packages {
        native,
        installed,
        regolith,
        rpm: true,
    })
}

/// Version order between two version texts: rpm's order on an rpm side,
/// else Debian's, where texts dpkg's syntax rejects compare byte by byte;
/// a missing version compares equal to anything, so that it makes no
/// change.
fn order(before: Option<&str>, after: Option<&str>, rpm: bool) -> Ordering {
    match (before, after) {
        (Some(a), Some(b)) if rpm => rpmdb::evrcmp(a, b),
        (Some(a), Some(b)) => match (Version::parse(a), Version::parse(b)) {
            (Ok(a), Ok(b)) => a.cmp(&b),
            _ => a.as_bytes().cmp(b.as_bytes()),
        },
        _ => Ordering::Equal,
    }
}

fn text(value: Option<&str>) -> Value {
    value.map_or(Value::Null, |v| json!(v))
}

/// The changes between two installed sets; without `all`, only for the
/// packages that concern Regolith on either side.
pub fn diff(before: &Packages, after: &Packages, all: bool) -> Vec<Change> {
    let identities: BTreeSet<&(String, String)> = before
        .installed
        .keys()
        .chain(after.installed.keys())
        .collect();
    let rpm = before.rpm || after.rpm;
    let mut changes = Vec::new();
    for identity in identities {
        let (name, arch) = identity;
        if !all && !before.regolith.contains(name) && !after.regolith.contains(name) {
            continue;
        }
        let (a, b) = (
            before.installed.get(identity),
            after.installed.get(identity),
        );
        // The name alone stands for the native architecture of every side
        // that has the package.
        let native = [(a, &before.native), (b, &after.native)]
            .iter()
            .filter(|(p, _)| p.is_some())
            .all(|(_, native)| native.as_deref().is_none_or(|n| n == arch));
        let key = if native || arch.is_empty() {
            name.clone()
        } else {
            format!("{name}{}{arch}", if rpm { "." } else { ":" })
        };
        let change = |kind, before, after| {
            Change::new(CompareArea::Packages, kind, key.clone(), before, after)
        };
        match (a, b) {
            (Some(a), None) => {
                changes.push(change("removed", text(a.version.as_deref()), Value::Null));
            }
            (None, Some(b)) => {
                changes.push(change("added", Value::Null, text(b.version.as_deref())));
            }
            (Some(a), Some(b)) => {
                let versions = (text(a.version.as_deref()), text(b.version.as_deref()));
                match order(a.version.as_deref(), b.version.as_deref(), rpm) {
                    Ordering::Less => changes.push(change("upgraded", versions.0, versions.1)),
                    Ordering::Greater => changes.push(change("downgraded", versions.0, versions.1)),
                    Ordering::Equal => {}
                }
                if a.state != b.state {
                    changes.push(change("state", json!(a.state), json!(b.state)));
                }
                if a.held != b.held {
                    changes.push(change("hold", json!(a.held), json!(b.held)));
                }
                if a.auto != b.auto {
                    changes.push(change("auto", json!(a.auto), json!(b.auto)));
                }
            }
            (None, None) => {}
        }
    }
    changes
}

#[cfg(test)]
mod tests {
    use super::*;
    use doctor_core::RootFs;
    use doctor_core::testutil::{Rpm, RpmFile, TempTree, rpm_database};

    fn side(status: &str, extended: Option<&str>) -> (TempTree, Packages) {
        let tree = TempTree::new();
        tree.file("/var/lib/dpkg/status", status);
        if let Some(text) = extended {
            tree.file("/var/lib/apt/extended_states", text);
        }
        let cx = Context::new(RootFs::new(tree.root()).unwrap());
        let packages = read(&cx).unwrap();
        (tree, packages)
    }

    fn stanza(name: &str, arch: &str, status: &str, version: &str, extra: &str) -> String {
        format!(
            "Package: {name}\nStatus: {status}\nArchitecture: {arch}\nVersion: {version}\n{extra}\n"
        )
    }

    const DPKG: &str =
        "Package: dpkg\nStatus: install ok installed\nArchitecture: amd64\nVersion: 1.23\n\n";

    fn tuples(changes: &[Change]) -> Vec<(&str, &str, String, String)> {
        changes
            .iter()
            .map(|c| {
                (
                    c.kind,
                    c.key.as_str(),
                    c.before.to_string(),
                    c.after.to_string(),
                )
            })
            .collect()
    }

    #[test]
    fn versions_states_holds_and_marks() {
        let before = [
            DPKG.to_owned(),
            stanza(
                "trawld",
                "amd64",
                "install ok installed",
                "0.2.5-1-1regolith-noble",
                "Depends: libfoo (>= 1) | libbar, virt",
            ),
            stanza("libfoo", "amd64", "install ok installed", "1:1.0-1", ""),
            stanza("tool", "all", "install ok installed", "2.0", ""),
            stanza("other", "amd64", "install ok installed", "1.0", ""),
            stanza(
                "prov",
                "amd64",
                "install ok installed",
                "1.0",
                "Provides: virt",
            ),
            stanza(
                "gone",
                "amd64",
                "install ok installed",
                "1.0-1regolith-noble",
                "",
            ),
        ]
        .join("\n");
        let after = [
            DPKG.to_owned(),
            stanza(
                "trawld",
                "amd64",
                "install ok unpacked",
                "0.3.1-1regolith-resolute",
                "Depends: libfoo (>= 1) | libbar, virt",
            ),
            stanza("libfoo", "amd64", "hold ok installed", "1:1.0-1.0", ""),
            stanza("tool", "all", "install ok installed", "2.0-0", ""),
            stanza("other", "amd64", "install ok installed", "2.0", ""),
            stanza(
                "prov",
                "amd64",
                "install ok installed",
                "0.9",
                "Provides: virt",
            ),
            stanza(
                "gone",
                "amd64",
                "deinstall ok config-files",
                "1.0-1regolith-noble",
                "",
            ),
        ]
        .join("\n");
        let (_a, a) = side(&before, None);
        let (_b, b) = side(
            &after,
            Some("Package: tool\nArchitecture: amd64\nAuto-Installed: 1\n"),
        );
        let changes = diff(&a, &b, false);
        assert_eq!(
            tuples(&changes),
            [
                (
                    "removed",
                    "gone",
                    "\"1.0-1regolith-noble\"".into(),
                    "null".into()
                ),
                (
                    "upgraded",
                    "libfoo",
                    "\"1:1.0-1\"".into(),
                    "\"1:1.0-1.0\"".into()
                ),
                ("hold", "libfoo", "false".into(), "true".into()),
                ("downgraded", "prov", "\"1.0\"".into(), "\"0.9\"".into()),
                (
                    "upgraded",
                    "trawld",
                    "\"0.2.5-1-1regolith-noble\"".into(),
                    "\"0.3.1-1regolith-resolute\"".into()
                ),
                (
                    "state",
                    "trawld",
                    "\"installed\"".into(),
                    "\"unpacked\"".into()
                ),
            ]
        );
        // `other` and `tool` concern no Regolith package: only with `all`,
        // and `2.0` against `2.0-0` is no change, only the auto mark.
        let all = diff(&a, &b, true);
        assert!(tuples(&all).contains(&("upgraded", "other", "\"1.0\"".into(), "\"2.0\"".into())));
        assert!(tuples(&all).contains(&("auto", "tool", "false".into(), "true".into())));
        assert!(!all.iter().any(|c| c.key == "tool" && c.kind == "upgraded"));
    }

    #[test]
    fn foreign_architectures_keep_their_qualifier() {
        let status = [
            DPKG.to_owned(),
            stanza("libc6", "i386", "install ok installed", "2.39", ""),
        ]
        .join("\n");
        let (_a, a) = side(DPKG, None);
        let (_b, b) = side(&status, None);
        let changes = diff(&a, &b, true);
        assert_eq!(
            tuples(&changes),
            [("added", "libc6:i386", "null".into(), "\"2.39\"".into())]
        );
    }

    /// An rpm side: rpm's database, and dnf's versionlock and dnf5's
    /// install reasons when given.
    fn rpm_side(
        packages: &[Rpm],
        locks: &[&str],
        reasons: &[(&str, &str)],
    ) -> (TempTree, Packages) {
        let tree = TempTree::new();
        tree.file("/etc/os-release", "ID=fedora\nVERSION_ID=44\n")
            .file(rpmdb::PATHS[0], rpm_database(packages));
        if !locks.is_empty() {
            let entries: Vec<String> = locks
                .iter()
                .map(|name| format!("[[packages]]\nname = \"{name}\"\n\n[[packages.conditions]]\nkey = \"evr\"\ncomparator = \"=\"\nvalue = \"1.0-1.fc44\"\n"))
                .collect();
            tree.file(
                "/etc/dnf/versionlock.toml",
                format!("version = \"1.0\"\n\n{}", entries.join("\n")),
            );
        }
        if !reasons.is_empty() {
            let mut state = "version = \"1.0\"\n\n[packages]\n".to_owned();
            for (name_arch, reason) in reasons {
                state.push_str(&format!("\"{name_arch}\" = {{reason = \"{reason}\"}}\n"));
            }
            tree.file("/usr/lib/sysimage/libdnf5/packages.toml", state);
        }
        let cx = Context::new(RootFs::new(tree.root()).unwrap());
        let packages = read_rpm(&cx).unwrap();
        (tree, packages)
    }

    fn rpm(name: &str, version: &str, release: &str, arch: &str) -> Rpm {
        Rpm {
            version: version.into(),
            release: release.into(),
            arch: Some(arch.into()),
            ..Rpm::new(name)
        }
    }

    /// A package of the Regolith COPR.
    fn regolith(name: &str, version: &str, requires: &[&str]) -> Rpm {
        Rpm {
            requires: requires.iter().map(|r| (*r).to_owned()).collect(),
            vendor: Rpm::regolith(name).vendor,
            ..rpm(name, version, "1.fc44", "noarch")
        }
    }

    #[test]
    fn rpm_versions_locks_and_reasons() {
        // `sway-regolith` concerns Regolith through the path it owns,
        // `picom` through the name it provides.
        let sway = RpmFile::regular("/usr/bin/sway", "");
        let mut picom = rpm("picom", "12.5", "1.fc44", "x86_64");
        picom.provides = vec!["regolith-compositor".into()];
        let before = [
            rpm("rpm", "6.0.2", "1.fc44", "x86_64"),
            regolith(
                "regolith-desktop",
                "4.10.0",
                &[
                    "(i3xrocks or i3status-rs)",
                    "regolith-compositor",
                    "/usr/bin/sway",
                ],
            ),
            regolith("i3xrocks-battery", "6.0.1", &[]),
            rpm("i3status-rs", "0.32.3", "1.fc44", "x86_64"),
            picom.clone(),
            rpm("sway-regolith", "1.11~rc2", "1.fc44", "x86_64").with_files(vec![sway.clone()]),
            rpm("bash", "5.3.0", "2.fc44", "x86_64"),
            rpm("kernel-core", "6.17.1", "300.fc44", "x86_64"),
            rpm("kernel-core", "6.17.2", "300.fc44", "x86_64"),
            rpm("gpg-pubkey", "5323552a", "6112bcdc", "x86_64"),
        ];
        let after = [
            rpm("rpm", "6.0.2", "1.fc44", "x86_64"),
            regolith(
                "regolith-desktop",
                "4.11.0",
                &[
                    "(i3xrocks or i3status-rs)",
                    "regolith-compositor",
                    "/usr/bin/sway",
                ],
            ),
            rpm("i3status-rs", "0.32.3", "1.fc44", "x86_64"),
            picom,
            rpm("sway-regolith", "1.11", "1.fc44", "x86_64").with_files(vec![sway]),
            rpm("bash", "5.2.37", "2.fc44", "x86_64"),
            rpm("glibc", "2.42", "3.fc44", "i686"),
            rpm("kernel-core", "6.17.2", "300.fc44", "x86_64"),
            rpm("kernel-core", "6.17.10", "300.fc44", "x86_64"),
        ];
        let (_a, a) = rpm_side(&before, &[], &[]);
        let (_b, b) = rpm_side(
            &after,
            &["picom"],
            &[
                ("i3status-rs.x86_64", "Dependency"),
                ("bash.x86_64", "User"),
            ],
        );
        assert_eq!(
            tuples(&diff(&a, &b, false)),
            [
                ("auto", "i3status-rs", "false".into(), "true".into()),
                (
                    "removed",
                    "i3xrocks-battery",
                    "\"6.0.1-1.fc44\"".into(),
                    "null".into()
                ),
                ("hold", "picom", "false".into(), "true".into()),
                (
                    "upgraded",
                    "regolith-desktop",
                    "\"4.10.0-1.fc44\"".into(),
                    "\"4.11.0-1.fc44\"".into()
                ),
                (
                    "upgraded",
                    "sway-regolith",
                    "\"1.11~rc2-1.fc44\"".into(),
                    "\"1.11-1.fc44\"".into()
                ),
            ]
        );
        // Every package with `all`: the newest kernel counts, a foreign
        // architecture is written `name.arch`, a key is no package.
        let changes = diff(&a, &b, true);
        let all = tuples(&changes);
        assert!(all.contains(&(
            "downgraded",
            "bash",
            "\"5.3.0-2.fc44\"".into(),
            "\"5.2.37-2.fc44\"".into()
        )));
        assert!(all.contains(&(
            "added",
            "glibc.i686",
            "null".into(),
            "\"2.42-3.fc44\"".into()
        )));
        assert!(all.contains(&(
            "upgraded",
            "kernel-core",
            "\"6.17.2-300.fc44\"".into(),
            "\"6.17.10-300.fc44\"".into()
        )));
        assert!(!all.iter().any(|c| c.1 == "gpg-pubkey"), "{all:?}");
        assert!(!all.iter().any(|c| c.0 == "state"), "{all:?}");
    }

    #[test]
    fn noarch_is_the_native_architecture() {
        let (_a, a) = rpm_side(
            &[
                rpm("rpm", "6.0.2", "1.fc44", "x86_64"),
                rpm("tool", "1.0", "1.fc44", "noarch"),
            ],
            &[],
            &[],
        );
        let (_b, b) = rpm_side(
            &[
                rpm("rpm", "6.0.2", "1.fc44", "x86_64"),
                rpm("tool", "1.1", "1.fc44", "x86_64"),
            ],
            &[],
            &[],
        );
        assert_eq!(
            tuples(&diff(&a, &b, true)),
            [(
                "upgraded",
                "tool",
                "\"1.0-1.fc44\"".into(),
                "\"1.1-1.fc44\"".into()
            )]
        );
    }

    #[test]
    fn rpm_sides_that_cannot_be_read_and_install_only_packages() {
        // Two kernels, the newer listed first: the newer counts.
        let (_tree, side) = rpm_side(
            &[
                rpm("kernel-core", "6.18.3", "200.fc44", "x86_64"),
                rpm("kernel-core", "6.17.9", "300.fc44", "x86_64"),
            ],
            &[],
            &[],
        );
        let kernel = &side.installed[&("kernel-core".to_owned(), "x86_64".to_owned())];
        assert_eq!(kernel.version.as_deref(), Some("6.18.3-200.fc44"));
        // A database that is not one, and a versionlock file that is not
        // TOML, fail the side.
        let tree = TempTree::new();
        tree.file("/etc/os-release", "ID=fedora\nVERSION_ID=44\n")
            .file(rpmdb::PATHS[0], "not a database");
        let cx = Context::new(doctor_core::RootFs::new(tree.root()).unwrap());
        assert!(read_rpm(&cx).is_err());
        tree.file(
            rpmdb::PATHS[0],
            rpm_database(&[rpm("bash", "5.3", "1.fc44", "x86_64")]),
        )
        .file("/etc/dnf/versionlock.toml", "[[packages\n");
        assert!(read_rpm(&cx).unwrap_err().contains("is not valid TOML"));
        tree.file("/etc/dnf/versionlock.toml", "version = \"1.0\"\n")
            .file("/usr/lib/sysimage/libdnf5/packages.toml", "[packages\n");
        assert!(read_rpm(&cx).unwrap_err().contains("is not valid TOML"));
    }

    #[test]
    fn version_order_on_either_side() {
        // rpm's order, Debian's, bytes where Debian's syntax rejects both,
        // and a missing version that makes no difference.
        assert_eq!(
            order(Some("1.0-1.fc44"), Some("1.0~rc1-1.fc44"), true),
            Ordering::Greater
        );
        assert_eq!(order(Some("1.0-1"), Some("1.0-2"), false), Ordering::Less);
        assert_eq!(order(Some("b_"), Some("a_"), false), Ordering::Greater);
        assert_eq!(order(None, Some("1"), true), Ordering::Equal);
    }
}
