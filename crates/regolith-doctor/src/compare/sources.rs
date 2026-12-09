//! The `sources` area: apt source entries as apt reads them, one per type,
//! URI and suite, whatever file or format they are written in; on an rpm
//! system, the repositories dnf5 reads, one per id, as the DNF checks read
//! them.

use std::collections::{BTreeMap, BTreeSet};

use doctor_core::Context;
use doctor_core::sources::{self, Entry, Located, SignedBy};
use serde_json::{Map, Value, json};

use super::change::{Change, CompareArea};

/// What counts of one `(type, URI, suite)`.
#[derive(Debug, Clone, PartialEq)]
struct Target {
    /// Whether apt uses it.
    enabled: bool,
    /// The value object: components, architectures, signed_by, trusted,
    /// allow_insecure, allow_weak.
    value: Map<String, Value>,
    /// Whether the URI is on a Regolith archive host.
    regolith: bool,
}

/// The source entries of one side, by `(type, URI, suite)`.
#[derive(Debug, Clone, Default)]
pub struct Sources {
    targets: BTreeMap<(String, String, String), Target>,
}

/// The members of the value object that `options` reports.
const OPTIONS: [&str; 5] = [
    "architectures",
    "signed_by",
    "trusted",
    "allow_insecure",
    "allow_weak",
];

/// A URI as apt compares it: with one final slash.
fn normal_uri(uri: &str) -> String {
    if uri.ends_with('/') {
        uri.to_owned()
    } else {
        format!("{uri}/")
    }
}

fn set<'a>(words: impl IntoIterator<Item = &'a String>) -> Value {
    let words: BTreeSet<&String> = words.into_iter().collect();
    json!(words)
}

/// A boolean option in apt's spellings; `null` when absent, and the text
/// itself when it is no boolean apt knows.
fn boolean(option: Option<&Located<String>>) -> Value {
    match option {
        None => Value::Null,
        Some(o) if sources::is_true(&o.value) => json!(true),
        Some(o) if sources::is_false(&o.value) => json!(false),
        Some(o) => json!(o.value.trim()),
    }
}

/// The keys an entry is signed with: the named keyrings and fingerprints
/// as a set (empty for none, or for an empty field), or an inline key's
/// text with the blanks around each line dropped.
fn signed_by(entry: &Entry) -> Value {
    match entry.options.signed_by.as_ref().map(|s| &s.value.keys) {
        None => json!([]),
        Some(SignedBy::List(keys)) => set(keys),
        Some(SignedBy::Inline(text)) => {
            let lines: Vec<&str> = text.lines().map(str::trim).collect();
            json!(lines.join("\n").trim())
        }
    }
}

fn value_object(entry: &Entry) -> Map<String, Value> {
    let options = &entry.options;
    let mut value = Map::new();
    value.insert("components".into(), set(&entry.components.value));
    value.insert(
        "architectures".into(),
        set(options.arch.iter().flat_map(|a| &a.value)),
    );
    value.insert("signed_by".into(), signed_by(entry));
    value.insert("trusted".into(), boolean(options.trusted.as_ref()));
    value.insert(
        "allow_insecure".into(),
        boolean(options.allow_insecure.as_ref()),
    );
    value.insert("allow_weak".into(), boolean(options.allow_weak.as_ref()));
    value
}

/// Expands entries in apt's file order. Of several entries with one
/// identity, the earliest enabled one counts, or the earliest when none is.
fn expand(entries: &[Entry]) -> Sources {
    let mut targets: BTreeMap<(String, String, String), Target> = BTreeMap::new();
    for entry in entries {
        let enabled = entry.is_enabled();
        for kind in &entry.types.value {
            for uri in &entry.uris.value {
                for suite in &entry.suites.value {
                    let identity = (kind.clone(), normal_uri(uri), suite.clone());
                    let replaces = targets.get(&identity).is_none_or(|t| !t.enabled && enabled);
                    if replaces {
                        let target = Target {
                            enabled,
                            value: value_object(entry),
                            regolith: doctor_checks::apt::is_regolith_uri(uri),
                        };
                        targets.insert(identity, target);
                    }
                }
            }
        }
    }
    Sources { targets }
}

/// Reads the live source files of one side: `/etc/apt/sources.list` and
/// the valid `*.list` and `*.sources` names of `sources.list.d`.
pub fn read(cx: &Context) -> Result<Sources, String> {
    let entries = sources::read_live(&cx.fs).map_err(|e| e.to_string())?;
    Ok(expand(&entries))
}

fn state_and_value(target: &Target) -> Value {
    let mut object = Map::new();
    let state = if target.enabled {
        "enabled"
    } else {
        "disabled"
    };
    object.insert("state".into(), json!(state));
    object.extend(target.value.clone());
    Value::Object(object)
}

/// The repositories of an rpm side, by id: the state and the value object
/// (`baseurl`, `gpgcheck`, `gpgkey`, `sslverify`), and whether it is a
/// Regolith COPR repository.
#[derive(Debug, Clone, Default)]
pub struct Repositories {
    repos: BTreeMap<String, Target>,
}

/// The members of a repository's value object, all of which `options`
/// reports.
const REPOSITORY_OPTIONS: [&str; 4] = ["baseurl", "gpgcheck", "gpgkey", "sslverify"];

/// Reads the repositories dnf5 reads on an rpm side, as the DNF checks
/// read them.
pub fn read_dnf(cx: &Context) -> Result<Repositories, String> {
    let repositories = doctor_checks::dnf::repositories(cx)
        .map_err(|e| e.to_string())?
        .unwrap_or_default();
    let repos = repositories
        .into_iter()
        .map(|repo| {
            let mut value = Map::new();
            value.insert("baseurl".into(), json!(repo.baseurl));
            value.insert("gpgcheck".into(), json!(repo.gpgcheck));
            value.insert("gpgkey".into(), json!(repo.gpgkey));
            value.insert("sslverify".into(), json!(repo.sslverify));
            let target = Target {
                enabled: repo.enabled,
                value,
                regolith: repo.regolith,
            };
            (repo.id, target)
        })
        .collect();
    Ok(Repositories { repos })
}

/// The changes between two sides' repositories; without `all`, only for
/// the Regolith COPR repositories of either side.
pub fn diff_dnf(before: &Repositories, after: &Repositories, all: bool) -> Vec<Change> {
    let ids: BTreeSet<&String> = before.repos.keys().chain(after.repos.keys()).collect();
    let mut changes = Vec::new();
    for id in ids {
        let (a, b) = (before.repos.get(id), after.repos.get(id));
        if !all && ![a, b].iter().flatten().any(|t| t.regolith) {
            continue;
        }
        let change = |kind, before, after| {
            Change::new(CompareArea::Sources, kind, id.clone(), before, after)
        };
        match (a, b) {
            (Some(a), None) => changes.push(change("removed", state_and_value(a), Value::Null)),
            (None, Some(b)) => changes.push(change("added", Value::Null, state_and_value(b))),
            (Some(a), Some(b)) => {
                if a.enabled != b.enabled {
                    let kind = if b.enabled { "enabled" } else { "disabled" };
                    changes.push(change(kind, json!(a.enabled), json!(b.enabled)));
                }
                let (mut old, mut new) = (Map::new(), Map::new());
                for member in REPOSITORY_OPTIONS {
                    if a.value[member] != b.value[member] {
                        old.insert(member.into(), a.value[member].clone());
                        new.insert(member.into(), b.value[member].clone());
                    }
                }
                if !old.is_empty() {
                    changes.push(change("options", Value::Object(old), Value::Object(new)));
                }
            }
            (None, None) => {}
        }
    }
    changes
}

/// The changes between two sides' entries; without `all`, only for entries
/// on a Regolith archive host.
pub fn diff(before: &Sources, after: &Sources, all: bool) -> Vec<Change> {
    let identities: BTreeSet<&(String, String, String)> =
        before.targets.keys().chain(after.targets.keys()).collect();
    let mut changes = Vec::new();
    for identity in identities {
        let (a, b) = (before.targets.get(identity), after.targets.get(identity));
        if !all && !a.or(b).is_some_and(|t| t.regolith) {
            continue;
        }
        let (kind, uri, suite) = identity;
        let key = format!("{kind} {uri} {suite}");
        let change = |kind, before, after| {
            Change::new(CompareArea::Sources, kind, key.clone(), before, after)
        };
        match (a, b) {
            (Some(a), None) => changes.push(change("removed", state_and_value(a), Value::Null)),
            (None, b) => {
                changes.extend(b.map(|b| change("added", Value::Null, state_and_value(b))))
            }
            (Some(a), Some(b)) => {
                if a.enabled != b.enabled {
                    let kind = if b.enabled { "enabled" } else { "disabled" };
                    changes.push(change(kind, json!(a.enabled), json!(b.enabled)));
                }
                if a.value["components"] != b.value["components"] {
                    changes.push(change(
                        "components",
                        a.value["components"].clone(),
                        b.value["components"].clone(),
                    ));
                }
                let (mut old, mut new) = (Map::new(), Map::new());
                for member in OPTIONS {
                    if a.value[member] != b.value[member] {
                        old.insert(member.into(), a.value[member].clone());
                        new.insert(member.into(), b.value[member].clone());
                    }
                }
                if !old.is_empty() {
                    changes.push(change("options", Value::Object(old), Value::Object(new)));
                }
            }
        }
    }
    changes
}

#[cfg(test)]
mod tests {
    use super::*;
    use doctor_core::sources::{parse_deb822, parse_one_line};

    const LINE: &str = "deb [arch=amd64 signed-by=/usr/share/keyrings/regolith-archive-keyring.gpg] https://archive.regolith-desktop.com/ubuntu/stable noble v3.4\n";

    fn one_line(text: &str) -> Sources {
        expand(&parse_one_line(
            "/etc/apt/sources.list.d/regolith.list",
            text,
        ))
    }

    fn deb822(text: &str) -> Sources {
        expand(&parse_deb822(
            "/etc/apt/sources.list.d/regolith.sources",
            text,
        ))
    }

    fn kinds(changes: &[Change]) -> Vec<(&str, &str)> {
        changes.iter().map(|c| (c.kind, c.key.as_str())).collect()
    }

    #[test]
    fn format_moves_are_no_change() {
        let a = one_line(&format!(
            "{LINE}deb-src [arch=amd64 signed-by=/usr/share/keyrings/regolith-archive-keyring.gpg] https://archive.regolith-desktop.com/ubuntu/stable noble v3.4\n"
        ));
        let b = deb822(
            "# moved\nTypes: deb deb-src\nURIs: https://archive.regolith-desktop.com/ubuntu/stable/\nSuites: noble\nComponents: v3.4\nArchitectures: amd64\nSigned-By: /usr/share/keyrings/regolith-archive-keyring.gpg\n",
        );
        assert!(diff(&a, &b, true).is_empty());
    }

    #[test]
    fn modernize_loses_arch_as_an_options_change() {
        let a = one_line(LINE);
        let b = deb822(
            "Types: deb\nURIs: https://archive.regolith-desktop.com/ubuntu/stable/\nSuites: noble\nComponents: v3.4\nSigned-By: /usr/share/keyrings/regolith-archive-keyring.gpg\n",
        );
        let changes = diff(&a, &b, false);
        assert_eq!(
            kinds(&changes),
            [(
                "options",
                "deb https://archive.regolith-desktop.com/ubuntu/stable/ noble"
            )]
        );
        assert_eq!(changes[0].before, json!({ "architectures": ["amd64"] }));
        assert_eq!(changes[0].after, json!({ "architectures": [] }));
    }

    #[test]
    fn states_suites_components_and_filters() {
        let a = one_line(&format!(
            "{LINE}# deb http://example.invalid/ubuntu noble main\n"
        ));
        let b = one_line(
            "# deb [arch=amd64 signed-by=/usr/share/keyrings/regolith-archive-keyring.gpg] https://archive.regolith-desktop.com/ubuntu/stable noble main v3.4\ndeb https://archive.regolith-desktop.com/ubuntu/stable resolute v3.5\n",
        );
        let changes = diff(&a, &b, false);
        assert_eq!(
            kinds(&changes),
            [
                (
                    "disabled",
                    "deb https://archive.regolith-desktop.com/ubuntu/stable/ noble"
                ),
                (
                    "components",
                    "deb https://archive.regolith-desktop.com/ubuntu/stable/ noble"
                ),
                (
                    "added",
                    "deb https://archive.regolith-desktop.com/ubuntu/stable/ resolute"
                ),
            ]
        );
        assert_eq!(
            changes[2].after,
            json!({ "state": "enabled", "components": ["v3.5"], "architectures": [], "signed_by": [], "trusted": null, "allow_insecure": null, "allow_weak": null })
        );
        let all = diff(&a, &b, true);
        assert!(kinds(&all).contains(&("removed", "deb http://example.invalid/ubuntu/ noble")));
    }

    #[test]
    fn duplicates_take_the_earliest_enabled_entry() {
        let a = deb822(
            "Types: deb\nURIs: https://archive.regolith-desktop.com/ubuntu/stable\nSuites: noble\nComponents: main\nEnabled: no\n\nTypes: deb\nURIs: https://archive.regolith-desktop.com/ubuntu/stable\nSuites: noble\nComponents: v3.4\nTrusted: yes\n",
        );
        let b = one_line(
            "deb [trusted=true] https://archive.regolith-desktop.com/ubuntu/stable noble v3.4\n",
        );
        assert!(diff(&a, &b, false).is_empty());
    }

    const COPR: &str = "copr:copr.fedorainfracloud.org:group_regolith:regolith-unstable";

    /// A Fedora side with the Regolith COPR repository, the `fedora`
    /// repository and `extra` in `/etc/yum.repos.d`.
    fn fedora(
        release: &str,
        extra: &[(&str, &str)],
    ) -> (doctor_core::testutil::TempTree, Repositories) {
        let tree = doctor_core::testutil::TempTree::new();
        tree.file(
            "/etc/os-release",
            format!("ID=fedora\nVERSION_ID={release}\n"),
        )
        .file(
            &format!("/etc/yum.repos.d/_{COPR}.repo"),
            format!("[{COPR}]\nbaseurl=https://download.copr.fedorainfracloud.org/results/@regolith/regolith-unstable/fedora-$releasever-$basearch/\ngpgcheck=1\ngpgkey=https://download.copr.fedorainfracloud.org/results/@regolith/regolith-unstable/pubkey.gpg\nenabled=1\n"),
        )
        .file(
            "/etc/yum.repos.d/fedora.repo",
            "[fedora]\nmetalink=https://mirrors.fedoraproject.org/metalink?repo=fedora-$releasever&arch=$basearch\nenabled=1\ngpgcheck=1\n",
        );
        for (path, text) in extra {
            tree.file(path, *text);
        }
        let cx = Context::new(doctor_core::RootFs::new(tree.root()).unwrap());
        let repositories = read_dnf(&cx).unwrap();
        (tree, repositories)
    }

    #[test]
    fn dnf_repositories_states_options_and_filters() {
        // A copy of the root, without `/proc`, against a running system on
        // the next release: URLs are compared as written, so neither the
        // release nor the architecture `/proc` tells makes a change.
        let (_a, a) = fedora("43", &[]);
        let (_b, b) = fedora(
            "44",
            &[
                ("/proc/sys/kernel/arch", "x86_64\n"),
                (
                    "/etc/dnf/repos.override.d/99-config_manager.repo",
                    &format!("[{COPR}]\nenabled=0\nsslverify=0\n"),
                ),
                (
                    "/etc/yum.repos.d/rpmfusion.repo",
                    "[rpmfusion-free]\nbaseurl=https://download1.rpmfusion.org/free/fedora/$releasever/$basearch/\n",
                ),
            ],
        );
        let changes = diff_dnf(&a, &b, false);
        assert_eq!(kinds(&changes), [("disabled", COPR), ("options", COPR)]);
        assert_eq!(
            (&changes[0].before, &changes[0].after),
            (&json!(true), &json!(false))
        );
        assert_eq!(changes[1].before, json!({ "sslverify": true }));
        assert_eq!(changes[1].after, json!({ "sslverify": false }));
        // Every repository with `all`; `fedora`, known by a metalink, did
        // not change.
        let all = diff_dnf(&a, &b, true);
        assert_eq!(
            kinds(&all),
            [
                ("disabled", COPR),
                ("options", COPR),
                ("added", "rpmfusion-free")
            ]
        );
        assert_eq!(
            all[2].after,
            json!({ "state": "enabled", "baseurl": ["https://download1.rpmfusion.org/free/fedora/$releasever/$basearch/"], "gpgcheck": false, "gpgkey": [], "sslverify": true })
        );
        assert!(diff_dnf(&a, &a, true).is_empty());
    }

    #[test]
    fn a_removed_repository_and_a_side_that_cannot_be_read() {
        let (_a, before) = fedora("44", &[]);
        let (b, after) = fedora("44", &[]);
        std::fs::remove_file(b.path(&format!("/etc/yum.repos.d/_{COPR}.repo"))).unwrap();
        let cx = Context::new(doctor_core::RootFs::new(b.root()).unwrap());
        let after_removal = read_dnf(&cx).unwrap();
        let changes = diff_dnf(&before, &after_removal, false);
        assert_eq!(kinds(&changes), [("removed", COPR)]);
        assert!(diff_dnf(&before, &after, false).is_empty());
        // A reposdir that loops: the side cannot be read.
        b.file("/etc/dnf/dnf.conf", "[main]\nreposdir=/loop/x\n")
            .link("/loop", "/loop");
        assert!(read_dnf(&cx).is_err());
    }
}
