//! APT-006 (entries a release upgrade switched off) and APT-009 (Regolith
//! packages installed without any Regolith source).

use doctor_core::dpkg;
use doctor_core::edit::sources::SourceOp;
use doctor_core::fix::{Edit, FileEdit, Proposal, Reason, Repair};
use doctor_core::sources::{self, Entry, State};
use doctor_core::{CheckError, Context, Evidence, Finding, Severity};

use super::keyring::{self, Keyring};
use super::repair::{self, Facts};
use super::series::installed_series;
use super::system::System;
use super::{DisabledByUpgrade, NoSource, classify, finding, findings, live_sources, targets};
use crate::data;

pub(super) fn run_apt006(cx: &Context) -> Result<Vec<Finding>, CheckError> {
    apt006(cx, None).map(findings)
}

/// APT-006's fix: a live entry switched off by an upgrade is switched on
/// again (the comment introducer and upgrade note go, or the `Enabled:`
/// field), and moves to the expected codename. Info-level findings and the
/// upgrade's copies have no edit: re-enabling them would duplicate a
/// source.
pub(super) fn fixes_apt006(cx: &Context) -> Result<Vec<Proposal>, CheckError> {
    apt006(cx, Some(&Facts::read(cx)?))
}

fn apt006(cx: &Context, facts: Option<&Facts>) -> Result<Vec<Proposal>, CheckError> {
    let live = live_sources(cx)?;
    let any_enabled = !targets(&live).is_empty();
    let severity = if any_enabled {
        Severity::Info
    } else {
        Severity::Warning
    };
    let mut proposals = Vec::new();
    // One finding per Regolith `deb` combination of a switched-off entry,
    // pointing at `line`; `fixable` for the live entries that may be
    // switched on again.
    let mut report = |severity, entry: &Entry, line: u32, how: &str, fixable: bool| {
        for combo in entry
            .deb_combinations()
            .filter(|c| classify(c.uri).is_some())
        {
            let repair = match facts {
                Some(facts) if fixable => {
                    let mut ops = vec![SourceOp::Enable];
                    if let Some((_, codename)) = facts.target() {
                        let layout = classify(combo.uri);
                        let layout = layout.as_ref().and_then(repair::layout_of);
                        ops.extend(repair::move_to(entry, combo.suite, layout, codename));
                    }
                    repair::entry_repair(entry, ops)
                }
                _ => Repair::None,
            };
            proposals.push(Proposal {
                finding: finding(
                    DisabledByUpgrade::ID,
                    DisabledByUpgrade::FIX_CLASS,
                    severity,
                    format!(
                        "Regolith source {} {} was switched off: {how}",
                        combo.uri, combo.suite
                    ),
                    Evidence::file(&entry.path).at_line(line).with_note(how),
                    "Re-enable this entry with the codename of the running system, then run `apt update`.",
                ),
                repair,
            });
        }
    };
    let fixable = severity == Severity::Warning;
    for entry in &live {
        match &entry.state {
            State::Commented {
                upgrade_marker: Some(codename),
            } => report(
                severity,
                entry,
                entry.line,
                &format!("disabled on upgrade to {codename}"),
                fixable,
            ),
            State::Disabled { line } => report(severity, entry, *line, "Enabled: no", fixable),
            State::Enabled | State::Commented { .. } => {}
        }
    }
    // The copies upgrades leave matter only when no live Regolith entry is
    // enabled, so they are read only then.
    if !any_enabled {
        for entry in &sources::read_copies(&cx.fs)? {
            let how = match entry.state {
                State::Enabled if sources::is_disabled_copy(&entry.path) => {
                    "an upgrade renamed its list aside"
                }
                State::Enabled => "only an upgrade's backup copy still has it",
                // The upgrader comments entries out in the `.disabled` copy
                // it leaves, without the marker.
                State::Commented { .. } if sources::is_disabled_copy(&entry.path) => {
                    "an upgrade renamed its list aside and commented it out"
                }
                State::Commented { .. } | State::Disabled { .. } => continue,
            };
            report(Severity::Warning, entry, entry.line, how, false);
        }
    }
    Ok(proposals)
}

/// The entry Regolith's install instructions would write for this system,
/// when its family and codename are known: the current host, the stable
/// channel and the installed series (or `main` when it is not known). A
/// codename only the testing channel carries (Debian testing) gets the
/// testing channel and `main`, its only component. os-release and
/// `/etc/regolith/version` are needed for it: a lookup failure fails the
/// check.
fn suggested_entry(cx: &Context) -> Result<Option<String>, CheckError> {
    let Some(system) = System::read(cx)? else {
        return Ok(None);
    };
    let Some(codename) = system.expected.as_deref() else {
        return Ok(None);
    };
    let family = system.family;
    let archive = data::archive();
    let (channel, component) = if archive.series(family, "stable", codename).is_none()
        && archive.series(family, "testing", codename).is_some()
    {
        ("testing", "main".to_owned())
    } else {
        let series = installed_series(cx)?;
        (
            "stable",
            series.map_or_else(
                || "main".to_owned(),
                |(major, minor)| format!("v{major}.{minor}"),
            ),
        )
    };
    Ok(Some(format!(
        "deb [signed-by=/usr/share/keyrings/regolith-archive-keyring.gpg] https://{}/{family}/{channel} {codename} {component}",
        archive.current_host
    )))
}

pub(super) fn run_apt009(cx: &Context) -> Result<Vec<Finding>, CheckError> {
    apt009(cx, false).map(findings)
}

/// Where APT-009's repair writes the entry.
const NEW_LIST: &str = "/etc/apt/sources.list.d/regolith.list";

/// APT-009's repair: `/etc/apt/sources.list.d/regolith.list` is created
/// holding the entry the finding spells out, with the archive keyring it
/// names. A file already there is left alone (`file-exists`); without the
/// system's family and codename there is no entry to write.
pub(super) fn fixes_apt009(cx: &Context) -> Result<Vec<Proposal>, CheckError> {
    apt009(cx, true)
}

fn apt009(cx: &Context, repairs: bool) -> Result<Vec<Proposal>, CheckError> {
    let packages = dpkg::read_status(&cx.fs)?.unwrap_or_default();
    let live = live_sources(cx)?;
    if !targets(&live).is_empty() {
        return Ok(Vec::new());
    }
    let Some(package) = packages
        .iter()
        .find(|p| p.name.starts_with("regolith-") && p.is_installed())
    else {
        return Ok(Vec::new());
    };
    let suggested = suggested_entry(cx)?;
    let finding = finding(
        NoSource::ID,
        NoSource::FIX_CLASS,
        Severity::Warning,
        format!(
            "Regolith packages such as {} are installed, but no enabled apt source provides Regolith, so they get no updates",
            package.name
        ),
        Evidence::file(dpkg::STATUS)
            .at_line(package.line)
            .with_note(package.name.clone()),
        match &suggested {
            Some(entry) => format!(
                "Add the Regolith archive entry for this system to {NEW_LIST}, `{entry}`, with the Regolith archive key in that keyring, then run `apt update`."
            ),
            None => "Add the Regolith archive entry for this system's family and codename from https://archive.regolith-desktop.com, with the Regolith archive key, then run `apt update`.".to_owned(),
        },
    );
    let repair = match suggested {
        Some(entry) if repairs => {
            if cx.fs.entry_exists(NEW_LIST)? {
                Repair::Refused(Reason::FileExists)
            } else {
                let list = FileEdit {
                    path: NEW_LIST.to_owned(),
                    edit: Edit::Create {
                        bytes: format!("{entry}\n").into_bytes(),
                    },
                };
                match keyring::keyring(cx)? {
                    Keyring::Refused(reason) => Repair::Refused(reason),
                    Keyring::Ready => Repair::Edits(vec![list]),
                    Keyring::Write(key) => Repair::Edits(vec![list, key]),
                }
            }
        }
        _ => Repair::None,
    };
    Ok(vec![Proposal { finding, repair }])
}

#[cfg(test)]
mod tests {
    use doctor_core::Severity::{Info, Warning};
    use doctor_core::fix::Repair;

    use super::super::testing::{ARCHIVE, Tree, summary};
    use super::super::*;

    const LIST: &str = "/etc/apt/sources.list.d/regolith.list";

    #[test]
    fn upgrade_marker_and_disabled_stanza() {
        let tree = Tree::new();
        tree.file(
            LIST,
            format!(
                "# deb {ARCHIVE}/ubuntu/stable jammy v3.2 # disabled on upgrade to noble\n# deb {ARCHIVE}/ubuntu/stable jammy v3.2\n# deb-src {ARCHIVE}/ubuntu/stable jammy v3.2 # disabled on upgrade to noble\n# deb https://example.org/x jammy main # disabled on upgrade to noble\n"
            ),
        )
        .file(
            "/etc/apt/sources.list.d/r.sources",
            format!("Types: deb\nURIs: {ARCHIVE}/ubuntu/stable\nSuites: noble\nComponents: v3.5\nenabled: No\n"),
        );
        assert_eq!(
            summary(&tree.run(DisabledByUpgrade)),
            [
                (
                    Warning,
                    "/etc/apt/sources.list.d/r.sources".to_owned(),
                    Some(5)
                ),
                (Warning, LIST.to_owned(), Some(1)),
            ]
        );
        tree.file(
            "/etc/apt/sources.list",
            format!("deb {ARCHIVE}/ubuntu/stable noble v3.5\n"),
        );
        let findings = tree.run(DisabledByUpgrade);
        assert_eq!(findings.len(), 2);
        assert!(findings.iter().all(|f| f.severity == Info));
    }

    #[test]
    fn upgrade_copies_count_only_without_a_live_entry() {
        let tree = Tree::new();
        tree.file(
            "/etc/apt/sources.list.d/regolith.list.distUpgrade",
            format!(
                "deb {ARCHIVE}/ubuntu/stable jammy v3.2\n# deb {ARCHIVE}/ubuntu/stable focal v3.1\n"
            ),
        )
        .file(
            "/etc/apt/sources.list.save",
            "deb http://archive.ubuntu.com/ubuntu jammy main\n",
        );
        assert_eq!(
            summary(&tree.run(DisabledByUpgrade)),
            [(
                Warning,
                "/etc/apt/sources.list.d/regolith.list.distUpgrade".to_owned(),
                Some(1)
            )]
        );
        tree.file(LIST, "deb https://regolith-desktop.org/x jammy main\n");
        assert!(tree.run(DisabledByUpgrade).is_empty());
    }

    #[test]
    fn disabled_copies_count_commented_entries_without_the_marker() {
        let tree = Tree::new();
        let disabled = "/etc/apt/sources.list.d/regolith.list.disabled";
        tree.file(
            disabled,
            format!(
                "# This file could not be automatically migrated to the deb822 format.\n# x\n# y\n\n# deb [arch=amd64 signed-by=/usr/share/keyrings/regolith-archive-keyring.gpg] {ARCHIVE}/ubuntu/stable questing v3.5\n# deb http://archive.ubuntu.com/ubuntu questing main\n"
            ),
        )
        .file(
            "/etc/apt/sources.list.d/regolith.list.migrate",
            format!("deb {ARCHIVE}/ubuntu/stable questing v3.5\n"),
        )
        .file(
            "/etc/apt/sources.list.d/other.list.save",
            format!("# deb {ARCHIVE}/ubuntu/stable questing v3.5\n"),
        );
        assert_eq!(
            summary(&tree.run(DisabledByUpgrade)),
            [
                (Warning, disabled.to_owned(), Some(5)),
                (
                    Warning,
                    "/etc/apt/sources.list.d/regolith.list.migrate".to_owned(),
                    Some(1)
                ),
            ]
        );
        tree.file(LIST, format!("deb {ARCHIVE}/ubuntu/stable resolute v3.5\n"));
        assert!(tree.run(DisabledByUpgrade).is_empty());
    }

    #[test]
    fn the_fix_spells_out_the_entry_for_the_system() {
        let tree = Tree::new();
        tree.file(
            "/var/lib/dpkg/status",
            "Package: regolith-desktop\nStatus: install ok installed\n",
        );
        let fix = |tree: &Tree| tree.run(NoSource)[0].fixes[0].summary.clone();
        assert!(!fix(&tree).contains('<'), "{}", fix(&tree));
        tree.ubuntu("resolute");
        assert!(fix(&tree).contains(&format!("{ARCHIVE}/ubuntu/stable resolute main")));
        tree.file("/etc/regolith/version", "REGOLITH_VERSION=3.5\n");
        assert!(fix(&tree).contains(&format!("{ARCHIVE}/ubuntu/stable resolute v3.5")));
        // The repair writes exactly that entry, and the keyring it names.
        let repair = |tree: &Tree| NoSource.fixes(&tree.context()).unwrap()[0].repair.clone();
        let created = |path: &str, bytes: Vec<u8>| doctor_core::fix::FileEdit {
            path: path.to_owned(),
            edit: doctor_core::fix::Edit::Create { bytes },
        };
        let key = "/usr/share/keyrings/regolith-archive-keyring.gpg";
        let line = format!("deb [signed-by={key}] {ARCHIVE}/ubuntu/stable resolute v3.5\n");
        assert_eq!(
            repair(&tree),
            Repair::Edits(vec![
                created(LIST, line.clone().into_bytes()),
                created(key, crate::data::ARCHIVE_KEYRING.to_vec()),
            ])
        );
        // The keyring already in place is not written again.
        tree.file(key, crate::data::ARCHIVE_KEYRING);
        assert_eq!(
            repair(&tree),
            Repair::Edits(vec![created(LIST, line.into_bytes())])
        );
        // A regolith.list already there, even without an entry, stays.
        tree.file(LIST, "# switched off\n");
        assert_eq!(
            repair(&tree),
            Repair::Refused(doctor_core::fix::Reason::FileExists)
        );
        std::fs::remove_file(tree.host(LIST)).unwrap();
        tree.file("/etc/os-release", "ID=debian\nVERSION_CODENAME=forky\n");
        assert!(fix(&tree).contains(&format!("{ARCHIVE}/debian/testing testing main")));
        // Unknown system: a generic proposal without placeholders.
        tree.file("/etc/os-release", "ID=arch\n");
        assert!(!fix(&tree).contains('<'));
        assert!(!fix(&tree).contains("resolute"));
        // Both files are needed for the proposal: a failed lookup fails the
        // check, but only when there is a finding to propose a fix for.
        tree.ubuntu("resolute")
            .link("/etc/regolith/loop", "version")
            .link("/etc/regolith/version.lnk", "loop");
        std::fs::remove_file(tree.host("/etc/regolith/version")).unwrap();
        tree.link("/etc/regolith/version", "version.lnk");
        assert!(NoSource.run(&tree.context()).is_err());
        std::fs::remove_file(tree.host("/etc/regolith/version")).unwrap();
        std::fs::remove_file(tree.host("/etc/os-release")).unwrap();
        tree.link("/etc/os-release", "os-release");
        assert!(NoSource.run(&tree.context()).is_err());
        tree.file(LIST, format!("deb {ARCHIVE}/ubuntu/stable resolute v3.5\n"));
        assert!(tree.run(NoSource).is_empty());
    }

    #[test]
    fn installed_packages_without_a_source() {
        let tree = Tree::new();
        tree.file(
            "/var/lib/dpkg/status",
            "Package: regolith-look-default\nStatus: deinstall ok config-files\n\nPackage: i3-wm\nStatus: install ok installed\nDescription: x\n continued\n\nPackage: regolith-desktop\nStatus: install ok installed\n\nPackage: regolith-session-sway\nStatus: install ok installed\n",
        );
        assert_eq!(
            summary(&tree.run(NoSource)),
            [(Warning, "/var/lib/dpkg/status".to_owned(), Some(9))]
        );
        tree.file(
            LIST,
            format!("deb-src {ARCHIVE}/ubuntu/stable noble main\n"),
        );
        assert_eq!(tree.run(NoSource).len(), 1);
        tree.file(
            LIST,
            "deb http://ppa.launchpad.net/regolith-linux/release/ubuntu focal main\n",
        );
        assert!(tree.run(NoSource).is_empty());
    }

    #[test]
    fn a_renamed_list_without_facts_and_a_system_with_no_target() {
        let tree = Tree::new();
        tree.file(
            "/etc/apt/sources.list.d/regolith.list.disabled",
            format!("deb {ARCHIVE}/ubuntu/stable jammy v3.2\n"),
        );
        let findings = tree.run(DisabledByUpgrade);
        assert_eq!(findings.len(), 1);
        assert!(
            findings[0]
                .message
                .contains("an upgrade renamed its list aside"),
            "{}",
            findings[0].message
        );
        // A disabled live entry: without os-release there is no codename
        // to move it to, so switching it on is the whole repair.
        let tree = Tree::new();
        tree.file(
            "/etc/apt/sources.list.d/r.sources",
            format!("Types: deb\nURIs: {ARCHIVE}/ubuntu/stable\nSuites: jammy\nComponents: v3.2\nEnabled: no\n"),
        );
        let enable_only = |tree: &Tree| {
            assert_eq!(
                DisabledByUpgrade.fixes(&tree.context()).unwrap()[0].repair,
                doctor_core::fix::Repair::Edits(vec![doctor_core::fix::FileEdit {
                    path: "/etc/apt/sources.list.d/r.sources".to_owned(),
                    edit: doctor_core::fix::Edit::Source {
                        format: doctor_core::sources::Format::Deb822,
                        line: 1,
                        ops: vec![doctor_core::edit::sources::SourceOp::Enable],
                    },
                }])
            );
        };
        enable_only(&tree);
        // An Ubuntu without a codename has no target either.
        tree.file("/etc/os-release", "ID=ubuntu\n");
        enable_only(&tree);
        // On noble the entry also moves to noble.
        tree.ubuntu("noble");
        let proposals = DisabledByUpgrade.fixes(&tree.context()).unwrap();
        assert!(
            matches!(&proposals[0].repair, doctor_core::fix::Repair::Edits(edits)
            if matches!(&edits[0].edit, doctor_core::fix::Edit::Source { ops, .. }
                if ops.contains(&doctor_core::edit::sources::SourceOp::Replace {
                    field: doctor_core::edit::sources::Field::Suites,
                    from: "jammy".to_owned(),
                    to: "noble".to_owned(),
                }))),
            "{:?}",
            proposals[0].repair
        );
    }

    #[test]
    fn no_source_on_an_unknown_system_suggests_no_entry() {
        let tree = Tree::new();
        tree.file("/etc/os-release", "ID=arch\n").file(
            "/var/lib/dpkg/status",
            "Package: regolith-desktop\nStatus: install ok installed\nVersion: 3.5\nArchitecture: all\n\n",
        );
        let findings = tree.run(NoSource);
        assert_eq!(findings.len(), 1, "{findings:#?}");
        assert!(
            !findings[0].fixes[0].summary.contains("deb "),
            "{:?}",
            findings[0].fixes
        );
        // With no entry to write, the finding is left to the user.
        let repair = |tree: &Tree| NoSource.fixes(&tree.context()).unwrap()[0].repair.clone();
        assert_eq!(repair(&tree), Repair::None);
        // Nor on an Ubuntu without a codename.
        tree.file("/etc/os-release", "ID=ubuntu\n");
        let findings = tree.run(NoSource);
        assert!(!findings[0].fixes[0].summary.contains("deb "));
        assert_eq!(repair(&tree), Repair::None);
    }
}
