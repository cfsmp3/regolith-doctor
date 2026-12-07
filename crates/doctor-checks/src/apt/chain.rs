//! The codename side of each enabled Regolith entry (APT-001, APT-002,
//! APT-005's family rule, APT-007, APT-008) and APT-005's architecture rule.
//!
//! For each enabled `deb` combination the first rule that applies settles
//! it: a retired endpoint (APT-002); a current-archive entry for another
//! family or off the archive layout (APT-005); a derivative's own codename
//! (APT-007); any other suite than the expected codename (APT-001); a
//! channel, codename and component the archive does not have (APT-008).

use doctor_core::dpkg;
use doctor_core::edit::sources::{Field, SourceOp};
use doctor_core::fix::{Proposal, Repair};
use doctor_core::{CheckError, Context, Evidence, Finding, Severity};

use super::repair::{self, Facts};
use super::system::System;
use super::{
    DerivativeCodename, Layout, Origin, PlatformMismatch, RetiredEndpoint, Target,
    UnsupportedRelease, WrongCodename, finding, findings, live_sources, targets,
};
use crate::data;

/// How the codename rules settle one combination.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Verdict<'a> {
    /// APT-002.
    Retired,
    /// APT-005: path off the `/<family>/<channel>` layout.
    BadLayout,
    /// APT-005: the family is not the system's.
    WrongFamily { family: &'a str },
    /// APT-007: the derivative's own codename.
    OwnCodename,
    /// APT-007 warning: the derivative names no base codename.
    NoBase,
    /// APT-001.
    WrongSuite { expected: &'a str },
    /// APT-008: components the archive does not have for this channel and
    /// codename.
    Missing { components: Vec<&'a str> },
    /// Nothing to report, or nothing can be told (unknown system).
    Fine,
}

fn verdict<'a>(target: &'a Target<'_>, system: Option<&'a System>) -> Verdict<'a> {
    let layout = match &target.origin {
        Origin::Retired => return Verdict::Retired,
        Origin::Current(layout) => layout,
    };
    // Every rule below needs the system's family or codename.
    let Some(system) = system else {
        return Verdict::Fine;
    };
    let (family, channel) = match layout {
        Layout::Invalid => return Verdict::BadLayout,
        Layout::Valid { family, .. } if family != system.family => {
            return Verdict::WrongFamily { family };
        }
        Layout::Valid { family, channel } => (family, channel),
    };
    let suite = target.combo.suite;
    if let Some(derivative) = &system.derivative {
        let Some(expected) = &system.expected else {
            return Verdict::NoBase;
        };
        if derivative
            .own_codename
            .as_deref()
            .is_some_and(|own| own == suite && own != expected)
        {
            return Verdict::OwnCodename;
        }
    }
    let Some(expected) = system.expected.as_deref() else {
        return Verdict::Fine;
    };
    if suite != expected {
        return Verdict::WrongSuite { expected };
    }
    let archive = data::archive();
    let components: Vec<&str> = target
        .entry()
        .components
        .value
        .iter()
        .map(String::as_str)
        .filter(|c| !archive.has_component(family, channel, suite, c))
        .collect();
    if components.is_empty() {
        Verdict::Fine
    } else {
        Verdict::Missing { components }
    }
}

/// Calls `each` with every live target and its verdict on `system`
/// (`None` when the system is unknown or not needed).
fn with_verdicts(
    cx: &Context,
    system: Option<&System>,
    mut each: impl FnMut(&Target<'_>, &Verdict<'_>),
) -> Result<(), CheckError> {
    let entries = live_sources(cx)?;
    for target in targets(&entries) {
        each(&target, &verdict(&target, system));
    }
    Ok(())
}

/// A `deb` combination of an enabled Regolith entry that the codename
/// rules accept as the current archive for this system: it earns neither
/// APT-002's retired-endpoint finding nor APT-005's family or layout
/// finding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CurrentSource {
    /// The URI as written.
    pub uri: String,
    /// The suite.
    pub suite: String,
    /// The entry's components.
    pub components: Vec<String>,
    /// The entry's `arch=` list, when it has one.
    pub architectures: Option<Vec<String>>,
}

/// Every [`CurrentSource`] of the live sources, in file order. Reads the
/// sources and `os-release`.
pub(crate) fn current_sources(cx: &Context) -> Result<Vec<CurrentSource>, CheckError> {
    let system = System::read(cx)?;
    let mut sources = Vec::new();
    with_verdicts(cx, system.as_ref(), |target, verdict| {
        if matches!(
            verdict,
            Verdict::Retired | Verdict::BadLayout | Verdict::WrongFamily { .. }
        ) {
            return;
        }
        let entry = target.entry();
        sources.push(CurrentSource {
            uri: target.combo.uri.to_owned(),
            suite: target.combo.suite.to_owned(),
            components: entry.components.value.clone(),
            architectures: entry.options.arch.as_ref().map(|a| a.value.clone()),
        });
    })?;
    Ok(sources)
}

pub(super) fn run_apt001(cx: &Context) -> Result<Vec<Finding>, CheckError> {
    fixes_apt001(cx).map(findings)
}

/// APT-001's fix: the suite becomes the expected codename and the
/// components follow it.
pub(super) fn fixes_apt001(cx: &Context) -> Result<Vec<Proposal>, CheckError> {
    let system = System::read(cx)?;
    let mut proposals = Vec::new();
    with_verdicts(cx, system.as_ref(), |target, verdict| {
        if let Verdict::WrongSuite { expected } = verdict {
            let suite = target.combo.suite;
            let ops = repair::move_to(
                target.entry(),
                suite,
                repair::layout_of(&target.origin),
                expected,
            );
            proposals.push(Proposal {
                finding: finding(
                    WrongCodename::ID,
                    WrongCodename::FIX_CLASS,
                    Severity::Error,
                    format!(
                        "Regolith source {} names suite `{suite}`, but this system's codename is `{expected}`",
                        target.combo.uri
                    ),
                    target
                        .at(target.entry().suites.line)
                        .with_note(format!("suite={suite}")),
                    format!("Change the suite of this entry to `{expected}`, then run `apt update`."),
                ),
                repair: repair::entry_repair(target.entry(), ops),
            });
        }
    })?;
    Ok(proposals)
}

pub(super) fn run_apt002(cx: &Context) -> Result<Vec<Finding>, CheckError> {
    // Retired endpoints do not depend on the system: os-release is not read.
    apt002(cx, None).map(findings)
}

/// APT-002's fix: the entry moves to the current archive's stable channel
/// for this system's family, the expected codename and one component.
pub(super) fn fixes_apt002(cx: &Context) -> Result<Vec<Proposal>, CheckError> {
    apt002(cx, Some(&Facts::read(cx)?))
}

fn apt002(cx: &Context, facts: Option<&Facts>) -> Result<Vec<Proposal>, CheckError> {
    let mut proposals = Vec::new();
    let target_system = facts.and_then(Facts::target);
    with_verdicts(cx, None, |target, verdict| {
        if *verdict != Verdict::Retired {
            return;
        }
        let repair = match (target_system, facts) {
            (Some((family, codename)), Some(facts)) => {
                let uri = format!("https://{}/{family}/stable", data::archive().current_host);
                let ops = vec![
                    SourceOp::Replace {
                        field: Field::Uris,
                        from: target.combo.uri.to_owned(),
                        to: uri,
                    },
                    SourceOp::Replace {
                        field: Field::Suites,
                        from: target.combo.suite.to_owned(),
                        to: codename.to_owned(),
                    },
                    SourceOp::SetOnly {
                        field: Field::Components,
                        value: repair::retired_component(family, codename, facts.installed),
                    },
                ];
                repair::entry_repair(target.entry(), ops)
            }
            _ => Repair::None,
        };
        proposals.push(Proposal {
            finding: finding(
                RetiredEndpoint::ID,
                RetiredEndpoint::FIX_CLASS,
                Severity::Error,
                format!(
                    "Regolith source {} uses a retired address that no longer serves Regolith packages",
                    target.describe()
                ),
                target
                    .at(target.entry().uris.line)
                    .with_note(target.combo.uri.to_owned()),
                "Replace this entry with https://archive.regolith-desktop.com/<family>/<channel> <codename> <component> for this system.",
            ),
            repair,
        });
    })?;
    Ok(proposals)
}

pub(super) fn run_apt005(cx: &Context) -> Result<Vec<Finding>, CheckError> {
    fixes_apt005(cx).map(findings)
}

/// APT-005's fixes: the URI's path becomes `/<family>/<channel>` with the
/// suite and components following the expected codename; the native
/// architecture is added to a list that leaves it out; architectures the
/// archive does not build are removed.
pub(super) fn fixes_apt005(cx: &Context) -> Result<Vec<Proposal>, CheckError> {
    let system = System::read(cx)?;
    let system = system.as_ref();
    let native = dpkg::read_status(&cx.fs)?
        .as_deref()
        .and_then(dpkg::native_architecture)
        .map(str::to_owned);
    let built = &data::archive().architectures;
    let mut proposals = Vec::new();
    with_verdicts(cx, system, |target, verdict| {
        let family_problem = match verdict {
            Verdict::BadLayout => Some(format!(
                "Regolith source {} does not follow the archive layout /<family>/<channel> (family ubuntu or debian, channel stable, testing or unstable)",
                target.combo.uri
            )),
            Verdict::WrongFamily { family } => Some(format!(
                "Regolith source {} is for {family}, but this system is {}",
                target.combo.uri,
                system.map_or("", |s| s.family)
            )),
            _ => None,
        };
        if let (Some(message), Some(system)) = (family_problem, system) {
            let entry = target.entry();
            let uri = target.combo.uri;
            let channel = match &target.origin {
                Origin::Current(Layout::Valid { channel, .. }) => channel.clone(),
                _ => repair::channel_of(uri),
            };
            let mut ops = vec![SourceOp::Replace {
                field: Field::Uris,
                from: uri.to_owned(),
                to: repair::with_path(uri, system.family, &channel),
            }];
            if let Some(expected) = &system.expected {
                ops.extend(repair::move_to(
                    entry,
                    target.combo.suite,
                    Some((system.family, &channel)),
                    expected,
                ));
            }
            proposals.push(Proposal {
                finding: finding(
                    PlatformMismatch::ID,
                    PlatformMismatch::FIX_CLASS,
                    Severity::Error,
                    message,
                    target.at(entry.uris.line).with_note(uri.to_owned()),
                    format!(
                        "Point this entry at https://archive.regolith-desktop.com/{}/<channel>.",
                        system.family
                    ),
                ),
                repair: repair::entry_repair(entry, ops),
            });
        }
        let (Some(native), Origin::Current(_), Some(arch)) =
            (&native, &target.origin, &target.entry().options.arch)
        else {
            return;
        };
        let listed = arch.value.join(",");
        let evidence = target.at(arch.line).with_note(format!("arch={listed}"));
        if !arch.value.iter().any(|a| a == native) {
            // The architectures the archive does not build go in the same
            // edit, so that one run leaves nothing for the warning below,
            // which this error hides.
            let unbuilt: Vec<String> = arch
                .value
                .iter()
                .filter(|a| !built.contains(a))
                .cloned()
                .collect();
            let mut ops = Vec::new();
            if !unbuilt.is_empty() {
                ops.push(SourceOp::Remove {
                    field: Field::Architectures,
                    values: unbuilt,
                });
            }
            ops.push(SourceOp::Append {
                field: Field::Architectures,
                value: native.clone(),
            });
            proposals.push(Proposal {
                finding: finding(
                    PlatformMismatch::ID,
                    PlatformMismatch::FIX_CLASS,
                    Severity::Error,
                    format!(
                        "Regolith source {} is limited to architectures {listed}, which leave out this machine's {native}",
                        target.describe()
                    ),
                    evidence,
                    format!(
                        "Add {native} to the architecture list of this entry, or remove the list."
                    ),
                ),
                repair: repair::entry_repair(target.entry(), ops),
            });
        } else if let Some(unbuilt) = arch.value.iter().find(|a| !built.contains(a)) {
            let ops = vec![SourceOp::Remove {
                field: Field::Architectures,
                values: arch
                    .value
                    .iter()
                    .filter(|a| !built.contains(a))
                    .cloned()
                    .collect(),
            }];
            proposals.push(Proposal {
                finding: finding(
                    PlatformMismatch::ID,
                    PlatformMismatch::FIX_CLASS,
                    Severity::Warning,
                    format!(
                        "Regolith source {} lists architecture {unbuilt}, which the Regolith archive does not build",
                        target.describe()
                    ),
                    evidence,
                    format!(
                        "Remove the architectures the archive does not build ({}) from this entry.",
                        built.join(", ")
                    ),
                ),
                repair: repair::entry_repair(target.entry(), ops),
            });
        }
    })?;
    Ok(proposals)
}

pub(super) fn run_apt007(cx: &Context) -> Result<Vec<Finding>, CheckError> {
    fixes_apt007(cx).map(findings)
}

/// APT-007's fix: the suite becomes the base codename and the components
/// follow it. The warning about a missing base codename has no edit.
pub(super) fn fixes_apt007(cx: &Context) -> Result<Vec<Proposal>, CheckError> {
    let system = System::read(cx)?;
    let system = system.as_ref();
    let mut proposals = Vec::new();
    let mut no_base: Option<&'static str> = None;
    with_verdicts(cx, system, |target, verdict| match verdict {
        Verdict::OwnCodename => {
            let expected = system.and_then(|s| s.expected.as_deref()).unwrap_or("");
            let suite = target.combo.suite;
            let ops = repair::move_to(
                target.entry(),
                suite,
                repair::layout_of(&target.origin),
                expected,
            );
            proposals.push(Proposal {
                finding: finding(
                    DerivativeCodename::ID,
                    DerivativeCodename::FIX_CLASS,
                    Severity::Error,
                    format!(
                        "Regolith source {} names the derivative's own codename `{suite}` instead of its base codename `{expected}`",
                        target.combo.uri
                    ),
                    target
                        .at(target.entry().suites.line)
                        .with_note(format!("suite={suite}")),
                    format!("Change the suite of this entry to the base codename `{expected}`."),
                ),
                repair: repair::entry_repair(target.entry(), ops),
            });
        }
        Verdict::NoBase => no_base = system.map(|s| s.path),
        _ => {}
    })?;
    if let Some(path) = no_base {
        proposals.push(Proposal::manual(finding(
            DerivativeCodename::ID,
            DerivativeCodename::FIX_CLASS,
            Severity::Warning,
            "this derivative distribution names no base codename (UBUNTU_CODENAME or DEBIAN_CODENAME), so the right Regolith suite cannot be told".to_owned(),
            Evidence::file(path).with_note("no UBUNTU_CODENAME or DEBIAN_CODENAME"),
            "Use the codename of the Ubuntu or Debian release this distribution is based on as the suite of the Regolith entry.",
        )));
    }
    Ok(proposals)
}

pub(super) fn run_apt008(cx: &Context) -> Result<Vec<Finding>, CheckError> {
    let system = System::read(cx)?;
    let mut findings = Vec::new();
    with_verdicts(cx, system.as_ref(), |target, verdict| {
        // A missing component is only ever found on the archive layout.
        let (Verdict::Missing { components }, Origin::Current(Layout::Valid { family, channel })) =
            (verdict, &target.origin)
        else {
            return;
        };
        let suite = target.combo.suite;
        let archive = data::archive();
        for component in components {
            let available = match archive.series(family, channel, suite) {
                None => format!("the {family}/{channel} channel has no `{suite}` release"),
                Some([]) => format!("{family}/{channel} {suite} has only `main`"),
                Some(series) => format!(
                    "{family}/{channel} {suite} has `main` and {}",
                    series.join(", ")
                ),
            };
            findings.push(finding(
                UnsupportedRelease::ID,
                UnsupportedRelease::FIX_CLASS,
                Severity::Error,
                format!(
                    "Regolith source {} asks for `{component}`, which the Regolith archive does not publish: {available}",
                    target.describe()
                ),
                target
                    .at(target.entry().suites.line)
                    .with_note(format!("{channel} {suite} {component}")),
                format!("Use a channel, codename and component the archive has; {available}."),
            ));
        }
    })?;
    Ok(findings)
}

#[cfg(test)]
mod tests {
    use doctor_core::Severity::{Error, Warning};

    use doctor_core::edit::sources::{Field, SourceOp};
    use doctor_core::fix::{Edit, Repair};

    use super::super::testing::{ARCHIVE, Tree, summary};
    use super::super::*;

    const LIST: &str = "/etc/apt/sources.list.d/regolith.list";
    const SOURCES: &str = "/etc/apt/sources.list.d/regolith.sources";

    fn one(path: &str, line: u32, severity: Severity) -> Vec<(Severity, String, Option<u32>)> {
        vec![(severity, path.to_owned(), Some(line))]
    }

    #[test]
    fn retired_endpoints_are_apt002_and_nothing_else() {
        let tree = Tree::new();
        tree.ubuntu("noble").file(
            LIST,
            "deb https://regolith-desktop.org/release-3_1-ubuntu-jammy-amd64 jammy main\n",
        );
        assert_eq!(summary(&tree.run(RetiredEndpoint)), one(LIST, 1, Error));
        for check in [
            &WrongCodename as &dyn Check,
            &PlatformMismatch,
            &DerivativeCodename,
            &UnsupportedRelease,
        ] {
            assert!(check.run(&tree.context()).unwrap().is_empty());
        }
    }

    #[test]
    fn deb822_findings_point_at_the_field() {
        let tree = Tree::new();
        tree.ubuntu("noble").file(
            SOURCES,
            format!(
                "Types: deb\nURIs: {ARCHIVE}/debian/stable {ARCHIVE}/ubuntu/stable\nSuites: noble jammy\nComponents: v3.5\n"
            ),
        );
        // debian/stable: family mismatch for both suites (URIs line).
        assert_eq!(
            summary(&tree.run(PlatformMismatch)),
            [
                (Error, SOURCES.to_owned(), Some(2)),
                (Error, SOURCES.to_owned(), Some(2))
            ]
        );
        // ubuntu/stable jammy: wrong suite (Suites line); noble is fine.
        assert_eq!(summary(&tree.run(WrongCodename)), one(SOURCES, 3, Error));
        assert!(tree.run(UnsupportedRelease).is_empty());
    }

    #[test]
    fn bad_layout_is_apt005_and_suppresses_the_rest() {
        let tree = Tree::new();
        tree.ubuntu("noble")
            .file(LIST, format!("deb {ARCHIVE}/ubuntu noble main\n"));
        assert_eq!(summary(&tree.run(PlatformMismatch)), one(LIST, 1, Error));
        assert!(tree.run(WrongCodename).is_empty());
        assert!(tree.run(UnsupportedRelease).is_empty());
    }

    #[test]
    fn wrong_suite_suppresses_apt008() {
        let tree = Tree::new();
        tree.ubuntu("noble")
            .file(LIST, format!("\ndeb {ARCHIVE}/ubuntu/stable nobel v3.1\n"));
        assert_eq!(summary(&tree.run(WrongCodename)), one(LIST, 2, Error));
        assert!(tree.run(UnsupportedRelease).is_empty());
    }

    #[test]
    fn unsupported_combinations_are_apt008_per_component() {
        let tree = Tree::new();
        tree.ubuntu("resolute").file(
            LIST,
            format!(
                "deb {ARCHIVE}/ubuntu/stable resolute v3.4 main v3.5 v3.1\ndeb {ARCHIVE}/ubuntu/testing resolute v3.5\n"
            ),
        );
        assert_eq!(
            summary(&tree.run(UnsupportedRelease)),
            [
                (Error, LIST.to_owned(), Some(1)),
                (Error, LIST.to_owned(), Some(1)),
                (Error, LIST.to_owned(), Some(2)),
            ]
        );
    }

    #[test]
    fn debian_testing_expects_the_testing_codename() {
        let tree = Tree::new();
        tree.file("/etc/os-release", "ID=debian\nVERSION_CODENAME=forky\n")
            .file(
                LIST,
                format!(
                    "deb {ARCHIVE}/debian/stable testing main\ndeb {ARCHIVE}/debian/testing testing main\ndeb {ARCHIVE}/debian/stable bookworm main\n"
                ),
            );
        assert_eq!(summary(&tree.run(UnsupportedRelease)), one(LIST, 1, Error));
        assert_eq!(summary(&tree.run(WrongCodename)), one(LIST, 3, Error));
    }

    #[test]
    fn derivative_own_codename_and_missing_base() {
        let tree = Tree::new();
        tree.file(
            "/etc/os-release",
            "ID=linuxmint\nID_LIKE=\"ubuntu debian\"\nVERSION_CODENAME=xia\nUBUNTU_CODENAME=noble\n",
        )
        .file(
            LIST,
            format!("deb {ARCHIVE}/ubuntu/stable xia v3.5\ndeb {ARCHIVE}/ubuntu/stable jammy v3.5\n"),
        );
        assert_eq!(summary(&tree.run(DerivativeCodename)), one(LIST, 1, Error));
        assert_eq!(summary(&tree.run(WrongCodename)), one(LIST, 2, Error));

        let tree = Tree::new();
        tree.file(
            "/usr/lib/os-release",
            "ID=pop\nID_LIKE=\"ubuntu debian\"\nVERSION_CODENAME=noble\n",
        )
        .link("/etc/os-release", "../usr/lib/os-release")
        .file(
            LIST,
            format!(
                "deb {ARCHIVE}/ubuntu/stable noble v3.5\ndeb {ARCHIVE}/ubuntu/stable jammy v3.5\n"
            ),
        );
        let findings = tree.run(DerivativeCodename);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].severity, Warning);
        assert_eq!(
            findings[0].evidence[0].path.as_deref(),
            Some("/etc/os-release")
        );
        assert_eq!(findings[0].evidence[0].line, None);
        assert!(tree.run(WrongCodename).is_empty());
    }

    #[test]
    fn unknown_systems_get_no_codename_findings() {
        let tree = Tree::new();
        tree.file("/etc/os-release", "ID=arch\n").file(
            LIST,
            format!(
                "deb {ARCHIVE}/debian/stable nope v9.9\ndeb http://ppa.launchpad.net/regolith-linux/release/ubuntu focal main\n"
            ),
        );
        for check in [
            &WrongCodename as &dyn Check,
            &PlatformMismatch,
            &DerivativeCodename,
            &UnsupportedRelease,
        ] {
            assert!(check.run(&tree.context()).unwrap().is_empty());
        }
        assert_eq!(summary(&tree.run(RetiredEndpoint)), one(LIST, 2, Error));
    }

    #[test]
    fn architecture_rule() {
        let tree = Tree::new();
        tree.ubuntu("noble")
            .file(
                "/var/lib/dpkg/status",
                "Package: dpkg\nStatus: install ok installed\nArchitecture: arm64\n",
            )
            .file(
                LIST,
                format!(
                    "deb [arch=amd64] {ARCHIVE}/ubuntu/stable noble v3.5\ndeb [arch=arm64,i386] {ARCHIVE}/ubuntu/stable noble v3.5\ndeb [arch=arm64,all] {ARCHIVE}/ubuntu/stable noble v3.5\ndeb [arch=amd64] {ARCHIVE}/ubuntu noble v3.5\n"
                ),
            );
        assert_eq!(
            summary(&tree.run(PlatformMismatch)),
            [
                (Warning, LIST.to_owned(), Some(2)),
                (Error, LIST.to_owned(), Some(1)),
                (Error, LIST.to_owned(), Some(4)),
                (Error, LIST.to_owned(), Some(4)),
            ]
        );
    }

    #[test]
    fn architecture_rule_is_skipped_without_dpkg() {
        let tree = Tree::new();
        tree.ubuntu("noble").file(
            LIST,
            format!("deb [arch=i386] {ARCHIVE}/ubuntu/stable noble v3.5\n"),
        );
        assert!(tree.run(PlatformMismatch).is_empty());
    }

    #[test]
    fn disabled_and_source_entries_are_ignored() {
        let tree = Tree::new();
        tree.ubuntu("noble")
            .file(
                SOURCES,
                format!("Types: deb\nURIs: {ARCHIVE}/ubuntu/stable\nSuites: jammy\nComponents: main\nEnabled: no\n"),
            )
            .file(LIST, format!("deb-src {ARCHIVE}/ubuntu/stable jammy main\n# deb {ARCHIVE}/ubuntu/stable jammy main\n"));
        assert!(tree.run(WrongCodename).is_empty());
    }

    #[test]
    fn an_unreadable_sources_file_fails_every_check_that_reads_the_sources() {
        use std::os::unix::fs::PermissionsExt;
        let tree = Tree::new();
        tree.ubuntu("noble")
            .file(LIST, format!("deb {ARCHIVE}/ubuntu/stable noble v3.5\n"));
        let cx = tree.context();
        let host = cx.fs.root().join(LIST.trim_start_matches('/'));
        std::fs::set_permissions(&host, std::fs::Permissions::from_mode(0o000)).unwrap();
        // Root reads it anyway.
        let unreadable = std::fs::read(&host).is_err();
        for check in [
            &WrongCodename as &dyn Check,
            &RetiredEndpoint,
            &PlatformMismatch,
            &DerivativeCodename,
            &UnsupportedRelease,
        ] {
            assert_eq!(check.run(&cx).is_err(), unreadable, "{}", check.info().id);
        }
        assert_eq!(current_sources(&cx).is_err(), unreadable);
    }

    #[test]
    fn a_system_without_a_codename_judges_only_the_family() {
        let tree = Tree::new();
        tree.file("/etc/os-release", "ID=ubuntu\nVERSION_ID=\"x\"\n").file(
            LIST,
            format!(
                "deb {ARCHIVE}/ubuntu/stable noble v3.5\ndeb {ARCHIVE}/debian/stable bookworm v3.5\n"
            ),
        );
        assert!(tree.run(WrongCodename).is_empty());
        let proposals = PlatformMismatch.fixes(&tree.context()).unwrap();
        assert_eq!(
            proposals
                .iter()
                .map(|p| p.finding.message.clone())
                .collect::<Vec<_>>(),
            [format!(
                "Regolith source {ARCHIVE}/debian/stable is for debian, but this system is ubuntu"
            )]
        );
        // Only the URI changes: there is no codename to move to.
        assert!(matches!(&proposals[0].repair, Repair::Edits(edits) if edits.len() == 1));
    }

    #[test]
    fn architectures_the_archive_does_not_build_go_with_the_missing_native_one() {
        let tree = Tree::new();
        tree.ubuntu("noble")
            .file(
                "/var/lib/dpkg/status",
                "Package: dpkg\nStatus: install ok installed\nArchitecture: arm64\n",
            )
            .file(
                LIST,
                format!("deb [arch=amd64,i386] {ARCHIVE}/ubuntu/stable noble v3.5\n"),
            );
        let proposals = PlatformMismatch.fixes(&tree.context()).unwrap();
        assert_eq!(summary(&findings(proposals.clone())), one(LIST, 1, Error));
        // One edit: the architectures nobody builds out, the native one in.
        assert_eq!(
            proposals[0].repair,
            Repair::Edits(vec![doctor_core::fix::FileEdit {
                path: LIST.to_owned(),
                edit: Edit::Source {
                    format: doctor_core::sources::Format::OneLine,
                    line: 1,
                    ops: vec![
                        SourceOp::Remove {
                            field: Field::Architectures,
                            values: vec!["i386".to_owned()],
                        },
                        SourceOp::Append {
                            field: Field::Architectures,
                            value: "arm64".to_owned(),
                        },
                    ],
                },
            }])
        );
    }

    #[test]
    fn a_stanza_shared_with_another_archive_is_not_rewritten() {
        let tree = Tree::new();
        tree.ubuntu("noble").file(
            SOURCES,
            format!("Types: deb\nURIs: {ARCHIVE}/ubuntu/stable http://archive.ubuntu.com/ubuntu\nSuites: jammy\nComponents: v3.5\n"),
        );
        let proposals = WrongCodename.fixes(&tree.context()).unwrap();
        assert_eq!(
            proposals[0].repair,
            Repair::Refused(doctor_core::fix::Reason::SharedStanza)
        );
    }
}
