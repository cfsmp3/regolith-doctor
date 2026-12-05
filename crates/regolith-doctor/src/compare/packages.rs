//! The `packages` area: the installed package set, identified by name and
//! architecture, with versions in Debian order, dpkg states, holds and
//! apt's automatic marks.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use doctor_core::version::Version;
use doctor_core::{Context, apt_state, dpkg};
use serde_json::{Value, json};

use super::change::{Change, CompareArea};

/// One installed package.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Installed {
    /// `Version:`, when there is one.
    version: Option<String>,
    /// The last word of `Status:`.
    state: String,
    /// Whether the selection is `hold`.
    held: bool,
    /// Whether `extended_states` marks it `Auto-Installed: 1`.
    auto: bool,
}

/// The installed packages of one side.
#[derive(Debug, Clone, Default)]
pub struct Packages {
    /// The native architecture, from the installed `dpkg` package.
    native: Option<String>,
    /// Installed packages by name and architecture, `all` read as native.
    installed: BTreeMap<(String, String), Installed>,
    /// Names that concern Regolith: the Regolith packages, every name their
    /// `Depends` and `Pre-Depends` name in any alternative, and the
    /// installed packages that provide one of those names.
    regolith: BTreeSet<String>,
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
    })
}

/// Debian version order between two version texts. Texts dpkg's syntax
/// rejects compare byte by byte; a missing version compares equal to
/// anything, so that it makes no change.
fn order(before: Option<&str>, after: Option<&str>) -> Ordering {
    match (before, after) {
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
            format!("{name}:{arch}")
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
                match order(a.version.as_deref(), b.version.as_deref()) {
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
    use doctor_core::testutil::TempTree;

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
}
