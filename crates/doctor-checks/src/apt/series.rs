//! APT-004: configured channel and series against the installed series,
//! and Regolith sources configured twice with different `Signed-By` values.
//!
//! The installed series is `REGOLITH_VERSION` in `/etc/regolith/version`.
//! Each enabled `deb` combination of a current-archive entry that follows
//! the archive layout is looked at once per component; all rules that apply
//! to it are reported together in one finding at the most severe level.
//! Separately, enabled `deb` Regolith entries for the same URI (up to one
//! trailing slash) and suite whose `Signed-By` values differ as written
//! earn one error naming every such entry: apt then refuses to read any
//! source. Before apt 3.0, an entry without `Signed-By` read after one with
//! it also differs. A one-line Regolith entry whose option list apt rejects as
//! malformed (an option with no value such as `signed-by=`, an option that
//! is not `key=value`, or no closing `]`) earns an error of its own: apt
//! then reads no source at all. It takes no part in the `Signed-By`
//! comparison or the channel and series rules, nor in any other check.
//!
//! The fix text depends on the system (Debian testing keeps its testing
//! channel), so os-release is read once a finding needs it. The dpkg status
//! is read only to tell the apt version, when an entry without `Signed-By`
//! follows a signed one for the same source.

use std::collections::BTreeSet;

use doctor_core::sources::Entry;
use doctor_core::{CheckError, Context, Finding, Severity, dpkg, os_release};

use super::system::System;
use super::{
    Layout, Origin, SeriesDrift, Target, all_targets, apt_version, finding, live_sources,
    refuses_unsigned, targets, unsigned_after_signed,
};
use crate::data::{self, series_number};

/// Where Regolith records the installed series.
const VERSION_FILE: &str = "/etc/regolith/version";

/// `(major, minor)` of `REGOLITH_VERSION`, such as `3.5`, `v3.5` or
/// `3.5.1`; `None` when the file, the field or a readable series is absent.
pub fn installed_series(cx: &Context) -> Result<Option<(u32, u32)>, CheckError> {
    let Some(text) = cx.fs.read_to_string(VERSION_FILE)? else {
        return Ok(None);
    };
    let fields = os_release::parse(&text);
    let Some(version) = fields.get("REGOLITH_VERSION") else {
        return Ok(None);
    };
    let version = version.trim().trim_start_matches(['v', 'V']);
    // A bare major number names no series.
    if !version.contains('.') {
        return Ok(None);
    }
    Ok(dpkg::major_minor(version))
}

fn show((major, minor): (u32, u32)) -> String {
    format!("{major}.{minor}")
}

/// The fix text of the channel and series findings. On a system whose
/// expected codename is `testing` (Debian testing) the testing channel is
/// the documented setup, so the text never points at `stable` there.
fn fix_text(cx: &Context) -> Result<&'static str, CheckError> {
    let testing = System::read(cx)?.is_some_and(|s| s.expected.as_deref() == Some("testing"));
    Ok(if testing {
        "On Debian testing, keep one Regolith entry: the testing channel with the `testing` codename and `main`."
    } else {
        "Keep one Regolith entry, on the stable channel, whose component is the installed series (or main when that is the newest series)."
    })
}

/// One error per Regolith source (URI up to one trailing slash, and suite)
/// configured by several enabled entries with different `Signed-By`
/// values, naming each such entry at its `Signed-By` line (or, for an
/// entry without one, its own line). `version` is the installed apt's,
/// which decides whether a missing value differs.
fn conflicting_signed_by(targets: &[Target<'_>], version: Option<(u32, u32)>) -> Vec<Finding> {
    // Source → indices of its targets, in reading order.
    let mut groups: Vec<((&str, &str), Vec<usize>)> = Vec::new();
    for (index, target) in targets.iter().enumerate() {
        let key = target.source();
        match groups.iter_mut().find(|(k, _)| *k == key) {
            Some((_, members)) => members.push(index),
            None => groups.push((key, vec![index])),
        }
    }
    let mut findings = Vec::new();
    for ((uri, suite), members) in groups {
        // Each entry once, with its Signed-By value as written (`None`
        // when it has none) and the line to name.
        let mut named: Vec<(&Target<'_>, Option<&str>, u32)> = Vec::new();
        for index in members {
            let target = &targets[index];
            let (value, line) = match target.signed_by() {
                Some(field) => (Some(field.value.written.as_str()), field.line),
                None if refuses_unsigned(targets, index, version) => (None, target.entry().line),
                None => continue,
            };
            if !named
                .iter()
                .any(|(t, ..)| std::ptr::eq(t.entry(), target.entry()))
            {
                named.push((target, value, line));
            }
        }
        let values: BTreeSet<Option<&str>> = named.iter().map(|(_, value, _)| *value).collect();
        if values.len() < 2 {
            continue;
        }
        let mut evidence = named.iter().map(|(target, value, line)| {
            target.at(*line).with_note(match value {
                Some(value) => format!("Signed-By: {value}"),
                None => "no Signed-By".to_owned(),
            })
        });
        // `values` has two members, so `named` has two entries at least.
        let first = evidence.next().unwrap_or_default();
        let locations: Vec<String> = named
            .iter()
            .map(|(target, _, line)| format!("{}:{line}", target.entry().path))
            .collect();
        let mut f = finding(
            SeriesDrift::ID,
            SeriesDrift::FIX_CLASS,
            Severity::Error,
            format!(
                "Regolith source {uri} {suite} is configured with different Signed-By values ({}), so apt refuses to read any source",
                locations.join(", ")
            ),
            first,
            "Give every entry for this source the same Signed-By keyring, or keep only one entry.",
        );
        for more in evidence {
            f = f.with_evidence(more);
        }
        findings.push(f);
    }
    findings
}

/// One error per one-line Regolith entry apt rejects as malformed, at the
/// entry's line: apt then reads no source at all.
fn malformed_entries(targets: &[Target<'_>]) -> Vec<Finding> {
    let mut findings = Vec::new();
    // Each malformed entry once: an entry's targets come one after another.
    let mut malformed: Vec<(&Target<'_>, &Entry, _)> = targets
        .iter()
        .filter_map(|target| {
            let entry = target.entry();
            Some((target, entry, entry.options.malformed.as_ref()?))
        })
        .collect();
    malformed.dedup_by(|a, b| std::ptr::eq(a.1, b.1));
    for (target, entry, problem) in malformed {
        findings.push(finding(
            SeriesDrift::ID,
            SeriesDrift::FIX_CLASS,
            Severity::Error,
            format!(
                "Regolith source {} is malformed ({problem}), so apt rejects the entry and refuses to read any source",
                target.describe()
            ),
            target.at(entry.line).with_note(problem.to_string()),
            "Write every option as key=value with a value (for signed-by, the Regolith keyring path) inside one pair of brackets, or remove the option.",
        ));
    }
    findings
}

pub(super) fn run(cx: &Context) -> Result<Vec<Finding>, CheckError> {
    let installed = installed_series(cx)?;
    let entries = live_sources(cx)?;
    let archive = data::archive();
    let mut findings = malformed_entries(&all_targets(&entries));
    // apt rejects those entries, so the other rules see only the rest.
    let targets = targets(&entries);
    // The apt version matters only when an unsigned entry follows a
    // signed one for the same source.
    let version = if (0..targets.len()).any(|i| unsigned_after_signed(&targets, i)) {
        apt_version(&dpkg::read_status(&cx.fs)?.unwrap_or_default())
    } else {
        None
    };
    findings.extend(conflicting_signed_by(&targets, version));
    let mut fix_once = None;
    // (target, family, channel, component) for every component.
    let mut combos = Vec::new();
    for target in &targets {
        if let Origin::Current(Layout::Valid { family, channel }) = &target.origin {
            for component in &target.entry().components.value {
                combos.push((
                    target,
                    family.as_str(),
                    channel.as_str(),
                    component.as_str(),
                ));
            }
        }
    }
    let distinct: BTreeSet<(&str, &str, &str, &str)> = combos
        .iter()
        .map(|(t, family, channel, component)| (*family, *channel, t.combo.suite, *component))
        .collect();
    for (target, family, channel, component) in &combos {
        let suite = target.combo.suite;
        let mut reasons: Vec<(Severity, String)> = Vec::new();
        if distinct.len() > 1 {
            reasons.push((
                Severity::Warning,
                format!(
                    "it is one of {} different Regolith channel, codename and component combinations configured at once",
                    distinct.len()
                ),
            ));
        }
        if *channel != "stable" {
            reasons.push((
                Severity::Info,
                format!("it uses the `{channel}` channel, not `stable`"),
            ));
        } else if let Some(installed) = installed {
            match series_number(component) {
                Some(series) if series != installed => reasons.push((
                    Severity::Warning,
                    format!(
                        "it follows series {component} while {} is installed",
                        show(installed)
                    ),
                )),
                Some(_) => {}
                None if *component == "main" => {
                    let newest = archive.newest_series(family, channel, suite);
                    if let Some(newest) = newest.filter(|n| series_number(n) != Some(installed)) {
                        reasons.push((
                            Severity::Info,
                            format!(
                                "`main` tracks {newest}, the newest series for {suite}, while {} is installed",
                                show(installed)
                            ),
                        ));
                    }
                }
                None => {}
            }
        }
        let Some(severity) = reasons.iter().map(|(s, _)| *s).max() else {
            continue;
        };
        let why: Vec<String> = reasons.into_iter().map(|(_, r)| r).collect();
        let fix = match fix_once {
            Some(fix) => fix,
            None => *fix_once.insert(fix_text(cx)?),
        };
        findings.push(finding(
            SeriesDrift::ID,
            SeriesDrift::FIX_CLASS,
            severity,
            format!(
                "Regolith source {} {component}: {}",
                target.describe(),
                why.join("; ")
            ),
            target
                .at(target.entry().components.line)
                .with_note(format!("{family}/{channel} {suite} {component}")),
            fix,
        ));
    }
    Ok(findings)
}

#[cfg(test)]
mod tests {
    use doctor_core::Severity::{Info, Warning};

    use super::super::testing::{ARCHIVE, Tree, summary};
    use super::super::*;

    const LIST: &str = "/etc/apt/sources.list.d/regolith.list";

    fn at(severity: Severity, line: u32) -> (Severity, String, Option<u32>) {
        (severity, LIST.to_owned(), Some(line))
    }

    #[test]
    fn series_differing_from_the_installed_one() {
        let tree = Tree::new();
        tree.file("/etc/regolith/version", "REGOLITH_VERSION=\"3.5\"\n")
            .file(LIST, format!("deb {ARCHIVE}/ubuntu/stable noble v3.4\n"));
        assert_eq!(summary(&tree.run(SeriesDrift)), [at(Warning, 1)]);
        tree.file(LIST, format!("deb {ARCHIVE}/ubuntu/stable noble v3.5\n"));
        assert!(tree.run(SeriesDrift).is_empty());
    }

    #[test]
    fn main_is_info_when_the_newest_series_is_not_installed() {
        let tree = Tree::new();
        tree.file("/etc/regolith/version", "REGOLITH_VERSION=3.4\n")
            .file(LIST, format!("deb {ARCHIVE}/ubuntu/stable noble main\n"));
        assert_eq!(summary(&tree.run(SeriesDrift)), [at(Info, 1)]);
        tree.file("/etc/regolith/version", "REGOLITH_VERSION=v3.5.2\n");
        assert!(tree.run(SeriesDrift).is_empty());
    }

    #[test]
    fn duplicates_and_channels_without_a_version_file() {
        let tree = Tree::new();
        tree.file(
            LIST,
            format!(
                "deb {ARCHIVE}/ubuntu/stable noble v3.4\ndeb {ARCHIVE}/ubuntu/stable noble v3.4\n"
            ),
        );
        assert!(tree.run(SeriesDrift).is_empty());
        tree.file(
            "/etc/apt/sources.list.d/z.sources",
            format!(
                "Types: deb\nURIs: {ARCHIVE}/ubuntu/testing\nSuites: noble\nComponents: main\n"
            ),
        );
        assert_eq!(
            summary(&tree.run(SeriesDrift)),
            [
                at(Warning, 1),
                at(Warning, 2),
                (
                    Warning,
                    "/etc/apt/sources.list.d/z.sources".to_owned(),
                    Some(4)
                ),
            ]
        );
    }

    #[test]
    fn a_single_testing_entry_is_info() {
        let tree = Tree::new();
        tree.file(LIST, format!("deb {ARCHIVE}/ubuntu/unstable noble main\n"));
        assert_eq!(summary(&tree.run(SeriesDrift)), [at(Info, 1)]);
    }

    #[test]
    fn debian_testing_is_not_sent_to_stable() {
        let tree = Tree::new();
        tree.file(LIST, format!("deb {ARCHIVE}/debian/testing testing main\n"));
        let findings = tree.run(SeriesDrift);
        assert_eq!(summary(&findings), [at(Info, 1)]);
        assert!(findings[0].fixes[0].summary.contains("stable"));
        tree.file("/etc/os-release", "ID=debian\nVERSION_CODENAME=forky\n");
        let findings = tree.run(SeriesDrift);
        assert_eq!(summary(&findings), [at(Info, 1)]);
        assert!(!findings[0].fixes[0].summary.contains("stable"));
        // os-release is needed once a finding is made: a lookup failure
        // fails the check, and does not matter without a finding.
        std::fs::remove_file(tree.host("/etc/os-release")).unwrap();
        tree.link("/etc/os-release", "os-release");
        assert!(SeriesDrift.run(&tree.context()).is_err());
        tree.file(LIST, format!("deb {ARCHIVE}/debian/stable trixie main\n"));
        assert!(tree.run(SeriesDrift).is_empty());
    }

    #[test]
    fn an_unsigned_entry_after_a_signed_one_conflicts_before_apt_3() {
        let tree = Tree::new();
        let status = "/var/lib/dpkg/status";
        let sources = "/etc/apt/sources.list.d/zz.sources";
        tree.file("/etc/regolith/version", "REGOLITH_VERSION=3.5\n")
            .file(
                LIST,
                format!(
                    "deb [signed-by=/usr/share/keyrings/regolith-archive-keyring.gpg] {ARCHIVE}/ubuntu/stable noble v3.5\n"
                ),
            )
            .file(
                sources,
                format!("Types: deb\nURIs: {ARCHIVE}/ubuntu/stable/\nSuites: noble\nComponents: v3.5\n"),
            );
        let errors = |tree: &Tree| -> Vec<Vec<(String, u32, String)>> {
            tree.run(SeriesDrift)
                .iter()
                .filter(|f| f.severity == Severity::Error)
                .map(|f| {
                    f.evidence
                        .iter()
                        .map(|e| {
                            (
                                e.path.clone().unwrap(),
                                e.line.unwrap(),
                                e.note.clone().unwrap(),
                            )
                        })
                        .collect()
                })
                .collect()
        };
        // Unknown apt, 3.0 and later: apt merges the two.
        assert!(errors(&tree).is_empty());
        for version in ["3.0.4", "3.3.7"] {
            tree.file(
                status,
                format!("Package: apt\nStatus: install ok installed\nVersion: {version}\n"),
            );
            assert!(errors(&tree).is_empty(), "apt {version}");
        }
        tree.file(
            status,
            "Package: apt\nStatus: install ok installed\nVersion: 2.8.4ubuntu0.1\n",
        );
        assert_eq!(
            errors(&tree),
            [[
                (
                    LIST.to_owned(),
                    1,
                    "Signed-By: /usr/share/keyrings/regolith-archive-keyring.gpg".to_owned()
                ),
                (sources.to_owned(), 1, "no Signed-By".to_owned()),
            ]]
        );
        // Read before the signed entry, it is merged on every version.
        tree.file(
            "/etc/apt/sources.list",
            format!("deb {ARCHIVE}/ubuntu/stable noble v3.5\n"),
        )
        .file(sources, "");
        assert!(errors(&tree).is_empty());
        // The dpkg status is read only when the order makes it matter.
        std::fs::remove_file(tree.host(status)).unwrap();
        tree.link(status, "status");
        assert!(tree.run(SeriesDrift).is_empty());
        tree.file(
            sources,
            format!("Types: deb\nURIs: {ARCHIVE}/ubuntu/stable\nSuites: noble\nComponents: v3.5\n"),
        );
        assert!(SeriesDrift.run(&tree.context()).is_err());
    }

    #[test]
    fn conflicting_signed_by_values_are_one_error() {
        let tree = Tree::new();
        let sources = "/etc/apt/sources.list.d/regolith.sources";
        tree.file("/etc/regolith/version", "REGOLITH_VERSION=3.5\n")
            .file(
                LIST,
                format!(
                    "deb [signed-by=/usr/share/keyrings/regolith-archive-keyring.gpg] {ARCHIVE}/ubuntu/stable noble v3.5\ndeb [signed-by=/usr/share/keyrings/regolith-archive-keyring.gpg] {ARCHIVE}/ubuntu/stable/ noble v3.5\ndeb {ARCHIVE}/ubuntu/stable noble v3.5\n"
                ),
            )
            .file(
                sources,
                format!(
                    "Types: deb\nURIs: {ARCHIVE}/ubuntu/stable/\nSuites: noble\nComponents: v3.5\nSigned-By: /etc/apt/keyrings/regolith.gpg\n"
                ),
            );
        let findings = tree.run(SeriesDrift);
        assert_eq!(findings.len(), 1, "{findings:?}");
        let f = &findings[0];
        assert_eq!(f.severity, Severity::Error);
        let at: Vec<(Option<&str>, Option<u32>)> = f
            .evidence
            .iter()
            .map(|e| (e.path.as_deref(), e.line))
            .collect();
        assert_eq!(
            at,
            [
                (Some(LIST), Some(1)),
                (Some(LIST), Some(2)),
                (Some(sources), Some(5))
            ]
        );
        // Same values as written, other suites or other URIs: no conflict.
        tree.file(
            sources,
            format!(
                "Types: deb\nURIs: {ARCHIVE}/ubuntu/stable/\nSuites: noble\nComponents: v3.5\nSigned-By: /usr/share/keyrings/regolith-archive-keyring.gpg\n\nTypes: deb\nURIs: {ARCHIVE}/ubuntu/stable\nSuites: jammy\nComponents: v3.5\nSigned-By: /x.gpg\nEnabled: yes\n\nTypes: deb\nURIs: {ARCHIVE}/ubuntu/stable\nSuites: noble\nComponents: v3.5\nSigned-By: /y.gpg\nEnabled: no\n"
            ),
        );
        let findings = tree.run(SeriesDrift);
        assert!(
            findings.iter().all(|f| f.severity != Severity::Error),
            "{findings:?}"
        );
        // Retired entries count too.
        tree.file(
            sources,
            "Types: deb\nURIs: https://regolith-desktop.org/release-3_2-ubuntu-noble-amd64\nSuites: noble\nComponents: main\nSigned-By: /a.gpg\n\nTypes: deb\nURIs: https://regolith-desktop.org/release-3_2-ubuntu-noble-amd64/\nSuites: noble\nComponents: main\nSigned-By: /b.gpg\n",
        );
        let errors = tree
            .run(SeriesDrift)
            .into_iter()
            .filter(|f| f.severity == Severity::Error)
            .count();
        assert_eq!(errors, 1);
    }

    #[test]
    fn an_option_without_a_value_is_its_own_error() {
        let tree = Tree::new();
        let status = "/var/lib/dpkg/status";
        // No version file: the error stands; the empty entry read after a
        // signed one takes no part in the Signed-By comparison, even on
        // apt 2.x.
        tree.file(
            status,
            "Package: apt\nStatus: install ok installed\nVersion: 2.8.4\n",
        )
        .file(
            LIST,
            format!(
                "deb [signed-by=/usr/share/keyrings/regolith-archive-keyring.gpg] {ARCHIVE}/ubuntu/stable noble v3.5\ndeb [arch=amd64 signed-by=] {ARCHIVE}/ubuntu/stable noble v3.5\n# deb [signed-by=] {ARCHIVE}/ubuntu/stable noble v3.5\ndeb-src [signed-by=] {ARCHIVE}/ubuntu/stable noble v3.5\ndeb [arch=] https://regolith-desktop.org/x noble main\ndeb [signed-by=] https://example.org/ubuntu noble main\n"
            ),
        );
        let findings = tree.run(SeriesDrift);
        let errors: Vec<(Option<&str>, Option<u32>, Option<&str>)> = findings
            .iter()
            .filter(|f| f.severity == Severity::Error)
            .map(|f| {
                assert_eq!(f.evidence.len(), 1, "{f:?}");
                let e = &f.evidence[0];
                (e.path.as_deref(), e.line, e.note.as_deref())
            })
            .collect();
        assert_eq!(
            errors,
            [
                (Some(LIST), Some(2), Some("signed-by= has no value")),
                (Some(LIST), Some(5), Some("arch= has no value")),
            ]
        );
    }

    #[test]
    fn a_bare_major_names_no_series_and_another_component_says_nothing() {
        let tree = Tree::new();
        tree.file("/etc/regolith/version", "REGOLITH_VERSION=3\n");
        assert_eq!(installed_series(&tree.context()).unwrap(), None);
        tree.file("/etc/regolith/version", "NAME=Regolith\n");
        assert_eq!(installed_series(&tree.context()).unwrap(), None);
        tree.file("/etc/regolith/version", "REGOLITH_VERSION=3.5\n")
            .file(LIST, format!("deb {ARCHIVE}/ubuntu/stable noble contrib\n"));
        assert!(tree.run(SeriesDrift).is_empty());
    }

    #[test]
    fn a_malformed_entry_next_to_a_good_one_and_a_stanza_naming_its_uri_twice() {
        let tree = Tree::new();
        tree.file(
            LIST,
            format!("deb [arch=] {ARCHIVE}/ubuntu/stable noble v3.5\ndeb {ARCHIVE}/ubuntu/stable noble v3.5\n"),
        );
        let findings = tree.run(SeriesDrift);
        assert_eq!(
            summary(&findings),
            [(Severity::Error, LIST.to_owned(), Some(1))]
        );
        // The stanza takes part once, with its Signed-By, against the
        // other entry's.
        let tree = Tree::new();
        tree.file(
            LIST,
            format!("deb [signed-by=/y.gpg] {ARCHIVE}/ubuntu/stable noble v3.5\n"),
        )
        .file(
            "/etc/apt/sources.list.d/r.sources",
            format!("Types: deb\nURIs: {ARCHIVE}/ubuntu/stable {ARCHIVE}/ubuntu/stable\nSuites: noble\nComponents: v3.5\nSigned-By: /x.gpg\n"),
        );
        let findings = tree.run(SeriesDrift);
        assert_eq!(findings.len(), 1, "{findings:#?}");
        assert_eq!(findings[0].evidence.len(), 2, "{findings:#?}");
    }
}
